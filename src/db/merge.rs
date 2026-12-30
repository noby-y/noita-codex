//! Multi-database runtime merging across vanilla and enabled mod SQLite files.

use super::load::{load_index_from_sqlite, sorted_origins};
use super::translations::apply_language_to_index;
use super::types::{NoitaIndex, SPELL_EXTRA_ENTITY_GROUP, SPELL_PROJECTILE_GROUP};
use crate::comp_docs::ComponentDocs;
use crate::config::ModEntry;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

/// Loads the vanilla database (if built) and layers each enabled mod's database on top in order.
pub fn load_merged_index(
    vanilla_db_path: &Path,
    enabled_mods: &[&ModEntry],
    docs: &ComponentDocs,
) -> Result<NoitaIndex, String> {
    let mut index = if vanilla_db_path.is_file() {
        load_index_from_sqlite(vanilla_db_path, docs)?
    } else {
        NoitaIndex::default()
    };

    let mut origins: BTreeSet<String> = index.all_origins.iter().cloned().collect();
    if index.entities.is_empty() && index.spells.is_empty() && vanilla_db_path.is_file() {
        origins.insert("vanilla".to_string());
    }

    for mod_entry in enabled_mods {
        if !mod_entry.db_path.is_file() {
            index.warnings.push((
                mod_entry.name.clone(),
                format!(
                    "Mod DB not built yet ({}). Build it in Settings to load.",
                    mod_entry.db_path.display()
                ),
            ));
            continue;
        }
        let mod_idx = load_index_from_sqlite(&mod_entry.db_path, docs)?;
        merge_mod_index(&mut index, mod_idx, &mod_entry.name);
        origins.insert(mod_entry.name.clone());
    }

    index.all_origins = sorted_origins(origins);
    let active_lang = index.active_language.clone();
    apply_language_to_index(&mut index, &active_lang);
    Ok(index)
}

fn merge_mod_index(base: &mut NoitaIndex, mod_idx: NoitaIndex, mod_name: &str) {
    // 1. Merge entities (override matching entity_key, dropping stale children of overridden roots)
    let mut overridden_root_files: HashSet<String> = HashSet::new();
    for m_ent in &mod_idx.entities {
        if !m_ent.is_child && base.entity_by_key.contains_key(&m_ent.entity_key) {
            overridden_root_files.insert(m_ent.source_file.clone());
        }
    }

    if !overridden_root_files.is_empty() {
        base.entities
            .retain(|e| !(e.is_child && overridden_root_files.contains(&e.source_file)));
    }

    let mut pos_by_key: HashMap<String, usize> = HashMap::with_capacity(base.entities.len());
    for (idx, ent) in base.entities.iter().enumerate() {
        pos_by_key.insert(ent.entity_key.clone(), idx);
    }

    for mut m_ent in mod_idx.entities {
        if m_ent.source_origin.trim().is_empty() {
            m_ent.source_origin = mod_name.to_string();
        }
        if let Some(&pos) = pos_by_key.get(&m_ent.entity_key) {
            base.entities[pos] = m_ent;
        } else {
            let pos = base.entities.len();
            pos_by_key.insert(m_ent.entity_key.clone(), pos);
            base.entities.push(m_ent);
        }
    }

    rebuild_entity_lookup_maps(base);

    // 2. Merge spells (replace matching action_id on override, append new spells)
    let mut spell_pos: HashMap<String, usize> = HashMap::with_capacity(base.spells.len());
    for (idx, sp) in base.spells.iter().enumerate() {
        spell_pos.insert(sp.action_id.clone(), idx);
    }
    let mut proj_files: Vec<String> = Vec::new();
    let mut extra_files: Vec<String> = Vec::new();
    for mut m_sp in mod_idx.spells {
        if m_sp.source_origin.trim().is_empty() {
            m_sp.source_origin = mod_name.to_string();
        }
        for link in &m_sp.projectiles {
            if let Some(ref f) = link.entity_file {
                proj_files.push(f.clone());
            }
        }
        for (rel_file, _) in &m_sp.related_projectiles {
            proj_files.push(rel_file.clone());
        }
        for ex in &m_sp.extra_entities {
            extra_files.push(ex.clone());
        }
        for rel_ex in &m_sp.related_extra_entities {
            extra_files.push(rel_ex.clone());
        }
        if let Some(&pos) = spell_pos.get(&m_sp.action_id) {
            base.spells[pos] = m_sp;
        } else {
            let pos = base.spells.len();
            spell_pos.insert(m_sp.action_id.clone(), pos);
            base.spells.push(m_sp);
        }
    }
    if !proj_files.is_empty() {
        let mut resolved_proj = Vec::with_capacity(proj_files.len());
        for f in proj_files {
            let key = base
                .lookup_entity_idx(&f)
                .map(|idx| base.entities[idx].entity_key.clone())
                .unwrap_or(f);
            resolved_proj.push(key);
        }
        base.groups
            .entry(SPELL_PROJECTILE_GROUP.to_string())
            .or_default()
            .extend(resolved_proj);
    }
    if !extra_files.is_empty() {
        let mut resolved_extra = Vec::with_capacity(extra_files.len());
        for f in extra_files {
            let key = base
                .lookup_entity_idx(&f)
                .map(|idx| base.entities[idx].entity_key.clone())
                .unwrap_or(f);
            resolved_extra.push(key);
        }
        base.groups
            .entry(SPELL_EXTRA_ENTITY_GROUP.to_string())
            .or_default()
            .extend(resolved_extra);
    }

    for w in mod_idx.warnings {
        base.warnings.push(w);
    }
    base.translations.merge_from(&mod_idx.translations);
    for (k, v) in mod_idx.mixed_text_columns {
        let entry = base.mixed_text_columns.entry(k).or_insert((0, 0));
        entry.0 += v.0;
        entry.1 += v.1;
    }
}

