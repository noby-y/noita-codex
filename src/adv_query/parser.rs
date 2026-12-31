//! Recursive-descent parser for multi-line advanced queries (`() > NOT > AND > XOR > OR`).
//!
//! Each standalone line is wrapped in synthetic parentheses and joined by the active default
//! [`Combinator`] so `AND`/`OR` precedence across line breaks matches intuitive multi-row filters.

use super::lexer::{ends_with_logic_or_lparen, lex_line, starts_with_binary_or_rparen, RawTok, RawTokKind};
use super::types::{
    is_spell_scope, AdvCmpOp, AdvColSpec, AdvExpr, EntityField, HighlightKind, HighlightSpan,
    ParsedAdvQuery, QueryDomain, QuerySyntaxError, SpellField,
};
use crate::query::Combinator;
use std::collections::HashMap;

/// Lexes and parses a multi-line advanced query expression for `domain` (`Entities` or `Spells`).
pub fn parse_advanced_query_for(
    input: &str,
    combine: Combinator,
    domain: QueryDomain,
) -> ParsedAdvQuery {
    let mut all_highlights: Vec<HighlightSpan> = Vec::new();
    let mut line_toks: Vec<Vec<RawTok>> = Vec::new();
    let mut lex_err: Option<QuerySyntaxError> = None;

    let mut offset = 0usize;
    for (line_idx, raw_line) in input.split('\n').enumerate() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let res = lex_line(line, line_idx, offset, domain);
        all_highlights.extend(res.highlights);
        if lex_err.is_none() && res.error.is_some() {
            lex_err = res.error;
        }
        if !res.toks.is_empty() {
            line_toks.push(res.toks);
        }
        offset += raw_line.len() + 1;
    }

    if let Some(err) = lex_err {
        return ParsedAdvQuery {
            is_empty: false,
            expr: AdvExpr::True,
            columns: Vec::new(),
            highlights: all_highlights,
            error: Some(err),
        };
    }

    if line_toks.is_empty() {
        return ParsedAdvQuery {
            is_empty: true,
            expr: AdvExpr::True,
            columns: Vec::new(),
            highlights: all_highlights,
            error: None,
        };
    }

    // Build flat token stream with per-line grouping + implicit Combine insertion
    let mut stream: Vec<RawTok> = Vec::new();
    let mut depth: isize = 0;

    for (li, toks) in line_toks.iter().enumerate() {
        let prev_open = li > 0 && (depth > 0 || ends_with_logic_or_lparen(&line_toks[li - 1]));
        let cur_starts_cont = starts_with_binary_or_rparen(&toks[0]);
        let next_starts_cont = li + 1 < line_toks.len()
            && starts_with_binary_or_rparen(&line_toks[li + 1][0]);

        let mut d = depth;
        for t in toks {
            match t.kind {
                RawTokKind::LParen => d += 1,
                RawTokKind::RParen => d -= 1,
                _ => {}
            }
            if d < 0 {
                mark_error_span(&mut all_highlights, t.start, t.end);
                return ParsedAdvQuery {
                    is_empty: false,
                    expr: AdvExpr::True,
                    columns: Vec::new(),
                    highlights: all_highlights,
                    error: Some(QuerySyntaxError {
                        message: "Unexpected closing parenthesis ')'".to_string(),
                        start: t.start,
                        end: t.end,
                    }),
                };
            }
        }

        if li > 0 && !ends_with_logic_or_lparen(&line_toks[li - 1]) && !cur_starts_cont {
            stream.push(RawTok {
                kind: RawTokKind::SyntheticCombine(combine),
                line_idx: toks[0].line_idx,
                start: toks[0].start,
                end: toks[0].start,
            });
        }

        let self_contained =
            depth == 0 && d == 0 && !prev_open && !ends_with_logic_or_lparen(toks) && !next_starts_cont;

        if self_contained {
            let first = &toks[0];
            let last = toks.last().unwrap();
            stream.push(RawTok {
                kind: RawTokKind::SyntheticLParen,
                line_idx: first.line_idx,
                start: first.start,
                end: first.start,
            });
            stream.extend(toks.iter().cloned());
            stream.push(RawTok {
                kind: RawTokKind::SyntheticRParen,
                line_idx: last.line_idx,
                start: last.end,
                end: last.end,
            });
        } else {
            stream.extend(toks.iter().cloned());
        }

        depth = d;
    }

    if depth > 0 {
        let last_end = stream.last().map(|t| t.end).unwrap_or(input.len());
        return ParsedAdvQuery {
            is_empty: false,
            expr: AdvExpr::True,
            columns: Vec::new(),
            highlights: all_highlights,
            error: Some(QuerySyntaxError {
                message: format!("Unclosed '(' ({depth} unclosed parenthesis)"),
                start: last_end.saturating_sub(1),
                end: last_end,
            }),
        };
    }

    let mut parser = Parser {
        input,
        toks: &stream,
        pos: 0,
        combine,
        domain,
        columns: Vec::new(),
        col_map: HashMap::new(),
        highlights: &mut all_highlights,
    };

    match parser.parse_or() {
        Ok(expr) => {
            if let Some(extra) = parser.peek() {
                let err = QuerySyntaxError {
                    message: "Unexpected trailing token".to_string(),
                    start: extra.start,
                    end: extra.end,
                };
                mark_error_span(parser.highlights, err.start, err.end);
                ParsedAdvQuery {
                    is_empty: false,
                    expr: AdvExpr::True,
                    columns: Vec::new(),
                    highlights: all_highlights,
                    error: Some(err),
                }
            } else {
                let cols = parser.columns;
                ParsedAdvQuery {
                    is_empty: false,
                    expr,
                    columns: cols,
                    highlights: all_highlights,
                    error: None,
                }
            }
        }
        Err(err) => {
            mark_error_span(&mut all_highlights, err.start, err.end);
            ParsedAdvQuery {
                is_empty: false,
                expr: AdvExpr::True,
                columns: Vec::new(),
                highlights: all_highlights,
                error: Some(err),
            }
        }
    }
}

