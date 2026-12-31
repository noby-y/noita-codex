//! Smartcase context-aware autocomplete for Entity and Spell advanced queries.

use super::eval::matches_name_pattern;
use super::lexer::{lex_line, RawTok, RawTokKind};
use super::types::{
    is_spell_scope, CompletionItem, CompletionKind, CompletionSet, EntityField, QueryDomain,
    SpellField,
};
use crate::comp_docs::{ComponentDocs, META_ENABLED, META_TAGS};
use crate::db::NoitaIndex;
use std::collections::BTreeSet;

fn empty_completion_set(clamped_char: usize) -> CompletionSet {
    CompletionSet {
        replace_start_char: clamped_char,
        replace_end_char: clamped_char,
        items: Vec::new(),
    }
}

fn smartcase_match_score(candidate: &str, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(2);
    }
    let case_sensitive = needle.chars().any(|c| c.is_uppercase());
    if case_sensitive {
        if candidate.starts_with(needle) {
            Some(0)
        } else if candidate.contains(needle) {
            Some(1)
        } else {
            None
        }
    } else {
        let cand_l = candidate.to_lowercase();
        let needle_l = needle.to_lowercase();
        if cand_l.starts_with(&needle_l) {
            Some(0)
        } else if cand_l.contains(&needle_l) {
            Some(1)
        } else {
            None
        }
    }
}

fn is_inside_quotes(before_cursor_on_line: &str) -> bool {
    let mut in_q = false;
    let mut esc = false;
    for ch in before_cursor_on_line.chars() {
        if esc {
            esc = false;
            continue;
        }
        if ch == '\\' && in_q {
            esc = true;
        } else if ch == '"' {
            in_q = !in_q;
        }
    }
    in_q
}

fn is_after_operator_context(line_before: &str, domain: QueryDomain) -> bool {
    let ends_with_delim = line_before
        .chars()
        .last()
        .map(|c| c.is_whitespace() || c == '(' || c == ')')
        .unwrap_or(false);
    let full_lex = lex_line(line_before, 0, 0, domain);
    let toks = &full_lex.toks;
    let Some(last) = toks.last() else {
        return false;
    };
    if matches!(last.kind, RawTokKind::CmpSym(_)) {
        return true;
    }
    if toks.len() >= 2 {
        let prev = &toks[toks.len() - 2];
        if matches!(prev.kind, RawTokKind::FilterHead { .. })
            && matches!(&last.kind, RawTokKind::Word(w) if w == "has")
        {
            return true;
        }
        if !ends_with_delim && matches!(prev.kind, RawTokKind::CmpSym(_)) {
            return true;
        }
    }
    if !ends_with_delim && toks.len() >= 3 {
        let head = &toks[toks.len() - 3];
        let op = &toks[toks.len() - 2];
        if matches!(head.kind, RawTokKind::FilterHead { .. })
            && matches!(&op.kind, RawTokKind::Word(w) if w == "has")
        {
            return true;
        }
    }
    false
}

fn format_origin_insert(origin: &str) -> String {
    if origin.contains(char::is_whitespace) {
        format!("\"{origin}\" ")
    } else {
        format!("{origin} ")
    }
}

fn complete_origins(
    index: &NoitaIndex,
    partial_attr: &str,
    attr_start_char: usize,
    clamped_char: usize,
) -> CompletionSet {
    let mut scored: Vec<(u8, u8, CompletionItem)> = Vec::new();
    for orig in &index.all_origins {
        if let Some(score) = smartcase_match_score(orig, partial_attr) {
            scored.push((
                score,
                0,
                CompletionItem {
                    display: orig.clone(),
                    insert_text: format_origin_insert(orig),
                    kind: CompletionKind::EntityFilter,
                    doc_type: Some("origin".to_string()),
                    doc_default: None,
                    doc_comment: None,
                },
            ));
        }
    }
    if partial_attr.is_empty() {
        for op in ["=", "!=", "has"] {
            scored.push((
                3,
                1,
                CompletionItem::simple(
                    op.to_string(),
                    format!(" {op} "),
                    CompletionKind::Operator,
                ),
            ));
        }
    }
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.display.cmp(&b.2.display))
    });
    CompletionSet {
        replace_start_char: attr_start_char,
        replace_end_char: clamped_char,
        items: scored.into_iter().take(40).map(|(_, _, it)| it).collect(),
    }
}

