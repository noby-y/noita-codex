//! Reusable UI widgets and rendering helpers shared across explorer, settings, and inspector views.

use crate::db::NoitaIndex;
use crate::entities::OriginKind;
use crate::ui::theme;
use crate::ui::workspace::NavTarget;
use crate::vfs::LayeredVfs;
use egui::{Color32, RichText, Stroke};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

enum ParsedCell {
    Number(f64),
    Text(String),
    Empty,
}

fn classify_cell(raw: &str) -> ParsedCell {
    let t = raw.trim();
    if t.is_empty() || t == "--" {
        return ParsedCell::Empty;
    }
    if let Ok(n) = t.parse::<f64>() {
        if n.is_finite() {
            return ParsedCell::Number(n);
        }
    }
    for prefix in ["add ", "mul ", "set ", "min ", "max "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            if let Ok(n) = rest.trim().parse::<f64>() {
                if n.is_finite() {
                    return ParsedCell::Number(n);
                }
            }
        }
    }
    ParsedCell::Text(t.to_lowercase())
}

/// Numeric-aware cell comparator (also handles spell prefixes like `add 0.2`) keeping empty cells last.
pub fn compare_cells(a: &str, b: &str, asc: bool) -> Ordering {
    match (classify_cell(a), classify_cell(b)) {
        (ParsedCell::Empty, ParsedCell::Empty) => Ordering::Equal,
        (ParsedCell::Empty, _) => Ordering::Greater,
        (_, ParsedCell::Empty) => Ordering::Less,
        (ParsedCell::Number(x), ParsedCell::Number(y)) => {
            let o = x.total_cmp(&y);
            if asc { o } else { o.reverse() }
        }
        (ParsedCell::Text(x), ParsedCell::Text(y)) => {
            let o = x.cmp(&y);
            if asc { o } else { o.reverse() }
        }
        (ParsedCell::Number(_), ParsedCell::Text(_)) => {
            if asc { Ordering::Less } else { Ordering::Greater }
        }
        (ParsedCell::Text(_), ParsedCell::Number(_)) => {
            if asc { Ordering::Greater } else { Ordering::Less }
        }
    }
}

/// Frameless sortable table column header button with optional active sort arrow and accent color.
pub fn sort_header_button(
    ui: &mut egui::Ui,
    label: &str,
    active_asc: Option<bool>,
    accent: Option<Color32>,
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let mut rt = RichText::new(label).strong();
        if let Some(c) = accent {
            rt = rt.color(c);
        } else if active_asc.is_some() {
            rt = rt.color(theme::gold());
        }
        let btn_resp = ui.add(egui::Button::new(rt).frame(false));
        if let Some(asc) = active_asc {
            let icon_h = btn_resp.rect.height().max(12.0);
            let (icon_rect, icon_resp) =
                ui.allocate_exact_size(egui::vec2(10.0, icon_h), egui::Sense::click());
            if ui.is_rect_visible(icon_rect) {
                let arrow_color = accent.unwrap_or_else(theme::gold);
                let c = icon_rect.center();
                let hw = 4.0;
                let hh = 2.6;
                let pts = if asc {
                    vec![
                        egui::pos2(c.x, c.y - hh),
                        egui::pos2(c.x + hw, c.y + hh),
                        egui::pos2(c.x - hw, c.y + hh),
                    ]
                } else {
                    vec![
                        egui::pos2(c.x - hw, c.y - hh),
                        egui::pos2(c.x + hw, c.y - hh),
                        egui::pos2(c.x, c.y + hh),
                    ]
                };
                ui.painter()
                    .add(egui::Shape::convex_polygon(pts, arrow_color, Stroke::NONE));
            }
            btn_resp.union(icon_resp)
        } else {
            btn_resp
        }
    })
    .inner
}

/// Horizontal single-line scrollable monospace label container used for long paths and file keys.
pub fn render_mono_hscroll_box(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    text: &str,
    width: f32,
    small: bool,
) {
    ui.vertical(|ui| {
        ui.set_width(width);
        egui::ScrollArea::horizontal()
            .id_salt(id_salt)
            .auto_shrink([false, true])
            .max_width(width)
            .show(ui, |ui| {
                let mut rt = RichText::new(text).monospace();
                if small {
                    rt = rt.small();
                }
                ui.label(rt);
            });
    });
}

