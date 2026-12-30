//! Spells & Actions explorer domain backed by [`ExplorerTab<SpellDomain>`].

use crate::adv_query::{evaluate_advanced_spells, ParsedAdvQuery, QueryDomain};
use crate::comp_docs::{SqlType, META_TAGS};
use crate::config::{AppAction, SearchUiMode, UserConfig};
use crate::db::{sync_spell_groups_to_sqlite, IndexedSpell, NoitaIndex};
use crate::export::{ExportSource, ExportTarget};
use crate::query::{query_spells, Combinator, FilterOp, QueryRow, SpellFilterRow};
use crate::sprites::fit_sprite_size;
use crate::ui::explorer::{
    ExplorerDomain, ExplorerQueryOutput, ExplorerSortCol, ExplorerState, ExplorerTab,
    ExplorerTableColumns,
};
use crate::ui::theme;
use crate::ui::widgets::{compare_cells, show_group_scope_combo, GroupToolbarAction};
use crate::ui::workspace::{AppContext, NavTarget};
use crate::vfs::LayeredVfs;
use egui::{RichText, TextureHandle};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// Domain state for exploring Noita Lua spell actions and effects.
pub struct SpellDomain {
    pub search: String,
    pub match_child_components: bool,
    pub filters: Vec<SpellFilterRow>,
}

impl Default for SpellDomain {
    fn default() -> Self {
        Self {
            search: String::new(),
            match_child_components: true,
            filters: vec![SpellFilterRow::default()],
        }
    }
}

/// Standalone Spells explorer workspace tab.
pub type SpellsTab = ExplorerTab<SpellDomain>;

fn spell_title(sp: &IndexedSpell) -> &str {
    sp.display_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| sp.name_key.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or(&sp.action_id)
}

fn persist_spell_groups(
    groups: BTreeMap<String, BTreeSet<String>>,
    ctx: &mut AppContext<'_>,
) {
    let _ = sync_spell_groups_to_sqlite(&ctx.config.db_output_path, &groups);
    ctx.updated_spell_groups = Some(groups);
}

fn render_entity_link_row(
    ui: &mut egui::Ui,
    prefix: &str,
    entity_path: &str,
    suffix: &str,
    index: &NoitaIndex,
    vfs: Option<&LayeredVfs>,
    nav_requests: &mut Vec<NavTarget>,
    include_display_name: bool,
) {
    let norm = entity_path.replace('\\', "/");
    let norm_key = norm.trim_start_matches("./").trim_start_matches('/');
    if let Some(idx) = index.lookup_entity_idx(norm_key) {
        let ent = &index.entities[idx];
        let name_hint = if include_display_name {
            ent.display_name.as_deref().unwrap_or("")
        } else {
            ""
        };
        let label = if name_hint.is_empty() {
            format!("{prefix} -> {entity_path}{suffix}")
        } else {
            format!("{prefix} -> {name_hint} ({entity_path}){suffix}")
        };
        if ui.link(RichText::new(label).color(theme::cyan())).clicked() {
            nav_requests.push(NavTarget::Entity {
                entity_key: ent.entity_key.clone(),
                highlight_component: None,
                highlight_attr: None,
            });
        }
    } else if vfs.and_then(|v| v.resolve_virtual(norm_key)).is_some() {
        ui.label(format!("{prefix} -> {entity_path}{suffix}"));
    } else {
        ui.label(
            RichText::new(format!("{prefix} -> {entity_path}{suffix} (missing)")).color(theme::red()),
        );
    }
}

