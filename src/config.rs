//! Persistent user configuration, mod registry entries, display scaling, and rebindable keymap.

use crate::export::ExportFormat;
use crate::vfs::{
    auto_detect_noita_data_dir, effective_mod_root, resolve_mod_name_near_path, same_dir,
    DiscoveredMod,
};
use directories::ProjectDirs;
use egui::{Key, Modifiers};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

/// Rebindable global and active-tab keyboard shortcut actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AppAction {
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    SwitchTabEntities,
    SwitchTabSpells,
    SwitchTabSettings,
    AddFilterRow,
    RemoveFilterRow,
    CycleCombinator,
    FocusSearch,
    NavBack,
    NavForward,
    OpenExport,
    CopyExportToClipboard,
    RebuildDatabase,
    AcceptCompletion,
}

impl AppAction {
    pub const ALL: [AppAction; 17] = [
        AppAction::NewTab,
        AppAction::CloseTab,
        AppAction::NextTab,
        AppAction::PrevTab,
        AppAction::SwitchTabEntities,
        AppAction::SwitchTabSpells,
        AppAction::SwitchTabSettings,
        AppAction::AddFilterRow,
        AppAction::RemoveFilterRow,
        AppAction::CycleCombinator,
        AppAction::FocusSearch,
        AppAction::AcceptCompletion,
        AppAction::NavBack,
        AppAction::NavForward,
        AppAction::OpenExport,
        AppAction::CopyExportToClipboard,
        AppAction::RebuildDatabase,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            AppAction::NewTab => "Open New Tab",
            AppAction::CloseTab => "Close Active Tab",
            AppAction::NextTab => "Switch to Next Tab",
            AppAction::PrevTab => "Switch to Previous Tab",
            AppAction::SwitchTabEntities => "Switch to Entities Tab",
            AppAction::SwitchTabSpells => "Switch to Spells Tab",
            AppAction::SwitchTabSettings => "Switch to Settings & DB Tab",
            AppAction::AddFilterRow => "Add Filter Row",
            AppAction::RemoveFilterRow => "Remove Last Filter Row",
            AppAction::CycleCombinator => "Cycle Combinator (AND/OR/XOR)",
            AppAction::FocusSearch => "Focus Search Input",
            AppAction::AcceptCompletion => "Accept Query Autocomplete",
            AppAction::NavBack => "Navigate Back",
            AppAction::NavForward => "Navigate Forward",
            AppAction::OpenExport => "Open Export Dialog",
            AppAction::CopyExportToClipboard => "Quick Copy Export to Clipboard",
            AppAction::RebuildDatabase => "Rebuild Database",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyChord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: String,
}

impl KeyChord {
    pub fn new(ctrl: bool, alt: bool, shift: bool, key: &str) -> Self {
        Self {
            ctrl,
            alt,
            shift,
            key: key.to_string(),
        }
    }

    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        parts.push(self.key.clone());
        parts.join("+")
    }

    pub fn matches(&self, ctx: &egui::Context) -> bool {
        let Some(target_key) = Key::from_name(&self.key) else {
            return false;
        };
        ctx.input(|i| {
            let mods = i.modifiers;
            let ctrl_ok = (mods.ctrl || mods.command) == self.ctrl;
            let alt_ok = mods.alt == self.alt;
            let shift_ok = mods.shift == self.shift;
            ctrl_ok && alt_ok && shift_ok && i.key_pressed(target_key)
        })
    }

    pub fn consume_if_pressed(&self, ctx: &egui::Context) -> bool {
        let Some(target_key) = Key::from_name(&self.key) else {
            return false;
        };
        ctx.input_mut(|i| {
            let mods = i.modifiers;
            let ctrl_ok = (mods.ctrl || mods.command) == self.ctrl;
            let alt_ok = mods.alt == self.alt;
            let shift_ok = mods.shift == self.shift;
            ctrl_ok && alt_ok && shift_ok && i.consume_key(mods, target_key)
        })
    }

