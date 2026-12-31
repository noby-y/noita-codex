//! Generic split-pane Explorer workspace template (`ExplorerTab<D>`) shared by tabular domains.
//!
//! Any dataset that provides a searchable table, optional saved groups, Simple/Advanced query
//! modes, and an inspector pane implements [`ExplorerDomain`]. Wrapping a domain in
//! [`ExplorerTab<D>`] automatically supplies result caching, dynamic column sorting, the batch
//! group toolbar, keyboard shortcut handling, resizeable `AdvQueryDock` integration, and
//! [`WorkspaceTool`] conformance.

use crate::adv_query::{ParsedAdvQuery, QueryDomain};
use crate::config::{AppAction, SearchUiMode, UserConfig};
use crate::db::NoitaIndex;
use crate::export::{ExportSource, ExportTarget};
use crate::query::{Combinator, QueryRow};
use crate::sprites::fit_sprite_size;
use crate::ui::query_dock::{show_adv_query_dock, AdvQueryDockState};
use crate::ui::theme;
use crate::ui::widgets::{
    compute_split_layout, show_group_scope_combo, show_results_group_toolbar,
    show_vertical_splitter, sort_header_button, GroupToolbarAction,
};
use crate::ui::workspace::{AppContext, NavTarget, WorkspaceTool};
use egui::{RichText, TextureHandle};
use egui_extras::{Column, TableBuilder};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

/// Active sort column in an [`ExplorerTab`] results table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExplorerSortCol {
    Primary,
    Secondary,
    FilterCol(usize),
}

/// Output produced by [`ExplorerDomain::execute_query`] before sorting and caching.
pub struct ExplorerQueryOutput {
    pub rows: Vec<QueryRow>,
    pub active_columns: Vec<String>,
    pub parked_count: usize,
    pub status_warning: Option<String>,
}

/// Static column geometry for the two fixed columns and dynamic filter columns.
#[derive(Debug, Clone, Copy)]
pub struct ExplorerTableColumns {
    pub primary_header: &'static str,
    pub secondary_header: &'static str,
    pub primary_width: f32,
    pub primary_min_width: f32,
    pub secondary_width: f32,
    pub secondary_min_width: f32,
    pub secondary_remainder_when_empty: bool,
    pub filter_col_width: f32,
    pub filter_col_min_width: f32,
}

/// Domain adapter pluggable into [`ExplorerTab<D>`] (e.g. Entities, Spells, or future Materials).
pub trait ExplorerDomain {
    const ID: &'static str;
    const TITLE: &'static str;
    const ADV_DOCK_ID: &'static str;
    const ITEM_NOUN: &'static str;
    const ALL_GROUPS_LABEL: &'static str;
    const NEW_GROUP_HINT: &'static str;
    const ADV_QUERY_HINT: &'static str;
    const ADV_DOMAIN: QueryDomain;
    const EXPORT_TARGET: ExportTarget;
    const TABLE_COLUMNS: ExplorerTableColumns;