fn complete_conditional_operators(
    prev_tok: Option<&RawTok>,
    cur_token: &str,
    token_start_char: usize,
    clamped_char: usize,
) -> Option<CompletionSet> {
    let expects_cond_op = match prev_tok.map(|t| &t.kind) {
        Some(RawTokKind::FilterHead {
            attr,
            is_entity_field,
            ..
        }) => !attr.is_empty() || *is_entity_field,
        _ => false,
    };
    if !expects_cond_op {
        return None;
    }

    let ops = ["=", "!=", ">", ">=", "<", "<=", "has"];
    let mut matched: Vec<(u8, CompletionItem)> = Vec::new();
    for op in ops {
        if let Some(score) = smartcase_match_score(op, cur_token) {
            matched.push((
                score,
                CompletionItem::simple(
                    op.to_string(),
                    format!("{op} "),
                    CompletionKind::Operator,
                ),
            ));
        }
    }
    matched.sort_by(|a, b| a.0.cmp(&b.0));
    if matched.is_empty() {
        None
    } else {
        Some(CompletionSet {
            replace_start_char: token_start_char,
            replace_end_char: clamped_char,
            items: matched.into_iter().map(|(_, it)| it).collect(),
        })
    }
}

fn push_logic_keywords(
    can_binary_logic: bool,
    cur_token: &str,
    scored: &mut Vec<(u8, u8, CompletionItem)>,
) {
    if can_binary_logic {
        for kw in ["AND", "OR", "XOR", "NOT"] {
            if let Some(score) = smartcase_match_score(kw, cur_token) {
                scored.push((
                    score,
                    0,
                    CompletionItem::simple(
                        kw.to_string(),
                        format!("{kw} "),
                        CompletionKind::Keyword,
                    ),
                ));
            }
        }
    } else if let Some(score) = smartcase_match_score("NOT", cur_token) {
        scored.push((
            score,
            0,
            CompletionItem::simple(
                "NOT".to_string(),
                "NOT ".to_string(),
                CompletionKind::Keyword,
            ),
        ));
    }
}

fn complete_component_attrs(
    index: &NoitaIndex,
    docs: &ComponentDocs,
    comp_name: &str,
    partial_attr: &str,
    attr_start_char: usize,
    clamped_char: usize,
) -> CompletionSet {
    let mut scored: Vec<(u8, CompletionItem)> = Vec::new();
    let mut seen = BTreeSet::new();

    if partial_attr.is_empty() || "*".starts_with(partial_attr) {
        let wc_score = if partial_attr.starts_with('*') { 0 } else { 3 };
        scored.push((
            wc_score,
            CompletionItem {
                display: "*".to_string(),
                insert_text: "* ".to_string(),
                kind: CompletionKind::Attribute,
                doc_type: Some("wildcard".to_string()),
                doc_default: None,
                doc_comment: Some("Match any attribute on this component".to_string()),
            },
        ));
    }

    if comp_name.contains('*') {
        for ctype in &index.all_component_types {
            if !matches_name_pattern(ctype, comp_name) {
                continue;
            }
            if let Some(attrs) = index.attrs_by_component.get(ctype) {
                for a in attrs {
                    if let Some(score) = smartcase_match_score(a, partial_attr) {
                        if seen.insert(a.clone()) {
                            let leaf = docs.lookup_attr_doc(ctype, a);
                            let doc_type =
                                leaf.map(|l| l.raw_type.clone()).filter(|s| !s.is_empty());
                            let doc_default = leaf
                                .map(|l| l.default_display())
                                .filter(|s| !s.is_empty());
                            let doc_comment =
                                leaf.map(|l| l.comment.clone()).filter(|s| !s.is_empty());
                            scored.push((
                                score,
                                CompletionItem {
                                    display: a.clone(),
                                    insert_text: format!("{a} "),
                                    kind: CompletionKind::Attribute,
                                    doc_type,
                                    doc_default,
                                    doc_comment,
                                },
                            ));
                        }
                    }
                }
            }
        }
    } else if let Some(attrs) = index.attrs_by_component.get(comp_name) {
        for a in attrs {
            if let Some(score) = smartcase_match_score(a, partial_attr) {
                if seen.insert(a.clone()) {
                    let leaf = docs.lookup_attr_doc(comp_name, a);
                    let doc_type = leaf.map(|l| l.raw_type.clone()).filter(|s| !s.is_empty());
                    let doc_default = leaf
                        .map(|l| l.default_display())
                        .filter(|s| !s.is_empty());
                    let doc_comment = leaf.map(|l| l.comment.clone()).filter(|s| !s.is_empty());
                    scored.push((
                        score,
                        CompletionItem {
                            display: a.clone(),
                            insert_text: format!("{a} "),
                            kind: CompletionKind::Attribute,
                            doc_type,
                            doc_default,
                            doc_comment,
                        },
                    ));
                }
            }
        }
    }
    for (meta, m_type, m_def, m_desc) in [
        (META_ENABLED, "bool", "1", "Whether this component instance is active"),
        (
            META_TAGS,
            "EntityTags",
            "",
            "Comma-separated tags attached to this component",
        ),
    ] {
        if let Some(score) = smartcase_match_score(meta, partial_attr) {
            if seen.insert(meta.to_string()) {
                scored.push((
                    score,
                    CompletionItem {
                        display: meta.to_string(),
                        insert_text: format!("{meta} "),
                        kind: CompletionKind::Attribute,
                        doc_type: Some(m_type.to_string()),
                        doc_default: (!m_def.is_empty()).then(|| m_def.to_string()),
                        doc_comment: Some(m_desc.to_string()),
                    },
                ));
            }
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.display.cmp(&b.1.display)));
    CompletionSet {
        replace_start_char: attr_start_char,
        replace_end_char: clamped_char,
        items: scored.into_iter().take(40).map(|(_, it)| it).collect(),
    }
}

