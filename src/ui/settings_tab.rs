//! Settings, vanilla & mod SQLite database builder, display scaling, and keymap editor.

use crate::config::{
    default_keymap, default_mod_db_path, unique_mod_id, AppAction, KeyChord, ModEntry,
    SearchUiMode, ThemeConfig, UserConfig,
};
use crate::db::{BuildConfig, BuildModConfig, BuildProgress, NoitaIndex};
use crate::ui::theme;
use crate::ui::widgets::render_mono_hscroll_box;
use crate::ui::workspace::{AppContext, NavTarget, WorkspaceTool};
use crate::vfs::{
    auto_detect_mods, inspect_mod_folder, resolve_mod_name_near_path, same_dir,
    scan_mods_directory, DiscoveredMod,
};
use egui::{Key, RichText};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// Target database scope for a background build job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildRequestKind {
    Vanilla,
    SingleMod(String),
    AllEnabledMods,
    VanillaAndMods,
}

/// Asynchronous native file/folder dialog result received from a background thread.
pub enum DialogOutcome {
    VanillaFolder(Option<PathBuf>),
    VanillaDb(Option<PathBuf>),
    AddModFolder(Option<PathBuf>),
    ScanModsFolder(Option<(PathBuf, Vec<DiscoveredMod>)>),
    AutoDetectMods(Vec<DiscoveredMod>),
    ModDataDir(String, Option<PathBuf>),
    ModActionsLua(String, Option<PathBuf>),
    ModTranslationsCsv(String, Option<PathBuf>),
}

/// Settings & Database Builder tool state.
pub struct SettingsTab {
    pub preserve_groups: bool,
    pub capturing_action: Option<AppAction>,
    pub build_rx: Option<Receiver<Result<BuildProgress, Result<NoitaIndex, String>>>>,
    pub dialog_rx: Option<Receiver<DialogOutcome>>,
    pub last_mod_browse_dir: Option<PathBuf>,
    pub translations_dirty: bool,
    pub progress_text: String,
    pub progress_fraction: f32,
    pub build_request: Option<BuildRequestKind>,
}

impl Default for SettingsTab {
    fn default() -> Self {
        Self {
            preserve_groups: true,
            capturing_action: None,
            build_rx: None,
            dialog_rx: None,
            last_mod_browse_dir: None,
            translations_dirty: false,
            progress_text: String::new(),
            progress_fraction: 0.0,
            build_request: None,
        }
    }
}

fn initial_dialog_dir(path: Option<&std::path::Path>) -> Option<PathBuf> {
    let p = path?;
    if p.is_dir() {
        return Some(p.to_path_buf());
    }
    for anc in p.ancestors() {
        if anc.is_dir() {
            return Some(anc.to_path_buf());
        }
    }
    None
}

fn initial_mods_browse_dir(cfg: &UserConfig) -> Option<PathBuf> {
    for m in cfg.mods.iter().rev() {
        if let Some(ref d) = m.mod_data_dir {
            if let Some(parent) = d.parent().and_then(|p| initial_dialog_dir(Some(p))) {
                return Some(parent);
            }
        }
    }
    if let Some(ref vdir) = cfg.vanilla_data_dir {
        if let Some(parent) = vdir.parent() {
            let mods_dir = parent.join("mods");
            if mods_dir.is_dir() {
                return Some(mods_dir);
            }
        }
        return initial_dialog_dir(Some(vdir));
    }
    None
}

fn show_mod_path_row(
    ui: &mut egui::Ui,
    label: &str,
    scroll_salt: (&'static str, &str),
    path: &mut Option<PathBuf>,
    width: f32,
    dialog_open: bool,
) -> (bool, bool) {
    ui.label(RichText::new(label).monospace().small());
    let text = path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "Not set".to_string());
    render_mono_hscroll_box(ui, scroll_salt, &text, width, true);
    let choose_clicked = ui
        .add_enabled(!dialog_open, egui::Button::new("Choose..."))
        .clicked();
    let cleared = if path.is_some() && ui.button("Clear").clicked() {
        *path = None;
        true
    } else {
        if path.is_none() {
            ui.label("");
        }
        false
    };
    ui.end_row();
    (choose_clicked, cleared)
}