    fn sync_config(&mut self, _config: &UserConfig) {}
    fn has_simple_filter(&self) -> bool;
    fn query_signature(&self, mode: SearchUiMode) -> String;
    fn execute_query(
        &self,
        index: &NoitaIndex,
        mode: SearchUiMode,
        active_group: Option<&str>,
        combinator: Combinator,
        parsed_adv: Option<&ParsedAdvQuery>,
    ) -> ExplorerQueryOutput;
    fn compare_items(
        &self,
        index: &NoitaIndex,
        a: &QueryRow,
        b: &QueryRow,
        col: ExplorerSortCol,
        asc: bool,
    ) -> Ordering;
    fn groups<'a>(&self, index: &'a NoitaIndex) -> &'a BTreeMap<String, BTreeSet<String>>;
    fn item_sprite(
        &self,
        ui_ctx: &egui::Context,
        index: &NoitaIndex,
        item_idx: usize,
        app_ctx: &mut AppContext<'_>,
    ) -> Option<TextureHandle>;
    fn render_primary_cell(
        &self,
        ui: &mut egui::Ui,
        index: &NoitaIndex,
        item_idx: usize,
        selected: bool,
    );
    fn render_secondary_cell(&self, ui: &mut egui::Ui, index: &NoitaIndex, item_idx: usize);
    fn item_is_selected(
        &self,
        index: &NoitaIndex,
        item_idx: usize,
        selected_key: Option<&str>,
    ) -> bool;
    fn make_nav_target(&self, index: &NoitaIndex, item_idx: usize) -> NavTarget;
    fn matches_target(&self, target: &NavTarget) -> bool;
    fn on_navigate(
        &mut self,
        target: &NavTarget,
        ctx: &mut AppContext<'_>,
        selected_key: &mut Option<String>,
    );
    fn format_tab_title(&self, selected_key: Option<&str>) -> String;
    fn format_status_message(
        &self,
        mode: SearchUiMode,
        matched_len: usize,
        parked_count: usize,
        warning: Option<&str>,
    ) -> String;
    fn show_simple_bar(
        &mut self,
        ui: &mut egui::Ui,
        index: &NoitaIndex,
        ctx: &mut AppContext<'_>,
        state: &mut ExplorerState,
    );
    fn show_adv_scope_extras(&mut self, _ui: &mut egui::Ui, _ctx: &mut AppContext<'_>) {}
    fn clear_simple_filters(&mut self);
    fn handle_simple_action(&mut self, action: AppAction, ctx: &mut AppContext<'_>) -> bool;
    fn apply_group_action(
        &mut self,
        action: GroupToolbarAction,
        index: &NoitaIndex,
        rows: &[QueryRow],
        active_group: &mut Option<String>,
        target_group: &mut Option<String>,
        ctx: &mut AppContext<'_>,
    ) -> bool;
    fn show_inspector(
        &mut self,
        ui: &mut egui::Ui,
        index: &NoitaIndex,
        ctx: &mut AppContext<'_>,
        state: &mut ExplorerState,
    );
    fn make_export_source<'a>(rows: &'a [QueryRow], cols: &'a [String]) -> ExportSource<'a>;
}

/// Shared runtime state held by every [`ExplorerTab<D>`] instance.
pub struct ExplorerState {
    pub active_group: Option<String>,
    pub combinator: Combinator,
    pub adv: AdvQueryDockState,
    pub selected_key: Option<String>,
    pub target_group: Option<String>,
    pub new_group_name: String,
    pub focus_search_requested: bool,
    pub sort_col: Option<ExplorerSortCol>,
    pub sort_asc: bool,
    pub query_pane_height: f32,
    pub primary_col_width: Option<f32>,
    pub secondary_col_width: Option<f32>,
    pub filter_col_widths: BTreeMap<String, f32>,
    pub cached_rows: Vec<QueryRow>,
    pub cached_cols: Vec<String>,
    pub cached_parked: usize,
    pub cached_warning: Option<String>,
    pub last_sig: String,
}

impl Default for ExplorerState {
    fn default() -> Self {
        Self {
            active_group: None,
            combinator: Combinator::And,
            adv: AdvQueryDockState::default(),
            selected_key: None,
            target_group: None,
            new_group_name: String::new(),
            focus_search_requested: false,
            sort_col: None,
            sort_asc: true,
            query_pane_height: 168.0,
            primary_col_width: None,
            secondary_col_width: None,
            filter_col_widths: BTreeMap::new(),
            cached_rows: Vec::new(),
            cached_cols: Vec::new(),
            cached_parked: 0,
            cached_warning: None,
            last_sig: String::new(),
        }
    }
}

impl ExplorerState {
    pub fn invalidate_cache(&mut self) {
        self.last_sig.clear();
    }
}

fn show_resizable_header_col(
    ui: &mut egui::Ui,
    label: &str,
    active_sort: Option<bool>,
    color: Option<egui::Color32>,
    resize_id: egui::Id,
    current_width: f32,
    min_width: f32,
) -> (bool, Option<f32>) {
    let full = ui.max_rect();
    let grip_w = 8.0_f32;
    let btn_w = (full.width() - grip_w).max(8.0);
    let grip_rect = egui::Rect::from_min_max(
        egui::pos2(full.right() - grip_w, full.top() + 2.0),
        egui::pos2(full.right(), full.bottom() - 2.0),
    );
    let resp = ui.interact(grip_rect, resize_id, egui::Sense::drag());
    let active = resp.hovered() || resp.dragged();
    if active {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }

    let clicked = ui
        .allocate_ui_with_layout(
            egui::vec2(btn_w, full.height()),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                sort_header_button(ui, label, active_sort, color).clicked()
            },
        )
        .inner;

    let stroke_color = if resp.dragged() {
        theme::gold()
    } else if resp.hovered() {
        theme::border_strong()
    } else {
        theme::border_subtle()
    };
    ui.painter().vline(
        full.right() - 1.5,
        (full.top() + 4.0)..=(full.bottom() - 4.0),
        egui::Stroke::new(if active { 2.0 } else { 1.0 }, stroke_color),
    );

    let resized = if resp.dragged() {
        let new_w = (current_width + resp.drag_delta().x).max(min_width);
        ((new_w - current_width).abs() > 0.01).then_some(new_w)
    } else {
        None
    };
    (clicked, resized)
}

