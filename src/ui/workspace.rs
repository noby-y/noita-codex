//! Workspace tab contract, shared frame context, navigation targets, and tool catalog.
//!
//! All primary workspace views (tabular [`crate::ui::explorer::ExplorerTab`] views as well as
//! standalone views such as settings or future calculators) implement [`WorkspaceTool`].
//! Adding a new tabbable tool only requires implementing [`WorkspaceTool`] and adding a
//! [`ToolDescriptor`] entry to [`registered_tools`].

use crate::comp_docs::ComponentDocs;
use crate::config::{AppAction, SearchUiMode, UserConfig};
use crate::db::NoitaIndex;
use crate::export::{ExportSource, ExportTarget};
use crate::sprites::SpriteCache;
use crate::vfs::LayeredVfs;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Cross-tab navigation request handled by the top-level shell and recorded in back/forward history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavTarget {
    Entity {
        entity_key: String,
        highlight_component: Option<String>,
        highlight_attr: Option<String>,
    },
    Spell {
        action_id: String,
    },
}

/// Mutable per-frame application services and deferred side-effect flags passed to tools.
pub struct AppContext<'a> {
    pub docs: &'a ComponentDocs,
    pub index: Option<&'a Arc<NoitaIndex>>,
    pub vfs: Option<&'a LayeredVfs>,
    pub sprites: &'a mut SpriteCache,
    pub config: &'a mut UserConfig,
    pub nav_requests: Vec<NavTarget>,
    pub status_message: Option<String>,
    pub updated_entity_groups: Option<BTreeMap<String, BTreeSet<String>>>,
    pub updated_spell_groups: Option<BTreeMap<String, BTreeSet<String>>>,
    pub reload_index_requested: bool,
    pub clear_sprites_requested: bool,
}

/// Object-safe interface implemented by every tabbable tool or view in the workspace.
pub trait WorkspaceTool {
    /// Stable tool identifier (e.g. `"entities"`, `"spells"`, `"settings"`).
    fn id(&self) -> &'static str;

    /// Base human-readable tool title used in settings/launcher cards.
    fn base_title(&self) -> &'static str;

    /// Dynamic tab label (for instance `"Entities · player"` when an item is selected).
    fn tab_title(&self) -> String {
        self.base_title().to_string()
    }

    /// Whether closing this tab should prompt for confirmation to protect active work.
    fn has_active_query(&self, _mode: SearchUiMode) -> bool {
        false
    }

    /// Invalidates cached query results when backing data or language changes.
    fn invalidate_cache(&mut self) {}

    /// Whether this tab can receive a [`NavTarget`] jump (e.g. clicking an entity link).
    fn matches_target(&self, _target: &NavTarget) -> bool {
        false
    }

    /// Export dataset kind produced by this tool, or `None` if this view is not exportable.
    fn export_target(&self) -> Option<ExportTarget> {
        None
    }

    /// Current rows and dynamic columns available for export, if this tool supports exporting.
    fn export_source(&self) -> Option<ExportSource<'_>> {
        None
    }

    /// Dispatches a global shortcut action directed at this tool.
    fn handle_action(&mut self, action: AppAction, ctx: &mut AppContext<'_>);

    /// Applies an incoming [`NavTarget`] routed to this tab.
    fn on_navigate(&mut self, target: &NavTarget, ctx: &mut AppContext<'_>);

    /// Renders this tool inside the active panel.
    fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut AppContext<'_>);
}

/// Static registration metadata powering the New Tab launcher and shortcut switching.
pub struct ToolDescriptor {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub switch_action: Option<AppAction>,
    pub instantiate: fn(&UserConfig) -> Box<dyn WorkspaceTool>,
}

/// Returns all tabbable tools exposed in the workspace New Tab launcher.
pub fn registered_tools() -> &'static [ToolDescriptor] {
    &[
        ToolDescriptor {
            id: "entities",
            title: "Entities",
            description: "Open an independent Entities explorer tab",
            switch_action: Some(AppAction::SwitchTabEntities),
            instantiate: |cfg| {
                Box::new(crate::ui::entities_tab::EntitiesTab::with_config(
                    cfg.include_child_entities,
                    cfg.match_child_components,
                ))
            },
        },
        ToolDescriptor {
            id: "spells",
            title: "Spells",
            description: "Open an independent Spells explorer tab",
            switch_action: Some(AppAction::SwitchTabSpells),
            instantiate: |_| Box::new(crate::ui::spells_tab::SpellsTab::default()),
        },
    ]
}
