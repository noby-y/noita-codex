//! SQLite DDL creation, group preservation queries, and row insertion during database builds.

use super::translations::resolve_via_translations_or_literal;
use super::types::{SPELL_EXTRA_ENTITY_GROUP, SPELL_PROJECTILE_GROUP};
use crate::comp_docs::{
    coerce, CoercedValue, ComponentDoc, ComponentDocs, DefaultValue, META_ENABLED,
    META_REMOVE_FROM_BASE, META_TAGS,
};
use crate::entities::{ComponentInstance, ResolvedEntity};
use crate::spells::Spell;
use crate::translations::Translations;
use rusqlite::{params, Connection, ToSql};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// Reads user-defined entity groups from an existing vanilla database before rebuilding it.
pub(super) fn read_existing_groups(
    path: &Path,
) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    if let Ok(mut stmt) =
        conn.prepare("SELECT name FROM entity_groups_v2 WHERE name != ?1 AND name != ?2")
    {
        if let Ok(rows) = stmt.query_map(
            params![SPELL_PROJECTILE_GROUP, SPELL_EXTRA_ENTITY_GROUP],
            |r| r.get::<_, String>(0),
        ) {
            for gname in rows.flatten() {
                out.entry(gname).or_default();
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare(
        "SELECT group_name, entity_key FROM entity_group_members_v2 WHERE group_name != ?1 AND group_name != ?2",
    ) {
        if let Ok(rows) = stmt.query_map(
            params![SPELL_PROJECTILE_GROUP, SPELL_EXTRA_ENTITY_GROUP],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        ) {
            for (gname, key) in rows.flatten() {
                out.entry(gname).or_default().insert(key);
            }
        }
    }

    if let Ok(mut stmt) = conn.prepare(
        "SELECT g.name, COALESCE(ce.child_key, e.entity_key) FROM groups g
         LEFT JOIN group_members gm ON gm.group_id = g.id
         LEFT JOIN entities e ON e.id = gm.entity_id
         LEFT JOIN child_entities ce ON ce.id = gm.child_entity_id
         WHERE g.name != ?1 AND g.name != ?2",
    ) {
        if let Ok(rows) = stmt.query_map(
            params![SPELL_PROJECTILE_GROUP, SPELL_EXTRA_ENTITY_GROUP],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        ) {
            for r in rows.flatten() {
                let entry = out.entry(r.0).or_default();
                if let Some(key) = r.1 {
                    entry.insert(key);
                }
            }
        }
    }
    Ok(out)
}

/// Reads user-defined spell groups from an existing vanilla database before rebuilding it.
pub(super) fn read_existing_spell_groups(
    path: &Path,
) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT name FROM spell_groups") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for gname in rows.flatten() {
                out.entry(gname).or_default();
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare("SELECT group_name, action_id FROM spell_group_members") {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (gname, aid) in rows.flatten() {
                out.entry(gname).or_default().insert(aid);
            }
        }
    }
    Ok(out)
}

/// Checks whether `table` already contains column `col` (used for backwards-compatible loads).
pub(super) fn table_has_column(conn: &Connection, table: &str, col: &str) -> bool {
    let sql = format!("PRAGMA table_info(\"{}\")", table.replace('"', "\"\""));
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) else {
        return false;
    };
    let has_col = rows.flatten().any(|name| name.eq_ignore_ascii_case(col));
    has_col
}

