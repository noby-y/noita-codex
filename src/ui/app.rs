//! Top-level eframe application shell managing dynamic tool tabs, history, builds, and modals.

use crate::comp_docs::ComponentDocs;
use crate::config::{AppAction, SearchUiMode, ThemeConfig, UserConfig};
use crate::db::{
    apply_language_to_index, build_database, build_mod_database, load_merged_index,
    merge_disk_translations_into_index, BuildProgress, NoitaIndex,
};
use crate::export::{build_export_text, ExportSource, ExportTarget};
use crate::sprites::SpriteCache;
use crate::ui::export_modal::ExportModal;
use crate::ui::settings_tab::{BuildRequestKind, SettingsTab};
use crate::ui::theme;
use crate::ui::workspace::{registered_tools, AppContext, NavTarget, WorkspaceTool};
use crate::vfs::{infer_mod_root_from_file, LayeredVfs};
use egui::RichText;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};

/// Active top-level surface between tabbed workspace tools and Settings & DB Builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopView {
    Tabs,
    Settings,
}

/// Content hosted inside a single open tab slot.
pub enum WorkspaceTabKind {
    Launcher,
    Tool(Box<dyn WorkspaceTool>),
}

/// Identified tab slot tracked in [`NoitaStudioApp::tabs`].
pub struct WorkspaceTab {
    pub id: u64,
    pub kind: WorkspaceTabKind,
}

impl WorkspaceTab {
    fn tool(&self) -> Option<&dyn WorkspaceTool> {
        match &self.kind {
            WorkspaceTabKind::Tool(t) => Some(t.as_ref()),
            WorkspaceTabKind::Launcher => None,
        }
    }

    fn tool_mut(&mut self) -> Option<&mut dyn WorkspaceTool> {
        match &mut self.kind {
            WorkspaceTabKind::Tool(t) => Some(t.as_mut()),
            WorkspaceTabKind::Launcher => None,
        }
    }

    fn matches_target(&self, target: &NavTarget) -> bool {
        self.tool().map(|t| t.matches_target(target)).unwrap_or(false)
    }

    fn has_active_query(&self, mode: SearchUiMode) -> bool {
        self.tool().map(|t| t.has_active_query(mode)).unwrap_or(false)
    }

    fn tab_title(&self) -> String {
        self.tool()
            .map(|t| t.tab_title())
            .unwrap_or_else(|| "New Tab".to_string())
    }
}

/// Recorded navigation step for browser-style back/forward history across tabs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabNavEntry {
    pub tab_id: u64,
    pub target: NavTarget,
}

/// Main `eframe::App` state for Noita Codex.
pub struct NoitaStudioApp {
    pub docs: Arc<ComponentDocs>,
    pub config: UserConfig,
    pub index: Option<Arc<NoitaIndex>>,
    pub vfs: Option<LayeredVfs>,
    pub sprites: SpriteCache,
    pub brand_logo: Option<egui::TextureHandle>,
    pub top_view: TopView,
    pub tabs: Vec<WorkspaceTab>,
    pub active_tab_idx: usize,
    pub next_tab_id: u64,
    pub settings_tab: SettingsTab,
    pub export_modal: ExportModal,
    pub nav_history: Vec<TabNavEntry>,
    pub nav_cursor: usize,
    pub status_message: Option<String>,
    pub applied_ui_scale: f32,
    pub applied_theme: ThemeConfig,
    pub pending_close_tab_idx: Option<usize>,
    pub pending_close_app: bool,
    pub allowed_to_close: bool,
}

fn target_tool_id(target: &NavTarget) -> &'static str {
    match target {
        NavTarget::Entity { .. } => "entities",
        NavTarget::Spell { .. } => "spells",
    }
}

fn active_export_source_in(
    tabs: &[WorkspaceTab],
    active_tab_idx: usize,
    top_view: TopView,
) -> Option<ExportSource<'_>> {
    if top_view != TopView::Tabs {
        return None;
    }
    tabs.get(active_tab_idx)
        .and_then(|t| t.tool())
        .and_then(|t| t.export_source())
}

fn find_export_source_in(
    tabs: &[WorkspaceTab],
    active_tab_idx: usize,
    target: ExportTarget,
) -> Option<ExportSource<'_>> {
    if let Some(active) = tabs.get(active_tab_idx).and_then(|t| t.tool()) {
        if active.export_target() == Some(target) {
            return active.export_source();
        }
    }
    tabs.iter()
        .filter_map(|t| t.tool())
        .find(|t| t.export_target() == Some(target))
        .and_then(|t| t.export_source())
}

impl NoitaStudioApp {
    fn build_vfs_for_config(config: &UserConfig) -> Option<LayeredVfs> {
        let enabled = config.enabled_mods();
        let mod_layers: Vec<(PathBuf, String)> = enabled
            .iter()
            .filter_map(|m| {
                let dir = m.mod_data_dir.clone().or_else(|| {
                    m.actions_lua_path
                        .as_deref()
                        .and_then(infer_mod_root_from_file)
                })?;
                Some((dir, m.name.clone()))
            })
            .collect();
        if config.vanilla_data_dir.is_none() && mod_layers.is_empty() {
            None
        } else {
            Some(LayeredVfs::scan(config.vanilla_data_dir.clone(), mod_layers))
        }
    }

    /// Initializes configuration, visuals, embedded component docs, and cached SQLite datasets.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let docs = Arc::new(ComponentDocs::load_embedded().expect("embedded comp_docs missing"));
        let config = UserConfig::load();
        configure_style(&cc.egui_ctx);
        theme::apply_theme(&cc.egui_ctx, &config.theme);
        let applied_theme = config.theme.clone();
        let initial_scale = config.ui_scale.clamp(0.75, 2.5);
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        cc.egui_ctx.set_zoom_factor(initial_scale);

        let brand_logo = image::load_from_memory(include_bytes!("../../assets/icon.png"))
            .ok()
            .map(|img| {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color_image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                cc.egui_ctx.load_texture(
                    "app_brand_logo",
                    color_image,
                    egui::TextureOptions::NEAREST,
                )
            });

        let vfs = Self::build_vfs_for_config(&config);