/// Group filter scope dropdown (`All ...` or any saved custom group).
pub fn show_group_scope_combo(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    groups: &BTreeMap<String, BTreeSet<String>>,
    all_label: &str,
    active_group: &mut Option<String>,
) {
    ui.label("Group:");
    let group_label = active_group.as_deref().unwrap_or(all_label);
    egui::ComboBox::from_id_salt(id_salt)
        .selected_text(group_label)
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(active_group.is_none(), all_label)
                .clicked()
            {
                *active_group = None;
            }
            for (gname, set) in groups {
                if ui
                    .selectable_label(
                        active_group.as_deref() == Some(gname.as_str()),
                        format!("{gname} ({})", set.len()),
                    )
                    .clicked()
                {
                    *active_group = Some(gname.clone());
                }
            }
        });
}

/// Action emitted by [`show_results_group_toolbar`] when the user modifies saved groups.
#[derive(Debug, Clone)]
pub enum GroupToolbarAction {
    AddResults(String),
    RemoveResults(String),
    DeleteGroup(String),
    CreateFromResults(String),
}

/// Renders the batch group toolbar (`Pick group`, `Add Results`, `Remove Results`, `Delete Group`, `New Group from Results`).
pub fn show_results_group_toolbar(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    groups: &BTreeMap<String, BTreeSet<String>>,
    target_group: &mut Option<String>,
    new_group_name: &mut String,
    results_count: usize,
    new_group_hint: &str,
) -> Option<GroupToolbarAction> {
    let mut action: Option<GroupToolbarAction> = None;

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Results Group:").strong());
        if let Some(ref tg) = *target_group {
            if !groups.contains_key(tg) {
                *target_group = None;
            }
        }
        let target_label = target_group.as_deref().unwrap_or("Pick group...");
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(target_label)
            .width(150.0)
            .show_ui(ui, |ui| {
                for (gname, set) in groups {
                    if ui
                        .selectable_label(
                            target_group.as_deref() == Some(gname.as_str()),
                            format!("{gname} ({})", set.len()),
                        )
                        .clicked()
                    {
                        *target_group = Some(gname.clone());
                    }
                }
            });

        let has_target = target_group.is_some();
        let has_results = results_count > 0;

        if ui
            .add_enabled(
                has_target && has_results,
                egui::Button::new(format!("Add Results ({results_count})")),
            )
            .clicked()
        {
            if let Some(gname) = target_group.clone() {
                action = Some(GroupToolbarAction::AddResults(gname));
            }
        }

        if ui
            .add_enabled(has_target && has_results, egui::Button::new("Remove Results"))
            .clicked()
        {
            if let Some(gname) = target_group.clone() {
                action = Some(GroupToolbarAction::RemoveResults(gname));
            }
        }

        if ui
            .add_enabled(has_target, egui::Button::new("Delete Group"))
            .clicked()
        {
            if let Some(gname) = target_group.take() {
                action = Some(GroupToolbarAction::DeleteGroup(gname));
            }
        }

        ui.separator();
        ui.add(
            egui::TextEdit::singleline(new_group_name)
                .hint_text(new_group_hint)
                .desired_width(135.0),
        );
        let can_create = !new_group_name.trim().is_empty() && has_results;
        if ui
            .add_enabled(can_create, egui::Button::new("New Group from Results"))
            .clicked()
        {
            let gname = new_group_name.trim().to_string();
            *target_group = Some(gname.clone());
            new_group_name.clear();
            action = Some(GroupToolbarAction::CreateFromResults(gname));
        }
    });

    action
}

/// Computed dimensions for the split results/inspector pane and optional bottom query dock.
#[derive(Debug, Clone, Copy)]
pub struct SplitLayout {
    pub top_h: f32,
    pub query_h: f32,
    pub splitter_h: f32,
    pub min_query_y: f32,
    pub max_query_y: f32,
    pub left_w: f32,
}

