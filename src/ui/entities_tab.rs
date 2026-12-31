//! Entities & Components explorer domain backed by [`ExplorerTab<EntityDomain>`].

use crate::adv_query::{evaluate_advanced_query, ParsedAdvQuery, QueryDomain};
use crate::comp_docs::{SqlType, META_ENABLED, META_TAGS};
use crate::config::{AppAction, SearchUiMode, UserConfig};
use crate::db::{sync_groups_to_sqlite, AttrValue, IndexedAttr, IndexedEntity, NoitaIndex};
use crate::entities::OriginKind;
use crate::export::{ExportSource, ExportTarget};
use crate::query::{
    query_entities, Combinator, EntityFilterRow, FilterOp, QueryRow,
};
use crate::ui::explorer::{
    ExplorerDomain, ExplorerQueryOutput, ExplorerSortCol, ExplorerState, ExplorerTab,
    ExplorerTableColumns,
};
use crate::ui::theme;
use crate::ui::widgets::{
    compare_cells, render_attr_name_with_doc, render_attr_value_ui, render_mono_hscroll_box,
    render_provenance_badge, show_group_scope_combo, AttrDocHover, GroupToolbarAction,
};
use crate::ui::workspace::{AppContext, NavTarget};
use egui::{RichText, TextureHandle};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// Active sub-view in the entity detail inspector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailTab {
    Components,
    ChildEntities,
}

/// Domain state and inspector controls for exploring Noita XML entities.
pub struct EntityDomain {
    pub search: String,
    pub tag_filter: String,
    pub include_children: bool,
    pub match_child_components: bool,
    pub filters: Vec<EntityFilterRow>,
    pub detail_tab: DetailTab,
    pub detail_search: String,
    pub detail_only_modified: bool,
    pub highlight_target: Option<(String, String)>,
    pub auto_expand_search: bool,
    pub collapse_all_requested: bool,
}

impl Default for EntityDomain {
    fn default() -> Self {
        Self {
            search: String::new(),
            tag_filter: String::new(),
            include_children: true,
            match_child_components: true,
            filters: vec![EntityFilterRow::default()],
            detail_tab: DetailTab::Components,
            detail_search: String::new(),
            detail_only_modified: false,
            highlight_target: None,
            auto_expand_search: false,
            collapse_all_requested: false,
        }
    }
}

/// Standalone Entities & Components workspace tab.
pub type EntitiesTab = ExplorerTab<EntityDomain>;

impl ExplorerTab<EntityDomain> {
    /// Creates an Entities tab initialized with persisted child-entity and child-component preferences.
    pub fn with_config(include_children: bool, match_child_components: bool) -> Self {
        Self::new(EntityDomain {
            include_children,
            match_child_components,
            ..Default::default()
        })
    }
}

fn entity_title(ent: &IndexedEntity) -> &str {
    ent.display_name
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&ent.name)
}

fn persist_entity_groups(
    index: &NoitaIndex,
    groups: BTreeMap<String, BTreeSet<String>>,
    ctx: &mut AppContext<'_>,
) {
    let _ = sync_groups_to_sqlite(
        &ctx.config.db_output_path,
        &groups,
        &index.entity_by_key,
        &index.entities,
    );
    ctx.updated_entity_groups = Some(groups);
}

impl ExplorerDomain for EntityDomain {
    const ID: &'static str = "entities";
    const TITLE: &'static str = "Entities";
    const ADV_DOCK_ID: &'static str = "entities_adv_dock";
    const ITEM_NOUN: &'static str = "entities";
    const ALL_GROUPS_LABEL: &'static str = "All entities";
    const NEW_GROUP_HINT: &'static str = "new group name...";
    const ADV_QUERY_HINT: &'static str = "e.g. ProjectileComponent:damage > 1 AND NOT tag: player";
    const ADV_DOMAIN: QueryDomain = QueryDomain::Entities;
    const EXPORT_TARGET: ExportTarget = ExportTarget::Entities;
    const TABLE_COLUMNS: ExplorerTableColumns = ExplorerTableColumns {
        primary_header: "Entity name",
        secondary_header: "File",
        primary_width: 190.0,
        primary_min_width: 110.0,
        secondary_width: 210.0,
        secondary_min_width: 160.0,
        secondary_remainder_when_empty: true,
        filter_col_width: 145.0,
        filter_col_min_width: 80.0,
    };