        let enabled_mods = config.enabled_mods();
        let has_any_db = config.db_output_path.is_file()
            || enabled_mods.iter().any(|m| m.db_path.is_file());
        let index = if has_any_db {
            load_merged_index(&config.db_output_path, &enabled_mods, &docs)
                .ok()
                .map(|mut idx| {
                    merge_disk_translations_into_index(
                        &mut idx,
                        config.vanilla_data_dir.as_deref(),
                        &enabled_mods,
                    );
                    apply_language_to_index(&mut idx, &config.display_language);
                    Arc::new(idx)
                })
        } else {
            None
        };

        let top_view = if index.is_some() {
            TopView::Tabs
        } else {
            TopView::Settings
        };

        let mut tabs = Vec::new();
        let mut next_tab_id = 1u64;
        for desc in registered_tools() {
            tabs.push(WorkspaceTab {
                id: next_tab_id,
                kind: WorkspaceTabKind::Tool((desc.instantiate)(&config)),
            });
            next_tab_id += 1;
        }

        Self {
            docs,
            config,
            index,
            vfs,
            sprites: SpriteCache::default(),
            brand_logo,
            top_view,
            tabs,
            active_tab_idx: 0,
            next_tab_id,
            settings_tab: SettingsTab::default(),
            export_modal: ExportModal::default(),
            nav_history: Vec::new(),
            nav_cursor: 0,
            status_message: None,
            applied_ui_scale: initial_scale,
            applied_theme,
            pending_close_tab_idx: None,
            pending_close_app: false,
            allowed_to_close: false,
        }
    }

    fn invalidate_all_tab_caches(&mut self) {
        for tab in &mut self.tabs {
            if let Some(tool) = tab.tool_mut() {
                tool.invalidate_cache();
            }
        }
    }

    fn available_languages(&self) -> Vec<String> {
        let mut langs = self
            .index
            .as_ref()
            .map(|idx| idx.translations.languages.clone())
            .unwrap_or_default();
        if !langs.iter().any(|l| l == "English") {
            langs.insert(0, "English".to_string());
        }
        if !langs.iter().any(|l| l == &self.config.display_language)
            && !self.config.display_language.trim().is_empty()
        {
            langs.push(self.config.display_language.clone());
        }
        langs
    }

    fn apply_display_language(&mut self) {
        self.config.save();
        if let Some(ref mut idx_arc) = self.index {
            let lang = self.config.display_language.clone();
            apply_language_to_index(Arc::make_mut(idx_arc), &lang);
            self.invalidate_all_tab_caches();
            self.status_message = Some(format!("Language: {lang}"));
        }
    }

    fn open_new_tab(&mut self) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(WorkspaceTab {
            id,
            kind: WorkspaceTabKind::Launcher,
        });
        self.active_tab_idx = self.tabs.len() - 1;
        self.top_view = TopView::Tabs;
    }

    fn active_query_tab_titles(&self) -> Vec<String> {
        self.tabs
            .iter()
            .filter(|t| t.has_active_query(self.config.search_ui_mode))
            .map(|t| t.tab_title())
            .collect()
    }

    fn request_close_app(&mut self, ctx: &egui::Context) {
        if self.allowed_to_close || self.active_query_tab_titles().is_empty() {
            self.allowed_to_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.pending_close_tab_idx = None;
            self.pending_close_app = true;
        }
    }

    fn request_close_tab_at(&mut self, idx: usize) {
        if let Some(tab) = self.tabs.get(idx) {
            if tab.has_active_query(self.config.search_ui_mode) {
                self.pending_close_tab_idx = Some(idx);
            } else {
                self.close_tab_at(idx);
            }
        }
    }

    fn close_tab_at(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        self.pending_close_tab_idx = None;
        if self.tabs.len() == 1 {
            self.tabs[0].kind = WorkspaceTabKind::Launcher;
            self.active_tab_idx = 0;
            return;
        }
        self.tabs.remove(idx);
        if idx < self.active_tab_idx {
            self.active_tab_idx -= 1;
        } else if self.active_tab_idx >= self.tabs.len() {
            self.active_tab_idx = self.tabs.len() - 1;
        }
    }

    fn instantiate_tool(&self, tool_id: &str) -> Option<Box<dyn WorkspaceTool>> {
        registered_tools()
            .iter()
            .find(|d| d.id == tool_id)
            .map(|d| (d.instantiate)(&self.config))
    }

    fn focus_or_open_tool(&mut self, tool_id: &str) {
        self.top_view = TopView::Tabs;
        if let Some(active) = self.tabs.get(self.active_tab_idx) {
            if active.tool().map(|t| t.id() == tool_id).unwrap_or(false) {
                return;
            }
        }
        if let Some(pos) = self
            .tabs
            .iter()
            .position(|t| t.tool().map(|tl| tl.id() == tool_id).unwrap_or(false))
        {
            self.active_tab_idx = pos;
            return;
        }
        let Some(tool) = self.instantiate_tool(tool_id) else {
            return;
        };
        if let Some(active) = self.tabs.get_mut(self.active_tab_idx) {
            if matches!(active.kind, WorkspaceTabKind::Launcher) {
                active.kind = WorkspaceTabKind::Tool(tool);
                return;
            }
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(WorkspaceTab {
            id,
            kind: WorkspaceTabKind::Tool(tool),
        });
        self.active_tab_idx = self.tabs.len() - 1;
    }

    fn current_export_target(&self) -> Option<ExportTarget> {
        if self.top_view == TopView::Tabs {
            if let Some(target) = self
                .tabs
                .get(self.active_tab_idx)
                .and_then(|t| t.tool())
                .and_then(|t| t.export_target())
            {
                return Some(target);
            }
        }
        self.tabs
            .iter()
            .filter_map(|t| t.tool().and_then(|tl| tl.export_target()))
            .next()
    }


    fn reload_merged_index(&mut self) {
        self.vfs = Self::build_vfs_for_config(&self.config);
        self.sprites.clear();
        self.invalidate_all_tab_caches();

        let enabled = self.config.enabled_mods();
        let has_any_db =
            self.config.db_output_path.is_file() || enabled.iter().any(|m| m.db_path.is_file());
        if !has_any_db {
            self.index = None;
            return;
        }
        match load_merged_index(&self.config.db_output_path, &enabled, &self.docs) {
            Ok(mut idx) => {
                merge_disk_translations_into_index(
                    &mut idx,
                    self.config.vanilla_data_dir.as_deref(),
                    &enabled,
                );
                apply_language_to_index(&mut idx, &self.config.display_language);
                self.index = Some(Arc::new(idx));
                self.status_message = Some("Reloaded merged database index.".to_string());
            }
            Err(e) => {
                self.status_message = Some(format!("Failed loading merged DB: {e}"));
            }
        }
    }

    fn resolve_target_tab_idx(&mut self, target: &NavTarget, preferred_tab_id: Option<u64>) -> usize {
        if let Some(pid) = preferred_tab_id {
            if let Some(pos) = self
                .tabs
                .iter()
                .position(|t| t.id == pid && t.matches_target(target))
            {
                return pos;
            }
        }
        if let Some(active) = self.tabs.get(self.active_tab_idx) {
            if active.matches_target(target) {
                return self.active_tab_idx;
            }
        }
        if let Some(pos) = self.tabs.iter().position(|t| t.matches_target(target)) {
            return pos;
        }
        let tool = self
            .instantiate_tool(target_tool_id(target))
            .expect("registered tool missing for NavTarget");
        if let Some(active) = self.tabs.get_mut(self.active_tab_idx) {
            if matches!(active.kind, WorkspaceTabKind::Launcher) {
                active.kind = WorkspaceTabKind::Tool(tool);
                return self.active_tab_idx;
            }
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(WorkspaceTab {
            id,
            kind: WorkspaceTabKind::Tool(tool),
        });
        self.tabs.len() - 1
    }

    fn push_and_navigate(
        &mut self,
        target: NavTarget,
        preferred_tab_id: Option<u64>,
        record_history: bool,
    ) {
        let dest_idx = self.resolve_target_tab_idx(&target, preferred_tab_id);
        let dest_tab_id = self.tabs[dest_idx].id;
        self.active_tab_idx = dest_idx;
        self.top_view = TopView::Tabs;

        if record_history {
            if self.nav_cursor < self.nav_history.len() {
                self.nav_history.truncate(self.nav_cursor);
            }
            let entry = TabNavEntry {
                tab_id: dest_tab_id,
                target: target.clone(),
            };
            if self.nav_history.last() != Some(&entry) {
                self.nav_history.push(entry);
            }
            self.nav_cursor = self.nav_history.len();
        }

        let mut ctx = AppContext {
            docs: &self.docs,
            index: self.index.as_ref(),
            vfs: self.vfs.as_ref(),
            sprites: &mut self.sprites,
            config: &mut self.config,
            nav_requests: Vec::new(),
            status_message: None,
            updated_entity_groups: None,
            updated_spell_groups: None,
            reload_index_requested: false,
            clear_sprites_requested: false,
        };
        if let Some(tool) = self.tabs[dest_idx].tool_mut() {
            tool.on_navigate(&target, &mut ctx);
        }
    }

    fn start_background_build(&mut self, kind: BuildRequestKind, egui_ctx: egui::Context) {
        if self.settings_tab.build_rx.is_some() {
            return;
        }
        let cfg_snapshot = self.config.clone();
        let vanilla_cfg = self.settings_tab.build_config_from(&cfg_snapshot);

        match &kind {
            BuildRequestKind::Vanilla if vanilla_cfg.is_none() => {
                self.status_message = Some("Set a vanilla unpacked data/ folder first.".to_string());
                return;
            }
            BuildRequestKind::SingleMod(id) => {
                let valid = cfg_snapshot
                    .mods
                    .iter()
                    .any(|m| &m.id == id && m.has_any_source());
                if !valid {
                    self.status_message = Some(
                        "Selected mod has no mod folder, actions.lua, or translations.csv."
                            .to_string(),
                    );
                    return;
                }
            }
            BuildRequestKind::AllEnabledMods => {
                if !cfg_snapshot
                    .mods
                    .iter()
                    .any(|m| m.enabled && m.has_any_source())
                {
                    self.status_message =
                        Some("No enabled mods with data sources to build.".to_string());
                    return;
                }
            }
            BuildRequestKind::VanillaAndMods => {
                let has_mods = cfg_snapshot
                    .mods
                    .iter()
                    .any(|m| m.enabled && m.has_any_source());
                if vanilla_cfg.is_none() && !has_mods {
                    self.status_message = Some(
                        "Set a vanilla data/ folder or enable at least one mod first.".to_string(),
                    );
                    return;
                }
            }
            _ => {}
        }

        let mod_cfgs: Vec<_> = match &kind {
            BuildRequestKind::Vanilla => Vec::new(),
            BuildRequestKind::SingleMod(id) => cfg_snapshot
                .mods
                .iter()
                .filter(|m| &m.id == id)
                .map(|m| self.settings_tab.mod_build_config(&cfg_snapshot, m))
                .collect(),
            BuildRequestKind::AllEnabledMods | BuildRequestKind::VanillaAndMods => cfg_snapshot
                .mods
                .iter()
                .filter(|m| m.enabled && m.has_any_source())
                .map(|m| self.settings_tab.mod_build_config(&cfg_snapshot, m))
                .collect(),
        };
        let build_vanilla = matches!(
            kind,
            BuildRequestKind::Vanilla | BuildRequestKind::VanillaAndMods
        ) && vanilla_cfg.is_some();

        let docs = Arc::clone(&self.docs);
        let (tx, rx) = mpsc::channel();
        self.settings_tab.build_rx = Some(rx);
        self.settings_tab.progress_text = "Starting build...".to_string();
        self.settings_tab.progress_fraction = 0.05;

        std::thread::spawn(move || {
            let run = || -> Result<NoitaIndex, String> {
                if build_vanilla {
                    if let Some(ref vcfg) = vanilla_cfg {
                        build_database(vcfg, &docs, |p| {
                            let _ = tx.send(Ok(p));
                            egui_ctx.request_repaint();
                        })?;
                    }
                }
                let total_mods = mod_cfgs.len();
                for (idx, mcfg) in mod_cfgs.iter().enumerate() {
                    let base_frac = idx as f32 / total_mods.max(1) as f32;
                    let span = 0.85 / total_mods.max(1) as f32;
                    build_mod_database(mcfg, &docs, |mut p| {
                        p.fraction = (base_frac * 0.85 + p.fraction * span).clamp(0.0, 0.92);
                        let _ = tx.send(Ok(p));
                        egui_ctx.request_repaint();
                    })?;
                }
                let _ = tx.send(Ok(BuildProgress {
                    stage: "Merging enabled databases...".to_string(),
                    fraction: 0.95,
                }));
                egui_ctx.request_repaint();

                let enabled_refs: Vec<_> = cfg_snapshot.mods.iter().filter(|m| m.enabled).collect();
                let merged = load_merged_index(&cfg_snapshot.db_output_path, &enabled_refs, &docs)?;
                let _ = tx.send(Ok(BuildProgress {
                    stage: "Done".to_string(),
                    fraction: 1.0,
                }));
                Ok(merged)
            };
            let res = run();
            let _ = tx.send(Err(res));
            egui_ctx.request_repaint();
        });
    }

    fn poll_build(&mut self) {
        let Some(ref rx) = self.settings_tab.build_rx else {
            return;
        };
        let mut finished: Option<Result<NoitaIndex, String>> = None;
        while let Ok(msg) = rx.try_recv() {
            match msg {
                Ok(prog) => {
                    self.settings_tab.progress_text = prog.stage;
                    self.settings_tab.progress_fraction = prog.fraction;
                }
                Err(res) => {
                    finished = Some(res);
                }
            }
        }
        if let Some(res) = finished {
            self.settings_tab.build_rx = None;
            match res {
                Ok(mut new_index) => {
                    let enabled = self.config.enabled_mods();
                    merge_disk_translations_into_index(
                        &mut new_index,
                        self.config.vanilla_data_dir.as_deref(),
                        &enabled,
                    );
                    apply_language_to_index(&mut new_index, &self.config.display_language);
                    self.index = Some(Arc::new(new_index));
                    self.vfs = Self::build_vfs_for_config(&self.config);
                    self.sprites.clear();
                    self.invalidate_all_tab_caches();
                    self.settings_tab.progress_text = "Database build completed.".to_string();
                    self.settings_tab.progress_fraction = 1.0;
                    self.status_message = Some("Database rebuilt and merged.".to_string());
                }
                Err(e) => {
                    self.settings_tab.progress_text = format!("Build failed: {e}");
                    self.status_message = Some(format!("Build failed: {e}"));
                }
            }
        }
    }
}

fn show_tab_launcher(ui: &mut egui::Ui, config: &UserConfig) -> Option<WorkspaceTabKind> {
    let mut chosen: Option<WorkspaceTabKind> = None;
    let tools = registered_tools();
    let avail = ui.available_size();
    let card_w = 560.0_f32.min((avail.x - 32.0).max(260.0));
    let top_pad = ((avail.y - 240.0) * 0.38).max(24.0);

    ui.vertical_centered(|ui| {
        ui.add_space(top_pad);
        egui::Frame::new()
            .fill(theme::subpanel_bg())
            .stroke(egui::Stroke::new(1.0_f32, theme::border_card()))
            .inner_margin(24.0)
            .show(ui, |ui| {
                ui.set_width(card_w);
                ui.vertical_centered(|ui| {
                    ui.heading(RichText::new("New Workspace Tab").color(theme::text()));
                    ui.add_space(4.0);
                    ui.label(RichText::new("Select which tool to open in this tab:").weak());
                    ui.add_space(18.0);

                    let cols = tools.len().clamp(1, 3) as f32;
                    let spacing = 12.0 * (cols - 1.0);
                    let btn_w = ((card_w - spacing) / cols).max(120.0);
                    ui.horizontal_wrapped(|ui| {
                        for desc in tools {
                            let btn = egui::Button::new(
                                RichText::new(desc.title).strong().size(16.0),
                            )
                            .min_size(egui::vec2(btn_w, 64.0));
                            if ui.add(btn).on_hover_text(desc.description).clicked() {
                                chosen =
                                    Some(WorkspaceTabKind::Tool((desc.instantiate)(config)));
                            }
                        }
                    });

                    ui.add_space(14.0);
                    let new_sc = config.shortcut_label(AppAction::NewTab);
                    let close_sc = config.shortcut_label(AppAction::CloseTab);
                    let next_sc = config.shortcut_label(AppAction::NextTab);
                    let prev_sc = config.shortcut_label(AppAction::PrevTab);
                    ui.label(
                        RichText::new(format!(
                            "Tip: {new_sc} opens a new tab · {close_sc} or middle-click closes a tab · {next_sc}/{prev_sc} or Ctrl+1..9 switches tabs"
                        ))
                        .small()
                        .weak(),
                    );
                });
            });
    });

    chosen
}

impl eframe::App for NoitaStudioApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.config.theme.bg_transparency > 0.001 {
            egui::Color32::TRANSPARENT.to_normalized_gamma_f32()
        } else {
            theme::window_bg().to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.allowed_to_close {
            if !self.active_query_tab_titles().is_empty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.pending_close_tab_idx = None;
                self.pending_close_app = true;
            }
        }
        handle_frameless_window_resize(ctx);

        if self.config.theme != self.applied_theme {
            self.config.theme = self.config.theme.sanitized();
            theme::apply_theme(ctx, &self.config.theme);
            self.applied_theme = self.config.theme.clone();
        }
        ctx.options_mut(|o| o.zoom_with_keyboard = false);

        if self.settings_tab.capturing_action.is_none() {
            let mut scale_delta: Option<f32> = None;
            let mut scale_reset = false;
            ctx.input_mut(|i| {
                let m = i.modifiers;
                if (m.ctrl || m.command) && !m.alt {
                    if i.consume_key(m, egui::Key::Equals) || i.consume_key(m, egui::Key::Plus) {
                        scale_delta = Some(0.1);
                    } else if i.consume_key(m, egui::Key::Minus) {
                        scale_delta = Some(-0.1);
                    } else if i.consume_key(m, egui::Key::Num0) {
                        scale_reset = true;
                    }
                }
            });
            if scale_reset {
                self.config.ui_scale = 1.0;
                self.config.save();
                self.status_message = Some("UI Scale: 1.00x".to_string());
            } else if let Some(delta) = scale_delta {
                let next = ((self.config.ui_scale + delta) * 100.0).round() / 100.0;
                self.config.ui_scale = next.clamp(0.75, 2.5);
                self.config.save();
                self.status_message = Some(format!("UI Scale: {:.2}x", self.config.ui_scale));
            }
        }

        let prev_lang = self.config.display_language.clone();

        self.poll_build();
        self.settings_tab
            .poll_dialogs(&mut self.config, &mut self.status_message);
        if self.settings_tab.translations_dirty {
            self.settings_tab.translations_dirty = false;
            if let Some(ref mut idx_arc) = self.index {
                let enabled = self.config.enabled_mods();
                let idx = Arc::make_mut(idx_arc);
                merge_disk_translations_into_index(
                    idx,
                    self.config.vanilla_data_dir.as_deref(),
                    &enabled,
                );
                apply_language_to_index(idx, &self.config.display_language);
                self.invalidate_all_tab_caches();
            }
        }
        if let Some(kind) = self.settings_tab.build_request.take() {
            self.start_background_build(kind, ctx.clone());
        }

        if self.settings_tab.capturing_action.is_none()
            && self.pending_close_tab_idx.is_none()
            && !self.pending_close_app
        {
            let mut fired = Vec::new();
            for (&action, chord) in &self.config.keymap {
                if action == AppAction::AcceptCompletion {
                    continue;
                }
                if chord.matches(ctx) {
                    fired.push(action);
                }
            }
            for &action in &fired {
                if matches!(action, AppAction::NextTab | AppAction::PrevTab) {
                    if let Some(chord) = self.config.keymap.get(&action) {
                        chord.consume_if_pressed(ctx);
                    }
                }
            }
            if fired.is_empty() {
                let mut jump_idx: Option<usize> = None;
                ctx.input_mut(|i| {
                    let m = i.modifiers;
                    if (m.ctrl || m.command) && !m.alt && !m.shift {
                        let num_keys = [
                            egui::Key::Num1,
                            egui::Key::Num2,
                            egui::Key::Num3,
                            egui::Key::Num4,
                            egui::Key::Num5,
                            egui::Key::Num6,
                            egui::Key::Num7,
                            egui::Key::Num8,
                            egui::Key::Num9,
                        ];
                        for (idx, k) in num_keys.into_iter().enumerate() {
                            if i.consume_key(m, k) {
                                jump_idx = Some(idx);
                                break;
                            }
                        }
                    }
                });
                if let Some(idx) = jump_idx {
                    if idx < self.tabs.len() {
                        self.top_view = TopView::Tabs;
                        self.active_tab_idx = idx;
                    }
                }
            }
            for action in fired {
                if let Some(desc) = registered_tools()
                    .iter()
                    .find(|d| d.switch_action == Some(action))
                {
                    self.focus_or_open_tool(desc.id);
                    continue;
                }
                match action {
                    AppAction::NewTab => self.open_new_tab(),
                    AppAction::CloseTab => {
                        if self.top_view == TopView::Settings {
                            self.top_view = TopView::Tabs;
                        } else {
                            let idx = self.active_tab_idx;
                            self.request_close_tab_at(idx);
                        }
                    }
                    AppAction::NextTab => {
                        if !self.tabs.is_empty() {
                            if self.top_view == TopView::Settings {
                                self.top_view = TopView::Tabs;
                            } else {
                                self.active_tab_idx = (self.active_tab_idx + 1) % self.tabs.len();
                            }
                        }
                    }
                    AppAction::PrevTab => {
                        if !self.tabs.is_empty() {
                            if self.top_view == TopView::Settings {
                                self.top_view = TopView::Tabs;
                            } else {
                                self.active_tab_idx = if self.active_tab_idx == 0 {
                                    self.tabs.len() - 1
                                } else {
                                    self.active_tab_idx - 1
                                };
                            }
                        }
                    }
                    AppAction::SwitchTabSettings => {
                        self.top_view = if self.top_view == TopView::Settings {
                            TopView::Tabs
                        } else {
                            TopView::Settings
                        };
                    }
                    AppAction::NavBack => {
                        if self.nav_cursor > 1 {
                            self.nav_cursor -= 1;
                            let entry = self.nav_history[self.nav_cursor - 1].clone();
                            self.push_and_navigate(entry.target, Some(entry.tab_id), false);
                        }
                    }
                    AppAction::NavForward => {
                        if self.nav_cursor < self.nav_history.len() {
                            let entry = self.nav_history[self.nav_cursor].clone();
                            self.nav_cursor += 1;
                            self.push_and_navigate(entry.target, Some(entry.tab_id), false);
                        }
                    }
                    AppAction::OpenExport => {
                        if let Some(target) = self.current_export_target() {
                            self.export_modal.open_for(target);
                        } else {
                            self.status_message =
                                Some("Active tab has no exportable results.".to_string());
                        }
                    }
                    AppAction::CopyExportToClipboard => {
                        if let Some(ref index_arc) = self.index {
                            if let Some(src) = active_export_source_in(
                                &self.tabs,
                                self.active_tab_idx,
                                self.top_view,
                            ) {
                                let text =
                                    build_export_text(index_arc, src, &self.config.export_prefs);
                                match arboard::Clipboard::new()
                                    .and_then(|mut cb| cb.set_text(text))
                                {
                                    Ok(()) => {
                                        self.status_message =
                                            Some("Copied export to clipboard.".to_string());
                                    }
                                    Err(e) => {
                                        self.status_message =
                                            Some(format!("Clipboard copy failed: {e}"));
                                    }
                                }
                            } else {
                                self.status_message =
                                    Some("Active tab has no results to export.".to_string());
                            }
                        } else {
                            self.status_message =
                                Some("No database loaded to export.".to_string());
                        }
                    }
                    AppAction::RebuildDatabase => {
                        self.start_background_build(BuildRequestKind::VanillaAndMods, ctx.clone());
                    }
                    other => {
                        let mut app_ctx = AppContext {
                            docs: &self.docs,
                            index: self.index.as_ref(),
                            vfs: self.vfs.as_ref(),
                            sprites: &mut self.sprites,
                            config: &mut self.config,
                            nav_requests: Vec::new(),
                            status_message: None,
                            updated_entity_groups: None,
                            updated_spell_groups: None,
                            reload_index_requested: false,
                            clear_sprites_requested: false,
                        };
                        match self.top_view {
                            TopView::Settings => self.settings_tab.handle_action(other, &mut app_ctx),
                            TopView::Tabs => {
                                if let Some(tool) = self
                                    .tabs
                                    .get_mut(self.active_tab_idx)
                                    .and_then(|t| t.tool_mut())
                                {
                                    tool.handle_action(other, &mut app_ctx);
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut close_app_clicked = false;
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        egui::TopBottomPanel::top("top_tab_bar").show(ctx, |ui| {
            let bar_rect = ui.max_rect();
            let bar_resp = ui.interact(
                bar_rect,
                ui.id().with("titlebar_drag"),
                egui::Sense::click_and_drag(),
            );
            let mut control_hovered = false;

            ui.horizontal_centered(|ui| {
                if let Some(ref tex) = self.brand_logo {
                    let raw = tex.size_vec2();
                    let target_h = 24.0_f32;
                    let target_w = if raw.y > 0.0 {
                        (raw.x * (target_h / raw.y)).round()
                    } else {
                        24.0
                    };
                    ui.image((tex.id(), egui::vec2(target_w, target_h)))
                        .on_hover_text("Noita Codex");
                } else {
                    ui.heading("Noita Codex");
                }
                ui.separator();

                let show_tb_btns = self.config.show_titlebar_buttons;
                let right_reserve = if show_tb_btns {
                    590.0_f32.min((ui.available_width() * 0.62).max(280.0))
                } else {
                    485.0_f32.min((ui.available_width() * 0.52).max(220.0))
                };
                let tabs_max_w = (ui.available_width() - right_reserve).max(120.0);

                let mut select_tab_idx: Option<usize> = None;
                let mut close_tab_idx: Option<usize> = None;
                let mut add_tab_clicked = false;

                ui.allocate_ui_with_layout(
                    egui::vec2(tabs_max_w, 26.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        egui::ScrollArea::horizontal()
                            .id_salt("workspace_tabs_hscroll")
                            .auto_shrink([true, true])
                            .drag_to_scroll(false)
                            .max_width(tabs_max_w)
                            .show(ui, |ui| {
                                ui.horizontal_centered(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    for (idx, tab) in self.tabs.iter().enumerate() {
                                        let is_active = self.top_view == TopView::Tabs
                                            && idx == self.active_tab_idx;
                                        let tab_resp =
                                            ui.selectable_label(is_active, tab.tab_title());
                                        control_hovered |= tab_resp.hovered()
                                            || tab_resp.is_pointer_button_down_on();
                                        if tab_resp.clicked() {
                                            select_tab_idx = Some(idx);
                                        }
                                        if tab_resp.middle_clicked() {
                                            close_tab_idx = Some(idx);
                                        }
                                        let close_btn = ui
                                            .add(
                                                egui::Button::new(RichText::new("×").small())
                                                    .frame(false),
                                            )
                                            .on_hover_text("Close tab");
                                        control_hovered |= close_btn.hovered()
                                            || close_btn.is_pointer_button_down_on();
                                        if close_btn.clicked() {
                                            close_tab_idx = Some(idx);
                                        }
                                        ui.separator();
                                    }
                                    let new_hint = format!(
                                        "New Tab ({})",
                                        self.config.shortcut_label(AppAction::NewTab)
                                    );
                                    let add_btn = ui.button("+").on_hover_text(new_hint);
                                    control_hovered |=
                                        add_btn.hovered() || add_btn.is_pointer_button_down_on();
                                    if add_btn.clicked() {
                                        add_tab_clicked = true;
                                    }
                                });
                            });
                    },
                );

                if let Some(i) = select_tab_idx {
                    self.active_tab_idx = i;
                    self.top_view = TopView::Tabs;
                }
                if let Some(i) = close_tab_idx {
                    self.request_close_tab_at(i);
                } else if add_tab_clicked {
                    self.open_new_tab();
                }

                let avail_langs = self.available_languages();
                let export_target = self.current_export_target();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if show_tb_btns {
                        let close_btn =
                            titlebar_control_button(ui, TitlebarButtonKind::Close, is_maximized)
                                .on_hover_text("Close");
                        control_hovered |=
                            close_btn.hovered() || close_btn.is_pointer_button_down_on();
                        if close_btn.clicked() {
                            close_app_clicked = true;
                        }
                        let max_btn = titlebar_control_button(
                            ui,
                            TitlebarButtonKind::MaximizeRestore,
                            is_maximized,
                        )
                        .on_hover_text(if is_maximized { "Restore" } else { "Maximize" });
                        control_hovered |=
                            max_btn.hovered() || max_btn.is_pointer_button_down_on();
                        if max_btn.clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                        }
                        let min_btn =
                            titlebar_control_button(ui, TitlebarButtonKind::Minimize, is_maximized)
                                .on_hover_text("Minimize");
                        control_hovered |=
                            min_btn.hovered() || min_btn.is_pointer_button_down_on();
                        if min_btn.clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
                        ui.separator();
                    }
                    let settings_btn = ui.selectable_label(
                        self.top_view == TopView::Settings,
                        self.settings_tab.base_title(),
                    );
                    control_hovered |=
                        settings_btn.hovered() || settings_btn.is_pointer_button_down_on();
                    if settings_btn.clicked() {
                        self.top_view = if self.top_view == TopView::Settings {
                            TopView::Tabs
                        } else {
                            TopView::Settings
                        };
                    }
                    ui.separator();
                    let lang_resp = egui::ComboBox::from_id_salt("top_lang_combo")
                        .width(105.0)
                        .selected_text(&self.config.display_language)
                        .show_ui(ui, |ui| {
                            for l in &avail_langs {
                                ui.selectable_value(
                                    &mut self.config.display_language,
                                    l.clone(),
                                    l,
                                );
                            }
                        })
                        .response
                        .on_hover_text("Display language (switches translations in real time)");
                    control_hovered |=
                        lang_resp.hovered() || lang_resp.is_pointer_button_down_on();
                    ui.separator();
                    let export_btn = ui.add_enabled(
                        export_target.is_some(),
                        egui::Button::new(format!(
                            "Export ({})",
                            self.config.shortcut_label(AppAction::OpenExport)
                        )),
                    );
                    control_hovered |=
                        export_btn.hovered() || export_btn.is_pointer_button_down_on();
                    if export_btn.clicked() {
                        if let Some(target) = export_target {
                            self.export_modal.open_for(target);
                        }
                    }
                    let can_fwd = self.nav_cursor < self.nav_history.len();
                    let fwd_btn = ui.add_enabled(can_fwd, egui::Button::new("Forward >"));
                    control_hovered |= fwd_btn.hovered() || fwd_btn.is_pointer_button_down_on();
                    if fwd_btn.clicked() {
                        let entry = self.nav_history[self.nav_cursor].clone();
                        self.nav_cursor += 1;
                        self.push_and_navigate(entry.target, Some(entry.tab_id), false);
                    }
                    let can_back = self.nav_cursor > 1;
                    let back_btn = ui.add_enabled(can_back, egui::Button::new("< Back"));
                    control_hovered |= back_btn.hovered() || back_btn.is_pointer_button_down_on();
                    if back_btn.clicked() {
                        self.nav_cursor -= 1;
                        let entry = self.nav_history[self.nav_cursor - 1].clone();
                        self.push_and_navigate(entry.target, Some(entry.tab_id), false);
                    }
                });
            });

            let near_top_edge = !is_maximized
                && ctx
                    .input(|i| i.pointer.interact_pos())
                    .map(|p| p.y <= ctx.screen_rect().top() + 5.0)
                    .unwrap_or(false);
            if !control_hovered {
                if bar_resp.double_clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                } else if !near_top_edge && bar_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            }
        });
        if close_app_clicked {
            self.request_close_app(ctx);
        }

        let mut pending_nav = Vec::new();
        let mut nav_origin_tab_id: Option<u64> = None;
        let mut updated_entity_groups = None;
        let mut updated_spell_groups = None;
        let mut reload_index_requested = false;
        let mut clear_sprites_requested = false;

        egui::CentralPanel::default().show(ctx, |ui| {
            let mut app_ctx = AppContext {
                docs: &self.docs,
                index: self.index.as_ref(),
                vfs: self.vfs.as_ref(),
                sprites: &mut self.sprites,
                config: &mut self.config,
                nav_requests: Vec::new(),
                status_message: None,
                updated_entity_groups: None,
                updated_spell_groups: None,
                reload_index_requested: false,
                clear_sprites_requested: false,
            };
            match self.top_view {
                TopView::Settings => self.settings_tab.ui(ui, &mut app_ctx),
                TopView::Tabs => {
                    if self.active_tab_idx >= self.tabs.len() {
                        self.active_tab_idx = self.tabs.len().saturating_sub(1);
                    }
                    if let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
                        let tab_id = tab.id;
                        nav_origin_tab_id = Some(tab_id);
                        ui.push_id(tab_id, |ui| match &mut tab.kind {
                            WorkspaceTabKind::Launcher => {
                                if let Some(chosen) = show_tab_launcher(ui, app_ctx.config) {
                                    tab.kind = chosen;
                                }
                            }
                            WorkspaceTabKind::Tool(tool) => tool.ui(ui, &mut app_ctx),
                        });
                    }
                }
            }
            if let Some(msg) = app_ctx.status_message {
                self.status_message = Some(msg);
            }
            pending_nav = app_ctx.nav_requests;
            updated_entity_groups = app_ctx.updated_entity_groups;
            updated_spell_groups = app_ctx.updated_spell_groups;
            reload_index_requested = app_ctx.reload_index_requested;
            clear_sprites_requested = app_ctx.clear_sprites_requested;
        });

        if clear_sprites_requested {
            self.sprites.clear();
        }
        if let Some(groups) = updated_entity_groups {
            if let Some(ref mut idx_arc) = self.index {
                Arc::make_mut(idx_arc).groups = groups;
                self.invalidate_all_tab_caches();
            }
        }
        if let Some(spell_groups) = updated_spell_groups {
            if let Some(ref mut idx_arc) = self.index {
                Arc::make_mut(idx_arc).spell_groups = spell_groups;
                self.invalidate_all_tab_caches();
            }
        }
        if reload_index_requested {
            self.reload_merged_index();
        }
        if self.config.display_language != prev_lang {
            self.apply_display_language();
        }

        for nav in pending_nav {
            self.push_and_navigate(nav, nav_origin_tab_id, true);
        }

        if let Some(ref index_arc) = self.index {
            let source =
                find_export_source_in(&self.tabs, self.active_tab_idx, self.export_modal.target);
            self.export_modal
                .show(ctx, index_arc, &mut self.config, source);
        }

        if let Some(close_idx) = self.pending_close_tab_idx {
            if close_idx >= self.tabs.len() {
                self.pending_close_tab_idx = None;
            } else {
                let tab_title = self.tabs[close_idx].tab_title();
                let mut do_close = false;
                let mut do_cancel = false;
                ctx.input_mut(|i| {
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                        do_cancel = true;
                    } else if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                        do_close = true;
                    }
                });
                let mut open = true;
                egui::Window::new("Close Tab?")
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "Tab \"{tab_title}\" has an active query. Close it anyway?"
                        ));
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui.button("Close Tab").clicked() {
                                do_close = true;
                            }
                            if ui.button("Cancel").clicked() {
                                do_cancel = true;
                            }
                        });
                    });
                if !open || do_cancel {
                    self.pending_close_tab_idx = None;
                } else if do_close {
                    self.close_tab_at(close_idx);
                }
            }
        }

        if self.pending_close_app {
            let active_tabs = self.active_query_tab_titles();
            if active_tabs.is_empty() {
                self.pending_close_app = false;
                self.allowed_to_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                let mut do_close = false;
                let mut do_cancel = false;
                ctx.input_mut(|i| {
                    if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                        do_cancel = true;
                    } else if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
                        do_close = true;
                    }
                });
                let msg = if active_tabs.len() == 1 {
                    format!(
                        "Tab \"{}\" has an active query. Close the application anyway?",
                        active_tabs[0]
                    )
                } else {
                    format!(
                        "{} tabs ({}) have active queries. Close the application anyway?",
                        active_tabs.len(),
                        active_tabs.join(", ")
                    )
                };
                let mut open = true;
                egui::Window::new("Close Application?")
                    .open(&mut open)
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                    .show(ctx, |ui| {
                        ui.label(msg);
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui.button("Close App").clicked() {
                                do_close = true;
                            }
                            if ui.button("Cancel").clicked() {
                                do_cancel = true;
                            }
                        });
                    });
                if !open || do_cancel {
                    self.pending_close_app = false;
                } else if do_close {
                    self.pending_close_app = false;
                    self.allowed_to_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        let clamped_scale = self.config.ui_scale.clamp(0.75, 2.5);
        if (ctx.zoom_factor() - clamped_scale).abs() > 0.005
            && !ctx.input(|i| i.pointer.any_down())
        {
            ctx.set_zoom_factor(clamped_scale);
            self.applied_ui_scale = clamped_scale;
            ctx.request_repaint();
        }
    }
}

