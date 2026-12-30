//! Global Base16 color theme, automatic semantic highlight derivation, and background transparency.

use crate::config::{ThemeConfig, DEFAULT_BASE16};
use egui::{Color32, Stroke};
use std::sync::{OnceLock, RwLock};

/// Human-readable labels and semantic roles for each Base16 slot (`base00`–`base0F`).
pub const BASE16_SLOTS: [(&str, &str); 16] = [
    ("base00", "Default background"),
    ("base01", "Panels & status bars"),
    ("base02", "Selection & active tint"),
    ("base03", "Comments & subtle borders"),
    ("base04", "Muted secondary text"),
    ("base05", "Default text"),
    ("base06", "Light text"),
    ("base07", "Brightest highlight"),
    ("base08", "Red (errors & missing)"),
    ("base09", "Orange (spell operators)"),
    ("base0A", "Gold (accent & attributes)"),
    ("base0B", "Green (strings & valid)"),
    ("base0C", "Cyan (components & links)"),
    ("base0D", "Blue (entity prefixes)"),
    ("base0E", "Purple (logic operators)"),
    ("base0F", "Pink (comparison ops)"),
];

/// Complete palette of UI surfaces, borders, text shades, and query syntax highlights
/// derived automatically from a 16-color Base16 theme and background transparency.
#[derive(Debug, Clone, Copy)]
pub struct DerivedTheme {
    pub is_light: bool,
    pub bg_alpha: u8,

    pub window_bg: Color32,
    pub panel_bg: Color32,
    pub subpanel_bg: Color32,
    pub extreme_bg: Color32,
    pub editor_bg: Color32,
    pub popup_bg: Color32,
    pub selected_bg: Color32,

    pub border: Color32,
    pub border_strong: Color32,
    pub border_card: Color32,
    pub border_subtle: Color32,
    pub border_popup: Color32,

    pub text: Color32,
    pub text_soft: Color32,
    pub text_doc: Color32,
    pub muted: Color32,
    pub muted_dim: Color32,

    pub gold: Color32,
    pub cyan: Color32,
    pub cyan_hover: Color32,
    pub red: Color32,
    pub red_syntax: Color32,
    pub green: Color32,
    pub yellow: Color32,
    pub orange: Color32,
    pub amber: Color32,
    pub purple: Color32,
    pub blue: Color32,
    pub pink: Color32,
    pub aqua: Color32,

    pub doc_hover_fill: Color32,
    pub doc_underline: Color32,
}

fn rgb_luminance(c: [u8; 3]) -> f32 {
    0.2126 * (c[0] as f32 / 255.0)
        + 0.7152 * (c[1] as f32 / 255.0)
        + 0.0722 * (c[2] as f32 / 255.0)
}

fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        ((a[0] as f32) * (1.0 - t) + (b[0] as f32) * t).round() as u8,
        ((a[1] as f32) * (1.0 - t) + (b[1] as f32) * t).round() as u8,
        ((a[2] as f32) * (1.0 - t) + (b[2] as f32) * t).round() as u8,
    ]
}