/// Computes context-aware smartcase completions for Entity advanced queries at `cursor_char`.
pub fn compute_completions(
    index: &NoitaIndex,
    docs: &ComponentDocs,
    input: &str,
    cursor_char: usize,
) -> CompletionSet {
    let total_chars = input.chars().count();
    let clamped_char = cursor_char.min(total_chars);
    let cursor_byte = input
        .char_indices()
        .nth(clamped_char)
        .map(|(b, _)| b)
        .unwrap_or(input.len());

    let before = &input[..cursor_byte];
    let line_start_byte = before.rfind('\n').map(|p| p + 1).unwrap_or(0);
    let line_before = &before[line_start_byte..];

    if is_inside_quotes(line_before) || is_after_operator_context(line_before, QueryDomain::Entities)
    {
        return empty_completion_set(clamped_char);
    }

    let token_rel_start = line_before
        .rfind(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .map(|p| p + 1)
        .unwrap_or(0);
    let token_byte = line_start_byte + token_rel_start;
    let cur_token = &line_before[token_rel_start..];
    let token_start_char = input[..token_byte].chars().count();

    // Context 1: Component attribute completion after <Comp>[#N]:<partial_attr> or origin after from:
    if let Some(colon_rel) = cur_token.find(':') {
        let head_part = &cur_token[..colon_rel];
        let comp_name = head_part.split('#').next().unwrap_or(head_part);
        let partial_attr = &cur_token[colon_rel + 1..];
        let attr_start_char = input[..token_byte + colon_rel + 1].chars().count();

        if comp_name == "from" {
            return complete_origins(index, partial_attr, attr_start_char, clamped_char);
        }

        if EntityField::from_prefix(comp_name).is_none() && !comp_name.is_empty() {
            return complete_component_attrs(
                index,
                docs,
                comp_name,
                partial_attr,
                attr_start_char,
                clamped_char,
            );
        }

        // Entity prefix with operator typed directly right after colon
        if EntityField::from_prefix(comp_name).is_some() && partial_attr.is_empty() {
            let ops = ["=", "!=", "has", ">", ">=", "<", "<="];
            return CompletionSet {
                replace_start_char: clamped_char,
                replace_end_char: clamped_char,
                items: ops
                    .into_iter()
                    .map(|op| {
                        CompletionItem::simple(
                            op.to_string(),
                            format!(" {op} "),
                            CompletionKind::Operator,
                        )
                    })
                    .collect(),
            };
        }
    }

    let prev_lex = lex_line(&line_before[..token_rel_start], 0, 0, QueryDomain::Entities);
    let prev_tok = prev_lex.toks.last();

    if let Some(ops_set) =
        complete_conditional_operators(prev_tok, cur_token, token_start_char, clamped_char)
    {
        return ops_set;
    }

    let can_binary_logic = prev_tok
        .map(|t| {
            matches!(
                t.kind,
                RawTokKind::RParen
                    | RawTokKind::Word(_)
                    | RawTokKind::Quoted(_)
                    | RawTokKind::FilterHead { .. }
            )
        })
        .unwrap_or(false);

    let mut scored: Vec<(u8, u8, CompletionItem)> = Vec::new();
    push_logic_keywords(can_binary_logic, cur_token, &mut scored);

    for field in ["name:", "display_name:", "desc:", "tag:", "file:", "from:"] {
        if let Some(score) = smartcase_match_score(field, cur_token) {
            scored.push((
                score,
                1,
                CompletionItem::simple(
                    field.to_string(),
                    field.to_string(),
                    CompletionKind::EntityFilter,
                ),
            ));
        }
    }

    if cur_token.is_empty() || "*:".starts_with(cur_token) {
        let wc_score = if cur_token.starts_with('*') { 0 } else { 3 };
        scored.push((
            wc_score,
            2,
            CompletionItem {
                display: "*:".to_string(),
                insert_text: "*:".to_string(),
                kind: CompletionKind::Component,
                doc_type: Some("wildcard".to_string()),
                doc_default: None,
                doc_comment: Some("Wildcard: match any component".to_string()),
            },
        ));
    }

    for ctype in &index.all_component_types {
        if let Some(score) = smartcase_match_score(ctype, cur_token) {
            scored.push((
                score,
                2,
                CompletionItem::simple(
                    ctype.clone(),
                    format!("{ctype}:"),
                    CompletionKind::Component,
                ),
            ));
        }
    }

    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.display.cmp(&b.2.display))
    });

    CompletionSet {
        replace_start_char: token_start_char,
        replace_end_char: clamped_char,
        items: scored.into_iter().take(40).map(|(_, _, it)| it).collect(),
    }
}