    pub fn from_egui_event(mods: &Modifiers, key: Key) -> Self {
        Self {
            ctrl: mods.ctrl || mods.command,
            alt: mods.alt,
            shift: mods.shift,
            key: key.name().to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportPreferences {
    pub format: ExportFormat,
    pub include_headers: bool,
    pub entity_columns: Vec<String>,
    pub spell_columns: Vec<String>,
    pub include_active_filter_cols: bool,
    pub last_export_dir: Option<PathBuf>,
}

impl Default for ExportPreferences {
    fn default() -> Self {
        Self {
            format: ExportFormat::TsvTxt,
            include_headers: true,
            entity_columns: vec!["entity_key".to_string()],
            spell_columns: vec![
                "action_id".to_string(),
                "display_name".to_string(),
                "mana".to_string(),
            ],
            include_active_filter_cols: true,
            last_export_dir: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SearchUiMode {
    #[serde(alias = "legacy")]
    Simple,
    #[default]
    #[serde(alias = "query")]
    Advanced,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModEntry {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub mod_data_dir: Option<PathBuf>,
    #[serde(default)]
    pub actions_lua_path: Option<PathBuf>,
    #[serde(default)]
    pub translations_csv_path: Option<PathBuf>,
    pub db_path: PathBuf,
}

pub fn default_mod_db_path(mod_id: &str) -> PathBuf {
    let safe = sanitize_slug(mod_id);
    ProjectDirs::from("com", "noita", "NoitaCodex")
        .map(|d| d.data_local_dir().join("mods").join(format!("{safe}.db")))
        .unwrap_or_else(|| PathBuf::from(format!("mods/{safe}.db")))
}

pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch == ' ') && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "mod".to_string()
    } else {
        trimmed
    }
}

pub fn unique_mod_id(name: &str, existing: &[ModEntry]) -> String {
    let base = sanitize_slug(name);
    if !existing.iter().any(|m| m.id == base) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{base}_{n}");
        if !existing.iter().any(|m| m.id == cand) {
            return cand;
        }
        n += 1;
    }
}

impl ModEntry {
    pub fn from_discovered(disc: DiscoveredMod, existing: &[ModEntry]) -> Self {
        let id = unique_mod_id(&disc.name, existing);
        let db_path = default_mod_db_path(&id);
        Self {
            id,
            name: disc.name,
            enabled: true,
            mod_data_dir: disc.mod_data_dir,
            actions_lua_path: disc.actions_lua_path,
            translations_csv_path: disc.translations_csv_path,
            db_path,
        }
    }

    pub fn new_blank(existing: &[ModEntry]) -> Self {
        let idx = existing.len() + 1;
        let name = format!("Custom Mod {idx}");
        let id = unique_mod_id(&name, existing);
        let db_path = default_mod_db_path(&id);
        Self {
            id,
            name,
            enabled: true,
            mod_data_dir: None,
            actions_lua_path: None,
            translations_csv_path: None,
            db_path,
        }
    }

    pub fn has_any_source(&self) -> bool {
        self.mod_data_dir.is_some()
            || self.actions_lua_path.is_some()
            || self.translations_csv_path.is_some()
    }
}

fn default_ui_scale() -> f32 {
    1.0
}

fn default_display_language() -> String {
    "English".to_string()
}

pub const DEFAULT_BASE16: [[u8; 3]; 16] = [
    [17, 19, 24],    // base00: Default Background
    [24, 27, 34],    // base01: Panel Background
    [45, 53, 72],    // base02: Selection & UI Border Base
    [102, 114, 138], // base03: Subtle Comments & Borders
    [148, 163, 184], // base04: Muted Secondary Text
    [230, 234, 242], // base05: Primary Foreground Text
    [238, 242, 248], // base06: Light Foreground Text
    [248, 250, 255], // base07: Brightest Highlight Target
    [224, 82, 96],   // base08: Red (Errors & Missing Links)
    [251, 146, 60],  // base09: Orange (Spell Operators)
    [229, 169, 60],  // base0A: Gold (Primary Accent, Attributes, Active Sort)
    [134, 239, 172], // base0B: Green (Strings, Valid & Ready Badges)
    [76, 201, 240],  // base0C: Cyan (Components & Interactive Links)
    [96, 165, 250],  // base0D: Blue (Entity Prefixes)
    [192, 132, 252], // base0E: Purple (Logic Operators)
    [244, 114, 182], // base0F: Pink (Comparison Operators)
];

fn default_base16() -> [[u8; 3]; 16] {
    DEFAULT_BASE16
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemeConfig {
    #[serde(default)]
    pub bg_transparency: f32,
    #[serde(default = "default_base16")]
    pub base16: [[u8; 3]; 16],
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            bg_transparency: 0.0,
            base16: DEFAULT_BASE16,
        }
    }
}

impl ThemeConfig {
    pub fn sanitized(&self) -> Self {
        Self {
            bg_transparency: if self.bg_transparency.is_finite() {
                self.bg_transparency.clamp(0.0, 0.85)
            } else {
                0.0
            },
            base16: self.base16,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserConfig {
    pub vanilla_data_dir: Option<PathBuf>,
    #[serde(default)]
    pub mods: Vec<ModEntry>,
    #[serde(default)]
    pub disable_sprites: bool,
    #[serde(default = "default_true")]
    pub show_titlebar_buttons: bool,
    #[serde(default = "default_true")]
    pub include_child_entities: bool,
    #[serde(default = "default_true")]
    pub match_child_components: bool,
    // Legacy fields retained only for seamless config migration
    #[serde(default, skip_serializing)]
    pub mod_data_dirs: Vec<PathBuf>,
    #[serde(default, skip_serializing)]
    pub custom_actions_lua: Vec<PathBuf>,
    #[serde(default, skip_serializing)]
    pub custom_common_csv: Vec<PathBuf>,
    pub db_output_path: PathBuf,
    pub languages: Vec<String>,
    #[serde(default = "default_display_language")]
    pub display_language: String,
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f32,
    #[serde(default)]
    pub theme: ThemeConfig,
    #[serde(default)]
    pub search_ui_mode: SearchUiMode,
    pub export_prefs: ExportPreferences,
    pub keymap: BTreeMap<AppAction, KeyChord>,
}

impl Default for UserConfig {
    fn default() -> Self {
        let default_db = ProjectDirs::from("com", "noita", "NoitaCodex")
            .map(|d| d.data_local_dir().join("noita.db"))
            .unwrap_or_else(|| PathBuf::from("noita.db"));
        Self {
            vanilla_data_dir: auto_detect_noita_data_dir(),
            mods: Vec::new(),
            disable_sprites: false,
            show_titlebar_buttons: true,
            include_child_entities: true,
            match_child_components: true,
            mod_data_dirs: Vec::new(),
            custom_actions_lua: Vec::new(),
            custom_common_csv: Vec::new(),
            db_output_path: default_db,
            languages: vec!["English".to_string()],
            display_language: default_display_language(),
            ui_scale: default_ui_scale(),
            theme: ThemeConfig::default(),
            search_ui_mode: SearchUiMode::default(),
            export_prefs: ExportPreferences::default(),
            keymap: default_keymap(),
        }
    }
}

pub fn default_keymap() -> BTreeMap<AppAction, KeyChord> {
    let mut m = BTreeMap::new();
    m.insert(AppAction::NewTab, KeyChord::new(true, false, false, "T"));
    m.insert(AppAction::CloseTab, KeyChord::new(true, false, false, "W"));
    m.insert(AppAction::NextTab, KeyChord::new(true, false, false, "Tab"));
    m.insert(AppAction::PrevTab, KeyChord::new(true, false, true, "Tab"));
    m.insert(AppAction::SwitchTabEntities, KeyChord::new(false, false, false, "F1"));
    m.insert(AppAction::SwitchTabSpells, KeyChord::new(false, false, false, "F9"));
    m.insert(AppAction::SwitchTabSettings, KeyChord::new(false, false, false, "F12"));
    m.insert(AppAction::AddFilterRow, KeyChord::new(true, false, false, "N"));
    m.insert(AppAction::RemoveFilterRow, KeyChord::new(true, false, false, "R"));
    m.insert(AppAction::CycleCombinator, KeyChord::new(true, false, true, "T"));
    m.insert(AppAction::FocusSearch, KeyChord::new(true, false, false, "F"));
    m.insert(AppAction::AcceptCompletion, KeyChord::new(false, false, true, "Enter"));
    m.insert(AppAction::NavBack, KeyChord::new(false, true, false, "ArrowLeft"));
    m.insert(AppAction::NavForward, KeyChord::new(false, true, false, "ArrowRight"));
    m.insert(AppAction::OpenExport, KeyChord::new(false, false, false, "F10"));
    m.insert(AppAction::CopyExportToClipboard, KeyChord::new(true, false, true, "C"));
    m.insert(AppAction::RebuildDatabase, KeyChord::new(true, false, false, "B"));
    m
}

impl UserConfig {
    pub fn config_file_path() -> PathBuf {
        ProjectDirs::from("com", "noita", "NoitaCodex")
            .map(|d| d.config_dir().join("config.json"))
            .unwrap_or_else(|| PathBuf::from("noita_codex_config.json"))
    }

    fn legacy_config_file_paths() -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Some(d) = ProjectDirs::from("com", "noita", "NoitaDbStudio") {
            paths.push(d.config_dir().join("config.json"));
        }
        paths.push(PathBuf::from("noita_db_studio_config.json"));
        paths
    }

    pub fn load() -> Self {
        let mut candidates = vec![Self::config_file_path()];
        candidates.extend(Self::legacy_config_file_paths());
        for p in candidates {
            if let Ok(raw) = fs::read_to_string(&p) {
                if let Ok(mut cfg) = serde_json::from_str::<UserConfig>(&raw) {
                    let legacy_ctrl_t = KeyChord::new(true, false, false, "T");
                    if !cfg.keymap.contains_key(&AppAction::NewTab)
                        && cfg.keymap.get(&AppAction::CycleCombinator) == Some(&legacy_ctrl_t)
                    {
                        cfg.keymap.insert(
                            AppAction::CycleCombinator,
                            KeyChord::new(true, false, true, "T"),
                        );
                    }
                    for (act, chord) in default_keymap() {
                        cfg.keymap.entry(act).or_insert(chord);
                    }
                    if !cfg.ui_scale.is_finite() {
                        cfg.ui_scale = default_ui_scale();
                    } else {
                        cfg.ui_scale = cfg.ui_scale.clamp(0.75, 2.5);
                    }
                    cfg.theme = cfg.theme.sanitized();
                    if cfg.display_language.trim().is_empty() {
                        cfg.display_language = cfg
                            .languages
                            .first()
                            .cloned()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(default_display_language);
                    }

                    // Migrate legacy mod_data_dirs / custom_actions_lua / custom_common_csv once
                    let vdir_opt = cfg.vanilla_data_dir.clone();
                    for dir in std::mem::take(&mut cfg.mod_data_dirs) {
                        if let Some(ref vdir) = vdir_opt {
                            let vnested = vdir.join("data");
                            if same_dir(&dir, vdir) || same_dir(&dir, &vnested) {
                                continue;
                            }
                        }
                        if cfg
                            .mods
                            .iter()
                            .any(|m| m.mod_data_dir.as_ref().map(|p| same_dir(p, &dir)).unwrap_or(false))
                        {
                            continue;
                        }
                        let name = resolve_mod_name_near_path(&dir);
                        let id = unique_mod_id(&name, &cfg.mods);
                        let db_path = default_mod_db_path(&id);
                        cfg.mods.push(ModEntry {
                            id,
                            name,
                            enabled: true,
                            mod_data_dir: Some(dir),
                            actions_lua_path: None,
                            translations_csv_path: None,
                            db_path,
                        });
                    }
                    for lua in std::mem::take(&mut cfg.custom_actions_lua) {
                        if cfg
                            .mods
                            .iter()
                            .any(|m| m.actions_lua_path.as_ref() == Some(&lua))
                        {
                            continue;
                        }
                        let name = resolve_mod_name_near_path(&lua);
                        let id = unique_mod_id(&name, &cfg.mods);
                        let db_path = default_mod_db_path(&id);
                        cfg.mods.push(ModEntry {
                            id,
                            name,
                            enabled: true,
                            mod_data_dir: None,
                            actions_lua_path: Some(lua),
                            translations_csv_path: None,
                            db_path,
                        });
                    }
                    for csv_p in std::mem::take(&mut cfg.custom_common_csv) {
                        if cfg
                            .mods
                            .iter()
                            .any(|m| m.translations_csv_path.as_ref() == Some(&csv_p))
                        {
                            continue;
                        }
                        let name = resolve_mod_name_near_path(&csv_p);
                        let id = unique_mod_id(&name, &cfg.mods);
                        let db_path = default_mod_db_path(&id);
                        cfg.mods.push(ModEntry {
                            id,
                            name,
                            enabled: true,
                            mod_data_dir: None,
                            actions_lua_path: None,
                            translations_csv_path: Some(csv_p),
                            db_path,
                        });
                    }
                    for m in &mut cfg.mods {
                        if let Some(ref dir) = m.mod_data_dir {
                            let promoted = effective_mod_root(dir);
                            if promoted != *dir {
                                m.mod_data_dir = Some(promoted);
                            }
                        }
                    }
                    return cfg;
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let p = Self::config_file_path();
        if let Some(parent) = p.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(p, json);
        }
    }

    pub fn shortcut_label(&self, action: AppAction) -> String {
        self.keymap
            .get(&action)
            .map(|c| c.display())
            .unwrap_or_default()
    }

    pub fn enabled_mods(&self) -> Vec<&ModEntry> {
        self.mods.iter().filter(|m| m.enabled).collect()
    }

    pub fn merge_discovered_mods(&mut self, found: Vec<DiscoveredMod>) -> usize {
        let mut added = 0usize;
        for disc in found {
            let already_exists = self.mods.iter().any(|existing| {
                let same_data = match (&existing.mod_data_dir, &disc.mod_data_dir) {
                    (Some(a), Some(b)) => {
                        same_dir(a, b) || same_dir(&effective_mod_root(a), &effective_mod_root(b))
                    }
                    _ => false,
                };
                let same_lua = existing.actions_lua_path.is_some()
                    && existing.actions_lua_path == disc.actions_lua_path;
                let same_csv = existing.translations_csv_path.is_some()
                    && existing.translations_csv_path == disc.translations_csv_path;
                same_data || same_lua || same_csv
            });
            if !already_exists {
                let entry = ModEntry::from_discovered(disc, &self.mods);
                self.mods.push(entry);
                added += 1;
            }
        }
        added
    }
}
