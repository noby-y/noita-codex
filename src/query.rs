//! Legacy filter-row query engine for entities and spells (Simple Search UI mode).

use crate::comp_docs::{META_ENABLED, META_TAGS};
use crate::db::{AttrValue, IndexedComponent, IndexedSpell, NoitaIndex};
use std::collections::{BTreeMap, HashMap};

/// Comparison operator selectable in Simple filter rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterOp {
    Eq,
    Neq,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
}

impl FilterOp {
    /// All supported operators in display order.
    pub const ALL: [FilterOp; 7] = [
        FilterOp::Eq,
        FilterOp::Neq,
        FilterOp::Lt,
        FilterOp::Le,
        FilterOp::Gt,
        FilterOp::Ge,
        FilterOp::Contains,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            FilterOp::Eq => "=",
            FilterOp::Neq => "!=",
            FilterOp::Lt => "<",
            FilterOp::Le => "<=",
            FilterOp::Gt => ">",
            FilterOp::Ge => ">=",
            FilterOp::Contains => "contains",
        }
    }

    pub fn is_ordering(&self) -> bool {
        matches!(self, FilterOp::Lt | FilterOp::Le | FilterOp::Gt | FilterOp::Ge)
    }
}

/// Boolean combinator applied across top-level filter rows or newline query clauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    And,
    Or,
    Xor,
}

impl Combinator {
    /// Cycles through `AND -> OR -> XOR -> AND`.
    pub fn next(&self) -> Self {
        match self {
            Combinator::And => Combinator::Or,
            Combinator::Or => Combinator::Xor,
            Combinator::Xor => Combinator::And,
        }
    }

    /// Uppercase label displayed in toolbar buttons and query docks.
    pub fn label(&self) -> &'static str {
        match self {
            Combinator::And => "AND",
            Combinator::Or => "OR",
            Combinator::Xor => "XOR",
        }
    }
}

/// Generic matched item row returned by explorer queries and consumed by UI tables and exporters.
#[derive(Debug, Clone)]
pub struct QueryRow {
    pub item_idx: usize,
    pub matched_values: Vec<String>,
}

/// Single filter condition row in the Simple entity search UI.
#[derive(Debug, Clone)]
pub struct EntityFilterRow {
    pub component: String,
    pub instance_num: usize, // 1-based (#1, #2...)
    pub attribute: String,
    pub op: FilterOp,
    pub raw_value: String,
}

impl Default for EntityFilterRow {
    fn default() -> Self {
        Self {
            component: String::new(),
            instance_num: 1,
            attribute: String::new(),
            op: FilterOp::Eq,
            raw_value: String::new(),
        }
    }
}

impl EntityFilterRow {
    pub fn is_active(&self) -> bool {
        if self.component.trim().is_empty() {
            return false;
        }
        if self.attribute.trim().is_empty() {
            return true;
        }
        !self.raw_value.trim().is_empty()
    }

    pub fn is_parked(&self) -> bool {
        !self.component.trim().is_empty()
            && !self.attribute.trim().is_empty()
            && self.raw_value.trim().is_empty()
    }

    pub fn column_header(&self) -> String {
        if self.attribute.trim().is_empty() {
            format!("{} #{}", self.component, self.instance_num)
        } else {
            format!("{} #{} {}", self.component, self.instance_num, self.attribute)
        }
    }
}

/// Single matched entity row paired with values extracted for active filter columns.
#[derive(Debug, Clone)]
pub struct EntityQueryResult {
    pub entity_idx: usize,
    pub matched_values: Vec<String>,
}

impl From<EntityQueryResult> for QueryRow {
    fn from(r: EntityQueryResult) -> Self {
        Self {
            item_idx: r.entity_idx,
            matched_values: r.matched_values,
        }
    }
}

