//! Multi-line syntax-highlighted query editor dock with floating autocomplete and component docs.

use crate::adv_query::{
    compute_completions, compute_spell_completions, parse_advanced_query_for, CompletionSet,
    HighlightKind, ParsedAdvQuery, QueryDomain,
};
use crate::comp_docs::ComponentDocs;
use crate::config::KeyChord;
use crate::db::NoitaIndex;
use crate::query::Combinator;
use crate::ui::theme;
use egui::text::{CCursor, CCursorRange, LayoutJob};
use egui::{Color32, FontId, Key, RichText, Stroke, TextFormat};

/// Persistent editor text, cursor tracking, parse cache, and autocomplete state for a query dock.
pub struct AdvQueryDockState {
    pub query: String,
    pub cursor_char: usize,
    pub comp_selected: usize,
    pub comp_dismissed: bool,
    pub pending_insert: Option<(usize, usize, String)>,
    pub cached_parse_sig: String,
    pub cached_parsed: Option<ParsedAdvQuery>,
}

impl Default for AdvQueryDockState {
    fn default() -> Self {
        Self {
            query: String::new(),
            cursor_char: 0,
            comp_selected: 0,
            comp_dismissed: false,
            pending_insert: None,
            cached_parse_sig: String::new(),
            cached_parsed: None,
        }
    }
}

impl AdvQueryDockState {
    /// Clears query text, cursor position, and cached parse tree.
    pub fn clear(&mut self) {
        self.query.clear();
        self.cursor_char = 0;
        self.comp_selected = 0;
        self.comp_dismissed = false;
        self.pending_insert = None;
        self.cached_parse_sig.clear();
        self.cached_parsed = None;
    }

    /// Parses and caches the query AST whenever the text, combinator, or domain changes.
    pub fn ensure_parsed(&mut self, combinator: Combinator, domain: QueryDomain) -> ParsedAdvQuery {
        let sig = format!("{domain:?}|{combinator:?}|{}", self.query);
        if self.cached_parse_sig != sig || self.cached_parsed.is_none() {
            self.cached_parsed = Some(parse_advanced_query_for(&self.query, combinator, domain));
            self.cached_parse_sig = sig;
        }
        self.cached_parsed.as_ref().unwrap().clone()
    }
}

fn highlight_color(kind: HighlightKind) -> (Color32, Option<Stroke>) {
    let t = theme::current();
    match kind {
        HighlightKind::Whitespace | HighlightKind::BareText => (t.text, None),
        HighlightKind::Paren | HighlightKind::Colon => (t.muted, None),
        HighlightKind::LogicOp => (t.purple, None),
        HighlightKind::ComponentName => (t.cyan, None),
        HighlightKind::InstanceTag => (t.amber, None),
        HighlightKind::AttrName => (t.gold, None),
        HighlightKind::EntityPrefix => (t.blue, None),
        HighlightKind::CmpOp => (t.pink, None),
        HighlightKind::Quoted => (t.green, None),
        HighlightKind::Value => (t.aqua, None),
        HighlightKind::SpellOp => (t.orange, None),
        HighlightKind::Error => (
            t.red_syntax,
            Some(Stroke::new(1.5_f32, t.red_syntax)),
        ),
    }
}

fn build_adv_layout_job(text: &str, parsed: &ParsedAdvQuery, wrap_width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    let font_id = FontId::monospace(13.0);
    let default_fmt = TextFormat {
        font_id: font_id.clone(),
        color: theme::text(),
        ..Default::default()
    };

    let mut pos = 0usize;
    for sp in &parsed.highlights {
        let s = sp.start.min(text.len());
        let e = sp.end.min(text.len());
        if s > pos && text.is_char_boundary(pos) && text.is_char_boundary(s) {
            job.append(&text[pos..s], 0.0, default_fmt.clone());
            pos = s;
        }
        let slice_start = s.max(pos);
        if e > slice_start && text.is_char_boundary(slice_start) && text.is_char_boundary(e) {
            let (color, underline) = highlight_color(sp.kind);
            let mut fmt = TextFormat {
                font_id: font_id.clone(),
                color,
                ..Default::default()
            };
            if let Some(u) = underline {
                fmt.underline = u;
            }
            job.append(&text[slice_start..e], 0.0, fmt);
            pos = e;
        }
    }
    if pos < text.len() && text.is_char_boundary(pos) {
        job.append(&text[pos..], 0.0, default_fmt);
    }
    job.wrap.max_width = wrap_width;
    job
}