#[derive(Clone, Copy)]
enum TitlebarButtonKind {
    Minimize,
    MaximizeRestore,
    Close,
}

fn titlebar_control_button(
    ui: &mut egui::Ui,
    kind: TitlebarButtonKind,
    is_maximized: bool,
) -> egui::Response {
    let size = egui::vec2(28.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let active = resp.is_pointer_button_down_on();
        let bg = match kind {
            TitlebarButtonKind::Close if hovered || active => theme::red(),
            _ if hovered || active => theme::selected_bg(),
            _ => egui::Color32::TRANSPARENT,
        };
        if bg != egui::Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, 3_u8, bg);
        }
        let icon_color = match kind {
            TitlebarButtonKind::Close if hovered || active => egui::Color32::WHITE,
            _ if hovered || active => theme::text(),
            _ => theme::text_soft(),
        };
        let stroke = egui::Stroke::new(1.3_f32, icon_color);
        let c = rect.center();
        match kind {
            TitlebarButtonKind::Minimize => {
                let y = c.y + 3.5;
                ui.painter().line_segment(
                    [egui::pos2(c.x - 4.5, y), egui::pos2(c.x + 4.5, y)],
                    stroke,
                );
            }
            TitlebarButtonKind::MaximizeRestore => {
                if is_maximized {
                    let back = egui::Rect::from_center_size(
                        egui::pos2(c.x + 1.5, c.y - 1.5),
                        egui::vec2(7.5, 7.5),
                    );
                    let front = egui::Rect::from_center_size(
                        egui::pos2(c.x - 1.5, c.y + 1.5),
                        egui::vec2(7.5, 7.5),
                    );
                    ui.painter()
                        .rect_stroke(back, 0_u8, stroke, egui::StrokeKind::Inside);
                    ui.painter().rect_filled(
                        front,
                        0_u8,
                        if hovered || active {
                            theme::selected_bg()
                        } else {
                            theme::current().panel_bg
                        },
                    );
                    ui.painter()
                        .rect_stroke(front, 0_u8, stroke, egui::StrokeKind::Inside);
                } else {
                    let box_rect = egui::Rect::from_center_size(c, egui::vec2(9.0, 9.0));
                    ui.painter().rect_stroke(
                        box_rect,
                        0_u8,
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                }
            }
            TitlebarButtonKind::Close => {
                let d = 4.2;
                ui.painter().line_segment(
                    [egui::pos2(c.x - d, c.y - d), egui::pos2(c.x + d, c.y + d)],
                    stroke,
                );
                ui.painter().line_segment(
                    [egui::pos2(c.x + d, c.y - d), egui::pos2(c.x - d, c.y + d)],
                    stroke,
                );
            }
        }
    }
    resp
}