/// Calculates split-pane dimensions respecting optional bottom query dock height bounds.
pub fn compute_split_layout(
    full_avail: egui::Vec2,
    has_bottom_dock: bool,
    query_pane_height: f32,
) -> SplitLayout {
    let splitter_h = 6.0;
    let overhead = splitter_h + 4.0;
    let usable_y = (full_avail.y - overhead).max(0.0);
    let min_top_y = (usable_y * 0.42).min(140.0);
    let min_query_y = (usable_y * 0.35).min(132.0);
    let max_query_y = (usable_y - min_top_y).max(min_query_y);
    let query_h = if has_bottom_dock {
        query_pane_height
            .clamp(min_query_y, max_query_y)
            .min(usable_y)
    } else {
        0.0
    };
    let top_h = if has_bottom_dock {
        (usable_y - query_h).max(0.0)
    } else {
        full_avail.y.max(0.0)
    };
    let min_side_w = (full_avail.x * 0.35).min(240.0);
    let max_left_w = (full_avail.x - min_side_w - 16.0).max(min_side_w);
    let left_w = (full_avail.x * 0.48).clamp(min_side_w, max_left_w);

    SplitLayout {
        top_h,
        query_h,
        splitter_h,
        min_query_y,
        max_query_y,
        left_w,
    }
}

/// Horizontal drag splitter separating the top workspace and bottom query dock.
pub fn show_vertical_splitter(
    ui: &mut egui::Ui,
    width: f32,
    splitter_h: f32,
    pane_height: &mut f32,
    min_h: f32,
    max_h: f32,
) {
    let (split_rect, split_resp) =
        ui.allocate_exact_size(egui::vec2(width, splitter_h), egui::Sense::drag());
    if split_resp.hovered() || split_resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let line_color = if split_resp.hovered() || split_resp.dragged() {
        theme::gold()
    } else {
        theme::border()
    };
    ui.painter().hline(
        split_rect.x_range(),
        split_rect.center().y,
        Stroke::new(1.5, line_color),
    );
    if split_resp.dragged() {
        *pane_height = (*pane_height - split_resp.drag_delta().y).clamp(min_h, max_h);
    }
}

/// Renders a single XML path reference as a clickable entity link, muted non-entity file, or missing warning.
pub fn render_xml_segment(
    ui: &mut egui::Ui,
    seg: &str,
    index: &NoitaIndex,
    vfs: Option<&LayeredVfs>,
    nav_requests: &mut Vec<NavTarget>,
) {
    let trimmed = seg.trim();
    if trimmed.is_empty() {
        return;
    }
    let norm = trimmed.replace('\\', "/");
    let norm_key = norm.trim_start_matches("./").trim_start_matches('/');
    if !norm_key.to_ascii_lowercase().ends_with(".xml") {
        ui.label(RichText::new(trimmed).monospace());
        return;
    }

    if let Some(e_idx) = index.lookup_entity_idx(norm_key) {
        let target_key = index.entities[e_idx].entity_key.clone();
        if ui
            .link(RichText::new(trimmed).monospace().color(theme::cyan()))
            .on_hover_text(format!("Open entity: {target_key}"))
            .clicked()
        {
            nav_requests.push(NavTarget::Entity {
                entity_key: target_key,
                highlight_component: None,
                highlight_attr: None,
            });
        }
    } else if vfs.and_then(|v| v.resolve_virtual(norm_key)).is_some() {
        ui.label(RichText::new(trimmed).monospace())
            .on_hover_text(format!("XML file exists in data (non-entity): {norm_key}"));
    } else {
        let hover = if vfs.is_some() {
            format!("Missing XML file (not found in vanilla or enabled mod data): {norm_key}")
        } else {
            format!("XML entity not found in DB (set vanilla data/ folder in Settings to verify non-entity XMLs): {norm_key}")
        };
        ui.label(RichText::new(trimmed).monospace().color(theme::red()))
            .on_hover_text(hover);
    }
}

/// Renders a component attribute value, turning single or comma-separated `.xml` paths into entity links.
pub fn render_attr_value_ui(
    ui: &mut egui::Ui,
    raw_val: &str,
    index: &NoitaIndex,
    vfs: Option<&LayeredVfs>,
    nav_requests: &mut Vec<NavTarget>,
) {
    let lower = raw_val.to_ascii_lowercase();
    if !lower.contains(".xml") {
        ui.label(RichText::new(raw_val).monospace());
        return;
    }

    if raw_val.contains(',') {
        let parts: Vec<&str> = raw_val.split(',').collect();
        if parts
            .iter()
            .any(|p| p.trim().to_ascii_lowercase().ends_with(".xml"))
        {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (i, part) in parts.iter().enumerate() {
                    if i > 0 {
                        ui.label(RichText::new(", ").monospace().weak());
                    }
                    render_xml_segment(ui, part, index, vfs, nav_requests);
                }
            });
            return;
        }
    }

    if raw_val.trim().to_ascii_lowercase().ends_with(".xml") {
        render_xml_segment(ui, raw_val, index, vfs, nav_requests);
    } else {
        ui.label(RichText::new(raw_val).monospace());
    }
}