impl SettingsTab {
    /// Builds a [`BuildConfig`] from the current vanilla settings if `vanilla_data_dir` is configured.
    pub fn build_config_from(&self, cfg: &UserConfig) -> Option<BuildConfig> {
        let vanilla = cfg.vanilla_data_dir.clone()?;
        Some(BuildConfig {
            vanilla_data_dir: vanilla,
            languages: vec![cfg.display_language.clone()],
            output_db_path: cfg.db_output_path.clone(),
            preserve_groups: self.preserve_groups,
        })
    }

    /// Builds a [`BuildModConfig`] for an individual [`ModEntry`].
    pub fn mod_build_config(&self, cfg: &UserConfig, m: &ModEntry) -> BuildModConfig {
        BuildModConfig {
            vanilla_data_dir: cfg.vanilla_data_dir.clone(),
            mod_id: m.id.clone(),
            mod_name: m.name.clone(),
            mod_data_dir: m.mod_data_dir.clone(),
            actions_lua_path: m.actions_lua_path.clone(),
            translations_csv_path: m.translations_csv_path.clone(),
            languages: vec![cfg.display_language.clone()],
            output_db_path: m.db_path.clone(),
        }
    }

    fn spawn_dialog<F>(&mut self, egui_ctx: &egui::Context, work: F)
    where
        F: FnOnce() -> DialogOutcome + Send + 'static,
    {
        if self.dialog_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx_clone = egui_ctx.clone();
        self.dialog_rx = Some(rx);
        std::thread::spawn(move || {
            let outcome = work();
            let _ = tx.send(outcome);
            ctx_clone.request_repaint();
        });
    }

    /// Polls any active background file dialog and applies chosen paths to `config`.
    pub fn poll_dialogs(&mut self, config: &mut UserConfig, status_message: &mut Option<String>) {
        let Some(rx) = self.dialog_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(outcome) => match outcome {
                DialogOutcome::VanillaFolder(Some(dir)) => {
                    config.vanilla_data_dir = Some(dir);
                    config.save();
                    self.translations_dirty = true;
                }
                DialogOutcome::VanillaDb(Some(p)) => {
                    config.db_output_path = p;
                    config.save();
                }
                DialogOutcome::AddModFolder(Some(dir)) => {
                    if let Some(parent) = dir.parent() {
                        self.last_mod_browse_dir = initial_dialog_dir(Some(parent));
                    }
                    let is_vanilla = config
                        .vanilla_data_dir
                        .as_ref()
                        .map(|v| same_dir(&dir, v) || same_dir(&dir, &v.join("data")))
                        .unwrap_or(false);
                    if is_vanilla {
                        *status_message = Some(
                            "Skipped: selected folder is the vanilla data/ folder.".to_string(),
                        );
                    } else if let Some(disc) = inspect_mod_folder(&dir) {
                        let name = disc.name.clone();
                        let added = config.merge_discovered_mods(vec![disc]);
                        config.save();
                        self.translations_dirty = true;
                        *status_message = Some(if added > 0 {
                            format!("Added mod '{name}'.")
                        } else {
                            format!("Mod '{name}' is already configured.")
                        });
                    } else {
                        let name = resolve_mod_name_near_path(&dir);
                        let id = unique_mod_id(&name, &config.mods);
                        let db_path = default_mod_db_path(&id);
                        config.mods.push(ModEntry {
                            id,
                            name: name.clone(),
                            enabled: true,
                            mod_data_dir: Some(dir),
                            actions_lua_path: None,
                            translations_csv_path: None,
                            db_path,
                        });
                        config.save();
                        self.translations_dirty = true;
                        *status_message = Some(format!("Added custom mod '{name}'."));
                    }
                }
                DialogOutcome::ScanModsFolder(Some((dir, found))) => {
                    self.last_mod_browse_dir = initial_dialog_dir(Some(&dir));
                    let total = found.len();
                    let added = config.merge_discovered_mods(found);
                    config.save();
                    self.translations_dirty = true;
                    *status_message = Some(format!(
                        "Scanned '{}': found {total} mod(s), added {added} new.",
                        dir.display()
                    ));
                }
                DialogOutcome::AutoDetectMods(found) => {
                    let total = found.len();
                    let added = config.merge_discovered_mods(found);
                    config.save();
                    self.translations_dirty = true;
                    *status_message = Some(if total == 0 {
                        "No mods found in Noita mods/ or Steam Workshop (881100).".to_string()
                    } else {
                        format!("Auto-detect found {total} mod(s), added {added} new.")
                    });
                }
                DialogOutcome::ModDataDir(mod_id, Some(dir)) => {
                    let is_van = config
                        .vanilla_data_dir
                        .as_ref()
                        .map(|v| same_dir(&dir, v) || same_dir(&dir, &v.join("data")))
                        .unwrap_or(false);
                    if is_van {
                        *status_message =
                            Some("Skipped: folder is the vanilla data/ folder.".to_string());
                    } else if let Some(m) = config.mods.iter_mut().find(|m| m.id == mod_id) {
                        m.mod_data_dir = Some(dir);
                        let is_enabled = m.enabled;
                        config.save();
                        if is_enabled {
                            self.translations_dirty = true;
                        }
                    }
                }
                DialogOutcome::ModActionsLua(mod_id, Some(file)) => {
                    if let Some(m) = config.mods.iter_mut().find(|m| m.id == mod_id) {
                        m.actions_lua_path = Some(file);
                        config.save();
                    }
                }
                DialogOutcome::ModTranslationsCsv(mod_id, Some(file)) => {
                    if let Some(m) = config.mods.iter_mut().find(|m| m.id == mod_id) {
                        m.translations_csv_path = Some(file);
                        let is_enabled = m.enabled;
                        config.save();
                        if is_enabled {
                            self.translations_dirty = true;
                        }
                    }
                }
                _ => {}
            },
            Err(TryRecvError::Empty) => {
                self.dialog_rx = Some(rx);
            }
            Err(TryRecvError::Disconnected) => {}
        }
    }
}