fn rgba(c: [u8; 3], a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], a)
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// Derives all surface, border, text, and highlight colors from `cfg`.
pub fn derive_theme(cfg: &ThemeConfig) -> DerivedTheme {
    let b = cfg.base16;
    let transparency = if cfg.bg_transparency.is_finite() {
        cfg.bg_transparency.clamp(0.0, 0.85)
    } else {
        0.0
    };
    let bg_alpha = ((1.0 - transparency) * 255.0).round().clamp(38.0, 255.0) as u8;
    let subpanel_alpha = ((bg_alpha as f32) * 0.92).round().max(34.0) as u8;
    let popup_alpha = bg_alpha.max(225);
    let selected_alpha = bg_alpha.max(145);

    let is_light = rgb_luminance(b[0]) > 0.55;
    let deep_target = if is_light { [255, 255, 255] } else { [0, 0, 0] };

    let subpanel_rgb = lerp_rgb(b[0], b[1], 0.55);
    let extreme_rgb = lerp_rgb(b[0], deep_target, 0.14);
    let editor_rgb = lerp_rgb(b[0], deep_target, 0.26);

    let border_subtle_rgb = lerp_rgb(b[1], b[2], 0.68);
    let border_rgb = lerp_rgb(b[2], b[3], 0.18);
    let border_card_rgb = lerp_rgb(b[2], b[3], 0.28);
    let border_strong_rgb = lerp_rgb(b[2], b[3], 0.52);
    let border_popup_rgb = lerp_rgb(b[2], b[3], 0.72);

    let text_soft_rgb = lerp_rgb(b[4], b[5], 0.92);
    let text_doc_rgb = lerp_rgb(b[5], b[12], 0.18);
    let muted_dim_rgb = lerp_rgb(b[3], b[4], 0.68);

    // Highlight accents automatically derived from base07..base0F
    let cyan_hover_rgb = lerp_rgb(b[12], b[7], 0.32);
    let aqua_rgb = lerp_rgb(b[12], b[7], 0.52);
    let red_syntax_rgb = lerp_rgb(lerp_rgb(b[8], b[9], 0.18), b[7], 0.14);
    let yellow_rgb = lerp_rgb(b[10], b[7], 0.22);
    let amber_rgb = lerp_rgb(b[10], b[9], 0.45);
    let doc_underline_rgb = lerp_rgb(b[3], b[12], 0.45);

    DerivedTheme {
        is_light,
        bg_alpha,

        window_bg: rgba(b[0], bg_alpha),
        panel_bg: rgba(b[1], bg_alpha),
        subpanel_bg: rgba(subpanel_rgb, subpanel_alpha),
        extreme_bg: rgba(extreme_rgb, subpanel_alpha),
        editor_bg: rgba(editor_rgb, subpanel_alpha),
        popup_bg: rgba(subpanel_rgb, popup_alpha),
        selected_bg: rgba(b[2], selected_alpha),

        border: rgb(border_rgb),
        border_strong: rgb(border_strong_rgb),
        border_card: rgb(border_card_rgb),
        border_subtle: rgb(border_subtle_rgb),
        border_popup: rgb(border_popup_rgb),

        text: rgb(b[5]),
        text_soft: rgb(text_soft_rgb),
        text_doc: rgb(text_doc_rgb),
        muted: rgb(b[4]),
        muted_dim: rgb(muted_dim_rgb),

        gold: rgb(b[10]),
        cyan: rgb(b[12]),
        cyan_hover: rgb(cyan_hover_rgb),
        red: rgb(b[8]),
        red_syntax: rgb(red_syntax_rgb),
        green: rgb(b[11]),
        yellow: rgb(yellow_rgb),
        orange: rgb(b[9]),
        amber: rgb(amber_rgb),
        purple: rgb(b[14]),
        blue: rgb(b[13]),
        pink: rgb(b[15]),
        aqua: rgb(aqua_rgb),

        doc_hover_fill: rgba(b[12], 28),
        doc_underline: rgba(doc_underline_rgb, 110),
    }
}

static ACTIVE_THEME: OnceLock<RwLock<DerivedTheme>> = OnceLock::new();

fn active_lock() -> &'static RwLock<DerivedTheme> {
    ACTIVE_THEME.get_or_init(|| RwLock::new(derive_theme(&ThemeConfig::default())))
}

/// Returns the active global derived palette.
pub fn current() -> DerivedTheme {
    *active_lock().read().unwrap_or_else(|e| e.into_inner())
}