/// Aggregated result set, dynamic filter column headers, and warnings from an entity query.
#[derive(Debug, Clone)]
pub struct EntityQueryOutput {
    pub rows: Vec<EntityQueryResult>,
    pub active_columns: Vec<String>,
    pub parked_count: usize,
    pub status_warning: Option<String>,
}

/// Evaluates Simple entity search filters against `index`.
#[allow(clippy::too_many_arguments)]
pub fn query_entities(
    index: &NoitaIndex,
    search: &str,
    tag_filter: &str,
    active_group: Option<&str>,
    filters: &[EntityFilterRow],
    combinator: Combinator,
    include_children: bool,
    match_child_components: bool,
) -> EntityQueryOutput {
    let search_q = search.trim().to_lowercase();
    let tag_q = tag_filter.trim().to_lowercase();
    let group_members = active_group.and_then(|g| index.groups.get(g));

    let mut parked_count = 0usize;
    let mut active_rows: Vec<&EntityFilterRow> = Vec::new();
    let mut warning: Option<String> = None;

    for row in filters {
        if row.is_parked() {
            parked_count += 1;
            continue;
        }
        if row.is_active() {
            if let Some((text_rows, total)) = index
                .mixed_text_columns
                .get(&(row.component.clone(), row.attribute.clone()))
            {
                if row.op.is_ordering() {
                    warning = Some(format!(
                        "{}.{} holds text in {text_rows} of {total} rows — '{}' skips text values",
                        row.component,
                        row.attribute,
                        row.op.label()
                    ));
                }
            }
            if parse_literal_empty(&row.raw_value) && row.op.is_ordering() {
                warning = Some("Empty literal \"\" only makes sense with = or !=".to_string());
            }
            active_rows.push(row);
        }
    }

    let active_columns: Vec<String> = active_rows.iter().map(|r| r.column_header()).collect();
    let mut results = Vec::new();

    for (e_idx, ent) in index.entities.iter().enumerate() {
        if !include_children && ent.is_child {
            continue;
        }
        if let Some(members) = group_members {
            if !members.contains(&ent.entity_key) {
                continue;
            }
        }
        if !tag_q.is_empty() && !ent.tags.iter().any(|t| t.to_lowercase() == tag_q) {
            continue;
        }
        if !search_q.is_empty() {
            let hit_name = ent.name.to_lowercase().contains(&search_q);
            let hit_disp = ent
                .display_name
                .as_ref()
                .map(|d| d.to_lowercase().contains(&search_q))
                .unwrap_or(false);
            let hit_desc = ent
                .description
                .as_ref()
                .map(|d| d.to_lowercase().contains(&search_q))
                .unwrap_or(false);
            let hit_file = ent.entity_key.to_lowercase().contains(&search_q)
                || ent.defined_in.to_lowercase().contains(&search_q);
            if !hit_name && !hit_disp && !hit_desc && !hit_file {
                continue;
            }
        }

        if active_rows.is_empty() {
            results.push(EntityQueryResult {
                entity_idx: e_idx,
                matched_values: Vec::new(),
            });
            continue;
        }

        let comps = index.collect_entity_components(e_idx, match_child_components);
        if let Some(matched_vals) = match_entity_filters(&comps, &active_rows, combinator) {
            results.push(EntityQueryResult {
                entity_idx: e_idx,
                matched_values: matched_vals,
            });
        }
    }

    EntityQueryOutput {
        rows: results,
        active_columns,
        parked_count,
        status_warning: warning,
    }
}

