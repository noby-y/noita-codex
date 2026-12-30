//! Vanilla and per-mod SQLite database build pipelines.

use super::load::load_index_from_sqlite;
use super::schema::{read_existing_groups, read_existing_spell_groups, write_sqlite};
use super::types::{BuildConfig, BuildModConfig, BuildProgress, NoitaIndex};
use crate::comp_docs::ComponentDocs;
use crate::entities::EntityResolver;
use crate::spells::load_spells_from_lua;
use crate::translations::Translations;
use crate::vfs::{default_vanilla_translations_csv, find_mod_translations_csv, LayeredVfs};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Scans vanilla data files, resolves entity inheritance and spells, writes the SQLite database
/// atomically via a temporary file, and returns the hydrated [`NoitaIndex`].
pub fn build_database<F: FnMut(BuildProgress)>(
    cfg: &BuildConfig,
    docs: &ComponentDocs,
    mut on_progress: F,
) -> Result<NoitaIndex, String> {
    on_progress(BuildProgress {
        stage: "Scanning vanilla XML files...".to_string(),
        fraction: 0.1,
    });
    let vfs = LayeredVfs::scan(Some(cfg.vanilla_data_dir.clone()), Vec::new());

    let vanilla_csv = vfs.default_translations_csv();
    // Load all languages from common.csv so live language switching needs no rebuild
    let translations = Translations::load_layered(vanilla_csv.as_deref(), &[], &[])?;
    let primary_lang = cfg
        .languages
        .first()
        .cloned()
        .or_else(|| translations.languages.first().cloned())
        .unwrap_or_else(|| "English".to_string());

    on_progress(BuildProgress {
        stage: "Resolving vanilla <Base> inheritance and provenance...".to_string(),
        fraction: 0.25,
    });
    let mut resolver = EntityResolver::new(&vfs, docs);
    if vanilla_csv.is_none() {
        resolver.warnings.push((
            "data/translations/common.csv".to_string(),
            "common.csv not found; $translation keys will not be resolved".to_string(),
        ));
    } else if translations.strings.is_empty() {
        resolver.warnings.push((
            "data/translations/common.csv".to_string(),
            "no translation strings loaded from common.csv".to_string(),
        ));
    }
    let entity_files = resolver.find_entity_files();
    let mut resolved_roots = Vec::with_capacity(entity_files.len());
    for f in &entity_files {
        if let Some(ent) = resolver.resolve(f) {
            resolved_roots.push(ent);
        }
    }

    on_progress(BuildProgress {
        stage: "Mining vanilla gun_actions.lua spells...".to_string(),
        fraction: 0.55,
    });
    let mut all_spells = Vec::new();
    if let Some(vanilla_lua) = vfs.default_gun_actions_lua() {
        all_spells.extend(load_spells_from_lua(&vanilla_lua, "vanilla")?);
    }

    on_progress(BuildProgress {
        stage: "Writing vanilla SQLite database...".to_string(),
        fraction: 0.75,
    });

    let preserved_groups = if cfg.preserve_groups && cfg.output_db_path.is_file() {
        read_existing_groups(&cfg.output_db_path).unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    let preserved_spell_groups = if cfg.preserve_groups && cfg.output_db_path.is_file() {
        read_existing_spell_groups(&cfg.output_db_path).unwrap_or_default()
    } else {
        BTreeMap::new()
    };

    if let Some(parent) = cfg.output_db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp_path = cfg.output_db_path.with_extension("db.tmp");
    let _ = std::fs::remove_file(&tmp_path);

    let mut conn = Connection::open(&tmp_path).map_err(|e| format!("sqlite open error: {e}"))?;
    write_sqlite(
        &mut conn,
        docs,
        &resolved_roots,
        &all_spells,
        &translations,
        &primary_lang,
        &resolver.warnings,
        &preserved_groups,
        &preserved_spell_groups,
        true,
    )?;
    drop(conn);
    std::fs::rename(&tmp_path, &cfg.output_db_path)
        .map_err(|e| format!("failed replacing db file: {e}"))?;

    on_progress(BuildProgress {
        stage: "Hydrating in-memory index...".to_string(),
        fraction: 0.9,
    });
    let index = load_index_from_sqlite(&cfg.output_db_path, docs)?;
    on_progress(BuildProgress {
        stage: "Done".to_string(),
        fraction: 1.0,
    });
    Ok(index)
}

/// Builds an isolated SQLite database for a single mod using layered vanilla+mod `<Base>` resolution.
pub fn build_mod_database<F: FnMut(BuildProgress)>(
    cfg: &BuildModConfig,
    docs: &ComponentDocs,
    mut on_progress: F,
) -> Result<(), String> {
    on_progress(BuildProgress {
        stage: format!("Scanning mod '{}'...", cfg.mod_name),
        fraction: 0.1,
    });
    let mod_layers = cfg
        .mod_data_dir
        .clone()
        .map(|d| vec![(d, cfg.mod_name.clone())])
        .unwrap_or_default();
    let vfs = LayeredVfs::scan(cfg.vanilla_data_dir.clone(), mod_layers);

    let vanilla_csv = default_vanilla_translations_csv(cfg.vanilla_data_dir.as_deref());
    let mut extra_csvs: Vec<PathBuf> = cfg.translations_csv_path.iter().cloned().collect();
    if extra_csvs.is_empty() {
        if let Some(ref mdir) = cfg.mod_data_dir {
            if let Some(found) = find_mod_translations_csv(mdir) {
                extra_csvs.push(found);
            }
        }
    }
    // Load all languages from vanilla + mod CSVs so live language switching needs no rebuild
    let translations = Translations::load_layered(vanilla_csv.as_deref(), &extra_csvs, &[])?;
    let primary_lang = cfg
        .languages
        .first()
        .cloned()
        .or_else(|| translations.languages.first().cloned())
        .unwrap_or_else(|| "English".to_string());

    on_progress(BuildProgress {
        stage: format!("Resolving entities & <Base> for '{}'...", cfg.mod_name),
        fraction: 0.3,
    });
    let mut resolver = EntityResolver::new(&vfs, docs);
    let mod_entity_files = if cfg.mod_data_dir.is_some() {
        resolver.find_entity_files_for_origin(&cfg.mod_name)
    } else {
        Vec::new()
    };
    let mut resolved_roots = Vec::with_capacity(mod_entity_files.len());
    for f in &mod_entity_files {
        if let Some(ent) = resolver.resolve(f) {
            resolved_roots.push(ent);
        }
    }

    on_progress(BuildProgress {
        stage: format!("Mining actions.lua for '{}'...", cfg.mod_name),
        fraction: 0.6,
    });
    let mut mod_spells = Vec::new();
    if let Some(ref mod_lua) = cfg.actions_lua_path {
        if mod_lua.is_file() {
            mod_spells.extend(load_spells_from_lua(mod_lua, &cfg.mod_name)?);
        }
    }

    on_progress(BuildProgress {
        stage: format!("Writing mod DB for '{}'...", cfg.mod_name),
        fraction: 0.8,
    });
    if let Some(parent) = cfg.output_db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp_path = cfg.output_db_path.with_extension("db.tmp");
    let _ = std::fs::remove_file(&tmp_path);

    let mut conn = Connection::open(&tmp_path).map_err(|e| format!("sqlite open error: {e}"))?;
    let empty_groups = BTreeMap::new();
    write_sqlite(
        &mut conn,
        docs,
        &resolved_roots,
        &mod_spells,
        &translations,
        &primary_lang,
        &resolver.warnings,
        &empty_groups,
        &empty_groups,
        false,
    )?;
    drop(conn);
    std::fs::rename(&tmp_path, &cfg.output_db_path)
        .map_err(|e| format!("failed replacing mod db file: {e}"))?;

    on_progress(BuildProgress {
        stage: format!("Built mod DB '{}'", cfg.mod_name),
        fraction: 1.0,
    });
    Ok(())
}