    fn sync_config(&mut self, config: &UserConfig) {
        self.match_child_components = config.match_child_components;
    }

    fn has_simple_filter(&self) -> bool {
        !self.search.trim().is_empty()
            || !self.tag_filter.trim().is_empty()
            || self
                .filters
                .iter()
                .any(|f| !f.component.trim().is_empty() || !f.raw_value.trim().is_empty())
    }

    fn query_signature(&self, mode: SearchUiMode) -> String {
        match mode {
            SearchUiMode::Simple => format!(
                "{}|{}|{}|{}|{:?}",
                self.search,
                self.tag_filter,
                self.include_children,
                self.match_child_components,
                self.filters
                    .iter()
                    .map(|f| format!(
                        "{}:{}:{}:{:?}:{}",
                        f.component, f.instance_num, f.attribute, f.op, f.raw_value
                    ))
                    .collect::<Vec<_>>(),
            ),
            SearchUiMode::Advanced => {
                format!("{}|{}", self.include_children, self.match_child_components)
            }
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
        let out = match mode {
            SearchUiMode::Simple => query_entities(
                index,
                &self.search,
                &self.tag_filter,
                active_group,
                &self.filters,
                combinator,
                self.include_children,
                self.match_child_components,
            ),
            SearchUiMode::Advanced => {
                let parsed = parsed_adv.expect("parsed advanced query missing");
                evaluate_advanced_query(
                    index,
                    parsed,
                    active_group,
                    self.include_children,
                    self.match_child_components,
                )
            }
        };
        ExplorerQueryOutput {
            rows: out.rows.into_iter().map(QueryRow::from).collect(),
            active_columns: out.active_columns,
            parked_count: out.parked_count,
            status_warning: out.status_warning,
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
        let ea = &index.entities[a.item_idx];
        let eb = &index.entities[b.item_idx];
        let primary = match col {
            ExplorerSortCol::Primary => compare_cells(entity_title(ea), entity_title(eb), asc),
            ExplorerSortCol::Secondary => compare_cells(&ea.entity_key, &eb.entity_key, asc),
            ExplorerSortCol::FilterCol(cidx) => {
                let va = a.matched_values.get(cidx).map(String::as_str).unwrap_or("");
                let vb = b.matched_values.get(cidx).map(String::as_str).unwrap_or("");
                compare_cells(va, vb, asc)
            }
        };
        primary.then_with(|| ea.entity_key.cmp(&eb.entity_key))
    }

    fn groups<'a>(&self, index: &'a NoitaIndex) -> &'a BTreeMap<String, BTreeSet<String>> {
        &index.groups
    }

    fn item_sprite(
        &self,
        ui_ctx: &egui::Context,
        index: &NoitaIndex,
        item_idx: usize,
        app_ctx: &mut AppContext<'_>,
    ) -> Option<TextureHandle> {
        let ent = &index.entities[item_idx];
        app_ctx.sprites.get_entity_sprite(ui_ctx, app_ctx.vfs, ent)
    }

    fn render_primary_cell(
        &self,
        ui: &mut egui::Ui,
        index: &NoitaIndex,
        item_idx: usize,
        selected: bool,
    ) {
        let ent = &index.entities[item_idx];
        let title = entity_title(ent);
        let child_note = if ent.is_child {
            format!(
                " [child of {}]",
                ent.parent_entity_name.as_deref().unwrap_or("parent")
            )
        } else {
            String::new()
        };
        let text = if ent.source_origin == "vanilla" {
            format!("{title}{child_note}")
        } else {
            format!("[{}] {title}{child_note}", ent.source_origin)
        };
        let mut rt = RichText::new(text);
        if selected {
            rt = rt.strong().color(theme::gold());
        }
        ui.add(egui::Label::new(rt).selectable(false).truncate());
    }