impl ExplorerDomain for SpellDomain {
    const ID: &'static str = "spells";
    const TITLE: &'static str = "Spells";
    const ADV_DOCK_ID: &'static str = "spells_adv_dock";
    const ITEM_NOUN: &'static str = "spells";
    const ALL_GROUPS_LABEL: &'static str = "All spells";
    const NEW_GROUP_HINT: &'static str = "new spell group...";
    const ADV_QUERY_HINT: &'static str =
        "e.g. c:damage_projectile_add > add 0.2 AND ProjectileComponent:damage >= 0.5";
    const ADV_DOMAIN: QueryDomain = QueryDomain::Spells;
    const EXPORT_TARGET: ExportTarget = ExportTarget::Spells;
    const TABLE_COLUMNS: ExplorerTableColumns = ExplorerTableColumns {
        primary_header: "Spell",
        secondary_header: "Mana",
        primary_width: 220.0,
        primary_min_width: 120.0,
        secondary_width: 72.0,
        secondary_min_width: 52.0,
        secondary_remainder_when_empty: false,
        filter_col_width: 135.0,
        filter_col_min_width: 75.0,
    };

    fn sync_config(&mut self, config: &UserConfig) {
        self.match_child_components = config.match_child_components;
    }

    fn has_simple_filter(&self) -> bool {
        !self.search.trim().is_empty()
            || self.filters.iter().any(|f| {
                !f.key.trim().is_empty()
                    || !f.attr.trim().is_empty()
                    || !f.raw_value.trim().is_empty()
            })
    }

    fn query_signature(&self, mode: SearchUiMode) -> String {
        match mode {
            SearchUiMode::Simple => format!(
                "{}|{}|{:?}",
                self.search,
                self.match_child_components,
                self.filters
                    .iter()
                    .map(|f| format!("{}:{}:{}:{:?}:{}", f.source, f.key, f.attr, f.op, f.raw_value))
                    .collect::<Vec<_>>(),
            ),
            SearchUiMode::Advanced => format!("{}", self.match_child_components),
        }
    }

    fn execute_query(
        &self,
        index: &NoitaIndex,
        mode: SearchUiMode,
        active_group: Option<&str>,
        combinator: Combinator,
        parsed_adv: Option<&ParsedAdvQuery>,
    ) -> ExplorerQueryOutput {
        let (raw_rows, cols, warning) = match mode {
            SearchUiMode::Simple => {
                let (r, c) = query_spells(
                    index,
                    &self.search,
                    active_group,
                    &self.filters,
                    combinator,
                    self.match_child_components,
                );
                (r, c, None)
            }
            SearchUiMode::Advanced => {
                let parsed = parsed_adv.expect("parsed advanced query missing");
                evaluate_advanced_spells(index, parsed, active_group, self.match_child_components)
            }
        };
        ExplorerQueryOutput {
            rows: raw_rows
                .into_iter()
                .map(|(item_idx, matched_values)| QueryRow {
                    item_idx,
                    matched_values,
                })
                .collect(),
            active_columns: cols,
            parked_count: 0,
            status_warning: warning,
        }
    }