fn rebuild_entity_lookup_maps(index: &mut NoitaIndex) {
    index.entity_by_key.clear();
    index.entity_by_file.clear();
    index.entity_by_path_lower.clear();
    let mut tag_set = BTreeSet::new();
    let mut comp_set = BTreeSet::new();
    let mut attr_map: HashMap<String, BTreeSet<String>> = HashMap::new();

    for ent in &mut index.entities {
        ent.child_keys.clear();
    }

    for (idx, ent) in index.entities.iter().enumerate() {
        index.entity_by_key.insert(ent.entity_key.clone(), idx);
        index
            .entity_by_path_lower
            .insert(ent.entity_key.to_ascii_lowercase(), idx);
        if !ent.is_child {
            index.entity_by_file.insert(ent.source_file.clone(), idx);
            index
                .entity_by_path_lower
                .entry(ent.source_file.to_ascii_lowercase())
                .or_insert(idx);
        }
        for t in &ent.tags {
            tag_set.insert(t.clone());
        }
        for c in &ent.components {
            comp_set.insert(c.comp_type.clone());
            let entry = attr_map.entry(c.comp_type.clone()).or_default();
            for a in &c.attrs {
                entry.insert(a.path.clone());
            }
        }
    }

    let child_parent_links: Vec<(usize, String, String)> = index
        .entities
        .iter()
        .enumerate()
        .filter_map(|(idx, ent)| {
            if ent.is_child {
                let pkey = ent
                    .parent_entity_key
                    .clone()
                    .unwrap_or_else(|| ent.source_file.clone());
                Some((idx, pkey, ent.entity_key.clone()))
            } else {
                None
            }
        })
        .collect();

    for (c_idx, pkey, ckey) in child_parent_links {
        if let Some(&p_idx) = index.entity_by_key.get(&pkey) {
            let p_name = index.entities[p_idx]
                .display_name
                .clone()
                .unwrap_or_else(|| index.entities[p_idx].name.clone());
            index.entities[p_idx].child_keys.push(ckey);
            index.entities[c_idx].parent_entity_key = Some(pkey);
            index.entities[c_idx].parent_entity_name = Some(p_name);
        }
    }

    index.all_tags = tag_set.into_iter().collect();
    index.all_component_types = comp_set.into_iter().collect();
    for (ctype, aset) in attr_map {
        let entry = index.attrs_by_component.entry(ctype).or_default();
        let mut combined: BTreeSet<String> = entry.iter().cloned().collect();
        combined.extend(aset);
        *entry = combined.into_iter().collect();
    }
}
