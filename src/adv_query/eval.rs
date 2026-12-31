//! Smartcase evaluator with distinct `#N` component instance binding for entities and
//! effect-operation matching for spells.

use super::types::{
    is_spell_scope, AdvCmpOp, AdvColSpec, AdvExpr, EntityField, ParsedAdvQuery, SpellField,
};
use crate::comp_docs::{META_ENABLED, META_TAGS};
use crate::db::{AttrValue, IndexedComponent, IndexedEntity, IndexedSpell, NoitaIndex};
use crate::query::{EntityQueryOutput, EntityQueryResult};

fn glob_match_chars(text: &[char], pat: &[char]) -> bool {
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None, 0usize);
    while ti < text.len() {
        if pi < pat.len() && pat[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if pi < pat.len() && text[ti] == pat[pi] {
            ti += 1;
            pi += 1;
        } else if let Some(sp) = star_pi {
            star_ti += 1;
            if star_ti > text.len() {
                return false;
            }
            ti = star_ti;
            pi = sp + 1;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

/// Evaluates smartcase `*` wildcard matching against `lhs` (`anchored = true` for `=`, `false` for `has`).
pub fn smartcase_glob_match(lhs: &str, pattern: &str, anchored: bool) -> bool {
    let case_sensitive = pattern.chars().any(|c| c.is_uppercase());
    let text: Vec<char> = if case_sensitive {
        lhs.chars().collect()
    } else {
        lhs.to_lowercase().chars().collect()
    };
    let mut pat: Vec<char> = if case_sensitive {
        pattern.chars().collect()
    } else {
        pattern.to_lowercase().chars().collect()
    };
    if !anchored {
        let mut wrapped = Vec::with_capacity(pat.len() + 2);
        wrapped.push('*');
        wrapped.extend(pat);
        wrapped.push('*');
        pat = wrapped;
    }
    glob_match_chars(&text, &pat)
}

/// Matches a component, attribute, or scope-key name against an exact name or `*` wildcard pattern.
pub fn matches_name_pattern(candidate: &str, pattern: &str) -> bool {
    if !pattern.contains('*') {
        candidate == pattern
    } else if pattern == "*" {
        true
    } else {
        smartcase_glob_match(candidate, pattern, true)
    }
}

fn smartcase_eq(lhs: &str, target: &str) -> bool {
    if target.contains('*') {
        return smartcase_glob_match(lhs, target, true);
    }
    if target.chars().any(|c| c.is_uppercase()) {
        lhs == target
    } else {
        lhs.eq_ignore_ascii_case(target)
    }
}

fn smartcase_contains(lhs: &str, target: &str) -> bool {
    if target.contains('*') {
        return smartcase_glob_match(lhs, target, false);
    }
    if target.chars().any(|c| c.is_uppercase()) {
        lhs.contains(target)
    } else {
        lhs.to_lowercase().contains(&target.to_lowercase())
    }
}

fn smartcase_cmp(lhs: &str, target: &str) -> std::cmp::Ordering {
    if target.chars().any(|c| c.is_uppercase()) {
        lhs.cmp(target)
    } else {
        lhs.to_lowercase().cmp(&target.to_lowercase())
    }
}

/// Evaluates a numeric-aware smartcase string comparison used by both entity and spell filters.
pub fn eval_str_op(lhs: &str, op: AdvCmpOp, target: &str, literal_empty: bool) -> bool {
    if literal_empty {
        return match op {
            AdvCmpOp::Eq => lhs.is_empty(),
            AdvCmpOp::Neq => !lhs.is_empty(),
            _ => false,
        };
    }
    if target.is_empty() {
        return true;
    }
    if lhs.is_empty() {
        return op == AdvCmpOp::Neq;
    }

    if let (Ok(ln), Ok(rn)) = (lhs.trim().parse::<f64>(), target.trim().parse::<f64>()) {
        if ln.is_finite() && rn.is_finite() {
            return match op {
                AdvCmpOp::Eq => (ln - rn).abs() < 1e-6,
                AdvCmpOp::Neq => (ln - rn).abs() >= 1e-6,
                AdvCmpOp::Lt => ln < rn,
                AdvCmpOp::Le => ln <= rn,
                AdvCmpOp::Gt => ln > rn,
                AdvCmpOp::Ge => ln >= rn,
                AdvCmpOp::Has => smartcase_contains(lhs, target),
            };
        }
    }

    match op {
        AdvCmpOp::Eq => smartcase_eq(lhs, target),
        AdvCmpOp::Neq => !smartcase_eq(lhs, target),
        AdvCmpOp::Has => smartcase_contains(lhs, target),
        AdvCmpOp::Lt => smartcase_cmp(lhs, target).is_lt(),
        AdvCmpOp::Le => smartcase_cmp(lhs, target).is_le(),
        AdvCmpOp::Gt => smartcase_cmp(lhs, target).is_gt(),
        AdvCmpOp::Ge => smartcase_cmp(lhs, target).is_ge(),
    }
}

fn eval_attr_val(val: &AttrValue, op: AdvCmpOp, target: &str, literal_empty: bool) -> bool {
    if literal_empty {
        return match op {
            AdvCmpOp::Eq => val.is_empty(),
            AdvCmpOp::Neq => !val.is_empty(),
            _ => false,
        };
    }
    if target.is_empty() {
        return true;
    }
    if val.is_empty() {
        return op == AdvCmpOp::Neq;
    }
    if let (Some(ln), Ok(rn)) = (val.as_f64(), target.trim().parse::<f64>()) {
        if rn.is_finite() {
            return match op {
                AdvCmpOp::Eq => (ln - rn).abs() < 1e-6,
                AdvCmpOp::Neq => (ln - rn).abs() >= 1e-6,
                AdvCmpOp::Lt => ln < rn,
                AdvCmpOp::Le => ln <= rn,
                AdvCmpOp::Gt => ln > rn,
                AdvCmpOp::Ge => ln >= rn,
                AdvCmpOp::Has => smartcase_contains(&val.display_str(), target),
            };
        }
    }
    eval_str_op(&val.display_str(), op, target, false)
}

fn read_comp_attr(comp: &IndexedComponent, attr_name: &str) -> AttrValue {
    if attr_name == META_ENABLED {
        AttrValue::Int(comp.enabled.unwrap_or(1))
    } else if attr_name == META_TAGS {
        AttrValue::Text(comp.tags.clone().unwrap_or_default())
    } else {
        comp.attrs
            .iter()
            .find(|a| a.path == attr_name)
            .map(|a| a.value.clone())
            .unwrap_or(AttrValue::Empty)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BindEnv {
    // Explicit `#N` and default unaliased bindings: `(comp_type, alias_key (0 = default), comp_vec_idx)`.
    entries: Vec<(String, usize, usize)>,
    // Unaliased positive (`=` / `has`) claims: `(comp_type, attr, comp_vec_idx)` so repeated
    // conditions on the same attribute default to matching distinct component instances.
    attr_claims: Vec<(String, String, usize)>,
    // Resolved attribute names for wildcard attribute queries: `(comp_type, alias_key, attr_pat, actual_attr)`.
    matched_attrs: Vec<(String, usize, String, String)>,
}

impl BindEnv {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            attr_claims: Vec::new(),
            matched_attrs: Vec::new(),
        }
    }

    fn alias_key(alias: Option<usize>) -> usize {
        alias.unwrap_or(0)
    }

    fn get(&self, comp_type: &str, alias: Option<usize>) -> Option<usize> {
        let ak = Self::alias_key(alias);
        self.entries
            .iter()
            .find(|(ct, a, _)| *a == ak && ct == comp_type)
            .map(|(_, _, ci)| *ci)
    }

    fn is_comp_used(&self, comp_type: &str, comp_vec_idx: usize) -> bool {
        self.entries
            .iter()
            .any(|(ct, _, ci)| *ci == comp_vec_idx && ct == comp_type)
    }

    fn is_comp_used_explicitly(&self, comp_type: &str, comp_vec_idx: usize) -> bool {
        self.entries
            .iter()
            .any(|(ct, a, ci)| *a != 0 && *ci == comp_vec_idx && ct == comp_type)
    }

    fn has_attr_claim(&self, comp_type: &str, attr: &str) -> bool {
        self.attr_claims
            .iter()
            .any(|(ct, a, _)| ct == comp_type && a == attr)
    }

    fn is_attr_claimed(&self, comp_type: &str, attr: &str, comp_vec_idx: usize) -> bool {
        self.attr_claims
            .iter()
            .any(|(ct, a, ci)| *ci == comp_vec_idx && ct == comp_type && a == attr)
    }

    fn claimed_attr_indices(&self, comp_type: &str, attr: &str) -> Vec<usize> {
        self.attr_claims
            .iter()
            .filter(|(ct, a, _)| ct == comp_type && a == attr)
            .map(|(_, _, ci)| *ci)
            .collect()
    }

    fn get_matched_attr(
        &self,
        comp_type: &str,
        alias: Option<usize>,
        attr_pat: &str,
    ) -> Option<&str> {
        let ak = Self::alias_key(alias);
        self.matched_attrs
            .iter()
            .find(|(ct, a, ap, _)| *a == ak && ct == comp_type && ap == attr_pat)
            .map(|(_, _, _, resolved)| resolved.as_str())
    }

    fn with_binding(&self, comp_type: &str, alias: Option<usize>, comp_vec_idx: usize) -> Self {
        let mut next = self.clone();
        let ak = Self::alias_key(alias);
        if let Some(slot) = next
            .entries
            .iter_mut()
            .find(|(ct, a, _)| *a == ak && ct == comp_type)
        {
            slot.2 = comp_vec_idx;
        } else {
            next.entries
                .push((comp_type.to_string(), ak, comp_vec_idx));
            next.entries
                .sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        }
        next
    }

    fn with_attr_claim(&self, comp_type: &str, attr: &str, comp_vec_idx: usize) -> Self {
        let mut next = self.with_binding(comp_type, None, comp_vec_idx);
        let item = (comp_type.to_string(), attr.to_string(), comp_vec_idx);
        if !next.attr_claims.contains(&item) {
            next.attr_claims.push(item);
            next.attr_claims.sort();
        }
        next
    }

    fn with_matched_attr(
        mut self,
        comp_type: &str,
        alias: Option<usize>,
        attr_pat: &str,
        resolved_attr: String,
    ) -> Self {
        let ak = Self::alias_key(alias);
        if let Some(slot) = self
            .matched_attrs
            .iter_mut()
            .find(|(ct, a, ap, _)| *a == ak && ct == comp_type && ap == attr_pat)
        {
            slot.3 = resolved_attr;
        } else {
            self.matched_attrs.push((
                comp_type.to_string(),
                ak,
                attr_pat.to_string(),
                resolved_attr,
            ));
            self.matched_attrs.sort();
        }
        self
    }
}

fn push_unique_env(out: &mut Vec<BindEnv>, env: BindEnv) {
    if out.len() >= 128 {
        return;
    }
    if !out.contains(&env) {
        out.push(env);
    }
}

struct EvalEntity<'a> {
    ent: &'a IndexedEntity,
    comps: Vec<&'a IndexedComponent>,
}

fn comp_matches_attr_pattern(
    comp: &IndexedComponent,
    attr_pattern: &str,
    op: AdvCmpOp,
    value: &str,
    literal_empty: bool,
) -> Option<String> {
    if !attr_pattern.contains('*') {
        let av = read_comp_attr(comp, attr_pattern);
        return eval_attr_val(&av, op, value, literal_empty).then(|| attr_pattern.to_string());
    }
    if matches_name_pattern(META_ENABLED, attr_pattern) {
        let av = AttrValue::Int(comp.enabled.unwrap_or(1));
        if (literal_empty || op != AdvCmpOp::Neq || !av.is_empty())
            && eval_attr_val(&av, op, value, literal_empty)
        {
            return Some(META_ENABLED.to_string());
        }
    }
    if matches_name_pattern(META_TAGS, attr_pattern) {
        let av = AttrValue::Text(comp.tags.clone().unwrap_or_default());
        if (literal_empty || op != AdvCmpOp::Neq || !av.is_empty())
            && eval_attr_val(&av, op, value, literal_empty)
        {
            return Some(META_TAGS.to_string());
        }
    }
    for a in &comp.attrs {
        if matches_name_pattern(&a.path, attr_pattern) {
            if !literal_empty && op == AdvCmpOp::Neq && a.value.is_empty() {
                continue;
            }
            if eval_attr_val(&a.value, op, value, literal_empty) {
                return Some(a.path.clone());
            }
        }
    }
    None
}

fn solve_comp_presence(
    comps: &[&IndexedComponent],
    comp_type: &str,
    alias: Option<usize>,
    env: &BindEnv,
) -> Vec<BindEnv> {
    if let Some(bound_idx) = env.get(comp_type, alias) {
        if comps
            .get(bound_idx)
            .map(|c| matches_name_pattern(&c.comp_type, comp_type))
            .unwrap_or(false)
        {
            vec![env.clone()]
        } else {
            Vec::new()
        }
    } else {
        let mut out = Vec::new();
        for (ci, comp) in comps.iter().enumerate() {
            if matches_name_pattern(&comp.comp_type, comp_type) && !env.is_comp_used(comp_type, ci) {
                push_unique_env(&mut out, env.with_binding(comp_type, alias, ci));
            }
        }
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn solve_comp_attr(
    comps: &[&IndexedComponent],
    comp_type: &str,
    alias: Option<usize>,
    attr: &str,
    op: AdvCmpOp,
    value: &str,
    literal_empty: bool,
    env: &BindEnv,
) -> Vec<BindEnv> {
    let record_match = |mut next: BindEnv, resolved_attr: String| -> BindEnv {
        if attr.contains('*') {
            next = next.with_matched_attr(comp_type, alias, attr, resolved_attr);
        }
        next
    };

    if alias.is_none() && matches!(op, AdvCmpOp::Eq | AdvCmpOp::Has) {
        if env.has_attr_claim(comp_type, attr) {
            // Same attribute matched again without #N: bind to a distinct component instance.
            let mut out = Vec::new();
            for (ci, comp) in comps.iter().enumerate() {
                if matches_name_pattern(&comp.comp_type, comp_type)
                    && !env.is_comp_used_explicitly(comp_type, ci)
                    && !env.is_attr_claimed(comp_type, attr, ci)
                {
                    if let Some(matched_attr) =
                        comp_matches_attr_pattern(comp, attr, op, value, literal_empty)
                    {
                        let next = record_match(
                            env.with_attr_claim(comp_type, attr, ci),
                            matched_attr,
                        );
                        push_unique_env(&mut out, next);
                    }
                }
            }
            return out;
        }
        if let Some(bound_idx) = env.get(comp_type, None) {
            if let Some(comp) = comps.get(bound_idx) {
                if let Some(matched_attr) =
                    comp_matches_attr_pattern(comp, attr, op, value, literal_empty)
                {
                    let next = record_match(
                        env.with_attr_claim(comp_type, attr, bound_idx),
                        matched_attr,
                    );
                    return vec![next];
                }
            }
            return Vec::new();
        }
        let mut out = Vec::new();
        for (ci, comp) in comps.iter().enumerate() {
            if matches_name_pattern(&comp.comp_type, comp_type)
                && !env.is_comp_used_explicitly(comp_type, ci)
            {
                if let Some(matched_attr) =
                    comp_matches_attr_pattern(comp, attr, op, value, literal_empty)
                {
                    let next =
                        record_match(env.with_attr_claim(comp_type, attr, ci), matched_attr);
                    push_unique_env(&mut out, next);
                }
            }
        }
        return out;
    }

    if let Some(bound_idx) = env.get(comp_type, alias) {
        if let Some(comp) = comps.get(bound_idx) {
            if let Some(matched_attr) =
                comp_matches_attr_pattern(comp, attr, op, value, literal_empty)
            {
                return vec![record_match(env.clone(), matched_attr)];
            }
        }
        Vec::new()
    } else {
        let mut out = Vec::new();
        for (ci, comp) in comps.iter().enumerate() {
            if matches_name_pattern(&comp.comp_type, comp_type)
                && !env.is_comp_used(comp_type, ci)
            {
                if let Some(matched_attr) =
                    comp_matches_attr_pattern(comp, attr, op, value, literal_empty)
                {
                    let next =
                        record_match(env.with_binding(comp_type, alias, ci), matched_attr);
                    push_unique_env(&mut out, next);
                }
            }
        }
        out
    }
}

fn solve_expr(expr: &AdvExpr, ev: &EvalEntity<'_>, env: &BindEnv) -> Vec<BindEnv> {
    let ent = ev.ent;
    let comps = &ev.comps;
    match expr {
        AdvExpr::True => vec![env.clone()],
        AdvExpr::Not(inner) => {
            if solve_expr(inner, ev, env).is_empty() {
                vec![env.clone()]
            } else {
                Vec::new()
            }
        }
        AdvExpr::And(left, right) => {
            let left_envs = solve_expr(left, ev, env);
            let mut out = Vec::new();
            for le in &left_envs {
                for re in solve_expr(right, ev, le) {
                    push_unique_env(&mut out, re);
                }
            }
            out
        }
        AdvExpr::Or(left, right) => {
            let mut out = solve_expr(left, ev, env);
            for re in solve_expr(right, ev, env) {
                push_unique_env(&mut out, re);
            }
            out
        }
        AdvExpr::Xor(left, right) => {
            let l_ok = !solve_expr(left, ev, env).is_empty();
            let r_ok = !solve_expr(right, ev, env).is_empty();
            if l_ok ^ r_ok {
                vec![env.clone()]
            } else {
                Vec::new()
            }
        }
        AdvExpr::BareText { value } => {
            let hit = smartcase_contains(&ent.name, value)
                || ent
                    .display_name
                    .as_deref()
                    .map(|d| smartcase_contains(d, value))
                    .unwrap_or(false)
                || ent
                    .description
                    .as_deref()
                    .map(|d| smartcase_contains(d, value))
                    .unwrap_or(false)
                || smartcase_contains(&ent.entity_key, value)
                || smartcase_contains(&ent.defined_in, value);
            if hit {
                vec![env.clone()]
            } else {
                Vec::new()
            }
        }
        AdvExpr::EntityFieldFilter {
            field,
            op,
            value,
            literal_empty,
        } => {
            let hit = match field {
                EntityField::Name => eval_str_op(&ent.name, *op, value, *literal_empty),
                EntityField::DisplayName => {
                    let disp = ent.display_name.as_deref().unwrap_or("");
                    eval_str_op(disp, *op, value, *literal_empty)
                }
                EntityField::Description => {
                    let desc = ent.description.as_deref().unwrap_or("");
                    eval_str_op(desc, *op, value, *literal_empty)
                }
                EntityField::File => match op {
                    AdvCmpOp::Neq => {
                        eval_str_op(&ent.entity_key, AdvCmpOp::Neq, value, *literal_empty)
                            && eval_str_op(&ent.defined_in, AdvCmpOp::Neq, value, *literal_empty)
                    }
                    _ => {
                        eval_str_op(&ent.entity_key, *op, value, *literal_empty)
                            || eval_str_op(&ent.defined_in, *op, value, *literal_empty)
                    }
                },
                EntityField::Tag => match op {
                    AdvCmpOp::Neq => {
                        if *literal_empty {
                            !ent.tags.is_empty()
                        } else {
                            !ent.tags.iter().any(|t| smartcase_eq(t, value))
                        }
                    }
                    _ => {
                        if *literal_empty {
                            *op == AdvCmpOp::Eq && ent.tags.is_empty()
                        } else {
                            ent.tags.iter().any(|t| eval_str_op(t, *op, value, false))
                        }
                    }
                },
                EntityField::From => eval_str_op(&ent.source_origin, *op, value, *literal_empty),
            };
            if hit {
                vec![env.clone()]
            } else {
                Vec::new()
            }
        }
        AdvExpr::ComponentPresence { comp_type, alias } => {
            solve_comp_presence(comps, comp_type, *alias, env)
        }
        AdvExpr::ComponentAttr {
            comp_type,
            alias,
            attr,
            op,
            value,
            literal_empty,
            ..
        } => solve_comp_attr(comps, comp_type, *alias, attr, *op, value, *literal_empty, env),
        AdvExpr::SpellFieldFilter { .. } | AdvExpr::SpellScopePresence { .. } => Vec::new(),
    }
}

/// Evaluates a parsed entity query against `index`, scoped by `active_group`, `include_children`,
/// and `match_child_components`.
pub fn evaluate_advanced_query(
    index: &NoitaIndex,
    parsed: &ParsedAdvQuery,
    active_group: Option<&str>,
    include_children: bool,
    match_child_components: bool,
) -> EntityQueryOutput {
    if parsed.error.is_some() {
        return EntityQueryOutput {
            rows: Vec::new(),
            active_columns: Vec::new(),
            parked_count: 0,
            status_warning: parsed
                .error
                .as_ref()
                .map(|e| format!("Syntax error: {}", e.message)),
        };
    }

    let group_members = active_group.and_then(|g| index.groups.get(g));
    let active_columns: Vec<String> = parsed.columns.iter().map(|c| c.header.clone()).collect();
    let mut rows = Vec::new();

    for (e_idx, ent) in index.entities.iter().enumerate() {
        if !include_children && ent.is_child {
            continue;
        }
        if let Some(members) = group_members {
            if !members.contains(&ent.entity_key) {
                continue;
            }
        }
        if parsed.is_empty {
            rows.push(EntityQueryResult {
                entity_idx: e_idx,
                matched_values: Vec::new(),
            });
            continue;
        }

        let ev = EvalEntity {
            ent,
            comps: index.collect_entity_components(e_idx, match_child_components),
        };
        let envs = solve_expr(&parsed.expr, &ev, &BindEnv::new());
        if let Some(best_env) = envs.first() {
            let mut matched_values = Vec::with_capacity(parsed.columns.len());
            for col in &parsed.columns {
                if col.alias.is_none() {
                    let claimed = best_env.claimed_attr_indices(&col.comp_type, &col.attr);
                    if claimed.len() > 1 {
                        let vals: Vec<String> = claimed
                            .into_iter()
                            .filter_map(|ci| ev.comps.get(ci).copied())
                            .map(|comp| format_comp_col_cell(comp, col, best_env))
                            .collect();
                        matched_values.push(vals.join(", "));
                        continue;
                    }
                }
                let comp_opt = best_env
                    .get(&col.comp_type, col.alias)
                    .and_then(|ci| ev.comps.get(ci).copied())
                    .or_else(|| {
                        ev.comps
                            .iter()
                            .copied()
                            .find(|c| matches_name_pattern(&c.comp_type, &col.comp_type))
                    });
                let val_str = if let Some(comp) = comp_opt {
                    format_comp_col_cell(comp, col, best_env)
                } else {
                    String::new()
                };
                matched_values.push(val_str);
            }
            rows.push(EntityQueryResult {
                entity_idx: e_idx,
                matched_values,
            });
        }
    }

    EntityQueryOutput {
        rows,
        active_columns,
        parked_count: 0,
        status_warning: None,
    }
}

fn format_comp_col_cell(comp: &IndexedComponent, col: &AdvColSpec, env: &BindEnv) -> String {
    if col.attr.contains('*') {
        if let Some(resolved_attr) = env.get_matched_attr(&col.comp_type, col.alias, &col.attr) {
            let av = read_comp_attr(comp, resolved_attr);
            let val_s = if av.is_empty() {
                "\"\"".to_string()
            } else {
                av.display_str()
            };
            return format!("{resolved_attr}: {val_s}");
        }
        return String::new();
    }
    let av = read_comp_attr(comp, &col.attr);
    if av.is_empty() {
        "\"\"".to_string()
    } else {
        av.display_str()
    }
}

fn format_spell_eff(e: &crate::spells::Effect) -> String {
    let val = e
        .value_num
        .map(|n| n.to_string())
        .or_else(|| e.value_text.clone())
        .unwrap_or_default();
    format!("{} {}", e.op, val)
}

fn eval_spell_num_opt(num: Option<f64>, op: AdvCmpOp, value: &str, literal_empty: bool) -> bool {
    let av = num.map(AttrValue::Float).unwrap_or(AttrValue::Empty);
    eval_attr_val(&av, op, value, literal_empty)
}

fn solve_spell_expr(
    expr: &AdvExpr,
    sp: &IndexedSpell,
    created_comps: &[&IndexedComponent],
    env: &BindEnv,
) -> Vec<BindEnv> {
    let bool_res = |hit: bool| -> Vec<BindEnv> {
        if hit {
            vec![env.clone()]
        } else {
            Vec::new()
        }
    };
    match expr {
        AdvExpr::True => vec![env.clone()],
        AdvExpr::Not(inner) => bool_res(solve_spell_expr(inner, sp, created_comps, env).is_empty()),
        AdvExpr::And(l, r) => {
            let left_envs = solve_spell_expr(l, sp, created_comps, env);
            let mut out = Vec::new();
            for le in &left_envs {
                for re in solve_spell_expr(r, sp, created_comps, le) {
                    push_unique_env(&mut out, re);
                }
            }
            out
        }
        AdvExpr::Or(l, r) => {
            let mut out = solve_spell_expr(l, sp, created_comps, env);
            for re in solve_spell_expr(r, sp, created_comps, env) {
                push_unique_env(&mut out, re);
            }
            out
        }
        AdvExpr::Xor(l, r) => {
            let l_ok = !solve_spell_expr(l, sp, created_comps, env).is_empty();
            let r_ok = !solve_spell_expr(r, sp, created_comps, env).is_empty();
            bool_res(l_ok ^ r_ok)
        }
        AdvExpr::BareText { value } => bool_res(
            smartcase_contains(&sp.action_id, value)
                || sp
                    .display_name
                    .as_deref()
                    .map(|d| smartcase_contains(d, value))
                    .unwrap_or(false)
                || sp
                    .name_key
                    .as_deref()
                    .map(|d| smartcase_contains(d, value))
                    .unwrap_or(false)
                || sp
                    .description
                    .as_deref()
                    .map(|d| smartcase_contains(d, value))
                    .unwrap_or(false),
        ),
        AdvExpr::SpellFieldFilter {
            field,
            op,
            value,
            literal_empty,
        } => bool_res(match field {
            SpellField::Id => eval_str_op(&sp.action_id, *op, value, *literal_empty),
            SpellField::Name => {
                let dn = sp
                    .display_name
                    .as_deref()
                    .or(sp.name_key.as_deref())
                    .unwrap_or("");
                if *op == AdvCmpOp::Neq {
                    eval_str_op(&sp.action_id, AdvCmpOp::Neq, value, *literal_empty)
                        && eval_str_op(dn, AdvCmpOp::Neq, value, *literal_empty)
                } else {
                    eval_str_op(&sp.action_id, *op, value, *literal_empty)
                        || eval_str_op(dn, *op, value, *literal_empty)
                }
            }
            SpellField::DisplayName => eval_str_op(
                sp.display_name.as_deref().unwrap_or(""),
                *op,
                value,
                *literal_empty,
            ),
            SpellField::Description => eval_str_op(
                sp.description.as_deref().unwrap_or(""),
                *op,
                value,
                *literal_empty,
            ),
            SpellField::SpellType => eval_str_op(&sp.spell_type, *op, value, *literal_empty),
            SpellField::Mana => eval_spell_num_opt(sp.mana, *op, value, *literal_empty),
            SpellField::Price => {
                eval_spell_num_opt(sp.price.map(|v| v as f64), *op, value, *literal_empty)
            }
            SpellField::MaxUses => {
                eval_spell_num_opt(sp.max_uses.map(|v| v as f64), *op, value, *literal_empty)
            }
            SpellField::ExtraEntity => {
                let empty = sp.extra_entities.is_empty() && sp.related_extra_entities.is_empty();
                match op {
                    AdvCmpOp::Neq => {
                        if *literal_empty {
                            !empty
                        } else {
                            !sp.extra_entities
                                .iter()
                                .chain(sp.related_extra_entities.iter())
                                .any(|ex| smartcase_eq(ex, value))
                        }
                    }
                    _ => {
                        if *literal_empty {
                            *op == AdvCmpOp::Eq && empty
                        } else {
                            sp.extra_entities
                                .iter()
                                .chain(sp.related_extra_entities.iter())
                                .any(|ex| eval_str_op(ex, *op, value, false))
                        }
                    }
                }
            }
            SpellField::From => eval_str_op(&sp.source_origin, *op, value, *literal_empty),
        }),
        AdvExpr::ComponentPresence { comp_type, alias } => match comp_type.as_str() {
            "c" | "shot_effects" | "global" => {
                bool_res(sp.effects.iter().any(|e| e.scope == *comp_type))
            }
            "spell" => bool_res(!sp.properties.is_empty()),
            "projectile" => {
                bool_res(!sp.projectiles.is_empty() || !sp.related_projectiles.is_empty())
            }
            "extra_entity" => {
                bool_res(!sp.extra_entities.is_empty() || !sp.related_extra_entities.is_empty())
            }
            "effect" => bool_res(!sp.effects.is_empty()),
            _ => solve_comp_presence(created_comps, comp_type, *alias, env),
        },
        AdvExpr::SpellScopePresence { scope, key } => bool_res(match scope.as_str() {
            "c" | "shot_effects" | "global" => sp
                .effects
                .iter()
                .any(|e| e.scope == *scope && matches_name_pattern(&e.key, key)),
            "spell" => sp
                .properties
                .keys()
                .any(|k| matches_name_pattern(k, key)),
            "projectile" => sp.projectiles.iter().any(|p| {
                (matches_name_pattern("entity_file", key) && p.entity_file.is_some())
                    || (matches_name_pattern("draw_count", key) && p.draw_count.is_some())
                    || (matches_name_pattern("delay_frames", key) && p.delay_frames.is_some())
                    || (matches_name_pattern("kind", key) && !p.kind.is_empty())
                    || (matches_name_pattern("expression", key) && !p.expression.is_empty())
            }),
            _ => false,
        }),
        AdvExpr::ComponentAttr {
            comp_type,
            alias,
            attr,
            op,
            effect_op,
            value,
            literal_empty,
        } => match comp_type.as_str() {
            "c" | "shot_effects" | "global" => {
                let matching: Vec<_> = sp
                    .effects
                    .iter()
                    .filter(|e| e.scope == *comp_type && matches_name_pattern(&e.key, attr))
                    .collect();
                if let Some(req_op) = effect_op {
                    if value.is_empty() && !*literal_empty {
                        return bool_res(if *op == AdvCmpOp::Neq {
                            !matching.is_empty()
                                && matching.iter().all(|e| !e.op.eq_ignore_ascii_case(req_op))
                        } else {
                            matching.iter().any(|e| e.op.eq_ignore_ascii_case(req_op))
                        });
                    }
                    let op_matching: Vec<_> = matching
                        .into_iter()
                        .filter(|e| e.op.eq_ignore_ascii_case(req_op))
                        .collect();
                    if *literal_empty {
                        return bool_res(match op {
                            AdvCmpOp::Eq => op_matching.is_empty(),
                            AdvCmpOp::Neq => !op_matching.is_empty(),
                            _ => false,
                        });
                    }
                    return bool_res(if *op == AdvCmpOp::Neq {
                        !op_matching.is_empty()
                            && op_matching.iter().all(|e| {
                                let av = if let Some(n) = e.value_num {
                                    AttrValue::Float(n)
                                } else if let Some(ref t) = e.value_text {
                                    AttrValue::Text(t.clone())
                                } else {
                                    AttrValue::Empty
                                };
                                eval_attr_val(&av, AdvCmpOp::Neq, value, false)
                            })
                    } else {
                        op_matching.iter().any(|e| {
                            let av = if let Some(n) = e.value_num {
                                AttrValue::Float(n)
                            } else if let Some(ref t) = e.value_text {
                                AttrValue::Text(t.clone())
                            } else {
                                AttrValue::Empty
                            };
                            eval_attr_val(&av, *op, value, false)
                        })
                    });
                }
                if *literal_empty {
                    return bool_res(match op {
                        AdvCmpOp::Eq => matching.is_empty(),
                        AdvCmpOp::Neq => !matching.is_empty(),
                        _ => false,
                    });
                }
                bool_res(if *op == AdvCmpOp::Neq {
                    !matching.is_empty()
                        && matching.iter().all(|e| {
                            let av = if let Some(n) = e.value_num {
                                AttrValue::Float(n)
                            } else if let Some(ref t) = e.value_text {
                                AttrValue::Text(t.clone())
                            } else {
                                AttrValue::Empty
                            };
                            eval_attr_val(&av, AdvCmpOp::Neq, value, false)
                        })
                } else {
                    matching.iter().any(|e| {
                        let av = if let Some(n) = e.value_num {
                            AttrValue::Float(n)
                        } else if let Some(ref t) = e.value_text {
                            AttrValue::Text(t.clone())
                        } else {
                            AttrValue::Empty
                        };
                        eval_attr_val(&av, *op, value, false)
                    })
                })
            }
            "spell" => {
                if !attr.contains('*') {
                    let raw = sp.properties.get(attr).map(String::as_str).unwrap_or("");
                    bool_res(eval_str_op(raw, *op, value, *literal_empty))
                } else {
                    bool_res(sp.properties.iter().any(|(k, v)| {
                        matches_name_pattern(k, attr)
                            && (*literal_empty || *op != AdvCmpOp::Neq || !v.is_empty())
                            && eval_str_op(v, *op, value, *literal_empty)
                    }))
                }
            }
            "projectile" => {
                if *literal_empty {
                    let empty = sp.projectiles.is_empty() && sp.related_projectiles.is_empty();
                    return bool_res(match op {
                        AdvCmpOp::Eq => empty,
                        AdvCmpOp::Neq => !empty,
                        _ => false,
                    });
                }
                let check_proj_field = |field_name: &str, av: &AttrValue| -> bool {
                    if *op == AdvCmpOp::Neq && av.is_empty() && attr.contains('*') {
                        return false;
                    }
                    let name_ok = if attr.is_empty() {
                        field_name == "entity_file"
                    } else {
                        matches_name_pattern(field_name, attr)
                    };
                    name_ok && eval_attr_val(av, *op, value, false)
                };
                bool_res(
                    sp.projectiles.iter().any(|p| {
                        let ef = AttrValue::Text(
                            p.entity_file
                                .as_deref()
                                .unwrap_or(&p.expression)
                                .to_string(),
                        );
                        let kind = AttrValue::Text(p.kind.clone());
                        let expr = AttrValue::Text(p.expression.clone());
                        let dc = p.draw_count.map(AttrValue::Int).unwrap_or(AttrValue::Empty);
                        let df = p
                            .delay_frames
                            .map(AttrValue::Int)
                            .unwrap_or(AttrValue::Empty);
                        check_proj_field("entity_file", &ef)
                            || check_proj_field("kind", &kind)
                            || check_proj_field("expression", &expr)
                            || check_proj_field("draw_count", &dc)
                            || check_proj_field("delay_frames", &df)
                    }) || sp.related_projectiles.iter().any(|(rel_f, cnt)| {
                        let ef = AttrValue::Text(rel_f.clone());
                        let dc = cnt.map(AttrValue::Int).unwrap_or(AttrValue::Empty);
                        check_proj_field("entity_file", &ef)
                            || check_proj_field("draw_count", &dc)
                    }),
                )
            }
            "effect" => bool_res(
                sp.effects
                    .iter()
                    .any(|e| eval_str_op(&e.op, *op, value, *literal_empty)),
            ),
            _ => solve_comp_attr(
                created_comps,
                comp_type,
                *alias,
                attr,
                *op,
                value,
                *literal_empty,
                env,
            ),
        },
        AdvExpr::EntityFieldFilter { .. } => Vec::new(),
    }
}

fn spell_column_value(
    sp: &IndexedSpell,
    created_comps: &[&IndexedComponent],
    best_env: &BindEnv,
    col: &AdvColSpec,
) -> String {
    match col.comp_type.as_str() {
        "c" | "shot_effects" | "global" => sp
            .effects
            .iter()
            .filter(|e| e.scope == col.comp_type && matches_name_pattern(&e.key, &col.attr))
            .map(|e| {
                if col.attr.contains('*') {
                    format!("{}: {}", e.key, format_spell_eff(e))
                } else {
                    format_spell_eff(e)
                }
            })
            .collect::<Vec<_>>()
            .join(", "),
        "spell" => match col.attr.as_str() {
            "id" => sp.action_id.clone(),
            "name" => sp
                .display_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .or(sp.name_key.as_deref())
                .unwrap_or(&sp.action_id)
                .to_string(),
            "display_name" => sp.display_name.clone().unwrap_or_default(),
            "description" => sp.description.clone().unwrap_or_default(),
            "type" => sp.spell_type.clone(),
            "mana" => sp
                .mana
                .map(|m| m.to_string())
                .or_else(|| sp.properties.get("mana").cloned())
                .unwrap_or_default(),
            "price" => sp
                .price
                .map(|p| p.to_string())
                .or_else(|| sp.properties.get("price").cloned())
                .unwrap_or_default(),
            "max_uses" => sp
                .max_uses
                .map(|u| u.to_string())
                .or_else(|| sp.properties.get("max_uses").cloned())
                .unwrap_or_default(),
            "extra_entity" => sp
                .extra_entities
                .iter()
                .chain(sp.related_extra_entities.iter())
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
            "from" => sp.source_origin.clone(),
            attr if !attr.contains('*') => sp.properties.get(attr).cloned().unwrap_or_default(),
            attr => sp
                .properties
                .iter()
                .filter(|(k, _)| matches_name_pattern(k, attr))
                .map(|(k, v)| format!("{k}: {v}"))
                .collect::<Vec<_>>()
                .join(", "),
        },
        "projectile" => sp
            .projectiles
            .first()
            .map(|p| match col.attr.as_str() {
                "" | "entity_file" => p
                    .entity_file
                    .as_deref()
                    .unwrap_or(&p.expression)
                    .to_string(),
                "kind" => p.kind.clone(),
                "expression" => p.expression.clone(),
                "draw_count" => p.draw_count.map(|n| n.to_string()).unwrap_or_default(),
                "delay_frames" => p.delay_frames.map(|n| n.to_string()).unwrap_or_default(),
                pat if pat.contains('*') => p
                    .entity_file
                    .as_deref()
                    .unwrap_or(&p.expression)
                    .to_string(),
                _ => String::new(),
            })
            .or_else(|| {
                sp.related_projectiles
                    .first()
                    .map(|(f, cnt)| match col.attr.as_str() {
                        "" | "entity_file" => f.clone(),
                        "draw_count" => cnt.map(|n| n.to_string()).unwrap_or_default(),
                        pat if pat.contains('*') => f.clone(),
                        _ => String::new(),
                    })
            })
            .unwrap_or_default(),
        "effect" => sp
            .effects
            .iter()
            .map(|e| format!("{}.{} ({})", e.scope, e.key, e.op))
            .collect::<Vec<_>>()
            .join(", "),
        _ => {
            if col.alias.is_none() {
                let claimed = best_env.claimed_attr_indices(&col.comp_type, &col.attr);
                if claimed.len() > 1 {
                    let mut vals = Vec::new();
                    for ci in claimed {
                        if let Some(comp) = created_comps.get(ci).copied() {
                            let s = format_comp_col_cell(comp, col, best_env);
                            if !vals.contains(&s) {
                                vals.push(s);
                            }
                        }
                    }
                    return vals.join(", ");
                }
            }
            if let Some(comp) = best_env
                .get(&col.comp_type, col.alias)
                .and_then(|ci| created_comps.get(ci).copied())
                .or_else(|| {
                    created_comps
                        .iter()
                        .copied()
                        .find(|c| matches_name_pattern(&c.comp_type, &col.comp_type))
                })
            {
                format_comp_col_cell(comp, col, best_env)
            } else {
                String::new()
            }
        }
    }
}

/// Evaluates a parsed spell query against `index`, optionally filtered by `active_group`,
/// resolving components on entities created by each spell (and optionally their child entities).
pub fn evaluate_advanced_spells(
    index: &NoitaIndex,
    parsed: &ParsedAdvQuery,
    active_group: Option<&str>,
    match_child_components: bool,
) -> (Vec<(usize, Vec<String>)>, Vec<String>, Option<String>) {
    if let Some(ref err) = parsed.error {
        return (
            Vec::new(),
            Vec::new(),
            Some(format!("Syntax error: {}", err.message)),
        );
    }

    let group_members = active_group.and_then(|g| index.spell_groups.get(g));
    let cols: Vec<String> = parsed
        .columns
        .iter()
        .map(|c| {
            if c.attr.is_empty() {
                c.comp_type.clone()
            } else if is_spell_scope(&c.comp_type) {
                format!("{}.{}", c.comp_type, c.attr)
            } else if let Some(n) = c.alias {
                format!("{} #{n} {}", c.comp_type, c.attr)
            } else {
                format!("{} {}", c.comp_type, c.attr)
            }
        })
        .collect();

    let mut rows = Vec::new();
    for (s_idx, sp) in index.spells.iter().enumerate() {
        if let Some(members) = group_members {
            if !members.contains(&sp.action_id) {
                continue;
            }
        }
        if parsed.is_empty {
            rows.push((s_idx, Vec::new()));
            continue;
        }
        let created_idxs = index.collect_spell_created_entity_indices(sp);
        let mut created_comps: Vec<&IndexedComponent> = Vec::new();
        for e_idx in created_idxs {
            created_comps.extend(index.collect_entity_components(e_idx, match_child_components));
        }
        let envs = solve_spell_expr(&parsed.expr, sp, &created_comps, &BindEnv::new());
        if let Some(best_env) = envs.first() {
            let vals = parsed
                .columns
                .iter()
                .map(|c| spell_column_value(sp, &created_comps, best_env, c))
                .collect();
            rows.push((s_idx, vals));
        }
    }

    (rows, cols, None)
}