/// Writes the complete relational + per-component schema and data into `conn`.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_sqlite(
    conn: &mut Connection,
    docs: &ComponentDocs,
    roots: &[ResolvedEntity],
    spells: &[Spell],
    translations: &Translations,
    primary_lang: &str,
    warnings: &[(String, String)],
    preserved_groups: &BTreeMap<String, BTreeSet<String>>,
    preserved_spell_groups: &BTreeMap<String, BTreeSet<String>>,
    create_default_groups: bool,
) -> Result<(), String> {
    conn.execute_batch(
        "
        PRAGMA journal_mode = OFF;
        PRAGMA synchronous = OFF;
        CREATE TABLE build_info (key TEXT PRIMARY KEY, value TEXT);
        CREATE TABLE translations (code_name TEXT NOT NULL, language TEXT NOT NULL, text TEXT NOT NULL, PRIMARY KEY (code_name, language));
        CREATE TABLE entities (
            id INTEGER PRIMARY KEY,
            entity_key TEXT NOT NULL UNIQUE,
            source_file TEXT NOT NULL,
            defined_in TEXT NOT NULL,
            source_origin TEXT NOT NULL,
            name TEXT NOT NULL,
            name_key TEXT,
            display_name TEXT,
            description TEXT,
            tags TEXT NOT NULL,
            serialize TEXT
        );
        CREATE TABLE child_entities (
            id INTEGER PRIMARY KEY,
            child_key TEXT NOT NULL UNIQUE,
            parent_entity_id INTEGER NOT NULL REFERENCES entities(id),
            parent_child_id INTEGER REFERENCES child_entities(id),
            source_file TEXT NOT NULL,
            defined_in TEXT NOT NULL,
            source_origin TEXT NOT NULL,
            child_path TEXT NOT NULL,
            name TEXT NOT NULL,
            name_key TEXT,
            display_name TEXT,
            description TEXT,
            tags TEXT NOT NULL,
            serialize TEXT
        );
        CREATE TABLE entity_tags (entity_id INTEGER NOT NULL, tag TEXT NOT NULL, ordinal INTEGER NOT NULL, PRIMARY KEY (entity_id, tag));
        CREATE TABLE child_entity_tags (child_entity_id INTEGER NOT NULL, tag TEXT NOT NULL, ordinal INTEGER NOT NULL, PRIMARY KEY (child_entity_id, tag));
        CREATE TABLE entity_bases (entity_id INTEGER NOT NULL, ordinal INTEGER NOT NULL, base_file TEXT NOT NULL, found INTEGER NOT NULL, PRIMARY KEY (entity_id, ordinal));
        CREATE TABLE child_entity_bases (child_entity_id INTEGER NOT NULL, ordinal INTEGER NOT NULL, base_file TEXT NOT NULL, found INTEGER NOT NULL, PRIMARY KEY (child_entity_id, ordinal));
        CREATE TABLE components (id INTEGER PRIMARY KEY, entity_id INTEGER NOT NULL, child_entity_id INTEGER, component_type TEXT NOT NULL, instance_index INTEGER NOT NULL, documented INTEGER NOT NULL, _enabled INTEGER, _tags TEXT);
        CREATE TABLE attribute_provenance (entity_id INTEGER NOT NULL, child_entity_id INTEGER, component_id INTEGER NOT NULL, attr_path TEXT NOT NULL, origin_file TEXT NOT NULL, origin_kind TEXT NOT NULL, PRIMARY KEY (component_id, attr_path));
        CREATE TABLE unimplemented_attributes (id INTEGER PRIMARY KEY, entity_id INTEGER NOT NULL, child_entity_id INTEGER, component_id INTEGER, component_type TEXT NOT NULL, path TEXT NOT NULL, value TEXT);
        CREATE TABLE parse_warnings (id INTEGER PRIMARY KEY, source_file TEXT, message TEXT NOT NULL);
        CREATE TABLE groups (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
        CREATE TABLE group_members (group_id INTEGER NOT NULL, entity_id INTEGER NOT NULL, child_entity_id INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (group_id, entity_id, child_entity_id));
        CREATE TABLE entity_groups_v2 (name TEXT PRIMARY KEY);
        CREATE TABLE entity_group_members_v2 (group_name TEXT NOT NULL, entity_key TEXT NOT NULL, PRIMARY KEY (group_name, entity_key));
        CREATE TABLE spell_groups (name TEXT PRIMARY KEY);
        CREATE TABLE spell_group_members (group_name TEXT NOT NULL, action_id TEXT NOT NULL, PRIMARY KEY (group_name, action_id));
        CREATE TABLE spells (
            id INTEGER PRIMARY KEY,
            action_id TEXT NOT NULL,
            source_origin TEXT NOT NULL,
            name_key TEXT,
            display_name TEXT,
            description TEXT,
            spell_type TEXT NOT NULL,
            sprite TEXT NOT NULL,
            mana REAL,
            max_uses INTEGER,
            price INTEGER,
            properties_json TEXT NOT NULL
        );
        CREATE TABLE spell_effects (id INTEGER PRIMARY KEY, spell_id INTEGER NOT NULL, scope TEXT NOT NULL, key TEXT NOT NULL, op TEXT NOT NULL, value_num REAL, value_text TEXT, conditional INTEGER NOT NULL);
        CREATE TABLE spell_projectile_links (id INTEGER PRIMARY KEY, spell_id INTEGER NOT NULL, kind TEXT NOT NULL, entity_file TEXT, draw_count INTEGER, delay_frames INTEGER, expression TEXT NOT NULL);
        CREATE TABLE spell_extra_entities (id INTEGER PRIMARY KEY, spell_id INTEGER NOT NULL, entity_file TEXT NOT NULL);
        CREATE TABLE spell_related_projectiles (id INTEGER PRIMARY KEY, spell_id INTEGER NOT NULL, entity_file TEXT NOT NULL, count INTEGER);
        CREATE TABLE spell_related_extra_entities (id INTEGER PRIMARY KEY, spell_id INTEGER NOT NULL, entity_file TEXT NOT NULL);
        ",
    )
    .map_err(|e| format!("schema error: {e}"))?;

    for doc in docs.components() {
        let mut cols = vec![
            "component_id INTEGER PRIMARY KEY".to_string(),
            "entity_id INTEGER NOT NULL".to_string(),
            "child_entity_id INTEGER".to_string(),
            "instance_index INTEGER NOT NULL".to_string(),
            "_enabled INTEGER".to_string(),
            "_tags TEXT".to_string(),
        ];
        for path in &doc.leaf_order {
            let leaf = &doc.leaves[path];
            cols.push(format!(
                "\"{}\" {}",
                path.replace('"', "\"\""),
                leaf.sql_type.as_sql()
            ));
        }
        let ddl = format!(
            "CREATE TABLE \"{}\" ({});",
            doc.name.replace('"', "\"\""),
            cols.join(", ")
        );
        conn.execute(&ddl, [])
            .map_err(|e| format!("create component table {}: {e}", doc.name))?;
    }

    let tx = conn.transaction().map_err(|e| e.to_string())?;
    tx.execute(
        "INSERT OR REPLACE INTO build_info (key, value) VALUES ('primary_lang', ?1)",
        params![primary_lang],
    )
    .map_err(|e| e.to_string())?;
    {
        let mut stmt = tx
            .prepare(
                "INSERT OR REPLACE INTO translations (code_name, language, text) VALUES (?1, ?2, ?3)",
            )
            .map_err(|e| e.to_string())?;
        for ((code, lang), text) in &translations.strings {
            stmt.execute(params![code, lang, text])
                .map_err(|e| e.to_string())?;
        }
    }

    let mut entity_id_counter: i64 = 0;
    let mut child_id_counter: i64 = 0;
    let mut comp_id_counter: i64 = 0;
    let mut key_to_ids: HashMap<String, (i64, Option<i64>)> = HashMap::new();
    let mut file_to_id: HashMap<String, i64> = HashMap::new();
    let mut all_warnings: Vec<(String, String)> = warnings.to_vec();

    for root in roots {
        entity_id_counter += 1;
        let eid = entity_id_counter;
        let entity_key = root.source_file.clone();
        file_to_id.insert(root.source_file.clone(), eid);
        key_to_ids.insert(entity_key.clone(), (eid, None));

        let name = root.name.clone().unwrap_or_else(|| root.source_file.clone());
        let (name_key, display_name) =
            resolve_entity_display_fallback(root, translations, primary_lang);
        let description = resolve_entity_description(root, translations, primary_lang);
        let tags_joined = root.tags.join(",");

        tx.execute(
            "INSERT INTO entities (id, entity_key, source_file, defined_in, source_origin, name, name_key, display_name, description, tags, serialize)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                eid,
                entity_key,
                root.source_file,
                root.defined_in,
                root.source_origin,
                name,
                name_key,
                display_name,
                description,
                tags_joined,
                root.serialize
            ],
        )
        .map_err(|e| e.to_string())?;

        for (ord, tag) in root.tags.iter().enumerate() {
            tx.execute(
                "INSERT OR IGNORE INTO entity_tags (entity_id, tag, ordinal) VALUES (?1, ?2, ?3)",
                params![eid, tag, ord as i64],
            )
            .map_err(|e| e.to_string())?;
        }

        for (ord, b) in root.bases.iter().enumerate() {
            tx.execute(
                "INSERT OR IGNORE INTO entity_bases (entity_id, ordinal, base_file, found) VALUES (?1, ?2, ?3, ?4)",
                params![eid, ord as i64, b.file, if b.found { 1 } else { 0 }],
            )
            .map_err(|e| e.to_string())?;
        }

        insert_components(
            &tx,
            docs,
            eid,
            None,
            &root.components,
            &mut comp_id_counter,
            &mut all_warnings,
        )?;

        insert_children(
            &tx,
            docs,
            translations,
            primary_lang,
            eid,
            &root.source_file,
            None,
            "",
            &root.children,
            &mut child_id_counter,
            &mut comp_id_counter,
            &mut key_to_ids,
            &mut all_warnings,
        )?;
    }

    // Spells & built-in spell entity groups
    let mut spell_proj_files = BTreeSet::new();
    let mut spell_extra_files = BTreeSet::new();
    for (idx, sp) in spells.iter().enumerate() {
        let sid = (idx + 1) as i64;
        let name_key = sp.properties.get("name").cloned();
        let display_name = translations
            .resolve(name_key.as_deref(), primary_lang)
            .or_else(|| {
                name_key
                    .clone()
                    .filter(|s| !s.trim().is_empty() && !s.starts_with('$'))
            });
        let desc_key = sp.properties.get("description").cloned();
        let description = translations
            .resolve(desc_key.as_deref(), primary_lang)
            .or(desc_key);
        let spell_type = sp.properties.get("type").cloned().unwrap_or_default();
        let sprite = sp.properties.get("sprite").cloned().unwrap_or_default();
        let mana = sp.properties.get("mana").and_then(|s| s.parse::<f64>().ok());
        let max_uses = sp
            .properties
            .get("max_uses")
            .and_then(|s| s.parse::<f64>().ok())
            .map(|n| n as i64);
        let price = sp
            .properties
            .get("price")
            .and_then(|s| s.parse::<f64>().ok())
            .map(|n| n as i64);
        let props_json = serde_json::to_string(&sp.properties).unwrap_or_else(|_| "{}".to_string());

        tx.execute(
            "INSERT INTO spells (id, action_id, source_origin, name_key, display_name, description, spell_type, sprite, mana, max_uses, price, properties_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                sid,
                sp.action_id,
                sp.source_origin,
                name_key,
                display_name,
                description,
                spell_type,
                sprite,
                mana,
                max_uses,
                price,
                props_json
            ],
        )
        .map_err(|e| e.to_string())?;

        for eff in &sp.effects {
            tx.execute(
                "INSERT INTO spell_effects (spell_id, scope, key, op, value_num, value_text, conditional) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    sid,
                    eff.scope,
                    eff.key,
                    eff.op,
                    eff.value_num,
                    eff.value_text,
                    if eff.conditional { 1 } else { 0 }
                ],
            )
            .map_err(|e| e.to_string())?;
        }
        for link in &sp.projectiles {
            if let Some(ref f) = link.entity_file {
                spell_proj_files.insert(f.clone());
            }
            tx.execute(
                "INSERT INTO spell_projectile_links (spell_id, kind, entity_file, draw_count, delay_frames, expression) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![sid, link.kind, link.entity_file, link.draw_count, link.delay_frames, link.expression],
            )
            .map_err(|e| e.to_string())?;
        }
        for extra in &sp.extra_entities {
            spell_extra_files.insert(extra.clone());
            tx.execute(
                "INSERT INTO spell_extra_entities (spell_id, entity_file) VALUES (?1, ?2)",
                params![sid, extra],
            )
            .map_err(|e| e.to_string())?;
        }
        for (rel_file, count_opt) in &sp.related_projectiles {
            spell_proj_files.insert(rel_file.clone());
            tx.execute(
                "INSERT INTO spell_related_projectiles (spell_id, entity_file, count) VALUES (?1, ?2, ?3)",
                params![sid, rel_file, count_opt],
            )
            .map_err(|e| e.to_string())?;
        }
        for rel_extra in &sp.related_extra_entities {
            spell_extra_files.insert(rel_extra.clone());
            tx.execute(
                "INSERT INTO spell_related_extra_entities (spell_id, entity_file) VALUES (?1, ?2)",
                params![sid, rel_extra],
            )
            .map_err(|e| e.to_string())?;
        }
    }

    // Built-in & preserved groups
    if create_default_groups {
        for (group_name, files) in [
            (SPELL_PROJECTILE_GROUP, &spell_proj_files),
            (SPELL_EXTRA_ENTITY_GROUP, &spell_extra_files),
        ] {
            tx.execute(
                "INSERT OR IGNORE INTO groups (name) VALUES (?1)",
                params![group_name],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT OR IGNORE INTO entity_groups_v2 (name) VALUES (?1)",
                params![group_name],
            )
            .map_err(|e| e.to_string())?;
            let gid: i64 = tx
                .query_row(
                    "SELECT id FROM groups WHERE name = ?1",
                    params![group_name],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            for f in files {
                tx.execute(
                    "INSERT OR IGNORE INTO entity_group_members_v2 (group_name, entity_key) VALUES (?1, ?2)",
                    params![group_name, f],
                )
                .map_err(|e| e.to_string())?;
                if let Some(&eid) = file_to_id.get(f) {
                    tx.execute(
                        "INSERT OR IGNORE INTO group_members (group_id, entity_id, child_entity_id) VALUES (?1, ?2, 0)",
                        params![gid, eid],
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
        }
    }

    for (gname, members) in preserved_groups {
        tx.execute("INSERT OR IGNORE INTO groups (name) VALUES (?1)", params![gname])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR IGNORE INTO entity_groups_v2 (name) VALUES (?1)",
            params![gname],
        )
        .map_err(|e| e.to_string())?;
        let gid: i64 = tx
            .query_row(
                "SELECT id FROM groups WHERE name = ?1",
                params![gname],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        for mkey in members {
            tx.execute(
                "INSERT OR IGNORE INTO entity_group_members_v2 (group_name, entity_key) VALUES (?1, ?2)",
                params![gname, mkey],
            )
            .map_err(|e| e.to_string())?;
            if let Some(&(eid, ceid_opt)) = key_to_ids.get(mkey) {
                tx.execute(
                    "INSERT OR IGNORE INTO group_members (group_id, entity_id, child_entity_id) VALUES (?1, ?2, ?3)",
                    params![gid, eid, ceid_opt.unwrap_or(0)],
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }

    for (gname, action_ids) in preserved_spell_groups {
        tx.execute(
            "INSERT OR IGNORE INTO spell_groups (name) VALUES (?1)",
            params![gname],
        )
        .map_err(|e| e.to_string())?;
        for aid in action_ids {
            tx.execute(
                "INSERT OR IGNORE INTO spell_group_members (group_name, action_id) VALUES (?1, ?2)",
                params![gname, aid],
            )
            .map_err(|e| e.to_string())?;
        }
    }

    for (src, msg) in &all_warnings {
        tx.execute(
            "INSERT INTO parse_warnings (source_file, message) VALUES (?1, ?2)",
            params![src, msg],
        )
        .map_err(|e| e.to_string())?;
    }

    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_components(
    tx: &rusqlite::Transaction<'_>,
    docs: &ComponentDocs,
    root_eid: i64,
    child_eid: Option<i64>,
    components: &[ComponentInstance],
    comp_id_counter: &mut i64,
    all_warnings: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let mut type_counts: HashMap<&str, usize> = HashMap::new();
    for comp in components {
        *comp_id_counter += 1;
        let cid = *comp_id_counter;
        let inst_idx = *type_counts.get(comp.comp_type.as_str()).unwrap_or(&0);
        type_counts.insert(comp.comp_type.as_str(), inst_idx + 1);

        let doc_opt = docs.get(&comp.comp_type).filter(|d| d.is_component);
        let enabled = comp
            .first(META_ENABLED)
            .and_then(|v| if v == "1" || v == "true" { Some(1i64) } else { Some(0i64) });
        let ctags = comp.first(META_TAGS).map(str::to_string);

        tx.execute(
            "INSERT INTO components (id, entity_id, child_entity_id, component_type, instance_index, documented, _enabled, _tags)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                cid,
                root_eid,
                child_eid,
                comp.comp_type,
                inst_idx as i64,
                if doc_opt.is_some() { 1 } else { 0 },
                enabled,
                ctags
            ],
        )
        .map_err(|e| e.to_string())?;

        for (attr_path, prov) in &comp.provenance {
            tx.execute(
                "INSERT OR REPLACE INTO attribute_provenance (entity_id, child_entity_id, component_id, attr_path, origin_file, origin_kind)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![root_eid, child_eid, cid, attr_path, prov.origin_file, prov.kind.as_str()],
            )
            .map_err(|e| e.to_string())?;
        }

        if let Some(doc) = doc_opt {
            insert_component_row(
                tx,
                root_eid,
                child_eid,
                cid,
                inst_idx,
                enabled,
                ctags.as_deref(),
                comp,
                doc,
                all_warnings,
            )?;
        } else {
            for (path, val) in &comp.attrs {
                tx.execute(
                    "INSERT INTO unimplemented_attributes (entity_id, child_entity_id, component_id, component_type, path, value) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![root_eid, child_eid, cid, comp.comp_type, path, val],
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

fn resolve_entity_display_fallback(
    ent: &ResolvedEntity,
    translations: &Translations,
    primary_lang: &str,
) -> (Option<String>, Option<String>) {
    if let Some(ref nk) = ent.name_key {
        if let Some(disp) = translations.resolve(Some(nk), primary_lang) {
            if !disp.trim().is_empty() {
                return (Some(nk.clone()), Some(disp));
            }
        }
    }

    for (comp_type, attr_name) in [
        ("AbilityComponent", "ui_name"),
        ("ItemComponent", "item_name"),
    ] {
        for comp in &ent.components {
            if comp.comp_type == comp_type {
                if let Some(raw_val) = comp.first(attr_name) {
                    let key = raw_val.trim();
                    if !key.is_empty() && key != "[NOT_SET]" {
                        if let Some(disp) =
                            resolve_via_translations_or_literal(translations, key, primary_lang)
                        {
                            return (Some(key.to_string()), Some(disp));
                        }
                    }
                }
            }
        }
    }

    (ent.name_key.clone(), None)
}

fn resolve_entity_description(
    ent: &ResolvedEntity,
    translations: &Translations,
    primary_lang: &str,
) -> Option<String> {
    for comp in &ent.components {
        if comp.comp_type == "ItemComponent" {
            if let Some(raw_desc) = comp.first("ui_description") {
                if let Some(desc) =
                    resolve_via_translations_or_literal(translations, raw_desc, primary_lang)
                {
                    return Some(desc);
                }
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn insert_children(
    tx: &rusqlite::Transaction<'_>,
    docs: &ComponentDocs,
    translations: &Translations,
    primary_lang: &str,
    root_eid: i64,
    root_source_file: &str,
    parent_child_id: Option<i64>,
    prefix_path: &str,
    children: &[ResolvedEntity],
    child_id_counter: &mut i64,
    comp_id_counter: &mut i64,
    key_to_ids: &mut HashMap<String, (i64, Option<i64>)>,
    all_warnings: &mut Vec<(String, String)>,
) -> Result<(), String> {
    for (idx, child) in children.iter().enumerate() {
        *child_id_counter += 1;
        let ceid = *child_id_counter;
        let child_path = if prefix_path.is_empty() {
            idx.to_string()
        } else {
            format!("{prefix_path}/{idx}")
        };
        let child_key = format!("{root_source_file}#{child_path}");
        key_to_ids.insert(child_key.clone(), (root_eid, Some(ceid)));

        let name = child
            .name
            .clone()
            .unwrap_or_else(|| format!("child_{child_path}"));
        let (name_key, display_name) =
            resolve_entity_display_fallback(child, translations, primary_lang);
        let description = resolve_entity_description(child, translations, primary_lang);
        let tags_joined = child.tags.join(",");

        tx.execute(
            "INSERT INTO child_entities (id, child_key, parent_entity_id, parent_child_id, source_file, defined_in, source_origin, child_path, name, name_key, display_name, description, tags, serialize)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                ceid,
                child_key,
                root_eid,
                parent_child_id,
                root_source_file,
                child.defined_in,
                child.source_origin,
                child_path,
                name,
                name_key,
                display_name,
                description,
                tags_joined,
                child.serialize
            ],
        )
        .map_err(|e| e.to_string())?;

        for (ord, tag) in child.tags.iter().enumerate() {
            tx.execute(
                "INSERT OR IGNORE INTO child_entity_tags (child_entity_id, tag, ordinal) VALUES (?1, ?2, ?3)",
                params![ceid, tag, ord as i64],
            )
            .map_err(|e| e.to_string())?;
        }

        for (ord, b) in child.bases.iter().enumerate() {
            tx.execute(
                "INSERT OR IGNORE INTO child_entity_bases (child_entity_id, ordinal, base_file, found) VALUES (?1, ?2, ?3, ?4)",
                params![ceid, ord as i64, b.file, if b.found { 1 } else { 0 }],
            )
            .map_err(|e| e.to_string())?;
        }

        insert_components(
            tx,
            docs,
            root_eid,
            Some(ceid),
            &child.components,
            comp_id_counter,
            all_warnings,
        )?;

        insert_children(
            tx,
            docs,
            translations,
            primary_lang,
            root_eid,
            root_source_file,
            Some(ceid),
            &child_path,
            &child.children,
            child_id_counter,
            comp_id_counter,
            key_to_ids,
            all_warnings,
        )?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn insert_component_row(
    tx: &rusqlite::Transaction<'_>,
    eid: i64,
    ceid: Option<i64>,
    cid: i64,
    inst_idx: usize,
    enabled: Option<i64>,
    ctags: Option<&str>,
    comp: &ComponentInstance,
    doc: &ComponentDoc,
    warnings: &mut Vec<(String, String)>,
) -> Result<(), String> {
    let mut leaf_values: HashMap<String, Option<CoercedValue>> = HashMap::new();
    for path in &doc.leaf_order {
        let leaf = &doc.leaves[path];
        let def = match &leaf.default {
            DefaultValue::Null => None,
            DefaultValue::Int(i) => Some(CoercedValue::Int(*i)),
            DefaultValue::Float(f) => Some(CoercedValue::Float(*f)),
            DefaultValue::Text(s) => Some(CoercedValue::Text(s.clone())),
        };
        leaf_values.insert(path.clone(), def);
    }

    for (path, raw_val) in &comp.attrs {
        if path == META_ENABLED || path == META_TAGS || path == META_REMOVE_FROM_BASE {
            continue;
        }
        if let Some(leaf) = doc.leaves.get(path) {
            let (coerced, ok) = coerce(raw_val, leaf);
            if !ok {
                warnings.push((
                    comp.origin_file.clone(),
                    format!(
                        "{}.{}: could not parse '{}' as {:?}",
                        doc.name, path, raw_val, leaf.sql_type
                    ),
                ));
            }
            leaf_values.insert(path.clone(), Some(coerced));
        } else {
            tx.execute(
                "INSERT INTO unimplemented_attributes (entity_id, child_entity_id, component_id, component_type, path, value) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![eid, ceid, cid, doc.name, path, raw_val],
            )
            .map_err(|e| e.to_string())?;
        }
    }

    for (cname, rows) in &comp.containers {
        if doc.leaves.contains_key(cname) {
            let json = serde_json::to_string(rows).unwrap_or_else(|_| "[]".to_string());
            leaf_values.insert(cname.clone(), Some(CoercedValue::Text(json)));
        }
    }

    let mut placeholders = vec![
        "?1".to_string(),
        "?2".to_string(),
        "?3".to_string(),
        "?4".to_string(),
        "?5".to_string(),
        "?6".to_string(),
    ];
    let mut col_names = vec![
        "component_id".to_string(),
        "entity_id".to_string(),
        "child_entity_id".to_string(),
        "instance_index".to_string(),
        "_enabled".to_string(),
        "_tags".to_string(),
    ];

    enum OwnedSql {
        Null,
        Int(i64),
        Float(f64),
        Text(String),
    }
    impl ToSql for OwnedSql {
        fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
            match self {
                OwnedSql::Null => Ok(rusqlite::types::ToSqlOutput::Owned(
                    rusqlite::types::Value::Null,
                )),
                OwnedSql::Int(i) => Ok(rusqlite::types::ToSqlOutput::Owned(
                    rusqlite::types::Value::Integer(*i),
                )),
                OwnedSql::Float(f) => Ok(rusqlite::types::ToSqlOutput::Owned(
                    rusqlite::types::Value::Real(*f),
                )),
                OwnedSql::Text(s) => Ok(rusqlite::types::ToSqlOutput::Borrowed(
                    rusqlite::types::ValueRef::Text(s.as_bytes()),
                )),
            }
        }
    }

    let mut owned_vals: Vec<OwnedSql> = vec![
        OwnedSql::Int(cid),
        OwnedSql::Int(eid),
        ceid.map(OwnedSql::Int).unwrap_or(OwnedSql::Null),
        OwnedSql::Int(inst_idx as i64),
        enabled.map(OwnedSql::Int).unwrap_or(OwnedSql::Null),
        ctags
            .map(|s| OwnedSql::Text(s.to_string()))
            .unwrap_or(OwnedSql::Null),
    ];

    for (idx, path) in doc.leaf_order.iter().enumerate() {
        col_names.push(format!("\"{}\"", path.replace('"', "\"\"")));
        placeholders.push(format!("?{}", idx + 7));
        let ov = match leaf_values.get(path).and_then(|v| v.as_ref()) {
            None => OwnedSql::Null,
            Some(CoercedValue::Int(i)) => OwnedSql::Int(*i),
            Some(CoercedValue::Float(f)) => OwnedSql::Float(*f),
            Some(CoercedValue::Text(s)) => OwnedSql::Text(s.clone()),
        };
        owned_vals.push(ov);
    }

    let sql = format!(
        "INSERT INTO \"{}\" ({}) VALUES ({})",
        doc.name.replace('"', "\"\""),
        col_names.join(", "),
        placeholders.join(", ")
    );
    let refs: Vec<&dyn ToSql> = owned_vals.iter().map(|v| v as &dyn ToSql).collect();
    tx.execute(&sql, refs.as_slice())
        .map_err(|e| format!("insert {}: {e}", doc.name))?;
    Ok(())
}