fn handle_frameless_window_resize(ctx: &egui::Context) {
    let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if is_maximized || ctx.is_using_pointer() {
        return;
    }
    let screen = ctx.screen_rect();
    let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    let edge = 5.0_f32;
    let corner = 12.0_f32;
    let on_left = pos.x <= screen.left() + edge;
    let on_right = pos.x >= screen.right() - edge;
    let on_top = pos.y <= screen.top() + edge;
    let on_bottom = pos.y >= screen.bottom() - edge;

    let dir = if (pos.x <= screen.left() + corner && on_top)
        || (on_left && pos.y <= screen.top() + corner)
    {
        Some(egui::ResizeDirection::NorthWest)
    } else if (pos.x >= screen.right() - corner && on_top)
        || (on_right && pos.y <= screen.top() + corner)
    {
        Some(egui::ResizeDirection::NorthEast)
    } else if (pos.x <= screen.left() + corner && on_bottom)
        || (on_left && pos.y >= screen.bottom() - corner)
    {
        Some(egui::ResizeDirection::SouthWest)
    } else if (pos.x >= screen.right() - corner && on_bottom)
        || (on_right && pos.y >= screen.bottom() - corner)
    {
        Some(egui::ResizeDirection::SouthEast)
    } else if on_left {
        Some(egui::ResizeDirection::West)
    } else if on_right {
        Some(egui::ResizeDirection::East)
    } else if on_top {
        Some(egui::ResizeDirection::North)
    } else if on_bottom {
        Some(egui::ResizeDirection::South)
    } else {
        None
    };

    if let Some(d) = dir {
        let icon = match d {
            egui::ResizeDirection::North | egui::ResizeDirection::South => {
                egui::CursorIcon::ResizeVertical
            }
            egui::ResizeDirection::East | egui::ResizeDirection::West => {
                egui::CursorIcon::ResizeHorizontal
            }
            egui::ResizeDirection::NorthWest | egui::ResizeDirection::SouthEast => {
                egui::CursorIcon::ResizeNwSe
            }
            egui::ResizeDirection::NorthEast | egui::ResizeDirection::SouthWest => {
                egui::CursorIcon::ResizeNeSw
            }
        };
        ctx.set_cursor_icon(icon);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(d));
        }
    }
}

fn configure_style(ctx: &egui::Context) {
    ctx.style_mut(|style| {
        let mut scroll = egui::style::ScrollStyle::solid();
        scroll.floating = false;
        scroll.bar_width = 6.0;
        scroll.bar_inner_margin = 2.0;
        scroll.bar_outer_margin = 2.0;
        style.spacing.scroll = scroll;
    });
}