    fn render_secondary_cell(&self, ui: &mut egui::Ui, index: &NoitaIndex, item_idx: usize) {
        let ent = &index.entities[item_idx];
        ui.add(
            egui::Label::new(RichText::new(&ent.entity_key).monospace().weak())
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
        selected_key == Some(index.entities[item_idx].entity_key.as_str())
    }

    fn make_nav_target(&self, index: &NoitaIndex, item_idx: usize) -> NavTarget {
        NavTarget::Entity {
            entity_key: index.entities[item_idx].entity_key.clone(),
            highlight_component: None,
            highlight_attr: None,
        }
    }

    fn matches_target(&self, target: &NavTarget) -> bool {
        matches!(target, NavTarget::Entity { .. })
    }

    fn on_navigate(
        &mut self,
        target: &NavTarget,
        ctx: &mut AppContext<'_>,
        selected_key: &mut Option<String>,
    ) {
        if let NavTarget::Entity {
            entity_key,
            highlight_component,
            highlight_attr,
        } = target
        {
            let resolved_key = if let Some(idx) = ctx.index.as_ref() {
                idx.lookup_entity_idx(entity_key)
                    .map(|i| idx.entities[i].entity_key.clone())
                    .unwrap_or_else(|| entity_key.clone())
            } else {
                entity_key.clone()
            };
            *selected_key = Some(resolved_key);
            self.detail_tab = DetailTab::Components;
            self.collapse_all_requested = false;
            self.auto_expand_search = !self.detail_search.trim().is_empty();
            self.highlight_target = match (highlight_component, highlight_attr) {
                (Some(c), Some(a)) => Some((c.clone(), a.clone())),
                _ => None,
            };
        }
    }

    fn format_tab_title(&self, selected_key: Option<&str>) -> String {
        if let Some(key) = selected_key {
            let short = key
                .rsplit('/')
                .next()
                .unwrap_or(key)
                .strip_suffix(".xml")
                .unwrap_or_else(|| key.rsplit('/').next().unwrap_or(key));
            let truncated: String = short.chars().take(18).collect();
            format!("Entities · {truncated}")
        } else {
            "Entities".to_string()
        }
    }

    fn format_status_message(
        &self,
        mode: SearchUiMode,
        matched_len: usize,
        parked_count: usize,
        warning: Option<&str>,
    ) -> String {
        if let Some(w) = warning {
            w.to_string()
        } else {
            match mode {
                SearchUiMode::Simple => {
                    format!("{matched_len} entities matched ({parked_count} parked filter row(s))")
                }
                SearchUiMode::Advanced => format!("{matched_len} entities matched"),
            }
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
            ui.label("Search:");
            let resp = ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("name, display name, description, or file...")
                    .desired_width(220.0),
            );
            if state.focus_search_requested {
                resp.request_focus();
                state.focus_search_requested = false;
            }

            ui.label("Tag:");
            ui.add(
                egui::TextEdit::singleline(&mut self.tag_filter)
                    .hint_text("e.g. enemy, mortal")
                    .desired_width(130.0),
            );

            show_group_scope_combo(
                ui,
                "entity_group_scope",
                &index.groups,
                Self::ALL_GROUPS_LABEL,
                &mut state.active_group,
            );

            if ui
                .checkbox(&mut self.include_children, "Include child entities")
                .changed()
            {
                ctx.config.include_child_entities = self.include_children;
                ctx.config.save();
            }

            if ui
                .checkbox(&mut self.match_child_components, "Match child components")
                .on_hover_text(
                    "Also show parent entities when searching for components attached to their child entities.",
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
                self.filters.push(EntityFilterRow::default());
            }
            if ui.button("Clear").clicked() {
                self.search.clear();
                self.tag_filter.clear();
                state.active_group = None;
                self.clear_simple_filters();
            }
        });

