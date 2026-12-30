//! SQLite build, hydration, multi-database merging, group persistence, and live localization
//! for Noita Codex.
//!
//! Vanilla and per-mod databases share the exact same SQLite schema (`schema`), allowing them to
//! be built independently (`build`), loaded individually (`load`), merged at runtime (`merge`),
//! and re-localized in-memory when the active UI language changes (`translations`).

mod build;
mod load;
mod merge;
mod schema;
mod translations;
mod types;

pub use build::{build_database, build_mod_database};
pub use load::{load_index_from_sqlite, sync_groups_to_sqlite, sync_spell_groups_to_sqlite};
pub use merge::load_merged_index;
pub use translations::{apply_language_to_index, merge_disk_translations_into_index};
pub use types::{
    AttrValue, BuildConfig, BuildModConfig, BuildProgress, IndexedAttr, IndexedComponent,
    IndexedEntity, IndexedSpell, NoitaIndex, SPELL_EXTRA_ENTITY_GROUP, SPELL_PROJECTILE_GROUP,
};