fn match_entity_filters(
    comps: &[&IndexedComponent],
    filters: &[&EntityFilterRow],
    combinator: Combinator,
) -> Option<Vec<String>> {
    match combinator {
        Combinator::And => {
            // Group filters by (component, instance_num) so same-number rows share one component instance,
            // and different instance numbers must map to distinct component instances.
            let mut by_slot: BTreeMap<(String, usize), Vec<(usize, &EntityFilterRow)>> = BTreeMap::new();
            for (col_idx, row) in filters.iter().enumerate() {
                by_slot
                    .entry((row.component.clone(), row.instance_num))
                    .or_default()
                    .push((col_idx, row));
            }

            let mut by_comp_type: HashMap<String, Vec<(usize, Vec<(usize, &EntityFilterRow)>)>> =
                HashMap::new();
            for ((ctype, inst_num), group) in by_slot {
                by_comp_type.entry(ctype).or_default().push((inst_num, group));
            }

            let mut captured = vec![String::new(); filters.len()];
            for (ctype, slots) in by_comp_type {
                let candidates: Vec<&IndexedComponent> = comps
                    .iter()
                    .copied()
                    .filter(|c| c.comp_type == ctype)
                    .collect();
                if candidates.len() < slots.len() {
                    return None;
                }
                let mut used = vec![false; candidates.len()];
                if !assign_distinct_instances(&candidates, &slots, 0, &mut used, &mut captured) {
                    return None;
                }
            }
            Some(captured)
        }
        Combinator::Or => {
            let mut any = false;
            let mut captured = vec![String::new(); filters.len()];
            for (col_idx, row) in filters.iter().enumerate() {
                if let Some(val) = first_matching_instance_value(comps, row) {
                    any = true;
                    captured[col_idx] = val;
                }
            }
            if any {
                Some(captured)
            } else {
                None
            }
        }
        Combinator::Xor => {
            let mut match_count = 0usize;
            let mut captured = vec![String::new(); filters.len()];
            for (col_idx, row) in filters.iter().enumerate() {
                if let Some(val) = first_matching_instance_value(comps, row) {
                    match_count += 1;
                    captured[col_idx] = val;
                }
            }
            if match_count == 1 {
                Some(captured)
            } else {
                None
            }
        }
    }
}

fn assign_distinct_instances(
    candidates: &[&IndexedComponent],
    slots: &[(usize, Vec<(usize, &EntityFilterRow)>)],
    slot_idx: usize,
    used: &mut [bool],
    captured: &mut [String],
) -> bool {
    if slot_idx == slots.len() {
        return true;
    }
    let (_, ref rows) = slots[slot_idx];
    for (cand_idx, comp) in candidates.iter().enumerate() {
        if used[cand_idx] {
            continue;
        }
        let mut temp_vals = Vec::with_capacity(rows.len());
        let mut all_ok = true;
        for &(col_idx, row) in rows {
            if let Some(val) = component_matches_row(comp, row) {
                temp_vals.push((col_idx, val));
            } else {
                all_ok = false;
                break;
            }
        }
        if all_ok {
            used[cand_idx] = true;
            for (col_idx, val) in temp_vals {
                captured[col_idx] = val;
            }
            if assign_distinct_instances(candidates, slots, slot_idx + 1, used, captured) {
                return true;
            }
            used[cand_idx] = false;
        }
    }
    false
}

fn first_matching_instance_value(
    comps: &[&IndexedComponent],
    row: &EntityFilterRow,
) -> Option<String> {
    for &comp in comps {
        if comp.comp_type == row.component {
            if let Some(val) = component_matches_row(comp, row) {
                return Some(val);
            }
        }
    }
    None
}

fn component_matches_row(comp: &IndexedComponent, row: &EntityFilterRow) -> Option<String> {
    let attr_name = row.attribute.trim();
    if attr_name.is_empty() {
        return Some(format!("present (#{})", comp.instance_index + 1));
    }

    let val: AttrValue = if attr_name == META_ENABLED {
        comp.enabled.map(AttrValue::Int).unwrap_or(AttrValue::Empty)
    } else if attr_name == META_TAGS {
        comp.tags
            .as_ref()
            .map(|s| AttrValue::Text(s.clone()))
            .unwrap_or(AttrValue::Empty)
    } else {
        comp.attrs
            .iter()
            .find(|a| a.path == attr_name)
            .map(|a| a.value.clone())
            .unwrap_or(AttrValue::Empty)
    };

    if matches_op(&val, row.op, &row.raw_value) {
        Some(if val.is_empty() {
            "\"\"".to_string()
        } else {
            val.display_str()
        })
    } else {
        None
    }
}