        ui.add_space(4.0);

        let mut remove_idx: Option<usize> = None;
        for (i, row) in self.filters.iter_mut().enumerate() {
            let parked = row.is_parked();
            let frame = if parked {
                egui::Frame::new()
                    .fill(theme::subpanel_bg())
                    .stroke(egui::Stroke::new(1.0_f32, theme::red()))
                    .corner_radius(4_u8)
                    .inner_margin(4.0)
            } else {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 2))
            };
            frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt(("comp_pick", i))
                        .selected_text(if row.component.is_empty() {
                            "Component..."
                        } else {
                            &row.component
                        })
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            for ctype in &index.all_component_types {
                                if ui.selectable_label(row.component == *ctype, ctype).clicked() {
                                    row.component = ctype.clone();
                                    row.attribute.clear();
                                }
                            }
                        });

                    ui.add(
                        egui::DragValue::new(&mut row.instance_num)
                            .range(1..=32)
                            .prefix("#"),
                    );

                    let attr_list = index
                        .attrs_by_component
                        .get(&row.component)
                        .map(|v| v.as_slice())
                        .unwrap_or(&[]);
                    egui::ComboBox::from_id_salt(("attr_pick", i))
                        .selected_text(if row.attribute.is_empty() {
                            "(any / exists)"
                        } else {
                            &row.attribute
                        })
                        .width(210.0)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(row.attribute.is_empty(), "(any / exists)")
                                .clicked()
                            {
                                row.attribute.clear();
                            }
                            for attr in attr_list {
                                if ui.selectable_label(row.attribute == *attr, attr).clicked() {
                                    row.attribute = attr.clone();
                                    let is_text = attr == META_TAGS
                                        || ctx
                                            .docs
                                            .get(&row.component)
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

                    egui::ComboBox::from_id_salt(("op_pick", i))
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
                            .hint_text("value or \"\" for empty")
                            .desired_width(150.0),
                    );

                    if ui.button("×").clicked() {
                        remove_idx = Some(i);
                    }
                });
            });
        }
        if let Some(idx) = remove_idx {
            if self.filters.len() > 1 {
                self.filters.remove(idx);
            } else {
                self.filters[0] = EntityFilterRow::default();
            }
        }
    }

    fn show_adv_scope_extras(&mut self, ui: &mut egui::Ui, ctx: &mut AppContext<'_>) {
        if ui
            .checkbox(&mut self.include_children, "Include child entities")
            .changed()
        {
            ctx.config.include_child_entities = self.include_children;
            ctx.config.save();
        }
        if ui
            .checkbox(&mut self.match_child_components, "Match child components")
            .on_hover_text(
                "Also show parent entities when searching for components attached to their child entities.",
            )
            .changed()
        {
            ctx.config.match_child_components = self.match_child_components;
            ctx.config.save();
        }
    }

    fn clear_simple_filters(&mut self) {
        self.filters = vec![EntityFilterRow::default()];
    }

    fn handle_simple_action(&mut self, action: AppAction, ctx: &mut AppContext<'_>) -> bool {
        match action {
            AppAction::AddFilterRow => {
                if ctx.config.search_ui_mode == SearchUiMode::Simple {
                    self.filters.push(EntityFilterRow::default());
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
                let mut groups = index.groups.clone();
                let set = groups.entry(gname.clone()).or_insert_with(BTreeSet::new);
                let mut added = 0usize;
                for r in rows {
                    if set.insert(index.entities[r.item_idx].entity_key.clone()) {
                        added += 1;
                    }
                }
                persist_entity_groups(index, groups, ctx);
                ctx.status_message = Some(format!(
                    "Added {} entities ({added} new) to group '{gname}'",
                    rows.len()
                ));
                true
            }
            GroupToolbarAction::RemoveResults(gname) => {
                let mut groups = index.groups.clone();
                let mut removed = 0usize;
                if let Some(set) = groups.get_mut(&gname) {
                    for r in rows {
                        if set.remove(&index.entities[r.item_idx].entity_key) {
                            removed += 1;
                        }
                    }
                }
                persist_entity_groups(index, groups, ctx);
                ctx.status_message = Some(format!(
                    "Removed {removed} entities from group '{gname}'"
                ));
                true
            }
            GroupToolbarAction::DeleteGroup(gname) => {
                let mut groups = index.groups.clone();
                groups.remove(&gname);
                if active_group.as_deref() == Some(gname.as_str()) {
                    *active_group = None;
                }
                persist_entity_groups(index, groups, ctx);
                ctx.status_message = Some(format!("Deleted entity group '{gname}'"));
                true
            }
            GroupToolbarAction::CreateFromResults(gname) => {
                let mut groups = index.groups.clone();
                let set = groups.entry(gname.clone()).or_insert_with(BTreeSet::new);
                for r in rows {
                    set.insert(index.entities[r.item_idx].entity_key.clone());
                }
                persist_entity_groups(index, groups, ctx);
                ctx.status_message = Some(format!(
                    "Created entity group '{gname}' with {} results",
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
        let Some(ref sel_key) = state.selected_key.clone() else {
            ui.label("Select an entity on the left to inspect its components and inheritance.");
            return;
        };
        let Some(e_idx) = index.lookup_entity_idx(sel_key) else {
            ui.label("Selected entity not found in current index.");
            return;
        };
        let ent = &index.entities[e_idx];
        let show_sprites = !ctx.config.disable_sprites;

        ui.horizontal(|ui| {
            if show_sprites {
                if let Some(tex) = ctx.sprites.get_entity_sprite(ui.ctx(), ctx.vfs, ent) {
                    ui.image((
                        tex.id(),
                        crate::sprites::fit_sprite_size(&tex, 48.0),
                    ));
                }
            }
            ui.vertical(|ui| {
                ui.set_max_width(ui.available_width());
                ui.add(egui::Label::new(RichText::new(entity_title(ent)).heading()).wrap());
                let key_w = ui.available_width().max(80.0);
                render_mono_hscroll_box(ui, "entity_header_key_scroll", &ent.entity_key, key_w, false);
                if let Some(ref desc) = ent.description {
                    ui.add(egui::Label::new(desc).wrap());
                }
                if !ent.tags.is_empty() {
                    ui.add(egui::Label::new(format!("Tags: {}", ent.tags.join(", "))).wrap());
                }
            });
        });

        if let Some(ref parent_key) = ent.parent_entity_key {
            ui.horizontal_wrapped(|ui| {
                ui.label("Child of:");
                let parent_label = ent.parent_entity_name.as_deref().unwrap_or(parent_key.as_str());
                if ui
                    .link(RichText::new(format!("{parent_label} ({parent_key})")).color(theme::cyan()))
                    .clicked()
                {
                    ctx.nav_requests.push(NavTarget::Entity {
                        entity_key: parent_key.clone(),
                        highlight_component: None,
                        highlight_attr: None,
                    });
                }
            });
        }

        if !ent.bases.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("Inherits from:");
                for (base_file, found) in &ent.bases {
                    if *found {
                        if ui
                            .link(RichText::new(base_file).color(theme::cyan()))
                            .clicked()
                        {
                            ctx.nav_requests.push(NavTarget::Entity {
                                entity_key: base_file.clone(),
                                highlight_component: None,
                                highlight_attr: None,
                            });
                        }
                    } else {
                        ui.label(RichText::new(format!("{base_file} (missing)")).color(theme::red()));
                    }
                }
            });
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .selectable_label(
                    self.detail_tab == DetailTab::Components,
                    format!("Components ({})", ent.components.len()),
                )
                .clicked()
            {
                self.detail_tab = DetailTab::Components;
            }
            if ui
                .selectable_label(
                    self.detail_tab == DetailTab::ChildEntities,
                    format!("Child Entities ({})", ent.child_keys.len()),
                )
                .clicked()
            {
                self.detail_tab = DetailTab::ChildEntities;
            }
        });
        ui.separator();

        if self.detail_tab == DetailTab::ChildEntities {
            egui::ScrollArea::vertical()
                .id_salt("entity_children_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if ent.child_keys.is_empty() {
                        ui.label("This entity has no child entities.");
                        return;
                    }
                    for ckey in &ent.child_keys {
                        if let Some(&c_idx) = index.entity_by_key.get(ckey) {
                            let child = &index.entities[c_idx];
                            egui::Frame::new()
                                .fill(theme::subpanel_bg())
                                .stroke(egui::Stroke::new(1.0_f32, theme::border_subtle()))
                                .corner_radius(4_u8)
                                .inner_margin(8.0)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        if ui
                                            .link(
                                                RichText::new(entity_title(child))
                                                    .strong()
                                                    .color(theme::cyan()),
                                            )
                                            .clicked()
                                        {
                                            ctx.nav_requests.push(NavTarget::Entity {
                                                entity_key: child.entity_key.clone(),
                                                highlight_component: None,
                                                highlight_attr: None,
                                            });
                                        }
                                        ui.label(
                                            RichText::new(&child.entity_key).monospace().weak(),
                                        );
                                    });
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "{} components",
                                                child.components.len()
                                            ))
                                            .small()
                                            .weak(),
                                        );
                                        if child.defined_in != child.source_file {
                                            ui.label(
                                                RichText::new(format!(
                                                    "· defined in {}",
                                                    child.defined_in
                                                ))
                                                .small()
                                                .weak(),
                                            );
                                        }
                                        if !child.tags.is_empty() {
                                            ui.label(
                                                RichText::new(format!(
                                                    "· tags: {}",
                                                    child.tags.join(", ")
                                                ))
                                                .small()
                                                .weak(),
                                            );
                                        }
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    }
                });
            return;
        }

        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.new_group_name)
                    .hint_text("group name...")
                    .desired_width(140.0),
            );
            let typed_group = state.new_group_name.trim().to_string();
            if ui
                .add_enabled(
                    !typed_group.is_empty(),
                    egui::Button::new("Add Entity to Group"),
                )
                .clicked()
            {
                let mut groups = index.groups.clone();
                groups
                    .entry(typed_group.clone())
                    .or_insert_with(BTreeSet::new)
                    .insert(ent.entity_key.clone());
                persist_entity_groups(index, groups, ctx);
                state.target_group = Some(typed_group.clone());
                state.invalidate_cache();
                ctx.status_message = Some(format!(
                    "Added {} to group '{}'",
                    ent.entity_key, typed_group
                ));
            }
            let in_typed_group = !typed_group.is_empty()
                && index
                    .groups
                    .get(&typed_group)
                    .map(|members| members.contains(&ent.entity_key))
                    .unwrap_or(false);
            if ui
                .add_enabled(in_typed_group, egui::Button::new("Remove Entity from Group"))
                .on_hover_text("Remove this entity from the typed group")
                .clicked()
            {
                let mut groups = index.groups.clone();
                if let Some(members) = groups.get_mut(&typed_group) {
                    members.remove(&ent.entity_key);
                }
                persist_entity_groups(index, groups, ctx);
                state.invalidate_cache();
                ctx.status_message = Some(format!(
                    "Removed {} from group '{}'",
                    ent.entity_key, typed_group
                ));
            }
        });

        let member_groups: Vec<String> = index
            .groups
            .iter()
            .filter_map(|(gname, members)| {
                members
                    .contains(&ent.entity_key)
                    .then(|| gname.clone())
            })
            .collect();
        if !member_groups.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Groups:").small().weak());
                for gname in member_groups {
                    if ui
                        .small_button(format!("{gname} ×"))
                        .on_hover_text(format!("Remove this entity from group '{gname}'"))
                        .clicked()
                    {
                        let mut groups = index.groups.clone();
                        if let Some(members) = groups.get_mut(&gname) {
                            members.remove(&ent.entity_key);
                        }
                        persist_entity_groups(index, groups, ctx);
                        state.invalidate_cache();
                        ctx.status_message = Some(format!(
                            "Removed {} from group '{}'",
                            ent.entity_key, gname
                        ));
                    }
                }
            });
        }

        ui.add_space(4.0);

        ui.horizontal_wrapped(|ui| {
            ui.label("Find in entity:");
            let search_resp = ui.add(
                egui::TextEdit::singleline(&mut self.detail_search)
                    .hint_text("component, attribute, or value...")
                    .desired_width(210.0),
            );
            if search_resp.changed() {
                self.auto_expand_search = !self.detail_search.trim().is_empty();
            }
            ui.checkbox(&mut self.detail_only_modified, "Non-default only");
            if !self.detail_search.is_empty() && ui.button("Clear").clicked() {
                self.detail_search.clear();
                self.auto_expand_search = false;
            }
            if ui
                .add_enabled(!ent.components.is_empty(), egui::Button::new("Collapse all"))
                .on_hover_text("Collapse all expanded components")
                .clicked()
            {
                self.collapse_all_requested = true;
                self.auto_expand_search = false;
                self.highlight_target = None;
            }
        });

        ui.separator();

        let dq = self.detail_search.trim().to_lowercase();
        let collapse_all = self.collapse_all_requested;
        self.collapse_all_requested = false;

        egui::ScrollArea::both()
            .id_salt("entity_detail_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for comp in &ent.components {
                    let comp_name_match =
                        dq.is_empty() || comp.comp_type.to_lowercase().contains(&dq);

                    let (en_file, en_kind) = comp.enabled_prov.clone().unwrap_or_else(|| {
                        (
                            ent.source_file.clone(),
                            if comp.enabled.is_some() {
                                OriginKind::Local
                            } else {
                                OriginKind::Inherited
                            },
                        )
                    });
                    let enabled_attr = IndexedAttr {
                        path: META_ENABLED.to_string(),
                        value: AttrValue::Int(comp.enabled.unwrap_or(1)),
                        origin_file: en_file,
                        origin_kind: en_kind,
                        is_default: comp.enabled_prov.is_none() && comp.enabled != Some(0),
                    };
                    let (tg_file, tg_kind) = comp.tags_prov.clone().unwrap_or_else(|| {
                        (
                            ent.source_file.clone(),
                            if comp
                                .tags
                                .as_deref()
                                .map(|s| !s.is_empty())
                                .unwrap_or(false)
                            {
                                OriginKind::Local
                            } else {
                                OriginKind::Inherited
                            },
                        )
                    });
                    let tags_attr = IndexedAttr {
                        path: META_TAGS.to_string(),
                        value: comp
                            .tags
                            .as_ref()
                            .map(|s| AttrValue::Text(s.clone()))
                            .unwrap_or(AttrValue::Empty),
                        origin_file: tg_file,
                        origin_kind: tg_kind,
                        is_default: comp.tags_prov.is_none()
                            && comp.tags.as_deref().unwrap_or("").is_empty(),
                    };

                    let visible_attrs: Vec<&IndexedAttr> = [&enabled_attr, &tags_attr]
                        .into_iter()
                        .chain(comp.attrs.iter())
                        .filter(|a| {
                            if self.detail_only_modified && a.is_default {
                                return false;
                            }
                            if dq.is_empty() || comp_name_match {
                                return true;
                            }
                            a.path.to_lowercase().contains(&dq)
                                || a.value.display_str().to_lowercase().contains(&dq)
                        })
                        .collect();

                    if !dq.is_empty() && !comp_name_match && visible_attrs.is_empty() {
                        continue;
                    }

                    let header = format!(
                        "{} #{} ({} attrs)",
                        comp.comp_type,
                        comp.instance_index + 1,
                        visible_attrs.len()
                    );
                    let header_text = if comp.enabled == Some(0) {
                        RichText::new(header).weak()
                    } else {
                        RichText::new(header)
                    };
                    let highlight_matches = self
                        .highlight_target
                        .as_ref()
                        .map(|(c, _)| c == &comp.comp_type)
                        .unwrap_or(false);
                    let open_override = if collapse_all {
                        Some(false)
                    } else if self.auto_expand_search || highlight_matches {
                        Some(true)
                    } else {
                        None
                    };

                    egui::CollapsingHeader::new(header_text)
                        .id_salt(("comp_hdr", comp.id))
                        .open(open_override)
                        .show(ui, |ui| {
                            egui::Grid::new(("comp_grid", comp.id))
                                .num_columns(4)
                                .striped(true)
                                .show(ui, |ui| {
                                    for attr in visible_attrs {
                                        let leaf_opt =
                                            ctx.docs.lookup_attr_doc(&comp.comp_type, &attr.path);
                                        let type_str = if attr.path == META_ENABLED {
                                            "bool"
                                        } else if attr.path == META_TAGS {
                                            "EntityTags"
                                        } else {
                                            leaf_opt
                                                .map(|l| l.raw_type.as_str())
                                                .filter(|s| !s.is_empty())
                                                .unwrap_or("--")
                                        };

                                        ui.allocate_ui_with_layout(
                                            egui::vec2(76.0, 18.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_max_width(76.0);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(type_str)
                                                            .monospace()
                                                            .small()
                                                            .color(theme::muted_dim()),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(type_str);
                                            },
                                        );

                                        let hover_default = if attr.path == META_ENABLED {
                                            Some("1".to_string())
                                        } else {
                                            leaf_opt
                                                .map(|l| l.default_display())
                                                .filter(|s| !s.is_empty())
                                        };
                                        let hover_comment = if attr.path == META_ENABLED {
                                            Some(
                                                "Whether this component instance is active"
                                                    .to_string(),
                                            )
                                        } else if attr.path == META_TAGS {
                                            Some(
                                                "Comma-separated tags attached to this component"
                                                    .to_string(),
                                            )
                                        } else {
                                            leaf_opt
                                                .map(|l| l.comment.clone())
                                                .filter(|s| !s.is_empty())
                                        };
                                        let is_hl = self
                                            .highlight_target
                                            .as_ref()
                                            .map(|(c, a)| c == &comp.comp_type && a == &attr.path)
                                            .unwrap_or(false);

                                        let hover_id = ui.make_persistent_id((
                                            "attr_hover_hint",
                                            comp.id,
                                            &attr.path,
                                        ));
                                        render_attr_name_with_doc(
                                            ui,
                                            hover_id,
                                            AttrDocHover {
                                                attr_name: &attr.path,
                                                type_str,
                                                default_str: hover_default,
                                                comment: hover_comment,
                                                highlighted: is_hl,
                                            },
                                        );

                                        let val_str = attr.value.display_str();
                                        render_attr_value_ui(
                                            ui,
                                            &val_str,
                                            index,
                                            ctx.vfs,
                                            &mut ctx.nav_requests,
                                        );

                                        render_provenance_badge(
                                            ui,
                                            attr.origin_kind,
                                            &attr.origin_file,
                                            &ent.source_file,
                                            &comp.comp_type,
                                            &attr.path,
                                            &mut ctx.nav_requests,
                                        );
                                        ui.end_row();
                                    }
                                });
                        });
                }
            });
    }

    fn make_export_source<'a>(rows: &'a [QueryRow], cols: &'a [String]) -> ExportSource<'a> {
        ExportSource::Entities { rows, cols }
    }
}