/// Complete tabular explorer tab composed from a domain adapter `D` and shared [`ExplorerState`].
pub struct ExplorerTab<D: ExplorerDomain> {
    pub domain: D,
    pub state: ExplorerState,
}

impl<D: ExplorerDomain + Default> Default for ExplorerTab<D> {
    fn default() -> Self {
        Self {
            domain: D::default(),
            state: ExplorerState::default(),
        }
    }
}

impl<D: ExplorerDomain> ExplorerTab<D> {
    pub fn new(domain: D) -> Self {
        Self {
            domain,
            state: ExplorerState::default(),
        }
    }

    /// Re-runs the active query and sort order whenever inputs or sort state changed.
    pub fn ensure_query(&mut self, index: &NoitaIndex, mode: SearchUiMode) {
        let domain_sig = self.domain.query_signature(mode);
        let sig = format!(
            "{mode:?}|{domain_sig}|{:?}|{:?}|{}|{:?}:{}",
            self.state.active_group,
            self.state.combinator,
            if mode == SearchUiMode::Advanced {
                self.state.adv.query.as_str()
            } else {
                ""
            },
            self.state.sort_col,
            self.state.sort_asc
        );

        if self.state.last_sig != sig {
            let parsed_adv = if mode == SearchUiMode::Advanced {
                Some(self.state.adv.ensure_parsed(self.state.combinator, D::ADV_DOMAIN))
            } else {
                None
            };
            let mut out = self.domain.execute_query(
                index,
                mode,
                self.state.active_group.as_deref(),
                self.state.combinator,
                parsed_adv.as_ref(),
            );

            if let Some(ExplorerSortCol::FilterCol(cidx)) = self.state.sort_col {
                if cidx >= out.active_columns.len() {
                    self.state.sort_col = None;
                    self.state.sort_asc = true;
                }
            }
            if let Some(col) = self.state.sort_col {
                let asc = self.state.sort_asc;
                let domain = &self.domain;
                out.rows
                    .sort_by(|a, b| domain.compare_items(index, a, b, col, asc));
            }

            self.state.cached_rows = out.rows;
            self.state.cached_cols = out.active_columns;
            self.state.cached_parked = out.parked_count;
            self.state.cached_warning = out.status_warning;
            self.state.last_sig = sig;
        }
    }
}