fn replace_char_range(text: &mut String, start_char: usize, end_char: usize, insert: &str) -> usize {
    let total = text.chars().count();
    let sc = start_char.min(total);
    let ec = end_char.min(total).max(sc);
    let sb = text.char_indices().nth(sc).map(|(b, _)| b).unwrap_or(text.len());
    let eb = text.char_indices().nth(ec).map(|(b, _)| b).unwrap_or(text.len());
    text.replace_range(sb..eb, insert);
    sc + insert.chars().count()
}

/// Events emitted by [`show_adv_query_dock`] during a frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct AdvQueryDockOutcome {
    pub query_changed: bool,
    pub cycle_combinator: bool,
    pub clear_clicked: bool,
}

/// Renders the syntax-highlighted query editor, embedded scope/combine/clear controls, and autocomplete overlay.
pub fn show_adv_query_dock(
    ui: &mut egui::Ui,
    panel_id: &'static str,
    domain: QueryDomain,
    index: &NoitaIndex,
    docs: &ComponentDocs,
    accept_chord: Option<&KeyChord>,
    accept_hint: &str,
    combinator: Combinator,
    matched_count: usize,
    item_noun: &str,
    hint_text: &str,
    focus_requested: &mut bool,
    state: &mut AdvQueryDockState,
    scope_controls: impl FnOnce(&mut egui::Ui),
) -> AdvQueryDockOutcome {
    let mut outcome = AdvQueryDockOutcome::default();

    let editor_id = ui.make_persistent_id((panel_id, "editor"));
    let had_focus = ui.memory(|m| m.has_focus(editor_id));

    let mut pending_cursor: Option<usize> = None;
    if let Some((s_c, e_c, ins)) = state.pending_insert.take() {
        let new_c = replace_char_range(&mut state.query, s_c, e_c, &ins);
        state.cursor_char = new_c;
        state.comp_selected = 0;
        state.comp_dismissed = false;
        pending_cursor = Some(new_c);
        outcome.query_changed = true;
    }

    let completions: CompletionSet = if had_focus && !state.comp_dismissed {
        match domain {
            QueryDomain::Entities => compute_completions(index, docs, &state.query, state.cursor_char),
            QueryDomain::Spells => {
                compute_spell_completions(index, docs, &state.query, state.cursor_char)
            }
        }
    } else {
        CompletionSet {
            replace_start_char: state.cursor_char,
            replace_end_char: state.cursor_char,
            items: Vec::new(),
        }
    };

    if completions.items.is_empty() || state.comp_selected >= completions.items.len() {
        state.comp_selected = 0;
    }

    let mut move_sel: isize = 0;
    let mut dismiss_comp = false;
    let mut accept_comp = false;
    if had_focus && !state.comp_dismissed && !completions.items.is_empty() {
        ui.ctx().input_mut(|i| {
            if let Some(chord) = accept_chord {
                if let Some(target_key) = Key::from_name(&chord.key) {
                    let m = i.modifiers;
                    let ctrl_ok = (m.ctrl || m.command) == chord.ctrl;
                    let alt_ok = m.alt == chord.alt;
                    let shift_ok = m.shift == chord.shift;
                    if ctrl_ok && alt_ok && shift_ok && i.consume_key(m, target_key) {
                        accept_comp = true;
                    }
                }
            }
            if !accept_comp {
                let m = i.modifiers;
                if !m.ctrl && !m.alt && !m.command && i.consume_key(m, Key::ArrowDown) {
                    move_sel = 1;
                } else if !m.ctrl && !m.alt && !m.command && i.consume_key(m, Key::ArrowUp) {
                    move_sel = -1;
                } else if i.consume_key(m, Key::Escape) {
                    dismiss_comp = true;
                }
            }
        });
    }

    let scroll_to_sel = move_sel != 0;
    if dismiss_comp {
        state.comp_dismissed = true;
    } else if move_sel != 0 && !completions.items.is_empty() {
        let len = completions.items.len() as isize;
        let cur = state.comp_selected as isize;
        state.comp_selected = ((cur + move_sel).rem_euclid(len)) as usize;
    } else if accept_comp && !completions.items.is_empty() {
        let item = &completions.items[state.comp_selected];
        let new_c = replace_char_range(
            &mut state.query,
            completions.replace_start_char,
            completions.replace_end_char,
            &item.insert_text,
        );
        state.cursor_char = new_c;
        state.comp_selected = 0;
        state.comp_dismissed = false;
        pending_cursor = Some(new_c);
        outcome.query_changed = true;
    }

    let parsed_for_ui = state.ensure_parsed(combinator, domain);

    let pane_avail = ui.available_size();
    let inner_w = (pane_avail.x - 20.0).max(120.0);
    let inner_h = (pane_avail.y - 12.0).max(0.0);
    let mut scope_controls_opt = Some(scope_controls);
    let panel_resp = egui::Frame::new()
        .fill(theme::subpanel_bg())
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(inner_w);
            ui.set_min_height(inner_h);
            ui.set_max_height(inner_h);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Query").strong());
                if let Some(ref err) = parsed_for_ui.error {
                    ui.label(
                        RichText::new(format!("Syntax error: {}", err.message))
                            .small()
                            .color(theme::red_syntax()),
                    );
                } else if parsed_for_ui.is_empty {
                    ui.label(
                        RichText::new(format!("Showing {matched_count} {item_noun}"))
                            .small()
                            .weak(),
                    );
                } else {
                    ui.label(
                        RichText::new(format!("Valid · {matched_count} matched"))
                            .small()
                            .color(theme::green()),
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Enter: newline · {accept_hint}: accept autocomplete"
                        ))
                        .small()
                        .weak(),
                    );
                });
            });

            ui.add_space(2.0);

            ui.horizontal_wrapped(|ui| {
                if let Some(render_scope) = scope_controls_opt.take() {
                    render_scope(ui);
                }
                ui.separator();
                if ui
                    .button(format!("Combine: {}", combinator.label()))
                    .on_hover_text("Combinator used between newline-separated query lines")
                    .clicked()
                {
                    outcome.cycle_combinator = true;
                }
                if ui.button("Clear").clicked() {
                    outcome.clear_clicked = true;
                }
            });

            ui.add_space(4.0);

            let prev_text = state.query.clone();
            let parsed_snapshot = parsed_for_ui.clone();
            let mut layouter = |ui: &egui::Ui, text: &str, wrap_width: f32| {
                let job = if text == prev_text {
                    build_adv_layout_job(text, &parsed_snapshot, wrap_width)
                } else {
                    let fresh = parse_advanced_query_for(text, combinator, domain);
                    build_adv_layout_job(text, &fresh, wrap_width)
                };
                ui.fonts(|f| f.layout_job(job))
            };

            let border_color = if parsed_for_ui.error.is_some() {
                theme::red_syntax()
            } else if had_focus || pending_cursor.is_some() {
                theme::gold()
            } else {
                theme::border_subtle()
            };

            let box_frame = egui::Frame::new()
                .fill(theme::editor_bg())
                .stroke(Stroke::new(1.0_f32, border_color))
                .corner_radius(4_u8)
                .inner_margin(6.0)
                .show(ui, |ui| {
                    let scroll_h = (ui.available_height() - 12.0).max(24.0);
                    let desired_rows = (scroll_h / 16.0).floor().clamp(1.0, 3.0) as usize;
                    egui::ScrollArea::vertical()
                        .id_salt((panel_id, "scroll"))
                        .auto_shrink([false, false])
                        .min_scrolled_height(scroll_h)
                        .max_height(scroll_h)
                        .show(ui, |ui| {
                            let mut te_out = egui::TextEdit::multiline(&mut state.query)
                                .id(editor_id)
                                .frame(false)
                                .desired_width(f32::INFINITY)
                                .desired_rows(desired_rows)
                                .hint_text(hint_text)
                                .layouter(&mut layouter)
                                .show(ui);

                            if *focus_requested {
                                te_out.response.request_focus();
                                *focus_requested = false;
                            }
                            if let Some(new_c) = pending_cursor {
                                let c = CCursor::new(new_c);
                                te_out
                                    .state
                                    .cursor
                                    .set_char_range(Some(CCursorRange::two(c, c)));
                                te_out.state.store(ui.ctx(), te_out.response.id);
                                te_out.response.request_focus();
                            } else if let Some(range) = te_out.state.cursor.char_range() {
                                if te_out.response.has_focus() || te_out.response.changed() {
                                    state.cursor_char = range.primary.index;
                                }
                            }
                            if state.query != prev_text {
                                state.comp_dismissed = false;
                                state.comp_selected = 0;
                                outcome.query_changed = true;
                            }
                        });
                });

            box_frame.response.rect
        });

    let editor_rect = panel_resp.inner;

    let show_popup = (had_focus || pending_cursor.is_some())
        && !state.comp_dismissed
        && !completions.items.is_empty();
    if show_popup {
        let space_above = (editor_rect.top() - 42.0).max(0.0);
        let place_above = space_above >= 110.0;
        let max_list_h = if place_above {
            (space_above - 64.0).clamp(72.0, 220.0)
        } else {
            (ui.ctx().screen_rect().bottom() - editor_rect.bottom() - 64.0).clamp(72.0, 220.0)
        };
        let (pivot, anchor) = if place_above {
            (
                egui::Align2::LEFT_BOTTOM,
                egui::pos2(editor_rect.left(), editor_rect.top() - 6.0),
            )
        } else {
            (
                egui::Align2::LEFT_TOP,
                egui::pos2(editor_rect.left(), editor_rect.bottom() + 6.0),
            )
        };
        let mut clicked_item: Option<String> = None;

        egui::Area::new(ui.make_persistent_id((panel_id, "comp_popup")))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(anchor)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .fill(theme::popup_bg())
                    .stroke(Stroke::new(1.0_f32, theme::border_popup()))
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        let screen_w = ui.ctx().screen_rect().width().max(240.0);
                        ui.set_min_width(380.0_f32.min((screen_w - 24.0).max(180.0)));
                        ui.set_max_width(540.0_f32.min((screen_w - 16.0).max(200.0)));

                        if let Some(sel_item) = completions.items.get(state.comp_selected) {
                            if sel_item.doc_comment.is_some()
                                || sel_item.doc_default.is_some()
                                || sel_item.doc_type.is_some()
                            {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(&sel_item.display)
                                            .monospace()
                                            .strong()
                                            .color(theme::gold()),
                                    );
                                    if let Some(ref dt) = sel_item.doc_type {
                                        ui.label(RichText::new(dt).monospace().color(theme::muted()));
                                    }
                                    if let Some(ref def) = sel_item.doc_default {
                                        ui.label(
                                            RichText::new(format!("Default: {def}"))
                                                .monospace()
                                                .color(theme::green()),
                                        );
                                    }
                                });
                                if let Some(ref comm) = sel_item.doc_comment {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(comm).color(theme::text_soft()),
                                        )
                                        .wrap(),
                                    );
                                }
                                ui.separator();
                            }
                        }

                        egui::ScrollArea::vertical()
                            .id_salt((panel_id, "comp_list"))
                            .max_height(max_list_h)
                            .show(ui, |ui| {
                                for (idx, item) in completions.items.iter().take(24).enumerate() {
                                    let selected = idx == state.comp_selected;
                                    let bg = if selected {
                                        theme::selected_bg()
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    let resp = egui::Frame::new()
                                        .fill(bg)
                                        .inner_margin(3.0)
                                        .show(ui, |ui| {
                                            let screen_w = ui.ctx().screen_rect().width().max(240.0);
                                            ui.set_min_width(
                                                360.0_f32.min((screen_w - 40.0).max(160.0)),
                                            );
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(item.kind.label())
                                                        .monospace()
                                                        .small()
                                                        .color(theme::muted()),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&item.display)
                                                            .monospace()
                                                            .color(if selected {
                                                                theme::gold()
                                                            } else {
                                                                theme::text_soft()
                                                            }),
                                                    )
                                                    .selectable(false),
                                                );
                                                if let Some(ref dt) = item.doc_type {
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.label(
                                                                RichText::new(dt)
                                                                    .monospace()
                                                                    .small()
                                                                    .color(theme::muted_dim()),
                                                            );
                                                        },
                                                    );
                                                }
                                            });
                                        })
                                        .response
                                        .interact(egui::Sense::click());
                                    if item.doc_comment.is_some()
                                        || item.doc_default.is_some()
                                        || item.doc_type.is_some()
                                    {
                                        resp.clone().on_hover_ui(|ui| {
                                            ui.label(RichText::new(&item.display).monospace().strong());
                                            if let Some(ref dt) = item.doc_type {
                                                ui.label(
                                                    RichText::new(format!("Type: {dt}"))
                                                        .small()
                                                        .color(theme::muted()),
                                                );
                                            }
                                            if let Some(ref def) = item.doc_default {
                                                ui.label(
                                                    RichText::new(format!("Default: {def}"))
                                                        .small()
                                                        .monospace()
                                                        .color(theme::green()),
                                                );
                                            }
                                            if let Some(ref comm) = item.doc_comment {
                                                ui.add(egui::Label::new(comm).wrap());
                                            }
                                        });
                                    }
                                    if selected && scroll_to_sel {
                                        resp.scroll_to_me(None);
                                    }
                                    if resp.clicked() {
                                        clicked_item = Some(item.insert_text.clone());
                                    }
                                }
                            });

                        ui.separator();
                        ui.label(
                            RichText::new(format!(
                                "Up/Down navigate · {accept_hint} or click to insert · Esc dismiss"
                            ))
                            .small()
                            .weak(),
                        );
                    });
            });

        if let Some(ins) = clicked_item {
            state.pending_insert = Some((
                completions.replace_start_char,
                completions.replace_end_char,
                ins,
            ));
            ui.memory_mut(|m| m.request_focus(editor_id));
            ui.ctx().request_repaint();
        }
    }

    outcome
}