/// Recomputes the global derived palette from `cfg` and applies it to `egui::Visuals`.
pub fn apply_theme(ctx: &egui::Context, cfg: &ThemeConfig) {
    let t = derive_theme(cfg);
    {
        let mut guard = active_lock().write().unwrap_or_else(|e| e.into_inner());
        *guard = t;
    }

    let mut visuals = if t.is_light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };

    visuals.window_fill = t.window_bg;
    visuals.panel_fill = t.panel_bg;
    visuals.extreme_bg_color = t.extreme_bg;
    visuals.faint_bg_color = t.subpanel_bg;
    visuals.code_bg_color = t.editor_bg;
    visuals.window_stroke = Stroke::new(1.0, t.border_strong);

    visuals.override_text_color = None;
    visuals.hyperlink_color = t.cyan;
    visuals.warn_fg_color = t.yellow;
    visuals.error_fg_color = t.red;

    visuals.selection.bg_fill = t.selected_bg;
    visuals.selection.stroke = Stroke::new(1.0, t.gold);

    let b = cfg.base16;
    let ctrl_alpha = t.bg_alpha.max(190);
    let ctrl_bg = rgba(lerp_rgb(b[1], b[2], 0.45), ctrl_alpha);
    let ctrl_hover = rgba(lerp_rgb(b[2], b[3], 0.25), ctrl_alpha);
    let ctrl_active = rgba(lerp_rgb(b[2], b[10], 0.22), ctrl_alpha);

    visuals.widgets.noninteractive.bg_fill = t.panel_bg;
    visuals.widgets.noninteractive.weak_bg_fill = t.subpanel_bg;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, t.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, t.text);

    visuals.widgets.inactive.bg_fill = ctrl_bg;
    visuals.widgets.inactive.weak_bg_fill = ctrl_bg;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, t.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, t.text);

    visuals.widgets.hovered.bg_fill = ctrl_hover;
    visuals.widgets.hovered.weak_bg_fill = ctrl_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, t.cyan);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, t.text);

    visuals.widgets.active.bg_fill = ctrl_active;
    visuals.widgets.active.weak_bg_fill = ctrl_active;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, t.gold);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, t.text);

    visuals.widgets.open.bg_fill = t.popup_bg;
    visuals.widgets.open.weak_bg_fill = t.popup_bg;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, t.border_popup);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, t.text);

    ctx.set_visuals(visuals);
}

/// Formats an RGB triplet as `#RRGGBB` uppercase hex.
pub fn format_hex(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// Validates whether a Base16 slot equals its built-in default color.
pub fn is_default_theme(cfg: &ThemeConfig) -> bool {
    cfg.bg_transparency.abs() < 0.001 && cfg.base16 == DEFAULT_BASE16
}

pub fn window_bg() -> Color32 { current().window_bg }
pub fn subpanel_bg() -> Color32 { current().subpanel_bg }
pub fn editor_bg() -> Color32 { current().editor_bg }
pub fn popup_bg() -> Color32 { current().popup_bg }
pub fn selected_bg() -> Color32 { current().selected_bg }
pub fn border() -> Color32 { current().border }
pub fn border_strong() -> Color32 { current().border_strong }
pub fn border_card() -> Color32 { current().border_card }
pub fn border_subtle() -> Color32 { current().border_subtle }
pub fn border_popup() -> Color32 { current().border_popup }
pub fn text() -> Color32 { current().text }
pub fn text_soft() -> Color32 { current().text_soft }
pub fn text_doc() -> Color32 { current().text_doc }
pub fn muted() -> Color32 { current().muted }
pub fn muted_dim() -> Color32 { current().muted_dim }
pub fn gold() -> Color32 { current().gold }
pub fn cyan() -> Color32 { current().cyan }
pub fn cyan_hover() -> Color32 { current().cyan_hover }
pub fn red() -> Color32 { current().red }
pub fn red_syntax() -> Color32 { current().red_syntax }
pub fn green() -> Color32 { current().green }
pub fn yellow() -> Color32 { current().yellow }
pub fn orange() -> Color32 { current().orange }
pub fn amber() -> Color32 { current().amber }
pub fn purple() -> Color32 { current().purple }
pub fn blue() -> Color32 { current().blue }
pub fn pink() -> Color32 { current().pink }
pub fn aqua() -> Color32 { current().aqua }
pub fn doc_hover_fill() -> Color32 { current().doc_hover_fill }
pub fn doc_underline() -> Color32 { current().doc_underline }