/// Metadata passed to [`render_attr_name_with_doc`] for attribute hover documentation.
pub struct AttrDocHover<'a> {
    pub attr_name: &'a str,
    pub type_str: &'a str,
    pub default_str: Option<String>,
    pub comment: Option<String>,
    pub highlighted: bool,
}

/// Renders an attribute name with a dotted underline indicator and rich hover documentation popup.
pub fn render_attr_name_with_doc(
    ui: &mut egui::Ui,
    hover_id: egui::Id,
    info: AttrDocHover<'_>,
) {
    let has_hover_info =
        info.comment.is_some() || info.default_str.is_some() || info.type_str != "--";
    let prev_hovered = has_hover_info
        && ui
            .ctx()
            .data(|d| d.get_temp::<bool>(hover_id).unwrap_or(false));

    let mut path_rt = RichText::new(info.attr_name).monospace();
    if info.highlighted {
        path_rt = path_rt.strong().color(theme::gold());
    } else if prev_hovered {
        path_rt = path_rt.strong().color(theme::cyan_hover());
    } else if has_hover_info {
        path_rt = path_rt.color(theme::text_doc());
    }

    let attr_resp = if has_hover_info {
        ui.add(egui::Label::new(path_rt).sense(egui::Sense::hover()))
    } else {
        ui.label(path_rt)
    };

    if has_hover_info {
        let is_hov = attr_resp.hovered();
        ui.ctx().data_mut(|d| d.insert_temp(hover_id, is_hov));
        let y = attr_resp.rect.bottom() - 1.0;
        if is_hov {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Help);
            ui.painter().rect_filled(
                attr_resp.rect.expand2(egui::vec2(3.0, 1.0)),
                2.0,
                theme::doc_hover_fill(),
            );
            ui.painter().hline(
                attr_resp.rect.x_range(),
                y,
                Stroke::new(1.2, theme::cyan_hover()),
            );
        } else {
            let x0 = attr_resp.rect.left();
            let x1 = attr_resp.rect.right();
            let dot_stroke = Stroke::new(1.0, theme::doc_underline());
            let mut x = x0;
            while x < x1 {
                let seg_end = (x + 2.5).min(x1);
                ui.painter().hline(x..=seg_end, y, dot_stroke);
                x += 5.0;
            }
        }

        attr_resp.on_hover_ui(|ui| {
            ui.label(RichText::new(info.attr_name).monospace().strong());
            ui.label(
                RichText::new(format!("Type: {}", info.type_str))
                    .small()
                    .color(theme::muted()),
            );
            if let Some(ref def_s) = info.default_str {
                ui.label(
                    RichText::new(format!("Default: {def_s}"))
                        .small()
                        .monospace()
                        .color(theme::green()),
                );
            }
            if let Some(ref comment) = info.comment {
                ui.add_space(2.0);
                ui.add(egui::Label::new(comment).wrap());
            }
        });
    }
}

/// Renders an attribute provenance badge (`local`, `override`, `default`, or clickable `from <parent>`).
pub fn render_provenance_badge(
    ui: &mut egui::Ui,
    origin_kind: OriginKind,
    origin_file: &str,
    ent_source_file: &str,
    comp_type: &str,
    attr_path: &str,
    nav_requests: &mut Vec<NavTarget>,
) {
    match origin_kind {
        OriginKind::Local => {
            ui.label(RichText::new("local").weak().small());
        }
        OriginKind::Overridden => {
            ui.label(RichText::new("override").small().color(theme::gold()));
        }
        OriginKind::Inherited => {
            if origin_file != ent_source_file {
                let short = origin_file.rsplit('/').next().unwrap_or(origin_file);
                if ui
                    .link(RichText::new(format!("from {short}")).small().color(theme::cyan()))
                    .on_hover_text(origin_file)
                    .clicked()
                {
                    nav_requests.push(NavTarget::Entity {
                        entity_key: origin_file.to_string(),
                        highlight_component: Some(comp_type.to_string()),
                        highlight_attr: Some(attr_path.to_string()),
                    });
                }
            } else {
                ui.label(RichText::new("default").weak().small());
            }
        }
    }
}