/// Computes context-aware smartcase completions for Spell advanced queries at `cursor_char`.
pub fn compute_spell_completions(
    index: &NoitaIndex,
    docs: &ComponentDocs,
    input: &str,
    cursor_char: usize,
) -> CompletionSet {
    let total_chars = input.chars().count();
    let clamped_char = cursor_char.min(total_chars);
    let cursor_byte = input
        .char_indices()
        .nth(clamped_char)
        .map(|(b, _)| b)
        .unwrap_or(input.len());

    let before = &input[..cursor_byte];
    let line_start_byte = before.rfind('\n').map(|p| p + 1).unwrap_or(0);
    let line_before = &before[line_start_byte..];

    if is_inside_quotes(line_before) {
        return empty_completion_set(clamped_char);
    }

    if is_after_operator_context(line_before, QueryDomain::Spells) {
        if let Some(comp_set) =
            spell_effect_op_completions(input, line_before, line_start_byte, clamped_char)
        {
            return comp_set;
        }
        return empty_completion_set(clamped_char);
    }

    let token_rel_start = line_before
        .rfind(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .map(|p| p + 1)
        .unwrap_or(0);
    let token_byte = line_start_byte + token_rel_start;
    let cur_token = &line_before[token_rel_start..];
    let token_start_char = input[..token_byte].chars().count();

    // Context 1: <scope>:<partial_attr> or origin after from:
    if let Some(colon_rel) = cur_token.find(':') {
        let scope_name = cur_token[..colon_rel].split('#').next().unwrap_or("");
        let partial_attr = &cur_token[colon_rel + 1..];
        let attr_start_char = input[..token_byte + colon_rel + 1].chars().count();

        if scope_name == "from" {
            return complete_origins(index, partial_attr, attr_start_char, clamped_char);
        }

        if matches!(
            scope_name,
            "c" | "shot_effects" | "global" | "spell" | "projectile"
        ) {
            let mut keys = BTreeSet::new();
            match scope_name {
                "c" | "shot_effects" | "global" => {
                    for sp in &index.spells {
                        for e in &sp.effects {
                            if e.scope == scope_name {
                                keys.insert(e.key.clone());
                            }
                        }
                    }
                }
                "spell" => {
                    for sp in &index.spells {
                        for k in sp.properties.keys() {
                            keys.insert(k.clone());
                        }
                    }
                }
                "projectile" => {
                    for k in [
                        "entity_file",
                        "kind",
                        "draw_count",
                        "delay_frames",
                        "expression",
                    ] {
                        keys.insert(k.to_string());
                    }
                }
                _ => {}
            }

            let mut scored: Vec<(u8, CompletionItem)> = Vec::new();
            if partial_attr.is_empty() || "*".starts_with(partial_attr) {
                let wc_score = if partial_attr.starts_with('*') { 0 } else { 3 };
                scored.push((
                    wc_score,
                    CompletionItem {
                        display: "*".to_string(),
                        insert_text: "* ".to_string(),
                        kind: CompletionKind::Attribute,
                        doc_type: Some("wildcard".to_string()),
                        doc_default: None,
                        doc_comment: Some("Match any key in this scope".to_string()),
                    },
                ));
            }
            for k in keys {
                if let Some(score) = smartcase_match_score(&k, partial_attr) {
                    scored.push((
                        score,
                        CompletionItem::simple(
                            k.clone(),
                            format!("{k} "),
                            CompletionKind::Attribute,
                        ),
                    ));
                }
            }
            scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.display.cmp(&b.1.display)));
            return CompletionSet {
                replace_start_char: attr_start_char,
                replace_end_char: clamped_char,
                items: scored.into_iter().take(40).map(|(_, it)| it).collect(),
            };
        }

        if SpellField::from_prefix(scope_name).is_none()
            && !is_spell_scope(scope_name)
            && !scope_name.is_empty()
        {
            return complete_component_attrs(
                index,
                docs,
                scope_name,
                partial_attr,
                attr_start_char,
                clamped_char,
            );
        }

        if SpellField::from_prefix(scope_name).is_some() && partial_attr.is_empty() {
            let ops = ["=", "!=", ">", ">=", "<", "<=", "has"];
            return CompletionSet {
                replace_start_char: clamped_char,
                replace_end_char: clamped_char,
                items: ops
                    .into_iter()
                    .map(|op| {
                        CompletionItem::simple(
                            op.to_string(),
                            format!(" {op} "),
                            CompletionKind::Operator,
                        )
                    })
                    .collect(),
            };
        }
    }

    let prev_lex = lex_line(&line_before[..token_rel_start], 0, 0, QueryDomain::Spells);
    let prev_tok = prev_lex.toks.last();

    if let Some(ops_set) =
        complete_conditional_operators(prev_tok, cur_token, token_start_char, clamped_char)
    {
        return ops_set;
    }

    let can_binary_logic = prev_tok
        .map(|t| {
            matches!(
                t.kind,
                RawTokKind::RParen
                    | RawTokKind::Word(_)
                    | RawTokKind::Quoted(_)
                    | RawTokKind::FilterHead { .. }
            )
        })
        .unwrap_or(false);

    let mut scored: Vec<(u8, u8, CompletionItem)> = Vec::new();
    push_logic_keywords(can_binary_logic, cur_token, &mut scored);

    for field in [
        "id:",
        "name:",
        "display_name:",
        "desc:",
        "type:",
        "mana:",
        "price:",
        "max_uses:",
        "extra_entity:",
        "from:",
    ] {
        if let Some(score) = smartcase_match_score(field, cur_token) {
            scored.push((
                score,
                1,
                CompletionItem::simple(
                    field.to_string(),
                    field.to_string(),
                    CompletionKind::EntityFilter,
                ),
            ));
        }
    }

    for scope in [
        "c:",
        "shot_effects:",
        "global:",
        "spell:",
        "projectile:",
        "effect:",
    ] {
        if let Some(score) = smartcase_match_score(scope, cur_token) {
            scored.push((
                score,
                2,
                CompletionItem::simple(
                    scope.to_string(),
                    scope.to_string(),
                    CompletionKind::Component,
                ),
            ));
        }
    }

    if cur_token.is_empty() || "*:".starts_with(cur_token) {
        let wc_score = if cur_token.starts_with('*') { 0 } else { 3 };
        scored.push((
            wc_score,
            3,
            CompletionItem {
                display: "*:".to_string(),
                insert_text: "*:".to_string(),
                kind: CompletionKind::Component,
                doc_type: Some("wildcard".to_string()),
                doc_default: None,
                doc_comment: Some("Wildcard: match any created-entity component".to_string()),
            },
        ));
    }

    for ctype in &index.all_component_types {
        if let Some(score) = smartcase_match_score(ctype, cur_token) {
            scored.push((
                score,
                3,
                CompletionItem::simple(
                    ctype.clone(),
                    format!("{ctype}:"),
                    CompletionKind::Component,
                ),
            ));
        }
    }

    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.display.cmp(&b.2.display))
    });

    CompletionSet {
        replace_start_char: token_start_char,
        replace_end_char: clamped_char,
        items: scored.into_iter().take(40).map(|(_, _, it)| it).collect(),
    }
}