fn parse_literal_empty(raw: &str) -> bool {
    let t = raw.trim();
    t == "\"\"" || t == "''"
}

fn strip_quotes(raw: &str) -> String {
    let t = raw.trim();
    if (t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')) {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

/// Compares an [`AttrValue`] against a raw string literal using a [`FilterOp`].
pub fn matches_op(val: &AttrValue, op: FilterOp, raw_target: &str) -> bool {
    if parse_literal_empty(raw_target) {
        return match op {
            FilterOp::Eq => val.is_empty(),
            FilterOp::Neq => !val.is_empty(),
            _ => false,
        };
    }

    let target = strip_quotes(raw_target);
    if target.is_empty() {
        return true;
    }

    if val.is_empty() {
        return op == FilterOp::Neq;
    }

    if let (Some(lhs), Ok(rhs)) = (val.as_f64(), target.parse::<f64>()) {
        return match op {
            FilterOp::Eq => (lhs - rhs).abs() < 1e-6,
            FilterOp::Neq => (lhs - rhs).abs() >= 1e-6,
            FilterOp::Lt => lhs < rhs,
            FilterOp::Le => lhs <= rhs,
            FilterOp::Gt => lhs > rhs,
            FilterOp::Ge => lhs >= rhs,
            FilterOp::Contains => val
                .display_str()
                .to_lowercase()
                .contains(&target.to_lowercase()),
        };
    }

    let lhs_s = val.display_str();
    if target.contains('*') {
        return match op {
            FilterOp::Eq => crate::adv_query::smartcase_glob_match(&lhs_s, &target, true),
            FilterOp::Neq => !crate::adv_query::smartcase_glob_match(&lhs_s, &target, true),
            FilterOp::Contains => crate::adv_query::smartcase_glob_match(&lhs_s, &target, false),
            FilterOp::Lt => lhs_s < target,
            FilterOp::Le => lhs_s <= target,
            FilterOp::Gt => lhs_s > target,
            FilterOp::Ge => lhs_s >= target,
        };
    }
    match op {
        FilterOp::Eq => lhs_s.eq_ignore_ascii_case(&target),
        FilterOp::Neq => !lhs_s.eq_ignore_ascii_case(&target),
        FilterOp::Contains => lhs_s.to_lowercase().contains(&target.to_lowercase()),
        FilterOp::Lt => lhs_s < target,
        FilterOp::Le => lhs_s <= target,
        FilterOp::Gt => lhs_s > target,
        FilterOp::Ge => lhs_s >= target,
    }
}

/// Single filter condition row in the Simple spell search UI.
#[derive(Debug, Clone)]
pub struct SpellFilterRow {
    pub source: String, // spell, c, shot_effects, global, effect, projectile, extra_entity, component
    pub key: String,
    pub attr: String,
    pub op: FilterOp,
    pub raw_value: String,
}

impl Default for SpellFilterRow {
    fn default() -> Self {
        Self {
            source: "c".to_string(),
            key: String::new(),
            attr: String::new(),
            op: FilterOp::Eq,
            raw_value: String::new(),
        }
    }
}

impl SpellFilterRow {
    pub fn is_active(&self) -> bool {
        !self.key.trim().is_empty()
    }

    pub fn column_header(&self) -> String {
        if self.source == "component" {
            if self.attr.trim().is_empty() {
                self.key.clone()
            } else {
                format!("{} {}", self.key, self.attr)
            }
        } else {
            format!("{}.{}", self.source, self.key)
        }
    }
}

/// Evaluates Simple spell search filters against `index`.
pub fn query_spells(
    index: &NoitaIndex,
    search: &str,
    active_group: Option<&str>,
    filters: &[SpellFilterRow],
    combinator: Combinator,
    match_child_components: bool,
) -> (Vec<(usize, Vec<String>)>, Vec<String>) {
    let q = search.trim().to_lowercase();
    let group_members = active_group.and_then(|g| index.spell_groups.get(g));
    let active: Vec<&SpellFilterRow> = filters.iter().filter(|f| f.is_active()).collect();
    let cols: Vec<String> = active.iter().map(|f| f.column_header()).collect();
    let mut out = Vec::new();

    for (s_idx, sp) in index.spells.iter().enumerate() {
        if let Some(members) = group_members {
            if !members.contains(&sp.action_id) {
                continue;
            }
        }
        if !q.is_empty() {
            let hit_id = sp.action_id.to_lowercase().contains(&q);
            let hit_name = sp
                .display_name
                .as_ref()
                .map(|d| d.to_lowercase().contains(&q))
                .unwrap_or(false);
            let hit_desc = sp
                .description
                .as_ref()
                .map(|d| d.to_lowercase().contains(&q))
                .unwrap_or(false);
            if !hit_id && !hit_name && !hit_desc {
                continue;
            }
        }

        if active.is_empty() {
            out.push((s_idx, Vec::new()));
            continue;
        }

        let mut row_vals = vec![String::new(); active.len()];
        let mut hits = 0usize;
        for (i, f) in active.iter().enumerate() {
            if let Some(v) = match_spell_filter(index, sp, f, match_child_components) {
                hits += 1;
                row_vals[i] = v;
            }
        }
        let pass = match combinator {
            Combinator::And => hits == active.len(),
            Combinator::Or => hits > 0,
            Combinator::Xor => hits == 1,
        };
        if pass {
            out.push((s_idx, row_vals));
        }
    }

    (out, cols)
}

fn match_spell_filter(
    index: &NoitaIndex,
    sp: &IndexedSpell,
    row: &SpellFilterRow,
    match_child_components: bool,
) -> Option<String> {
    let key = row.key.trim();
    let val_empty_check = row.raw_value.trim().is_empty();
    let literal_empty = parse_literal_empty(&row.raw_value);

    match row.source.as_str() {
        "spell" => {
            let val = sp
                .properties
                .get(key)
                .map(|s| {
                    if let Ok(n) = s.parse::<f64>() {
                        AttrValue::Float(n)
                    } else {
                        AttrValue::Text(s.clone())
                    }
                })
                .unwrap_or(AttrValue::Empty);
            if val_empty_check {
                if !val.is_empty() {
                    Some(val.display_str())
                } else {
                    None
                }
            } else if matches_op(&val, row.op, &row.raw_value) {
                Some(val.display_str())
            } else {
                None
            }
        }
        "c" | "shot_effects" | "global" => {
            let matching: Vec<_> = sp
                .effects
                .iter()
                .filter(|e| e.scope == row.source && e.key == key)
                .collect();
            if val_empty_check {
                return if !matching.is_empty() {
                    Some(
                        matching
                            .iter()
                            .map(|e| format_eff(e))
                            .collect::<Vec<_>>()
                            .join(", "),
                    )
                } else {
                    None
                };
            }
            if literal_empty {
                return match row.op {
                    FilterOp::Eq if matching.is_empty() => Some("\"\"".to_string()),
                    FilterOp::Neq if !matching.is_empty() => Some(format_eff(matching[0])),
                    _ => None,
                };
            }
            let (req_op, eff_val) = parse_legacy_spell_eff_filter(&row.raw_value);
            for eff in matching {
                if let Some(op_filter) = req_op {
                    if !eff.op.eq_ignore_ascii_case(op_filter) {
                        continue;
                    }
                    if eff_val.is_empty() {
                        if matches!(row.op, FilterOp::Eq | FilterOp::Contains) {
                            return Some(format_eff(eff));
                        }
                        continue;
                    }
                }
                let av = if let Some(n) = eff.value_num {
                    AttrValue::Float(n)
                } else if let Some(ref t) = eff.value_text {
                    AttrValue::Text(t.clone())
                } else {
                    AttrValue::Empty
                };
                if matches_op(&av, row.op, &eff_val) {
                    return Some(format_eff(eff));
                }
            }
            None
        }
        "effect" => {
            for eff in &sp.effects {
                let av = AttrValue::Text(eff.op.clone());
                if val_empty_check || matches_op(&av, row.op, &row.raw_value) {
                    return Some(format!("{}.{} ({})", eff.scope, eff.key, eff.op));
                }
            }
            None
        }
        "projectile" => {
            for p in &sp.projectiles {
                let f = p.entity_file.as_deref().unwrap_or(&p.expression);
                let av = AttrValue::Text(f.to_string());
                if val_empty_check || matches_op(&av, row.op, &row.raw_value) {
                    return Some(f.to_string());
                }
            }
            for (rel_f, _) in &sp.related_projectiles {
                let av = AttrValue::Text(rel_f.clone());
                if val_empty_check || matches_op(&av, row.op, &row.raw_value) {
                    return Some(rel_f.clone());
                }
            }
            None
        }
        "extra_entity" => {
            for ex in sp
                .extra_entities
                .iter()
                .chain(sp.related_extra_entities.iter())
            {
                let av = AttrValue::Text(ex.clone());
                if val_empty_check || matches_op(&av, row.op, &row.raw_value) {
                    return Some(ex.clone());
                }
            }
            None
        }
        "component" => {
            let attr_name = row.attr.trim();
            let synth = EntityFilterRow {
                component: key.to_string(),
                instance_num: 1,
                attribute: attr_name.to_string(),
                op: row.op,
                raw_value: row.raw_value.clone(),
            };
            let created = index.collect_spell_created_entity_indices(sp);
            for e_idx in created {
                let comps = index.collect_entity_components(e_idx, match_child_components);
                if val_empty_check && !attr_name.is_empty() {
                    for &comp in &comps {
                        if comp.comp_type == key {
                            let av = if attr_name == META_ENABLED {
                                comp.enabled.map(AttrValue::Int).unwrap_or(AttrValue::Empty)
                            } else if attr_name == META_TAGS {
                                comp.tags
                                    .as_ref()
                                    .map(|s| AttrValue::Text(s.clone()))
                                    .unwrap_or(AttrValue::Empty)
                            } else {
                                comp.attrs
                                    .iter()
                                    .find(|a| a.path == attr_name)
                                    .map(|a| a.value.clone())
                                    .unwrap_or(AttrValue::Empty)
                            };
                            if !av.is_empty() {
                                return Some(av.display_str());
                            }
                        }
                    }
                } else if let Some(val) = first_matching_instance_value(&comps, &synth) {
                    return Some(val);
                }
            }
            None
        }
        _ => None,
    }
}

fn format_eff(e: &crate::spells::Effect) -> String {
    let val = e
        .value_num
        .map(|n| n.to_string())
        .or_else(|| e.value_text.clone())
        .unwrap_or_default();
    format!("{} {}", e.op, val)
}

fn parse_legacy_spell_eff_filter(raw: &str) -> (Option<&'static str>, String) {
    let trimmed = raw.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        return (None, trimmed[1..trimmed.len() - 1].to_string());
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    if let Some(first) = parts.next() {
        let canon = match first.to_ascii_lowercase().as_str() {
            "add" => Some("add"),
            "mul" => Some("mul"),
            "set" => Some("set"),
            "min" => Some("min"),
            "max" => Some("max"),
            "concat" => Some("concat"),
            _ => None,
        };
        if let Some(op) = canon {
            let rest = parts.next().unwrap_or("").trim().to_string();
            return (Some(op), rest);
        }
    }
    (None, trimmed.to_string())
}