fn mark_error_span(highlights: &mut [HighlightSpan], start: usize, end: usize) {
    if start >= end {
        return;
    }
    for sp in highlights.iter_mut() {
        if sp.start < end && sp.end > start && sp.kind != HighlightKind::Whitespace {
            sp.kind = HighlightKind::Error;
        }
    }
}

fn recolor_span(highlights: &mut [HighlightSpan], start: usize, end: usize, kind: HighlightKind) {
    for sp in highlights.iter_mut() {
        if sp.start >= start && sp.end <= end && sp.kind != HighlightKind::Whitespace {
            sp.kind = kind;
        }
    }
}

struct Parser<'a> {
    input: &'a str,
    toks: &'a [RawTok],
    pos: usize,
    combine: Combinator,
    domain: QueryDomain,
    columns: Vec<AdvColSpec>,
    col_map: HashMap<(String, Option<usize>, String), usize>,
    highlights: &'a mut Vec<HighlightSpan>,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&RawTok> {
        self.toks.get(self.pos)
    }

    fn peek_at(&self, offset: usize) -> Option<&RawTok> {
        self.toks.get(self.pos + offset)
    }

    fn next(&mut self) -> Option<RawTok> {
        let tok = self.toks.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn eof_span(&self) -> (usize, usize) {
        let end = self.input.len();
        (end.saturating_sub(1), end)
    }

    fn register_column(&mut self, comp_type: &str, alias: Option<usize>, attr: &str) -> usize {
        let key = (comp_type.to_string(), alias, attr.to_string());
        if let Some(&idx) = self.col_map.get(&key) {
            return idx;
        }
        let idx = self.columns.len();
        let header = match alias {
            Some(n) => format!("{comp_type} #{n} {attr}"),
            None => format!("{comp_type} {attr}"),
        };
        self.col_map.insert(key, idx);
        self.columns.push(AdvColSpec {
            header,
            comp_type: comp_type.to_string(),
            alias,
            attr: attr.to_string(),
        });
        idx
    }

    fn combine_op_matches(&self, target: Combinator) -> bool {
        if self.combine != target {
            return false;
        }
        match self.peek() {
            Some(t) if matches!(t.kind, RawTokKind::SyntheticCombine(c) if c == target) => true,
            Some(t) if t.starts_expr() => true,
            _ => false,
        }
    }

    fn consume_combine_token_if_present(&mut self) {
        if matches!(
            self.peek().map(|t| &t.kind),
            Some(RawTokKind::SyntheticCombine(_))
        ) {
            self.pos += 1;
        }
    }

    // Precedence: () > NOT > AND > XOR > OR
    fn parse_or(&mut self) -> Result<AdvExpr, QuerySyntaxError> {
        let mut left = self.parse_xor()?;
        loop {
            if matches!(self.peek().map(|t| &t.kind), Some(RawTokKind::Or)) {
                self.pos += 1;
                let right = self.parse_xor()?;
                left = AdvExpr::Or(Box::new(left), Box::new(right));
            } else if self.combine_op_matches(Combinator::Or) {
                self.consume_combine_token_if_present();
                let right = self.parse_xor()?;
                left = AdvExpr::Or(Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    fn parse_xor(&mut self) -> Result<AdvExpr, QuerySyntaxError> {
        let mut left = self.parse_and()?;
        loop {
            if matches!(self.peek().map(|t| &t.kind), Some(RawTokKind::Xor)) {
                self.pos += 1;
                let right = self.parse_and()?;
                left = AdvExpr::Xor(Box::new(left), Box::new(right));
            } else if self.combine_op_matches(Combinator::Xor) {
                self.consume_combine_token_if_present();
                let right = self.parse_and()?;
                left = AdvExpr::Xor(Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<AdvExpr, QuerySyntaxError> {
        let mut left = self.parse_not()?;
        loop {
            if matches!(self.peek().map(|t| &t.kind), Some(RawTokKind::And)) {
                self.pos += 1;
                let right = self.parse_not()?;
                left = AdvExpr::And(Box::new(left), Box::new(right));
            } else if self.combine_op_matches(Combinator::And) {
                self.consume_combine_token_if_present();
                let right = self.parse_not()?;
                left = AdvExpr::And(Box::new(left), Box::new(right));
            } else {
                break;
            }
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<AdvExpr, QuerySyntaxError> {
        if matches!(self.peek().map(|t| &t.kind), Some(RawTokKind::Not)) {
            self.pos += 1;
            let inner = self.parse_not()?;
            Ok(AdvExpr::Not(Box::new(inner)))
        } else {
            self.parse_primary()
        }
    }

    fn parse_primary(&mut self) -> Result<AdvExpr, QuerySyntaxError> {
        let Some(tok) = self.next() else {
            let (s, e) = self.eof_span();
            return Err(QuerySyntaxError {
                message: "Expected filter, expression, or '('".to_string(),
                start: s,
                end: e,
            });
        };

        match tok.kind {
            RawTokKind::LParen => {
                if matches!(self.peek().map(|t| &t.kind), Some(RawTokKind::RParen)) {
                    let close = self.next().unwrap();
                    return Err(QuerySyntaxError {
                        message: "Empty parentheses '()' are not allowed".to_string(),
                        start: tok.start,
                        end: close.end,
                    });
                }
                let inner = self.parse_or()?;
                match self.next() {
                    Some(t) if t.kind == RawTokKind::RParen => Ok(inner),
                    Some(t) => Err(QuerySyntaxError {
                        message: "Expected closing ')'".to_string(),
                        start: t.start,
                        end: t.end,
                    }),
                    None => Err(QuerySyntaxError {
                        message: "Unclosed '('".to_string(),
                        start: tok.start,
                        end: tok.end,
                    }),
                }
            }
            RawTokKind::SyntheticLParen => {
                let inner = self.parse_or()?;
                match self.next() {
                    Some(t) if t.kind == RawTokKind::SyntheticRParen => Ok(inner),
                    Some(t) => Err(QuerySyntaxError {
                        message: "Syntax error near end of line".to_string(),
                        start: t.start,
                        end: t.end,
                    }),
                    None => Err(QuerySyntaxError {
                        message: "Unexpected end of query".to_string(),
                        start: tok.start,
                        end: tok.end,
                    }),
                }
            }
            RawTokKind::RParen | RawTokKind::SyntheticRParen => Err(QuerySyntaxError {
                message: "Unexpected ')' without matching '('".to_string(),
                start: tok.start,
                end: tok.end,
            }),
            RawTokKind::And | RawTokKind::Or | RawTokKind::Xor => Err(QuerySyntaxError {
                message: "Unexpected logical operator without a left operand".to_string(),
                start: tok.start,
                end: tok.end,
            }),
            RawTokKind::SyntheticCombine(_) => Err(QuerySyntaxError {
                message: "Unexpected end of line".to_string(),
                start: tok.start,
                end: tok.end,
            }),
            RawTokKind::CmpSym(op) => Err(QuerySyntaxError {
                message: format!(
                    "Unexpected operator '{}' without a component:attribute or entity filter",
                    op.label()
                ),
                start: tok.start,
                end: tok.end,
            }),
            RawTokKind::Quoted(val) => Ok(AdvExpr::BareText { value: val }),
            RawTokKind::Word(val) => Ok(AdvExpr::BareText { value: val }),
            RawTokKind::FilterHead {
                prefix,
                alias,
                attr,
                is_entity_field,
            } => {
                let head_line = tok.line_idx;
                if is_entity_field {
                    match self.domain {
                        QueryDomain::Entities => {
                            let field = EntityField::from_prefix(&prefix).unwrap();
                            let op = self.try_consume_entity_op(head_line, field.default_op());
                            let val = self.consume_filter_value(
                                head_line,
                                &format!("{prefix}:"),
                                tok.end,
                                false,
                                op,
                            )?;
                            Ok(AdvExpr::EntityFieldFilter {
                                field,
                                op,
                                value: val.value,
                                literal_empty: val.literal_empty,
                            })
                        }
                        QueryDomain::Spells => {
                            let field = SpellField::from_prefix(&prefix).unwrap();
                            let op = self.try_consume_entity_op(head_line, field.default_op());
                            let val = self.consume_filter_value(
                                head_line,
                                &format!("{prefix}:"),
                                tok.end,
                                false,
                                op,
                            )?;
                            let _ = self.register_column("spell", None, field.column_key());
                            Ok(AdvExpr::SpellFieldFilter {
                                field,
                                op,
                                value: val.value,
                                literal_empty: val.literal_empty,
                            })
                        }
                    }
                } else if attr.is_empty() {
                    if self.domain == QueryDomain::Spells
                        && matches!(prefix.as_str(), "projectile" | "effect")
                    {
                        if let Some(op) = self.peek_cond_op(head_line) {
                            self.consume_peeked_op(op);
                            let val = self.consume_filter_value(
                                head_line,
                                &format!("{prefix}: {}", op.label()),
                                tok.end,
                                false,
                                op,
                            )?;
                            let _ = self.register_column(&prefix, None, "");
                            return Ok(AdvExpr::ComponentAttr {
                                comp_type: prefix,
                                alias: None,
                                attr: String::new(),
                                op,
                                effect_op: val.effect_op,
                                value: val.value,
                                literal_empty: val.literal_empty,
                            });
                        }
                    }
                    // Presence (<ComponentName>: / <scope>:)
                    if let Some(next_tok) = self.peek() {
                        if next_tok.line_idx == head_line
                            && !next_tok.is_synthetic()
                            && matches!(next_tok.kind, RawTokKind::CmpSym(_))
                        {
                            return Err(QuerySyntaxError {
                                message: format!(
                                    "Missing attribute name after '{prefix}:' before operator"
                                ),
                                start: next_tok.start,
                                end: next_tok.end,
                            });
                        }
                    }
                    Ok(AdvExpr::ComponentPresence {
                        comp_type: prefix,
                        alias,
                    })
                } else if self.domain == QueryDomain::Spells && is_spell_scope(&prefix) {
                    if let Some(op) = self.peek_cond_op(head_line) {
                        self.consume_peeked_op(op);
                        let allow_eff_op = matches!(prefix.as_str(), "c" | "shot_effects" | "global");
                        let val = self.consume_filter_value(
                            head_line,
                            &format!("{prefix}:{attr} {}", op.label()),
                            tok.end,
                            allow_eff_op,
                            op,
                        )?;
                        let _ = self.register_column(&prefix, None, &attr);
                        Ok(AdvExpr::ComponentAttr {
                            comp_type: prefix,
                            alias: None,
                            attr,
                            op,
                            effect_op: val.effect_op,
                            value: val.value,
                            literal_empty: val.literal_empty,
                        })
                    } else {
                        let _ = self.register_column(&prefix, None, &attr);
                        Ok(AdvExpr::SpellScopePresence {
                            scope: prefix,
                            key: attr,
                        })
                    }
                } else {
                    // Entity component attribute (<ComponentName>[#N]:<attr> <op> <value>),
                    // supported in both Entities queries and Spells created-entity queries.
                    let op = self.require_comp_op(head_line, &prefix, &attr, tok.end)?;
                    let val = self.consume_filter_value(
                        head_line,
                        &format!("{prefix}:{attr} {}", op.label()),
                        tok.end,
                        false,
                        op,
                    )?;
                    let _ = self.register_column(&prefix, alias, &attr);
                    Ok(AdvExpr::ComponentAttr {
                        comp_type: prefix,
                        alias,
                        attr,
                        op,
                        effect_op: None,
                        value: val.value,
                        literal_empty: val.literal_empty,
                    })
                }
            }
            RawTokKind::Not => unreachable!(),
        }
    }

    fn peek_cond_op(&self, line_idx: usize) -> Option<AdvCmpOp> {
        let next_tok = self.peek()?;
        if next_tok.line_idx != line_idx || next_tok.is_synthetic() {
            return None;
        }
        match &next_tok.kind {
            RawTokKind::CmpSym(op) => Some(*op),
            RawTokKind::Word(w) if w == "has" => Some(AdvCmpOp::Has),
            _ => None,
        }
    }

    fn consume_peeked_op(&mut self, op: AdvCmpOp) {
        if op == AdvCmpOp::Has {
            if let Some(t) = self.peek() {
                let s = t.start;
                let e = t.end;
                recolor_span(self.highlights, s, e, HighlightKind::CmpOp);
            }
        }
        self.pos += 1;
    }

    fn try_consume_entity_op(&mut self, line_idx: usize, default_op: AdvCmpOp) -> AdvCmpOp {
        let Some(next_tok) = self.peek() else {
            return default_op;
        };
        if next_tok.line_idx != line_idx || next_tok.is_synthetic() {
            return default_op;
        }
        match &next_tok.kind {
            RawTokKind::CmpSym(op) => {
                let op = *op;
                self.pos += 1;
                op
            }
            RawTokKind::Word(w) if w == "has" => {
                // Treat `has` as operator if followed on the same line by a non-stopper value token
                if let Some(after) = self.peek_at(1) {
                    if after.line_idx == line_idx && !after.is_stopper_for_value() {
                        let s = next_tok.start;
                        let e = next_tok.end;
                        recolor_span(self.highlights, s, e, HighlightKind::CmpOp);
                        self.pos += 1;
                        return AdvCmpOp::Has;
                    }
                }
                default_op
            }
            _ => default_op,
        }
    }

    fn require_comp_op(
        &mut self,
        line_idx: usize,
        comp: &str,
        attr: &str,
        after_pos: usize,
    ) -> Result<AdvCmpOp, QuerySyntaxError> {
        let Some(next_tok) = self.peek() else {
            return Err(QuerySyntaxError {
                message: format!(
                    "Expected operator (=, !=, >, >=, <, <=, has) after {comp}:{attr}"
                ),
                start: after_pos.saturating_sub(attr.len()),
                end: after_pos,
            });
        };
        if next_tok.line_idx != line_idx || next_tok.is_synthetic() {
            return Err(QuerySyntaxError {
                message: format!(
                    "Expected operator (=, !=, >, >=, <, <=, has) after {comp}:{attr}"
                ),
                start: after_pos.saturating_sub(attr.len()),
                end: after_pos,
            });
        }
        match &next_tok.kind {
            RawTokKind::CmpSym(op) => {
                let op = *op;
                self.pos += 1;
                Ok(op)
            }
            RawTokKind::Word(w) if w == "has" => {
                let s = next_tok.start;
                let e = next_tok.end;
                recolor_span(self.highlights, s, e, HighlightKind::CmpOp);
                self.pos += 1;
                Ok(AdvCmpOp::Has)
            }
            _ => Err(QuerySyntaxError {
                message: format!(
                    "Expected operator (=, !=, >, >=, <, <=, has) after {comp}:{attr}"
                ),
                start: next_tok.start,
                end: next_tok.end,
            }),
        }
    }

    fn consume_filter_value(
        &mut self,
        line_idx: usize,
        context_label: &str,
        fallback_end: usize,
        allow_spell_effect_op: bool,
        cmp_op: AdvCmpOp,
    ) -> Result<ConsumedFilterValue, QuerySyntaxError> {
        let Some(first) = self.peek().cloned() else {
            return Err(QuerySyntaxError {
                message: format!("Expected value after '{context_label}'"),
                start: fallback_end.saturating_sub(1),
                end: fallback_end,
            });
        };
        if first.line_idx != line_idx || first.is_stopper_for_value() {
            return Err(QuerySyntaxError {
                message: format!("Expected value after '{context_label}'"),
                start: fallback_end.saturating_sub(1),
                end: fallback_end,
            });
        }

        if let RawTokKind::Quoted(q) = first.kind {
            self.pos += 1;
            let lit_empty = q.is_empty();
            return Ok(ConsumedFilterValue {
                effect_op: None,
                value: q,
                literal_empty: lit_empty,
            });
        }

        if allow_spell_effect_op {
            if let RawTokKind::Word(ref w) = first.kind {
                if let Some(canon_op) = canonical_spell_effect_op(w) {
                    self.pos += 1;
                    recolor_span(self.highlights, first.start, first.end, HighlightKind::SpellOp);

                    // Optional operand immediately after the op keyword (including a quoted string)
                    if let Some(next_t) = self.peek().cloned() {
                        if next_t.line_idx == line_idx && !next_t.is_stopper_for_value() {
                            if let RawTokKind::Quoted(q) = next_t.kind {
                                self.pos += 1;
                                let lit_empty = q.is_empty();
                                return Ok(ConsumedFilterValue {
                                    effect_op: Some(canon_op.to_string()),
                                    value: q,
                                    literal_empty: lit_empty,
                                });
                            }
                            let span_start = next_t.start;
                            let mut span_end = next_t.end;
                            self.pos += 1;
                            while let Some(t) = self.peek() {
                                if t.line_idx != line_idx || t.is_stopper_for_value() {
                                    break;
                                }
                                if matches!(t.kind, RawTokKind::Quoted(_)) {
                                    break;
                                }
                                span_end = t.end;
                                self.pos += 1;
                            }
                            recolor_span(self.highlights, span_start, span_end, HighlightKind::Value);
                            let val_slice = self.input[span_start..span_end].trim().to_string();
                            return Ok(ConsumedFilterValue {
                                effect_op: Some(canon_op.to_string()),
                                value: val_slice,
                                literal_empty: false,
                            });
                        }
                    }

                    if matches!(
                        cmp_op,
                        AdvCmpOp::Lt | AdvCmpOp::Le | AdvCmpOp::Gt | AdvCmpOp::Ge
                    ) {
                        return Err(QuerySyntaxError {
                            message: format!(
                                "Expected numeric value after '{canon_op}' with '{}'",
                                cmp_op.label()
                            ),
                            start: first.start,
                            end: first.end,
                        });
                    }
                    return Ok(ConsumedFilterValue {
                        effect_op: Some(canon_op.to_string()),
                        value: String::new(),
                        literal_empty: false,
                    });
                }
            }
        }

        let span_start = first.start;
        let mut span_end = first.end;
        self.pos += 1;
        while let Some(t) = self.peek() {
            if t.line_idx != line_idx || t.is_stopper_for_value() {
                break;
            }
            if matches!(t.kind, RawTokKind::Quoted(_)) {
                break;
            }
            span_end = t.end;
            self.pos += 1;
        }
        recolor_span(self.highlights, span_start, span_end, HighlightKind::Value);
        let raw_slice = self.input[span_start..span_end].trim().to_string();
        Ok(ConsumedFilterValue {
            effect_op: None,
            value: raw_slice,
            literal_empty: false,
        })
    }
}

struct ConsumedFilterValue {
    effect_op: Option<String>,
    value: String,
    literal_empty: bool,
}

fn canonical_spell_effect_op(word: &str) -> Option<&'static str> {
    match word.to_ascii_lowercase().as_str() {
        "add" => Some("add"),
        "mul" => Some("mul"),
        "set" => Some("set"),
        "min" => Some("min"),
        "max" => Some("max"),
        "concat" => Some("concat"),
        _ => None,
    }
}
