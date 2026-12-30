//! Core in-memory data structures and build configuration types for the indexed Noita dataset.

use crate::entities::OriginKind;
use crate::translations::Translations;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

/// Built-in entity group populated automatically with projectile entities referenced by spells.
pub const SPELL_PROJECTILE_GROUP: &str = "spell projectiles";

/// Built-in entity group populated automatically with extra entities referenced by spells.
pub const SPELL_EXTRA_ENTITY_GROUP: &str = "spell extra entities";

/// Typed runtime representation of a component attribute cell loaded from SQLite.
#[derive(Debug, Clone, PartialEq)]
pub enum AttrValue {
    Empty,
    Int(i64),
    Float(f64),
    Text(String),
}

impl AttrValue {
    /// Formats the attribute value for UI display, keeping whole floats readable with `.1`.
    pub fn display_str(&self) -> String {
        match self {
            AttrValue::Empty => String::new(),
            AttrValue::Int(i) => i.to_string(),
            AttrValue::Float(f) => {
                if f.fract() == 0.0 {
                    format!("{f:.1}")
                } else {
                    format!("{f}")
                }
            }
            AttrValue::Text(s) => s.clone(),
        }
    }

    /// Interprets numeric values (or numeric strings) as `f64` for comparisons and sorting.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            AttrValue::Int(i) => Some(*i as f64),
            AttrValue::Float(f) => Some(*f),
            AttrValue::Text(s) => s.parse::<f64>().ok(),
            AttrValue::Empty => None,
        }
    }

    /// Returns `true` when the attribute holds `Empty` or an empty string.
    pub fn is_empty(&self) -> bool {
        match self {
            AttrValue::Empty => true,
            AttrValue::Text(s) => s.is_empty(),
            _ => false,
        }
    }
}

/// A single component attribute with inheritance provenance metadata.
#[derive(Debug, Clone)]
pub struct IndexedAttr {
    pub path: String,
    pub value: AttrValue,
    pub origin_file: String,
    pub origin_kind: OriginKind,
    pub is_default: bool,
}

/// A component instance attached to an entity or child entity.
#[derive(Debug, Clone)]
pub struct IndexedComponent {
    pub id: i64,
    pub comp_type: String,
    pub instance_index: usize,
    pub documented: bool,
    pub enabled: Option<i64>,
    pub tags: Option<String>,
    pub attrs: Vec<IndexedAttr>,
}

/// A root or nested child entity indexed from XML with resolved inheritance and localization.
#[derive(Debug, Clone)]
pub struct IndexedEntity {
    pub id: i64,
    pub is_child: bool,
    pub entity_key: String,
    pub source_file: String,
    pub defined_in: String,
    pub source_origin: String,
    pub entity_path: String,
    pub parent_entity_id: Option<i64>,
    pub parent_entity_key: Option<String>,
    pub parent_entity_name: Option<String>,
    pub child_keys: Vec<String>,
    pub name: String,
    pub name_key: Option<String>,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub bases: Vec<(String, bool)>,
    pub components: Vec<IndexedComponent>,
}

/// A spell action entry indexed from Lua with extracted effects and projectile links.
#[derive(Debug, Clone)]
pub struct IndexedSpell {
    pub id: i64,
    pub action_id: String,
    pub source_origin: String,
    pub name_key: Option<String>,
    pub display_name: Option<String>,
    pub description: Option<String>,
    pub spell_type: String,
    pub sprite: String,
    pub mana: Option<f64>,
    pub max_uses: Option<i64>,
    pub price: Option<i64>,
    pub properties: BTreeMap<String, String>,
    pub effects: Vec<crate::spells::Effect>,
    pub projectiles: Vec<crate::spells::ProjectileLink>,
    pub extra_entities: Vec<String>,
    pub related_projectiles: Vec<(String, Option<i64>)>,
    pub related_extra_entities: Vec<String>,
}