fn spell_effect_op_completions(
    input: &str,
    line_before: &str,
    line_start_byte: usize,
    clamped_char: usize,
) -> Option<CompletionSet> {
    let ends_with_ws = line_before
        .chars()
        .last()
        .map(|c| c.is_whitespace())
        .unwrap_or(false);
    let full_lex = lex_line(line_before, 0, 0, QueryDomain::Spells);
    let toks = &full_lex.toks;

    let (op_head_idx, replace_start_char, partial): (usize, usize, &str) =
        if toks.len() >= 2 && matches!(toks[toks.len() - 1].kind, RawTokKind::CmpSym(_)) {
            (toks.len() - 2, clamped_char, "")
        } else if toks.len() >= 2
            && matches!(&toks[toks.len() - 1].kind, RawTokKind::Word(w) if w == "has")
            && ends_with_ws
        {
            (toks.len() - 2, clamped_char, "")
        } else if !ends_with_ws && toks.len() >= 3 {
            let prev = &toks[toks.len() - 2];
            let last = &toks[toks.len() - 1];
            let prev_is_cmp = matches!(prev.kind, RawTokKind::CmpSym(_))
                || matches!(&prev.kind, RawTokKind::Word(w) if w == "has");
            if prev_is_cmp {
                if let RawTokKind::Word(ref w) = last.kind {
                    let rep_start = input[..line_start_byte + last.start].chars().count();
                    (toks.len() - 3, rep_start, w.as_str())
                } else {
                    return None;
                }
            } else {
                return None;
            }
        } else {
            return None;
        };

    let head = toks.get(op_head_idx)?;
    match &head.kind {
        RawTokKind::FilterHead {
            prefix,
            attr,
            is_entity_field: false,
            ..
        } if matches!(prefix.as_str(), "c" | "shot_effects" | "global") && !attr.is_empty() => {}
        _ => return None,
    }

    let leading_space = if replace_start_char == clamped_char && !ends_with_ws {
        " "
    } else {
        ""
    };
    let ops = [
        ("add", "Filter effects with 'add' operation (e.g. > add 0.2)"),
        ("mul", "Filter effects with 'mul' operation (e.g. < mul 1.0)"),
        ("set", "Filter effects with 'set' operation (e.g. = set true)"),
        ("min", "Filter effects with 'min' (math.min) operation"),
        ("max", "Filter effects with 'max' (math.max) operation"),
        ("concat", "Filter effects with 'concat' string operation"),
    ];
    let mut items = Vec::new();
    for (op_name, doc) in ops {
        if partial.is_empty() || smartcase_match_score(op_name, partial).is_some() {
            items.push(CompletionItem {
                display: op_name.to_string(),
                insert_text: format!("{leading_space}{op_name} "),
                kind: CompletionKind::Operator,
                doc_type: Some("effect op".to_string()),
                doc_default: Some("any op (when omitted)".to_string()),
                doc_comment: Some(doc.to_string()),
            });
        }
    }
    if items.is_empty() {
        return None;
    }
    Some(CompletionSet {
        replace_start_char,
        replace_end_char: clamped_char,
        items,
    })
}