impl WorkspaceTool for SettingsTab {
    fn id(&self) -> &'static str {
        "settings"
    }

    fn base_title(&self) -> &'static str {
        "Settings & DB Builder"
    }

    fn handle_action(&mut self, action: AppAction, _ctx: &mut AppContext<'_>) {
        if action == AppAction::RebuildDatabase {
            self.build_request = Some(BuildRequestKind::VanillaAndMods);
        }
    }

    fn on_navigate(&mut self, _target: &NavTarget, _ctx: &mut AppContext<'_>) {}

    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut AppContext<'_>) {
        self.poll_dialogs(ctx.config, &mut ctx.status_message);

        if let Some(action) = self.capturing_action {
            let captured = ui.ctx().input(|i| {
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } = ev
                    {
                        if *key == Key::Escape {
                            return Some(None);
                        }
                        return Some(Some(KeyChord::from_egui_event(modifiers, *key)));
                    }
                }
                None
            });
            if let Some(maybe_chord) = captured {
                if let Some(chord) = maybe_chord {
                    ctx.config.keymap.insert(action, chord);
                    ctx.config.save();
                }
                self.capturing_action = None;
            }
        }

        let is_building = self.build_rx.is_some();
        let dialog_open = self.dialog_rx.is_some();

        egui::ScrollArea::vertical()
            .id_salt("settings_scroll")
            .show(ui, |ui| {
                ui.heading("Vanilla Game Data & Database");
                ui.label("Component documentation (comp_docs/) is bundled directly inside the application. Vanilla and mod databases are built separately and merged when loaded.");
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    ui.label("Vanilla unpacked data/ folder:");
                    let cur = ctx
                        .config
                        .vanilla_data_dir
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "Not set".to_string());
                    let path_w = (ui.available_width() - 125.0).clamp(160.0, 560.0);
                    render_mono_hscroll_box(ui, "vanilla_dir_hscroll", &cur, path_w, false);
                    if ui
                        .add_enabled(!dialog_open, egui::Button::new("Choose Folder..."))
                        .clicked()
                    {
                        let start_dir = initial_dialog_dir(ctx.config.vanilla_data_dir.as_deref());
                        self.spawn_dialog(ui.ctx(), move || {
                            let mut dlg = rfd::FileDialog::new();
                            if let Some(ref d) = start_dir {
                                dlg = dlg.set_directory(d);
                            }
                            DialogOutcome::VanillaFolder(dlg.pick_folder())
                        });
                    }
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Display Language:");
                    let mut langs: Vec<String> = ctx
                        .index
                        .map(|idx| idx.translations.languages.clone())
                        .unwrap_or_default();
                    if !langs.iter().any(|l| l == "English") {
                        langs.insert(0, "English".to_string());
                    }
                    if !langs.iter().any(|l| l == &ctx.config.display_language)
                        && !ctx.config.display_language.trim().is_empty()
                    {
                        langs.push(ctx.config.display_language.clone());
                    }
                    egui::ComboBox::from_id_salt("settings_lang_combo")
                        .selected_text(&ctx.config.display_language)
                        .show_ui(ui, |ui| {
                            for l in &langs {
                                ui.selectable_value(
                                    &mut ctx.config.display_language,
                                    l.clone(),
                                    l,
                                );
                            }
                        });
                    ui.label(
                        RichText::new("(switches entity & spell names in real time)")
                            .small()
                            .weak(),
                    );
                    ui.checkbox(&mut self.preserve_groups, "Preserve custom groups on rebuild");
                });
                ui.horizontal(|ui| {
                    ui.label("Vanilla SQLite DB:");
                    let db_str = ctx.config.db_output_path.display().to_string();
                    let db_w = (ui.available_width() - 95.0).clamp(160.0, 560.0);
                    render_mono_hscroll_box(ui, "vanilla_db_hscroll", &db_str, db_w, false);
                    if ui
                        .add_enabled(!dialog_open, egui::Button::new("Change..."))
                        .clicked()
                    {
                        let start_dir = initial_dialog_dir(Some(&ctx.config.db_output_path));
                        let default_fname = ctx
                            .config
                            .db_output_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("noita.db")
                            .to_string();
                        self.spawn_dialog(ui.ctx(), move || {
                            let mut dlg = rfd::FileDialog::new()
                                .set_file_name(&default_fname)
                                .add_filter("SQLite DB", &["db", "sqlite"]);
                            if let Some(ref d) = start_dir {
                                dlg = dlg.set_directory(d);
                            }
                            DialogOutcome::VanillaDb(dlg.save_file())
                        });
                    }
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let can_build_vanilla = ctx.config.vanilla_data_dir.is_some() && !is_building;
                    if ui
                        .add_enabled(can_build_vanilla, egui::Button::new("Build / Rebuild Vanilla DB"))
                        .clicked()
                    {
                        self.build_request = Some(BuildRequestKind::Vanilla);
                    }
                    let has_enabled_mods = ctx
                        .config
                        .mods
                        .iter()
                        .any(|m| m.enabled && m.has_any_source());
                    if ui
                        .add_enabled(
                            !is_building && has_enabled_mods,
                            egui::Button::new("Build All Enabled Mods"),
                        )
                        .clicked()
                    {
                        self.build_request = Some(BuildRequestKind::AllEnabledMods);
                    }
                    if is_building {
                        ui.add(
                            egui::ProgressBar::new(self.progress_fraction)
                                .text(&self.progress_text),
                        );
                    } else if !self.progress_text.is_empty() {
                        ui.label(&self.progress_text);
                    }
                });

                ui.separator();
                ui.heading("Modded data");
                ui.label("Each mod is a unified entry with its own separate SQLite database, optional mod folder, actions.lua, and translations CSV. Toggle checkboxes to include or exclude enabled mod DBs in the merged workspace.");
                ui.add_space(6.0);

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!dialog_open, egui::Button::new("Auto-detect Mods"))
                        .clicked()
                    {
                        let vanilla_dir = ctx.config.vanilla_data_dir.clone();
                        self.spawn_dialog(ui.ctx(), move || {
                            DialogOutcome::AutoDetectMods(auto_detect_mods(vanilla_dir.as_deref()))
                        });
                    }

                    if ui
                        .add_enabled(!dialog_open, egui::Button::new("Add Mod Folder..."))
                        .clicked()
                    {
                        let start_dir = self
                            .last_mod_browse_dir
                            .clone()
                            .or_else(|| initial_mods_browse_dir(ctx.config));
                        self.spawn_dialog(ui.ctx(), move || {
                            let mut dlg = rfd::FileDialog::new();
                            if let Some(ref d) = start_dir {
                                dlg = dlg.set_directory(d);
                            }
                            DialogOutcome::AddModFolder(dlg.pick_folder())
                        });
                    }

                    if ui
                        .add_enabled(!dialog_open, egui::Button::new("Scan Mods Folder..."))
                        .clicked()
                    {
                        let start_dir = self
                            .last_mod_browse_dir
                            .clone()
                            .or_else(|| initial_mods_browse_dir(ctx.config));
                        self.spawn_dialog(ui.ctx(), move || {
                            let mut dlg = rfd::FileDialog::new();
                            if let Some(ref d) = start_dir {
                                dlg = dlg.set_directory(d);
                            }
                            let res = dlg.pick_folder().map(|dir| {
                                let found = scan_mods_directory(&dir);
                                (dir, found)
                            });
                            DialogOutcome::ScanModsFolder(res)
                        });
                    }

                    if ui.button("+ Add Custom Mod").clicked() {
                        let entry = ModEntry::new_blank(&ctx.config.mods);
                        ctx.config.mods.push(entry);
                        ctx.config.save();
                    }

                    if dialog_open {
                        ui.label(RichText::new("Waiting for file dialog...").small().weak());
                    }
                });

                ui.add_space(6.0);
                if ctx.config.mods.is_empty() {
                    ui.label(
                        RichText::new("No mods configured yet. Click Auto-detect Mods, Add Mod Folder..., or + Add Custom Mod.")
                            .weak(),
                    );
                } else {
                    let mut remove_idx: Option<usize> = None;
                    let mut rebuild_mod_id: Option<String> = None;
                    let mut pending_mod_pick: Option<(u8, String)> = None;
                    let mut config_dirty = false;

                    for (idx, m) in ctx.config.mods.iter_mut().enumerate() {
                        let db_ready = m.db_path.is_file();
                        egui::Frame::new()
                            .fill(theme::subpanel_bg())
                            .stroke(egui::Stroke::new(
                                1.0_f32,
                                if m.enabled {
                                    theme::border_strong()
                                } else {
                                    theme::border_subtle()
                                },
                            ))
                            .inner_margin(8.0)
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .checkbox(&mut m.enabled, "")
                                        .on_hover_text("Include this mod DB when loading merged data")
                                        .changed()
                                    {
                                        config_dirty = true;
                                        ctx.reload_index_requested = true;
                                    }

                                    ui.label(RichText::new("Mod:").strong());
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(&mut m.name)
                                                .desired_width(200.0),
                                        )
                                        .changed()
                                    {
                                        config_dirty = true;
                                    }

                                    if db_ready {
                                        ui.label(RichText::new("DB ready").small().color(theme::green()));
                                    } else {
                                        ui.label(
                                            RichText::new("DB not built").small().color(theme::yellow()),
                                        );
                                    }

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.button("Remove").clicked() {
                                                remove_idx = Some(idx);
                                            }
                                            if ui
                                                .add_enabled(
                                                    !is_building && m.has_any_source(),
                                                    egui::Button::new("Build DB"),
                                                )
                                                .clicked()
                                            {
                                                rebuild_mod_id = Some(m.id.clone());
                                            }
                                        },
                                    );
                                });

                                ui.add_space(4.0);
                                let mod_path_w = (ui.available_width() - 270.0).clamp(180.0, 620.0);
                                egui::Grid::new(("mod_paths_grid", &m.id))
                                    .num_columns(4)
                                    .show(ui, |ui| {
                                        let (pick, cleared) = show_mod_path_row(
                                            ui,
                                            "mod folder/",
                                            ("mod_data_scroll", &m.id),
                                            &mut m.mod_data_dir,
                                            mod_path_w,
                                            dialog_open,
                                        );
                                        if pick {
                                            pending_mod_pick = Some((0, m.id.clone()));
                                        }
                                        config_dirty |= cleared;

                                        let (pick, cleared) = show_mod_path_row(
                                            ui,
                                            "actions.lua",
                                            ("mod_lua_scroll", &m.id),
                                            &mut m.actions_lua_path,
                                            mod_path_w,
                                            dialog_open,
                                        );
                                        if pick {
                                            pending_mod_pick = Some((1, m.id.clone()));
                                        }
                                        config_dirty |= cleared;

                                        let (pick, cleared) = show_mod_path_row(
                                            ui,
                                            "translations.csv",
                                            ("mod_csv_scroll", &m.id),
                                            &mut m.translations_csv_path,
                                            mod_path_w,
                                            dialog_open,
                                        );
                                        if pick {
                                            pending_mod_pick = Some((2, m.id.clone()));
                                        }
                                        config_dirty |= cleared;
                                    });

                                egui::ScrollArea::horizontal()
                                    .id_salt(("mod_db_scroll", &m.id))
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!("Mod DB: {}", m.db_path.display()))
                                                .small()
                                                .monospace()
                                                .weak(),
                                        );
                                    });
                            });
                        ui.add_space(6.0);
                    }

                    if let Some((kind, mod_id)) = pending_mod_pick {
                        let start_dir = ctx
                            .config
                            .mods
                            .iter()
                            .find(|m| m.id == mod_id)
                            .and_then(|m| match kind {
                                0 => initial_dialog_dir(
                                    m.mod_data_dir
                                        .as_deref()
                                        .or_else(|| m.actions_lua_path.as_deref())
                                        .or_else(|| m.translations_csv_path.as_deref()),
                                ),
                                1 => initial_dialog_dir(
                                    m.actions_lua_path
                                        .as_deref()
                                        .or_else(|| m.mod_data_dir.as_deref())
                                        .or_else(|| m.translations_csv_path.as_deref()),
                                ),
                                _ => initial_dialog_dir(
                                    m.translations_csv_path
                                        .as_deref()
                                        .or_else(|| m.mod_data_dir.as_deref())
                                        .or_else(|| m.actions_lua_path.as_deref()),
                                ),
                            })
                            .or_else(|| initial_mods_browse_dir(ctx.config));
                        self.spawn_dialog(ui.ctx(), move || match kind {
                            0 => {
                                let mut dlg = rfd::FileDialog::new();
                                if let Some(ref d) = start_dir {
                                    dlg = dlg.set_directory(d);
                                }
                                DialogOutcome::ModDataDir(mod_id, dlg.pick_folder())
                            }
                            1 => {
                                let mut dlg =
                                    rfd::FileDialog::new().add_filter("Lua", &["lua"]);
                                if let Some(ref d) = start_dir {
                                    dlg = dlg.set_directory(d);
                                }
                                DialogOutcome::ModActionsLua(mod_id, dlg.pick_file())
                            }
                            _ => {
                                let mut dlg =
                                    rfd::FileDialog::new().add_filter("CSV", &["csv"]);
                                if let Some(ref d) = start_dir {
                                    dlg = dlg.set_directory(d);
                                }
                                DialogOutcome::ModTranslationsCsv(mod_id, dlg.pick_file())
                            }
                        });
                    }
                    if let Some(i) = remove_idx {
                        let was_enabled = ctx.config.mods[i].enabled;
                        ctx.config.mods.remove(i);
                        config_dirty = true;
                        if was_enabled {
                            ctx.reload_index_requested = true;
                        }
                    }
                    if let Some(mid) = rebuild_mod_id {
                        self.build_request = Some(BuildRequestKind::SingleMod(mid));
                    }
                    if config_dirty {
                        ctx.config.save();
                    }
                }

                ui.separator();
                ui.heading("Display & UI Scale");
                ui.label("Sets the application UI scale (saved across launches, also adjustable with Ctrl+=, Ctrl+-, and Ctrl+0).");
                ui.add_space(4.0);
                let mut scale_changed = false;
                ui.horizontal(|ui| {
                    ui.label("UI Scale:");
                    if ui.button("-").clicked() {
                        ctx.config.ui_scale = (ctx.config.ui_scale - 0.1).clamp(0.75, 2.5);
                        scale_changed = true;
                    }
                    let slider_resp = ui.add(
                        egui::Slider::new(&mut ctx.config.ui_scale, 0.75..=2.5)
                            .step_by(0.05)
                            .suffix("x"),
                    );
                    if slider_resp.drag_stopped()
                        || (slider_resp.changed() && !slider_resp.dragged())
                    {
                        scale_changed = true;
                    }
                    if ui.button("+").clicked() {
                        ctx.config.ui_scale = (ctx.config.ui_scale + 0.1).clamp(0.75, 2.5);
                        scale_changed = true;
                    }
                    ui.add_space(6.0);
                    for preset in [0.85_f32, 1.0_f32, 1.25_f32, 1.5_f32, 2.0_f32] {
                        let active = (ctx.config.ui_scale - preset).abs() < 0.025;
                        if ui.selectable_label(active, format!("{preset}x")).clicked() {
                            ctx.config.ui_scale = preset;
                            scale_changed = true;
                        }
                    }
                    if ui.button("Reset (1.0x)").clicked() {
                        ctx.config.ui_scale = 1.0;
                        scale_changed = true;
                    }
                });
                if scale_changed {
                    ctx.config.ui_scale = (ctx.config.ui_scale * 100.0).round() / 100.0;
                    ctx.config.ui_scale = ctx.config.ui_scale.clamp(0.75, 2.5);
                    ctx.config.save();
                }

                ui.add_space(6.0);
                if ui
                    .checkbox(
                        &mut ctx.config.disable_sprites,
                        "Disable entity & spell sprites (saves memory)",
                    )
                    .changed()
                {
                    ctx.config.save();
                    if ctx.config.disable_sprites {
                        ctx.clear_sprites_requested = true;
                    }
                }

                ui.add_space(4.0);
                if ui
                    .checkbox(
                        &mut ctx.config.show_titlebar_buttons,
                        "Show window titlebar buttons (minimize / maximize / close)",
                    )
                    .changed()
                {
                    ctx.config.save();
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Search UI Mode:");
                    if ui
                        .selectable_label(
                            ctx.config.search_ui_mode == SearchUiMode::Advanced,
                            "Query based (multi-line query editor)",
                        )
                        .clicked()
                    {
                        ctx.config.search_ui_mode = SearchUiMode::Advanced;
                        ctx.config.save();
                    }
                    if ui
                        .selectable_label(
                            ctx.config.search_ui_mode == SearchUiMode::Simple,
                            "Legacy search (filter rows)",
                        )
                        .clicked()
                    {
                        ctx.config.search_ui_mode = SearchUiMode::Simple;
                        ctx.config.save();
                    }
                });

                ui.separator();
                ui.heading("Theme & Appearance (Base16)");
                let mut theme_dirty = false;
                let mut theme_commit = false;

                ui.horizontal_wrapped(|ui| {
                    ui.label("Background Transparency:");
                    let mut pct = (ctx.config.theme.bg_transparency * 100.0).round();
                    let slider = ui.add(
                        egui::Slider::new(&mut pct, 0.0_f32..=85.0_f32)
                            .step_by(1.0)
                            .fixed_decimals(0)
                            .suffix("%"),
                    );
                    if slider.changed() {
                        ctx.config.theme.bg_transparency = (pct / 100.0).clamp(0.0, 0.85);
                        theme_dirty = true;
                    }
                    if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                        theme_commit = true;
                    }
                    if ui
                        .add_enabled(
                            ctx.config.theme.bg_transparency > 0.001,
                            egui::Button::new("Opaque (0%)"),
                        )
                        .clicked()
                    {
                        ctx.config.theme.bg_transparency = 0.0;
                        theme_dirty = true;
                        theme_commit = true;
                    }
                    if ui
                        .add_enabled(
                            !theme::is_default_theme(&ctx.config.theme),
                            egui::Button::new("Reset Theme to Default"),
                        )
                        .clicked()
                    {
                        ctx.config.theme = ThemeConfig::default();
                        theme_dirty = true;
                        theme_commit = true;
                    }
                });

                ui.label(
                    RichText::new(
                        "Surfaces, borders, text shades, and syntax highlight colors derive automatically from these 16 Base16 colors.",
                    )
                    .small()
                    .weak(),
                );
                ui.add_space(4.0);

                egui::Grid::new("base16_theme_grid")
                    .num_columns(2)
                    .spacing([24.0, 4.0])
                    .show(ui, |ui| {
                        for row in 0..8usize {
                            for col in 0..2usize {
                                let idx = row + col * 8;
                                let (slot_name, slot_role) = theme::BASE16_SLOTS[idx];
                                let hex = theme::format_hex(ctx.config.theme.base16[idx]);
                                ui.horizontal(|ui| {
                                    if ui
                                        .color_edit_button_srgb(&mut ctx.config.theme.base16[idx])
                                        .changed()
                                    {
                                        theme_dirty = true;
                                        theme_commit = true;
                                    }
                                    ui.label(RichText::new(slot_name).monospace().strong());
                                    ui.label(RichText::new(hex).monospace().small().weak());
                                    ui.label(RichText::new(slot_role).small().weak());
                                });
                            }
                            ui.end_row();
                        }
                    });

                if theme_dirty {
                    ctx.config.theme = ctx.config.theme.sanitized();
                    theme::apply_theme(ui.ctx(), &ctx.config.theme);
                }
                if theme_commit {
                    ctx.config.save();
                }

                ui.add_space(4.0);
                let t = theme::current();
                egui::Frame::new()
                    .fill(t.editor_bg)
                    .stroke(egui::Stroke::new(1.0_f32, t.border_strong))
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Preview:").small().color(t.muted));
                            ui.label(RichText::new("file:").monospace().color(t.blue));
                            ui.label(RichText::new("player").monospace().color(t.aqua));
                            ui.label(RichText::new("AND").monospace().color(t.purple));
                            ui.label(RichText::new("DamageModelComponent").monospace().color(t.cyan));
                            ui.label(RichText::new("#1").monospace().color(t.amber));
                            ui.label(RichText::new(":").monospace().color(t.muted));
                            ui.label(RichText::new("hp").monospace().color(t.gold));
                            ui.label(RichText::new(">=").monospace().color(t.pink));
                            ui.label(RichText::new("\"4\"").monospace().color(t.green));
                            ui.label(RichText::new("c:").monospace().color(t.orange));
                            ui.label(RichText::new("hover_hint").monospace().color(t.cyan_hover));
                            ui.label(RichText::new("err").monospace().color(t.red_syntax));
                        });
                    });

                ui.separator();
                ui.heading("Keyboard Shortcuts (Rebindable)");
                ui.horizontal(|ui| {
                    ui.label("Click any binding and press a new key combination (Esc to cancel).");
                    if ui.button("Reset All Defaults").clicked() {
                        ctx.config.keymap = default_keymap();
                        ctx.config.save();
                    }
                });

                egui::Grid::new("keymap_grid")
                    .num_columns(3)
                    .striped(true)
                    .show(ui, |ui| {
                        for action in AppAction::ALL {
                            ui.label(action.label());
                            let chord = ctx.config.keymap.get(&action).cloned();
                            let is_capturing = self.capturing_action == Some(action);
                            let btn_text = if is_capturing {
                                "Press keys...".to_string()
                            } else {
                                chord
                                    .as_ref()
                                    .map(|c| c.display())
                                    .unwrap_or_else(|| "Unbound".to_string())
                            };
                            if ui.button(btn_text).clicked() {
                                self.capturing_action = Some(action);
                            }
                            if let Some(ref c) = chord {
                                let dup = ctx
                                    .config
                                    .keymap
                                    .iter()
                                    .filter(|(a, k)| **a != action && *k == c)
                                    .count()
                                    > 0;
                                if dup {
                                    ui.label(RichText::new("Conflict").color(theme::red()));
                                } else {
                                    ui.label("");
                                }
                            } else {
                                ui.label("");
                            }
                            ui.end_row();
                        }
                    });
            });
    }
}
