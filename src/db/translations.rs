//! Live translation loading and in-memory re-localization across entities and spells.

use super::types::{AttrValue, IndexedComponent, NoitaIndex};
use crate::config::ModEntry;
use crate::translations::{canonical_language_name, Translations};
use crate::vfs::{default_vanilla_translations_csv, find_mod_translations_csv};
use std::path::{Path, PathBuf};

/// Resolves a `$key` via `translations` or falls back to a literal string if not prefixed with `$`.
pub(super) fn resolve_via_translations_or_literal(
    translations: &Translations,
    raw: &str,
    lang: &str,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "[NOT_SET]" {
        return None;
    }
    if let Some(found) = translations.resolve(Some(trimmed), lang) {
        if !found.trim().is_empty() {
            return Some(found);
        }
    }
    if !trimmed.starts_with('$') {
        return Some(trimmed.to_string());
    }
    None
}

fn first_comp_text_attr<'a>(
    comps: &'a [IndexedComponent],
    comp_type: &str,
    attr_path: &str,
) -> Option<&'a str> {
    for comp in comps {
        if comp.comp_type == comp_type {
            for attr in &comp.attrs {
                if attr.path == attr_path {
                    if let AttrValue::Text(ref s) = attr.value {
                        let t = s.trim();
                        if !t.is_empty() && t != "[NOT_SET]" {
                            return Some(t);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Refreshes translation entries from vanilla `common.csv` and enabled mod CSVs directly on disk.
pub fn merge_disk_translations_into_index(
    index: &mut NoitaIndex,
    vanilla_data_dir: Option<&Path>,
    enabled_mods: &[&ModEntry],
) {
    let vanilla_csv = default_vanilla_translations_csv(vanilla_data_dir);
    let mut mod_csvs: Vec<PathBuf> = Vec::new();
    for m in enabled_mods {
        if let Some(ref p) = m.translations_csv_path {
            if p.is_file() {
                mod_csvs.push(p.clone());
                continue;
            }
        }
        if let Some(ref dir) = m.mod_data_dir {
            if let Some(found) = find_mod_translations_csv(dir) {
                mod_csvs.push(found);
            }
        }
    }
    if vanilla_csv.is_some() || !mod_csvs.is_empty() {
        if let Ok(disk_trans) = Translations::load_layered(vanilla_csv.as_deref(), &mod_csvs, &[]) {
            index.translations.merge_from(&disk_trans);
        }
    }
}

/// Re-computes localized entity and spell display names/descriptions in-place without rebuilding SQLite.
pub fn apply_language_to_index(index: &mut NoitaIndex, lang: &str) {
    let requested = if lang.trim().is_empty() {
        "English"
    } else {
        lang.trim()
    };
    let target_lang = canonical_language_name(requested)
        .map(str::to_string)
        .unwrap_or_else(|| requested.to_string());
    index.active_language = target_lang.clone();

    let has_translations = !index.translations.strings.is_empty();

    for ent in &mut index.entities {
        let ability_ui_name =
            first_comp_text_attr(&ent.components, "AbilityComponent", "ui_name").map(str::to_string);
        let item_name =
            first_comp_text_attr(&ent.components, "ItemComponent", "item_name").map(str::to_string);
        let item_ui_desc =
            first_comp_text_attr(&ent.components, "ItemComponent", "ui_description")
                .map(str::to_string);

        // Guard against DBs built when ui_description was mistakenly stored in display_name
        if ent.name_key.is_some()
            && ent.name_key.as_deref() == item_ui_desc.as_deref()
            && ability_ui_name.is_none()
            && item_name.is_none()
        {
            ent.name_key = None;
            ent.display_name = None;
        }

        if has_translations || ent.description.is_none() {
            if let Some(ref raw_desc) = item_ui_desc {
                let resolved_desc = resolve_via_translations_or_literal(
                    &index.translations,
                    raw_desc,
                    &target_lang,
                );
                if has_translations || resolved_desc.is_some() {
                    ent.description = resolved_desc;
                }
            } else if has_translations {
                ent.description = None;
            }
        }

        if has_translations
            || ent
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
        {
            let mut resolved = None;
            if let Some(ref nk) = ent.name_key {
                if let Some(found) = index.translations.resolve(Some(nk), &target_lang) {
                    if !found.trim().is_empty() {
                        resolved = Some(found);
                    }
                }
            }
            if resolved.is_none() {
                if let Some(ref raw_ui) = ability_ui_name {
                    if let Some(disp) = resolve_via_translations_or_literal(
                        &index.translations,
                        raw_ui,
                        &target_lang,
                    ) {
                        if ent.name_key.is_none() {
                            ent.name_key = Some(raw_ui.clone());
                        }
                        resolved = Some(disp);
                    }
                }
            }
            if resolved.is_none() {
                if let Some(ref raw_item) = item_name {
                    if let Some(disp) = resolve_via_translations_or_literal(
                        &index.translations,
                        raw_item,
                        &target_lang,
                    ) {
                        if ent.name_key.is_none() {
                            ent.name_key = Some(raw_item.clone());
                        }
                        resolved = Some(disp);
                    }
                }
            }
            if has_translations {
                ent.display_name = resolved;
            } else if let Some(disp) = resolved {
                ent.display_name = Some(disp);
            }
        }
    }

    let parent_updates: Vec<(usize, String)> = index
        .entities
        .iter()
        .enumerate()
        .filter_map(|(idx, ent)| {
            if !ent.is_child {
                return None;
            }
            let pkey = ent.parent_entity_key.as_deref()?;
            let &p_idx = index.entity_by_key.get(pkey)?;
            let parent = &index.entities[p_idx];
            let p_name = parent
                .display_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&parent.name)
                .to_string();
            Some((idx, p_name))
        })
        .collect();
    for (idx, p_name) in parent_updates {
        index.entities[idx].parent_entity_name = Some(p_name);
    }

    if has_translations {
        for sp in &mut index.spells {
            let name_key = sp
                .name_key
                .as_deref()
                .or_else(|| sp.properties.get("name").map(String::as_str));
            sp.display_name = index
                .translations
                .resolve(name_key, &target_lang)
                .or_else(|| {
                    name_key
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty() && !s.starts_with('$'))
                });
            let desc_key = sp.properties.get("description").map(String::as_str);
            sp.description = index
                .translations
                .resolve(desc_key, &target_lang)
                .or_else(|| desc_key.map(str::to_string));
        }
    }
}