    fn compare_items(
        &self,
        index: &NoitaIndex,
        a: &QueryRow,
        b: &QueryRow,
        col: ExplorerSortCol,
        asc: bool,
    ) -> Ordering {
        let sa = &index.spells[a.item_idx];
        let sb = &index.spells[b.item_idx];
        let primary = match col {
            ExplorerSortCol::Primary => compare_cells(spell_title(sa), spell_title(sb), asc),
            ExplorerSortCol::Secondary => match (sa.mana, sb.mana) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(ma), Some(mb)) => {
                    let o = ma.total_cmp(&mb);
                    if asc { o } else { o.reverse() }
                }
            },
            ExplorerSortCol::FilterCol(cidx) => {
                let va = a.matched_values.get(cidx).map(String::as_str).unwrap_or("");
                let vb = b.matched_values.get(cidx).map(String::as_str).unwrap_or("");
                compare_cells(va, vb, asc)
            }
        };
        primary.then_with(|| sa.action_id.cmp(&sb.action_id))
    }

    fn groups<'a>(&self, index: &'a NoitaIndex) -> &'a BTreeMap<String, BTreeSet<String>> {
        &index.spell_groups
    }

    fn item_sprite(
        &self,
        ui_ctx: &egui::Context,
        index: &NoitaIndex,
        item_idx: usize,
        app_ctx: &mut AppContext<'_>,
    ) -> Option<TextureHandle> {
        let vfs = app_ctx.vfs?;
        let sp = &index.spells[item_idx];
        app_ctx.sprites.get_sprite(ui_ctx, vfs, &sp.sprite)
    }

    fn render_primary_cell(
        &self,
        ui: &mut egui::Ui,
        index: &NoitaIndex,
        item_idx: usize,
        selected: bool,
    ) {
        let sp = &index.spells[item_idx];
        let name = spell_title(sp);
        let label = if sp.source_origin == "vanilla" {
            format!("{name} ({})", sp.action_id)
        } else {
            format!("[{}] {name} ({})", sp.source_origin, sp.action_id)
        };
        let mut rt = RichText::new(label);
        if selected {
            rt = rt.strong().color(theme::gold());
        }
        ui.add(egui::Label::new(rt).selectable(false).truncate());
    }

    fn render_secondary_cell(&self, ui: &mut egui::Ui, index: &NoitaIndex, item_idx: usize) {
        let mana_str = index.spells[item_idx]
            .mana
            .map(|m| m.to_string())
            .unwrap_or_default();
        ui.add(
            egui::Label::new(RichText::new(mana_str).monospace())
                .selectable(false)
                .truncate(),
        );
    }

    fn item_is_selected(
        &self,
        index: &NoitaIndex,
        item_idx: usize,
        selected_key: Option<&str>,
    ) -> bool {
        selected_key == Some(index.spells[item_idx].action_id.as_str())
    }

    fn make_nav_target(&self, index: &NoitaIndex, item_idx: usize) -> NavTarget {
        NavTarget::Spell {
            action_id: index.spells[item_idx].action_id.clone(),
        }
    }

    fn matches_target(&self, target: &NavTarget) -> bool {
        matches!(target, NavTarget::Spell { .. })
    }

    fn on_navigate(
        &mut self,
        target: &NavTarget,
        _ctx: &mut AppContext<'_>,
        selected_key: &mut Option<String>,
    ) {
        if let NavTarget::Spell { action_id } = target {
            *selected_key = Some(action_id.clone());
        }
    }

    fn format_tab_title(&self, selected_key: Option<&str>) -> String {
        if let Some(id) = selected_key {
            let truncated: String = id.chars().take(18).collect();
            format!("Spells · {truncated}")
        } else {
            "Spells".to_string()
        }
    }

    fn format_status_message(
        &self,
        _mode: SearchUiMode,
        matched_len: usize,
        _parked_count: usize,
        warning: Option<&str>,
    ) -> String {
        if let Some(w) = warning {
            w.to_string()
        } else {
            format!("{matched_len} spells matched")
        }
    }

    fn show_simple_bar(
        &mut self,
        ui: &mut egui::Ui,
        index: &NoitaIndex,
        ctx: &mut AppContext<'_>,
        state: &mut ExplorerState,
    ) {
        ui.horizontal(|ui| {
            ui.label("Search Spells:");
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("action id, display name, or description...")
                    .desired_width(220.0),
            );
            if state.focus_search_requested {
                resp.request_focus();
                state.focus_search_requested = false;
            }

            show_group_scope_combo(
                ui,
                "spell_group_scope",
                &index.spell_groups,
                Self::ALL_GROUPS_LABEL,
                &mut state.active_group,
            );

            if ui
                .checkbox(&mut self.match_child_components, "Match child components")
                .on_hover_text(
                    "Also match components attached to child entities of entities created by a spell.",
                )
                .changed()
            {
                ctx.config.match_child_components = self.match_child_components;
                ctx.config.save();
            }

            if ui
                .button(format!("Combine: {}", state.combinator.label()))
                .clicked()
            {
                state.combinator = state.combinator.next();
            }
            if ui.button("+ Filter").clicked() {
                self.filters.push(SpellFilterRow::default());
            }
            if ui.button("Clear").clicked() {
                self.search.clear();
                state.active_group = None;
                self.clear_simple_filters();
            }
        });

        ui.add_space(4.0);
        let sources = [
            "spell",
            "c",
            "shot_effects",
            "global",
            "effect",
            "projectile",
            "extra_entity",
            "component",
        ];
        let mut remove_idx: Option<usize> = None;
        for (i, row) in self.filters.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt(("spell_src", i))
                    .selected_text(&row.source)
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for s in sources {
                            if ui.selectable_label(row.source == s, s).clicked() && row.source != s
                            {
                                let was_comp = row.source == "component";
                                row.source = s.to_string();
                                if s == "component" || was_comp {
                                    row.key.clear();
                                    row.attr.clear();
                                }
                                if matches!(s, "projectile" | "extra_entity" | "effect") {
                                    row.op = FilterOp::Contains;
                                } else if matches!(s, "c" | "shot_effects" | "global" | "component")
                                    && row.op == FilterOp::Contains
                                {
                                    row.op = FilterOp::Eq;
                                }
                            }
                        }
                    });
                if row.source == "component" {
                    egui::ComboBox::from_id_salt(("spell_comp_pick", i))
                        .selected_text(if row.key.is_empty() {
                            "Component..."
                        } else {
                            &row.key
                        })
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for ctype in &index.all_component_types {
                                if ui.selectable_label(row.key == *ctype, ctype).clicked() {
                                    row.key = ctype.clone();
                                    row.attr.clear();
                                }
                            }
                        });
                    let attr_list = index
                        .attrs_by_component
                        .get(&row.key)
                        .map(|v| v.as_slice())
                        .unwrap_or(&[]);
                    egui::ComboBox::from_id_salt(("spell_comp_attr_pick", i))
                        .selected_text(if row.attr.is_empty() {
                            "(any / exists)"
                        } else {
                            &row.attr
                        })
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(row.attr.is_empty(), "(any / exists)")
                                .clicked()
                            {
                                row.attr.clear();
                            }
                            for attr in attr_list {
                                if ui.selectable_label(row.attr == *attr, attr).clicked() {
                                    row.attr = attr.clone();
                                    let is_text = attr == META_TAGS
                                        || ctx
                                            .docs
                                            .get(&row.key)
                                            .and_then(|d| d.leaves.get(attr))
                                            .map(|l| l.sql_type == SqlType::Text)
                                            .unwrap_or(false);
                                    if is_text {
                                        row.op = FilterOp::Contains;
                                    } else if row.op == FilterOp::Contains {
                                        row.op = FilterOp::Eq;
                                    }
                                }
                            }
                        });
                } else {
                    let key_resp = ui.add(
                        egui::TextEdit::singleline(&mut row.key)
                            .hint_text("key (e.g. screenshake, mana, entity_file)")
                            .desired_width(210.0),
                    );
                    if key_resp.changed() && row.source == "spell" {
                        let k = row.key.trim().to_ascii_lowercase();
                        if matches!(
                            k.as_str(),
                            "id" | "name"
                                | "description"
                                | "type"
                                | "sprite"
                                | "spawn_level"
                                | "spawn_probability"
                                | "author"
                        ) {
                            row.op = FilterOp::Contains;
                        } else if matches!(k.as_str(), "mana" | "price" | "max_uses")
                            && row.op == FilterOp::Contains
                        {
                            row.op = FilterOp::Eq;
                        }
                    }
                }
                egui::ComboBox::from_id_salt(("spell_op", i))
                    .selected_text(row.op.label())
                    .width(75.0)
                    .show_ui(ui, |ui| {
                        for op in FilterOp::ALL {
                            if ui.selectable_label(row.op == op, op.label()).clicked() {
                                row.op = op;
                            }
                        }
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut row.raw_value)
                        .hint_text(if row.source == "component" {
                            "value or \"\" for empty"
                        } else {
                            "value or empty to check touched"
                        })
                        .desired_width(160.0),
                );
                if ui.button("×").clicked() {
                    remove_idx = Some(i);
                }
            });
        }
        if let Some(idx) = remove_idx {
            if self.filters.len() > 1 {
                self.filters.remove(idx);
            } else {
                self.filters[0] = SpellFilterRow::default();
            }
        }
    }

    fn show_adv_scope_extras(&mut self, ui: &mut egui::Ui, ctx: &mut AppContext<'_>) {
        if ui
            .checkbox(&mut self.match_child_components, "Match child components")
            .on_hover_text(
                "Also match components attached to child entities of entities created by a spell.",
            )
            .changed()
        {
            ctx.config.match_child_components = self.match_child_components;
            ctx.config.save();
        }
    }

    fn clear_simple_filters(&mut self) {
        self.filters = vec![SpellFilterRow::default()];
    }

    fn handle_simple_action(&mut self, action: AppAction, ctx: &mut AppContext<'_>) -> bool {
        match action {
            AppAction::AddFilterRow => {
                if ctx.config.search_ui_mode == SearchUiMode::Simple {
                    self.filters.push(SpellFilterRow::default());
                    return true;
                }
            }
            AppAction::RemoveFilterRow => {
                if ctx.config.search_ui_mode == SearchUiMode::Simple && self.filters.len() > 1 {
                    self.filters.pop();
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    fn apply_group_action(
        &mut self,
        action: GroupToolbarAction,
        index: &NoitaIndex,
        rows: &[QueryRow],
        active_group: &mut Option<String>,
        _target_group: &mut Option<String>,
        ctx: &mut AppContext<'_>,
    ) -> bool {
        match action {
            GroupToolbarAction::AddResults(gname) => {
                let mut groups = index.spell_groups.clone();
                let set = groups.entry(gname.clone()).or_insert_with(BTreeSet::new);
                let mut added = 0usize;
                for r in rows {
                    if set.insert(index.spells[r.item_idx].action_id.clone()) {
                        added += 1;
                    }
                }
                persist_spell_groups(groups, ctx);
                ctx.status_message = Some(format!(
                    "Added {} spells ({added} new) to spell group '{gname}'",
                    rows.len()
                ));
                true
            }
            GroupToolbarAction::RemoveResults(gname) => {
                let mut groups = index.spell_groups.clone();
                let mut removed = 0usize;
                if let Some(set) = groups.get_mut(&gname) {
                    for r in rows {
                        if set.remove(&index.spells[r.item_idx].action_id) {
                            removed += 1;
                        }
                    }
                }
                persist_spell_groups(groups, ctx);
                ctx.status_message = Some(format!(
                    "Removed {removed} spells from spell group '{gname}'"
                ));
                true
            }
            GroupToolbarAction::DeleteGroup(gname) => {
                let mut groups = index.spell_groups.clone();
                groups.remove(&gname);
                if active_group.as_deref() == Some(gname.as_str()) {
                    *active_group = None;
                }
                persist_spell_groups(groups, ctx);
                ctx.status_message = Some(format!("Deleted spell group '{gname}'"));
                true
            }
            GroupToolbarAction::CreateFromResults(gname) => {
                let mut groups = index.spell_groups.clone();
                let set = groups.entry(gname.clone()).or_insert_with(BTreeSet::new);
                for r in rows {
                    set.insert(index.spells[r.item_idx].action_id.clone());
                }
                persist_spell_groups(groups, ctx);
                ctx.status_message = Some(format!(
                    "Created spell group '{gname}' with {} spells",
                    rows.len()
                ));
                true
            }
        }
    }

    fn show_inspector(
        &mut self,
        ui: &mut egui::Ui,
        index: &NoitaIndex,
        ctx: &mut AppContext<'_>,
        state: &mut ExplorerState,
    ) {
        let Some(ref sel_id) = state.selected_key else {
            ui.label(
                "Select a spell to inspect its properties, action effects, and spawned entities.",
            );
            return;
        };
        let Some(sp) = index.spells.iter().find(|s| &s.action_id == sel_id) else {
            ui.label("Spell not found.");
            return;
        };

        let show_sprites = !ctx.config.disable_sprites;
        ui.horizontal(|ui| {
            if show_sprites {
                if let Some(vfs) = ctx.vfs {
                    if let Some(tex) = ctx.sprites.get_sprite(ui.ctx(), vfs, &sp.sprite) {
                        ui.image((tex.id(), fit_sprite_size(&tex, 48.0)));
                    }
                }
            }
            ui.vertical(|ui| {
                ui.set_max_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new(spell_title(sp)).heading()).wrap());
                let subtitle = if sp.spell_type.is_empty() {
                    format!("{} · {}", sp.action_id, sp.source_origin)
                } else {
                    format!("{} · {} · {}", sp.action_id, sp.spell_type, sp.source_origin)
                };
                ui.add(
                    egui::Label::new(RichText::new(subtitle).monospace().weak()).wrap(),
                );
                if let Some(ref desc) = sp.description {
                    ui.add(egui::Label::new(desc).wrap());
                }
            });
        });

        ui.separator();
        egui::ScrollArea::both()
            .id_salt("spell_detail_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.strong("Properties");
                egui::Grid::new("spell_props_grid")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        for (k, v) in &sp.properties {
                            ui.label(RichText::new(k).monospace());
                            ui.label(RichText::new(v).monospace());
                            ui.end_row();
                        }
                        if !sp.related_projectiles.is_empty() {
                            ui.label(RichText::new("related_projectiles").monospace());
                            let formatted = sp
                                .related_projectiles
                                .iter()
                                .map(|(f, c)| match c {
                                    Some(n) => format!("{f} (×{n})"),
                                    None => f.clone(),
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            ui.label(RichText::new(formatted).monospace());
                            ui.end_row();
                        }
                        if !sp.related_extra_entities.is_empty() {
                            ui.label(RichText::new("related_extra_entities").monospace());
                            ui.label(
                                RichText::new(sp.related_extra_entities.join(", ")).monospace(),
                            );
                            ui.end_row();
                        }
                    });

                ui.add_space(8.0);
                ui.strong("Action Effects (source order)");
                egui::Grid::new("spell_eff_grid")
                    .num_columns(4)
                    .striped(true)
                    .show(ui, |ui| {
                        for eff in &sp.effects {
                            ui.label(RichText::new(format!("{}.{}", eff.scope, eff.key)).monospace());
                            ui.label(RichText::new(&eff.op).monospace());
                            let val = eff
                                .value_num
                                .map(|n| n.to_string())
                                .or_else(|| eff.value_text.clone())
                                .unwrap_or_default();
                            ui.label(RichText::new(val).monospace());
                            ui.label(if eff.conditional { "if/loop" } else { "" });
                            ui.end_row();
                        }
                    });

                if !sp.projectiles.is_empty()
                    || !sp.extra_entities.is_empty()
                    || !sp.related_projectiles.is_empty()
                    || !sp.related_extra_entities.is_empty()
                {
                    ui.add_space(8.0);
                    ui.strong("Spawned & Related Entities");
                    for link in &sp.projectiles {
                        if let Some(ref f) = link.entity_file {
                            render_entity_link_row(
                                ui,
                                &link.kind,
                                f,
                                "",
                                index,
                                ctx.vfs,
                                &mut ctx.nav_requests,
                                true,
                            );
                        } else {
                            ui.label(format!("{}: {}", link.kind, link.expression));
                        }
                    }
                    for (rel_f, count_opt) in &sp.related_projectiles {
                        let count_note = match count_opt {
                            Some(n) => format!(" ×{n}"),
                            None => String::new(),
                        };
                        render_entity_link_row(
                            ui,
                            "related_projectile",
                            rel_f,
                            &count_note,
                            index,
                            ctx.vfs,
                            &mut ctx.nav_requests,
                            false,
                        );
                    }
                    for ex in sp.extra_entities.iter().chain(sp.related_extra_entities.iter()) {
                        render_entity_link_row(
                            ui,
                            "extra_entity",
                            ex,
                            "",
                            index,
                            ctx.vfs,
                            &mut ctx.nav_requests,
                            false,
                        );
                    }
                }
            });
    }

    fn make_export_source<'a>(rows: &'a [QueryRow], cols: &'a [String]) -> ExportSource<'a> {
        ExportSource::Spells { rows, cols }
    }
}