impl<D: ExplorerDomain + 'static> WorkspaceTool for ExplorerTab<D> {
    fn id(&self) -> &'static str {
        D::ID
    }

    fn base_title(&self) -> &'static str {
        D::TITLE
    }

    fn tab_title(&self) -> String {
        self.domain
            .format_tab_title(self.state.selected_key.as_deref())
    }

    fn has_active_query(&self, mode: SearchUiMode) -> bool {
        if self.state.active_group.is_some() {
            return true;
        }
        match mode {
            SearchUiMode::Advanced => !self.state.adv.query.trim().is_empty(),
            SearchUiMode::Simple => self.domain.has_simple_filter(),
        }
    }

    fn invalidate_cache(&mut self) {
        self.state.invalidate_cache();
    }

    fn matches_target(&self, target: &NavTarget) -> bool {
        self.domain.matches_target(target)
    }

    fn export_target(&self) -> Option<ExportTarget> {
        Some(D::EXPORT_TARGET)
    }

    fn export_source(&self) -> Option<ExportSource<'_>> {
        Some(D::make_export_source(
            &self.state.cached_rows,
            &self.state.cached_cols,
        ))
    }

    fn handle_action(&mut self, action: AppAction, ctx: &mut AppContext<'_>) {
        match action {
            AppAction::CycleCombinator => {
                self.state.combinator = self.state.combinator.next();
                self.state.invalidate_cache();
            }
            AppAction::FocusSearch => {
                self.state.focus_search_requested = true;
            }
            other => {
                if self.domain.handle_simple_action(other, ctx) {
                    self.state.invalidate_cache();
                }
            }
        }
    }

    fn on_navigate(&mut self, target: &NavTarget, ctx: &mut AppContext<'_>) {
        self.domain
            .on_navigate(target, ctx, &mut self.state.selected_key);
    }

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut AppContext<'_>) {
        let Some(index_arc) = ctx.index.cloned() else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    "No database loaded yet. Open Settings & DB Builder to configure your unpacked Noita data folder and build the database.",
                );
            });
            return;
        };
        let index = index_arc.as_ref();
        self.domain.sync_config(ctx.config);
        let mode = ctx.config.search_ui_mode;

        if mode == SearchUiMode::Simple {
            self.domain.show_simple_bar(ui, index, ctx, &mut self.state);
            ui.separator();
        }

        self.ensure_query(index, mode);
        ctx.status_message = Some(self.domain.format_status_message(
            mode,
            self.state.cached_rows.len(),
            self.state.cached_parked,
            self.state.cached_warning.as_deref(),
        ));

        let groups = self.domain.groups(index);
        if let Some(action) = show_results_group_toolbar(
            ui,
            (D::ID, "results_target_group"),
            groups,
            &mut self.state.target_group,
            &mut self.state.new_group_name,
            self.state.cached_rows.len(),
            D::NEW_GROUP_HINT,
        ) {
            if self.domain.apply_group_action(
                action,
                index,
                &self.state.cached_rows,
                &mut self.state.active_group,
                &mut self.state.target_group,
                ctx,
            ) {
                self.state.invalidate_cache();
            }
        }
        ui.separator();

        let full_avail = ui.available_size();
        let layout = compute_split_layout(
            full_avail,
            mode == SearchUiMode::Advanced,
            self.state.query_pane_height,
        );
        let tcols = D::TABLE_COLUMNS;

        ui.allocate_ui_with_layout(
            egui::vec2(full_avail.x, layout.top_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_clip_rect(ui.max_rect());
                let avail = ui.available_size();

                ui.horizontal_top(|ui| {
                    let mut next_sort: Option<ExplorerSortCol> = None;
                    ui.vertical(|ui| {
                        ui.set_width(layout.left_w);
                        ui.set_height(avail.y);

                        let row_h = 26.0;
                        let sprite_w = 32.0_f32;
                        let col_pad = 24.0_f32;
                        let has_filter_cols = !self.state.cached_cols.is_empty();
                        let (primary_w, secondary_w) = if !has_filter_cols {
                            if tcols.secondary_remainder_when_empty {
                                let pw = self
                                    .state
                                    .primary_col_width
                                    .unwrap_or(tcols.primary_width)
                                    .max(tcols.primary_min_width);
                                let sw = self
                                    .state
                                    .secondary_col_width
                                    .unwrap_or_else(|| {
                                        (layout.left_w - sprite_w - pw - col_pad)
                                            .max(tcols.secondary_width)
                                    })
                                    .max(tcols.secondary_min_width);
                                (pw, sw)
                            } else {
                                let sw = self
                                    .state
                                    .secondary_col_width
                                    .unwrap_or(tcols.secondary_width)
                                    .max(tcols.secondary_min_width);
                                let pw = self
                                    .state
                                    .primary_col_width
                                    .unwrap_or_else(|| {
                                        (layout.left_w - sprite_w - sw - col_pad)
                                            .max(tcols.primary_width)
                                    })
                                    .max(tcols.primary_min_width);
                                (pw, sw)
                            }
                        } else {
                            let pw = self
                                .state
                                .primary_col_width
                                .unwrap_or(tcols.primary_width)
                                .max(tcols.primary_min_width);
                            let sw = self
                                .state
                                .secondary_col_width
                                .unwrap_or(tcols.secondary_width)
                                .max(tcols.secondary_min_width);
                            (pw, sw)
                        };
                        let filter_ws: Vec<f32> = self
                            .state
                            .cached_cols
                            .iter()
                            .map(|name| {
                                self.state
                                    .filter_col_widths
                                    .get(name)
                                    .copied()
                                    .unwrap_or(tcols.filter_col_width)
                                    .max(tcols.filter_col_min_width)
                            })
                            .collect();
                        let mut resized_primary: Option<f32> = None;
                        let mut resized_secondary: Option<f32> = None;
                        let mut resized_filters: Vec<(String, f32)> = Vec::new();
                        let col_gap = ui.spacing().item_spacing.x;
                        let scroll_reserve = 14.0_f32;
                        let num_cols = 3 + filter_ws.len();
                        let raw_cols_w = sprite_w
                            + primary_w
                            + secondary_w
                            + filter_ws.iter().copied().sum::<f32>()
                            + col_gap * (num_cols.saturating_sub(1) as f32);
                        let filler_w = (layout.left_w - raw_cols_w - col_gap - scroll_reserve).max(0.0);
                        let has_filler = filler_w > 1.0;

                        egui::ScrollArea::horizontal()
                            .id_salt((D::ID, "results_hscroll"))
                            .auto_shrink([false, false])
                            .max_width(layout.left_w)
                            .max_height(avail.y)
                            .show(ui, |ui| {
                                let mut table = TableBuilder::new(ui)
                                    .id_salt((
                                        D::ID,
                                        "results_table",
                                        self.state.cached_cols.len(),
                                    ))
                                    .striped(true)
                                    .sense(egui::Sense::click())
                                    .column(Column::exact(sprite_w))
                                    .column(Column::exact(primary_w))
                                    .column(Column::exact(secondary_w));

                                for &fw in &filter_ws {
                                    table = table.column(Column::exact(fw));
                                }
                                if has_filler {
                                    table = table.column(Column::exact(filler_w));
                                }

                                table
                                    .header(26.0, |mut header| {
                                        header.col(|ui| {
                                            ui.strong("");
                                        });
                                        header.col(|ui| {
                                            let active = (self.state.sort_col
                                                == Some(ExplorerSortCol::Primary))
                                            .then_some(self.state.sort_asc);
                                            let resize_id = ui.make_persistent_id((
                                                D::ID,
                                                "col_resize_primary",
                                            ));
                                            let (clicked, new_w) = show_resizable_header_col(
                                                ui,
                                                tcols.primary_header,
                                                active,
                                                None,
                                                resize_id,
                                                primary_w,
                                                tcols.primary_min_width,
                                            );
                                            if clicked {
                                                next_sort = Some(ExplorerSortCol::Primary);
                                            }
                                            if let Some(w) = new_w {
                                                resized_primary = Some(w);
                                            }
                                        });
                                        header.col(|ui| {
                                            let active = (self.state.sort_col
                                                == Some(ExplorerSortCol::Secondary))
                                            .then_some(self.state.sort_asc);
                                            let resize_id = ui.make_persistent_id((
                                                D::ID,
                                                "col_resize_secondary",
                                            ));
                                            let (clicked, new_w) = show_resizable_header_col(
                                                ui,
                                                tcols.secondary_header,
                                                active,
                                                None,
                                                resize_id,
                                                secondary_w,
                                                tcols.secondary_min_width,
                                            );
                                            if clicked {
                                                next_sort = Some(ExplorerSortCol::Secondary);
                                            }
                                            if let Some(w) = new_w {
                                                resized_secondary = Some(w);
                                            }
                                        });
                                        for (cidx, col_name) in
                                            self.state.cached_cols.iter().enumerate()
                                        {
                                            let fw = filter_ws[cidx];
                                            header.col(|ui| {
                                                let active = (self.state.sort_col
                                                    == Some(ExplorerSortCol::FilterCol(cidx)))
                                                .then_some(self.state.sort_asc);
                                                let resize_id = ui.make_persistent_id((
                                                    D::ID,
                                                    "col_resize_filter",
                                                    col_name,
                                                ));
                                                let (clicked, new_w) = show_resizable_header_col(
                                                    ui,
                                                    col_name,
                                                    active,
                                                    Some(theme::gold()),
                                                    resize_id,
                                                    fw,
                                                    tcols.filter_col_min_width,
                                                );
                                                if clicked {
                                                    next_sort =
                                                        Some(ExplorerSortCol::FilterCol(cidx));
                                                }
                                                if let Some(w) = new_w {
                                                    resized_filters.push((col_name.clone(), w));
                                                }
                                            });
                                        }
                                        if has_filler {
                                            header.col(|_ui| {});
                                        }
                                    })
                                    .body(|body| {
                                        body.rows(
                                            row_h,
                                            self.state.cached_rows.len(),
                                            |mut row| {
                                                let r_idx = row.index();
                                                let res = &self.state.cached_rows[r_idx];
                                                let is_sel = self.domain.item_is_selected(
                                                    index,
                                                    res.item_idx,
                                                    self.state.selected_key.as_deref(),
                                                );
                                                row.set_selected(is_sel);

                                                row.col(|ui| {
                                                    if let Some(tex) = self.domain.item_sprite(
                                                        ui.ctx(),
                                                        index,
                                                        res.item_idx,
                                                        ctx,
                                                    ) {
                                                        ui.image((
                                                            tex.id(),
                                                            fit_sprite_size(&tex, 20.0),
                                                        ));
                                                    }
                                                });

                                                row.col(|ui| {
                                                    self.domain.render_primary_cell(
                                                        ui,
                                                        index,
                                                        res.item_idx,
                                                        is_sel,
                                                    );
                                                });

                                                row.col(|ui| {
                                                    self.domain.render_secondary_cell(
                                                        ui,
                                                        index,
                                                        res.item_idx,
                                                    );
                                                });

                                                for mv in &res.matched_values {
                                                    row.col(|ui| {
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(mv)
                                                                    .monospace()
                                                                    .color(theme::gold()),
                                                            )
                                                            .selectable(false)
                                                            .truncate(),
                                                        );
                                                    });
                                                }
                                                if has_filler {
                                                    row.col(|_ui| {});
                                                }

                                                if row.response().clicked() {
                                                    ctx.nav_requests.push(
                                                        self.domain
                                                            .make_nav_target(index, res.item_idx),
                                                    );
                                                }
                                            },
                                        );
                                    });
                            });

                        let mut widths_changed = false;
                        if let Some(w) = resized_primary {
                            self.state.primary_col_width = Some(w);
                            widths_changed = true;
                        }
                        if let Some(w) = resized_secondary {
                            self.state.secondary_col_width = Some(w);
                            widths_changed = true;
                        }
                        for (name, w) in resized_filters {
                            self.state.filter_col_widths.insert(name, w);
                            widths_changed = true;
                        }
                        if widths_changed {
                            ui.ctx().request_repaint();
                        }
                    });

                    if let Some(clicked_col) = next_sort {
                        if self.state.sort_col == Some(clicked_col) {
                            if self.state.sort_asc {
                                self.state.sort_asc = false;
                            } else {
                                self.state.sort_col = None;
                                self.state.sort_asc = true;
                            }
                        } else {
                            self.state.sort_col = Some(clicked_col);
                            self.state.sort_asc = true;
                        }
                        ui.ctx().request_repaint();
                    }

                    ui.separator();

                    ui.vertical(|ui| {
                        ui.set_width((avail.x - layout.left_w - 16.0).max(120.0));
                        ui.set_height(avail.y);
                        self.domain
                            .show_inspector(ui, index, ctx, &mut self.state);
                    });
                });
            },
        );

        if mode == SearchUiMode::Advanced {
            show_vertical_splitter(
                ui,
                full_avail.x,
                layout.splitter_h,
                &mut self.state.query_pane_height,
                layout.min_query_y,
                layout.max_query_y,
            );

            ui.allocate_ui_with_layout(
                egui::vec2(full_avail.x, layout.query_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_clip_rect(ui.max_rect());
                    let docs = ctx.docs;
                    let accept_chord = ctx.config.keymap.get(&AppAction::AcceptCompletion).cloned();
                    let accept_hint = ctx.config.shortcut_label(AppAction::AcceptCompletion);
                    let domain = &mut self.domain;
                    let active_group = &mut self.state.active_group;
                    let combinator = self.state.combinator;
                    let matched_count = self.state.cached_rows.len();
                    let focus_requested = &mut self.state.focus_search_requested;
                    let adv_state = &mut self.state.adv;

                    let outcome = show_adv_query_dock(
                        ui,
                        D::ADV_DOCK_ID,
                        D::ADV_DOMAIN,
                        index,
                        docs,
                        accept_chord.as_ref(),
                        &accept_hint,
                        combinator,
                        matched_count,
                        D::ITEM_NOUN,
                        D::ADV_QUERY_HINT,
                        focus_requested,
                        adv_state,
                        |ui| {
                            let groups = domain.groups(index);
                            show_group_scope_combo(
                                ui,
                                (D::ID, "group_scope_adv"),
                                groups,
                                D::ALL_GROUPS_LABEL,
                                active_group,
                            );
                            domain.show_adv_scope_extras(ui, ctx);
                        },
                    );
                    if outcome.cycle_combinator {
                        self.state.combinator = self.state.combinator.next();
                    }
                    if outcome.clear_clicked {
                        self.state.adv.clear();
                        self.state.active_group = None;
                        self.domain.clear_simple_filters();
                    }
                    if outcome.query_changed || outcome.cycle_combinator || outcome.clear_clicked {
                        self.state.invalidate_cache();
                        ui.ctx().request_repaint();
                    }
                },
            );
        }
    }
}