/// Merged in-memory dataset backing search, filtering, and inspection across vanilla and mods.
#[derive(Debug, Clone, Default)]
pub struct NoitaIndex {
    pub entities: Vec<IndexedEntity>,
    pub entity_by_id: HashMap<i64, usize>,
    pub child_by_id: HashMap<i64, usize>,
    pub entity_by_key: HashMap<String, usize>,
    pub entity_by_file: HashMap<String, usize>,
    pub entity_by_path_lower: HashMap<String, usize>,
    pub all_component_types: Vec<String>,
    pub attrs_by_component: HashMap<String, Vec<String>>,
    pub all_tags: Vec<String>,
    pub all_origins: Vec<String>,
    /// Entity groups: `group_name -> set of entity_keys`.
    pub groups: BTreeMap<String, BTreeSet<String>>,
    /// Spell groups: `group_name -> set of action_ids`.
    pub spell_groups: BTreeMap<String, BTreeSet<String>>,
    pub spells: Vec<IndexedSpell>,
    pub translations: Translations,
    pub active_language: String,
    pub warnings: Vec<(String, String)>,
    /// Numeric component columns that contained unparseable text in `(text_rows, non_empty_rows)`.
    pub mixed_text_columns: HashMap<(String, String), (usize, usize)>,
}

impl NoitaIndex {
    /// Resolves an XML file path or child `file#path` key to its index in `self.entities`.
    pub fn lookup_entity_idx(&self, path: &str) -> Option<usize> {
        let clean = path.trim().replace('\\', "/");
        let key = clean.trim_start_matches("./").trim_start_matches('/');
        self.entity_by_file
            .get(key)
            .copied()
            .or_else(|| self.entity_by_key.get(key).copied())
            .or_else(|| {
                self.entity_by_path_lower
                    .get(&key.to_ascii_lowercase())
                    .copied()
            })
    }

    /// Collects references to components on `entity_idx`, optionally including all descendant
    /// child entities recursively.
    pub fn collect_entity_components<'a>(
        &'a self,
        entity_idx: usize,
        include_descendants: bool,
    ) -> Vec<&'a IndexedComponent> {
        let Some(ent) = self.entities.get(entity_idx) else {
            return Vec::new();
        };
        let mut out: Vec<&'a IndexedComponent> = ent.components.iter().collect();
        if !include_descendants || ent.child_keys.is_empty() {
            return out;
        }
        let mut visited = HashSet::new();
        visited.insert(entity_idx);
        let mut stack: Vec<usize> = Vec::new();
        for ckey in &ent.child_keys {
            if let Some(&cidx) = self.entity_by_key.get(ckey) {
                if visited.insert(cidx) {
                    stack.push(cidx);
                }
            }
        }
        while let Some(cidx) = stack.pop() {
            let child = &self.entities[cidx];
            out.extend(child.components.iter());
            for grandchild_key in &child.child_keys {
                if let Some(&gc_idx) = self.entity_by_key.get(grandchild_key) {
                    if visited.insert(gc_idx) {
                        stack.push(gc_idx);
                    }
                }
            }
        }
        out
    }

    /// Resolves unique entity indices created by `spell` across `projectiles`,
    /// `related_projectiles`, `extra_entities`, and `related_extra_entities`.
    pub fn collect_spell_created_entity_indices(&self, spell: &IndexedSpell) -> Vec<usize> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push_path = |path: &str| {
            if let Some(idx) = self.lookup_entity_idx(path) {
                if seen.insert(idx) {
                    out.push(idx);
                }
            }
        };
        for link in &spell.projectiles {
            if let Some(ref f) = link.entity_file {
                push_path(f);
            }
        }
        for (rel_f, _) in &spell.related_projectiles {
            push_path(rel_f);
        }
        for ex in &spell.extra_entities {
            push_path(ex);
        }
        for rel_ex in &spell.related_extra_entities {
            push_path(rel_ex);
        }
        out
    }
}

/// Parameters for building the vanilla SQLite database.
#[derive(Debug, Clone)]
pub struct BuildConfig {
    pub vanilla_data_dir: PathBuf,
    pub languages: Vec<String>,
    pub output_db_path: PathBuf,
    pub preserve_groups: bool,
}

/// Parameters for building an isolated per-mod SQLite database.
#[derive(Debug, Clone)]
pub struct BuildModConfig {
    pub vanilla_data_dir: Option<PathBuf>,
    pub mod_id: String,
    pub mod_name: String,
    pub mod_data_dir: Option<PathBuf>,
    pub actions_lua_path: Option<PathBuf>,
    pub translations_csv_path: Option<PathBuf>,
    pub languages: Vec<String>,
    pub output_db_path: PathBuf,
}

/// Progress update emitted during vanilla or mod database builds.
#[derive(Debug, Clone)]
pub struct BuildProgress {
    pub stage: String,
    pub fraction: f32,
}
