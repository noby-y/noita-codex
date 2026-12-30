//! SQLite hydration into `NoitaIndex` and group persistence helpers.

use super::schema::table_has_column;
use super::translations::apply_language_to_index;
use super::types::{
    AttrValue, IndexedAttr, IndexedComponent, IndexedEntity, IndexedSpell, NoitaIndex,
    SPELL_EXTRA_ENTITY_GROUP, SPELL_PROJECTILE_GROUP,
};
use crate::comp_docs::{ComponentDocs, DefaultValue, SqlType};
use crate::entities::OriginKind;
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// Opens an existing SQLite database and hydrates an in-memory [`NoitaIndex`].
pub fn load_index_from_sqlite(path: &Path, docs: &ComponentDocs) -> Result<NoitaIndex, String> {
    let conn =
        Connection::open(path).map_err(|e| format!("failed opening {}: {e}", path.display()))?;
    let mut index = NoitaIndex::default();

    let has_entities_table: bool = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='entities'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        > 0;

    if !has_entities_table {
        load_groups_into_index(&conn, &mut index);
        return Ok(index);
    }

    let primary_lang: String = conn
        .query_row(
            "SELECT value FROM build_info WHERE key = 'primary_lang'",
            [],
            |r| r.get::<_, String>(0),
        )
        .unwrap_or_else(|_| "English".to_string());
    index.active_language = primary_lang.clone();

    if let Ok(mut stmt) = conn.prepare("SELECT code_name, language, text FROM translations") {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for (code, lang, text) in rows.flatten() {
                index.translations.insert_entry(&code, &lang, &text);
            }
        }
    }

    let entities_has_desc = table_has_column(&conn, "entities", "description");
    let children_has_desc = table_has_column(&conn, "child_entities", "description");

    // Main root entities
    {
        let sql = if entities_has_desc {
            "SELECT id, entity_key, source_file, defined_in, source_origin, name, name_key, display_name, tags, description
             FROM entities ORDER BY id"
        } else {
            "SELECT id, entity_key, source_file, defined_in, source_origin, name, name_key, display_name, tags, NULL
             FROM entities ORDER BY id"
        };
        let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let tags_raw: String = r.get(8)?;
                Ok(IndexedEntity {
                    id: r.get(0)?,
                    is_child: false,
                    entity_key: r.get(1)?,
                    source_file: r.get(2)?,
                    defined_in: r.get(3)?,
                    source_origin: r.get(4)?,
                    entity_path: String::new(),
                    parent_entity_id: None,
                    parent_entity_key: None,
                    parent_entity_name: None,
                    child_keys: Vec::new(),
                    name: r.get(5)?,
                    name_key: r.get(6)?,
                    display_name: r.get(7)?,
                    description: r.get(9)?,
                    tags: tags_raw
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect(),
                    bases: Vec::new(),
                    components: Vec::new(),
                })
            })
            .map_err(|e| e.to_string())?;

        for ent in rows.flatten() {
            let idx = index.entities.len();
            index.entity_by_id.insert(ent.id, idx);
            index.entity_by_key.insert(ent.entity_key.clone(), idx);
            index.entity_by_file.insert(ent.source_file.clone(), idx);
            index
                .entity_by_path_lower
                .insert(ent.entity_key.to_ascii_lowercase(), idx);
            index
                .entity_by_path_lower
                .entry(ent.source_file.to_ascii_lowercase())
                .or_insert(idx);
            for t in &ent.tags {
                if !index.all_tags.contains(t) {
                    index.all_tags.push(t.clone());
                }
            }
            index.entities.push(ent);
        }
    }

    // Child entities (separate SQLite table)
    let child_sql = if children_has_desc {
        "SELECT id, child_key, parent_entity_id, parent_child_id, source_file, defined_in, source_origin, child_path, name, name_key, display_name, tags, description
         FROM child_entities ORDER BY id"
    } else {
        "SELECT id, child_key, parent_entity_id, parent_child_id, source_file, defined_in, source_origin, child_path, name, name_key, display_name, tags, NULL
         FROM child_entities ORDER BY id"
    };
    if let Ok(mut stmt) = conn.prepare(child_sql) {
        if let Ok(rows) = stmt.query_map([], |r| {
            let tags_raw: String = r.get(11)?;
            Ok((
                r.get::<_, Option<i64>>(3)?,
                IndexedEntity {
                    id: r.get(0)?,
                    is_child: true,
                    entity_key: r.get(1)?,
                    source_file: r.get(4)?,
                    defined_in: r.get(5)?,
                    source_origin: r.get(6)?,
                    entity_path: r.get(7)?,
                    parent_entity_id: Some(r.get(2)?),
                    parent_entity_key: None,
                    parent_entity_name: None,
                    child_keys: Vec::new(),
                    name: r.get(8)?,
                    name_key: r.get(9)?,
                    display_name: r.get(10)?,
                    description: r.get(12)?,
                    tags: tags_raw
                        .split(',')
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect(),
                    bases: Vec::new(),
                    components: Vec::new(),
                },
            ))
        }) {
            let mut links: Vec<(usize, Option<i64>, i64)> = Vec::new();
            for (parent_child_id, ent) in rows.flatten() {
                let idx = index.entities.len();
                let root_eid = ent.parent_entity_id.unwrap_or(0);
                index.child_by_id.insert(ent.id, idx);
                index.entity_by_key.insert(ent.entity_key.clone(), idx);
                index
                    .entity_by_path_lower
                    .insert(ent.entity_key.to_ascii_lowercase(), idx);
                for t in &ent.tags {
                    if !index.all_tags.contains(t) {
                        index.all_tags.push(t.clone());
                    }
                }
                index.entities.push(ent);
                links.push((idx, parent_child_id, root_eid));
            }
            for (child_idx, parent_child_id, root_eid) in links {
                let parent_idx_opt = parent_child_id
                    .and_then(|pcid| index.child_by_id.get(&pcid).copied())
                    .or_else(|| index.entity_by_id.get(&root_eid).copied());
                if let Some(p_idx) = parent_idx_opt {
                    let p_key = index.entities[p_idx].entity_key.clone();
                    let p_name = index.entities[p_idx]
                        .display_name
                        .clone()
                        .unwrap_or_else(|| index.entities[p_idx].name.clone());
                    let c_key = index.entities[child_idx].entity_key.clone();
                    index.entities[child_idx].parent_entity_key = Some(p_key);
                    index.entities[child_idx].parent_entity_name = Some(p_name);
                    index.entities[p_idx].child_keys.push(c_key);
                }
            }
        }
    }
    index.all_tags.sort();

    // Bases for root & child entities
    {
        let mut stmt = conn
            .prepare("SELECT entity_id, base_file, found FROM entity_bases ORDER BY entity_id, ordinal")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? != 0,
                ))
            })
            .map_err(|e| e.to_string())?;
        for (eid, bf, found) in rows.flatten() {
            if let Some(&idx) = index.entity_by_id.get(&eid) {
                index.entities[idx].bases.push((bf, found));
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare(
        "SELECT child_entity_id, base_file, found FROM child_entity_bases ORDER BY child_entity_id, ordinal",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)? != 0,
            ))
        }) {
            for (ceid, bf, found) in rows.flatten() {
                if let Some(&idx) = index.child_by_id.get(&ceid) {
                    index.entities[idx].bases.push((bf, found));
                }
            }
        }
    }

    // Provenance lookup by (component_id, attr_path)
    let mut prov_map: HashMap<(i64, String), (String, OriginKind)> = HashMap::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT component_id, attr_path, origin_file, origin_kind FROM attribute_provenance")
    {
        if let Ok(rows) = stmt.query_map([], |r| {
            let k_str: String = r.get(3)?;
            let kind = match k_str.as_str() {
                "overridden" => OriginKind::Overridden,
                "inherited" => OriginKind::Inherited,
                _ => OriginKind::Local,
            };
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                kind,
            ))
        }) {
            for (cid, ap, of, kind) in rows.flatten() {
                prov_map.insert((cid, ap), (of, kind));
            }
        }
    }

    // Components metadata
    let mut comp_types_set = BTreeSet::new();
    let mut comp_id_to_loc: HashMap<i64, (usize, usize)> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, entity_id, child_entity_id, component_type, instance_index, documented, _enabled, _tags FROM components ORDER BY id")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)? as usize,
                    r.get::<_, i64>(5)? != 0,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, Option<String>>(7)?,
                ))
            })
            .map_err(|e| e.to_string())?;

        for (cid, eid, ceid_opt, ctype, inst_idx, documented, enabled, tags) in rows.flatten() {
            comp_types_set.insert(ctype.clone());
            let target_idx = match ceid_opt {
                Some(ceid) => index.child_by_id.get(&ceid).copied(),
                None => index.entity_by_id.get(&eid).copied(),
            };
            if let Some(e_idx) = target_idx {
                let c_idx = index.entities[e_idx].components.len();
                comp_id_to_loc.insert(cid, (e_idx, c_idx));
                index.entities[e_idx].components.push(IndexedComponent {
                    id: cid,
                    comp_type: ctype,
                    instance_index: inst_idx,
                    documented,
                    enabled,
                    tags,
                    attrs: Vec::new(),
                });
            }
        }
    }

    // Hydrate documented component attributes
    for doc in docs.components() {
        if !comp_types_set.contains(&doc.name) {
            continue;
        }
        index
            .attrs_by_component
            .insert(doc.name.clone(), doc.leaf_order.clone());
        let cols_quoted: Vec<String> = doc
            .leaf_order
            .iter()
            .map(|p| format!("\"{}\"", p.replace('"', "\"\"")))
            .collect();
        if cols_quoted.is_empty() {
            continue;
        }
        let sql = format!(
            "SELECT component_id, {} FROM \"{}\"",
            cols_quoted.join(", "),
            doc.name.replace('"', "\"\"")
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            continue;
        };
        let mut mixed_counts: Vec<(usize, usize)> = vec![(0, 0); doc.leaf_order.len()];
        let Ok(mut rows) = stmt.query([]) else {
            continue;
        };
        while let Ok(Some(row)) = rows.next() {
            let Ok(cid) = row.get::<_, i64>(0) else {
                continue;
            };
            let Some(&(e_idx, c_idx)) = comp_id_to_loc.get(&cid) else {
                continue;
            };
            let default_origin = index.entities[e_idx].source_file.clone();
            let mut attrs = Vec::with_capacity(doc.leaf_order.len());
            for (i, path) in doc.leaf_order.iter().enumerate() {
                let raw_ref = row.get_ref(i + 1).unwrap_or(rusqlite::types::ValueRef::Null);
                let val = match raw_ref {
                    rusqlite::types::ValueRef::Null => AttrValue::Empty,
                    rusqlite::types::ValueRef::Integer(n) => AttrValue::Int(n),
                    rusqlite::types::ValueRef::Real(f) => AttrValue::Float(f),
                    rusqlite::types::ValueRef::Text(bytes) => {
                        let s = String::from_utf8_lossy(bytes).to_string();
                        mixed_counts[i].0 += 1;
                        AttrValue::Text(s)
                    }
                    rusqlite::types::ValueRef::Blob(_) => AttrValue::Empty,
                };
                if !val.is_empty() {
                    mixed_counts[i].1 += 1;
                }

                let leaf = &doc.leaves[path];
                let (origin_file, origin_kind, is_default) =
                    if let Some((of, ok)) = prov_map.get(&(cid, path.clone())) {
                        (of.clone(), *ok, false)
                    } else {
                        let same_as_def = match (&val, &leaf.default) {
                            (AttrValue::Empty, DefaultValue::Null) => true,
                            (AttrValue::Int(a), DefaultValue::Int(b)) => a == b,
                            (AttrValue::Float(a), DefaultValue::Float(b)) => (a - b).abs() < 1e-6,
                            (AttrValue::Text(a), DefaultValue::Text(b)) => a == b,
                            _ => false,
                        };
                        (default_origin.clone(), OriginKind::Inherited, same_as_def)
                    };

                attrs.push(IndexedAttr {
                    path: path.clone(),
                    value: val,
                    origin_file,
                    origin_kind,
                    is_default,
                });
            }
            index.entities[e_idx].components[c_idx].attrs = attrs;
        }

        for (i, path) in doc.leaf_order.iter().enumerate() {
            let leaf = &doc.leaves[path];
            if leaf.sql_type != SqlType::Text && mixed_counts[i].0 > 0 {
                index
                    .mixed_text_columns
                    .insert((doc.name.clone(), path.clone()), mixed_counts[i]);
            }
        }
    }

    index.all_component_types = comp_types_set.into_iter().collect();

    // Groups (both v2 key-based and legacy id-based) + Spell Groups
    load_groups_into_index(&conn, &mut index);

    // Spells
    let mut spells_by_id: HashMap<i64, usize> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT id, action_id, source_origin, name_key, display_name, description, spell_type, sprite, mana, max_uses, price, properties_json
         FROM spells ORDER BY id",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            let props_raw: String = r.get(11)?;
            let properties: BTreeMap<String, String> =
                serde_json::from_str(&props_raw).unwrap_or_default();
            Ok(IndexedSpell {
                id: r.get(0)?,
                action_id: r.get(1)?,
                source_origin: r.get(2)?,
                name_key: r.get(3)?,
                display_name: r.get(4)?,
                description: r.get(5)?,
                spell_type: r.get(6)?,
                sprite: r.get(7)?,
                mana: r.get(8)?,
                max_uses: r.get(9)?,
                price: r.get(10)?,
                properties,
                effects: Vec::new(),
                projectiles: Vec::new(),
                extra_entities: Vec::new(),
                related_projectiles: Vec::new(),
                related_extra_entities: Vec::new(),
            })
        }) {
            for sp in rows.flatten() {
                let idx = index.spells.len();
                spells_by_id.insert(sp.id, idx);
                index.spells.push(sp);
            }
        }
    }

    if let Ok(mut stmt) = conn.prepare(
        "SELECT spell_id, scope, key, op, value_num, value_text, conditional FROM spell_effects ORDER BY id",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                crate::spells::Effect {
                    scope: r.get(1)?,
                    key: r.get(2)?,
                    op: r.get(3)?,
                    value_num: r.get(4)?,
                    value_text: r.get(5)?,
                    conditional: r.get::<_, i64>(6)? != 0,
                },
            ))
        }) {
            for (sid, eff) in rows.flatten() {
                if let Some(&idx) = spells_by_id.get(&sid) {
                    index.spells[idx].effects.push(eff);
                }
            }
        }
    }

    if let Ok(mut stmt) = conn.prepare(
        "SELECT spell_id, kind, entity_file, draw_count, delay_frames, expression FROM spell_projectile_links ORDER BY id",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                crate::spells::ProjectileLink {
                    kind: r.get(1)?,
                    entity_file: r.get(2)?,
                    draw_count: r.get(3)?,
                    delay_frames: r.get(4)?,
                    expression: r.get(5)?,
                },
            ))
        }) {
            for (sid, link) in rows.flatten() {
                if let Some(&idx) = spells_by_id.get(&sid) {
                    index.spells[idx].projectiles.push(link);
                }
            }
        }
    }

    if let Ok(mut stmt) =
        conn.prepare("SELECT spell_id, entity_file FROM spell_extra_entities ORDER BY id")
    {
        if let Ok(rows) =
            stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        {
            for (sid, f) in rows.flatten() {
                if let Some(&idx) = spells_by_id.get(&sid) {
                    index.spells[idx].extra_entities.push(f);
                }
            }
        }
    }

    if let Ok(mut stmt) =
        conn.prepare("SELECT spell_id, entity_file, count FROM spell_related_projectiles ORDER BY id")
    {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        }) {
            for (sid, f, c) in rows.flatten() {
                if let Some(&idx) = spells_by_id.get(&sid) {
                    index.spells[idx].related_projectiles.push((f, c));
                }
            }
        }
    }

    if let Ok(mut stmt) =
        conn.prepare("SELECT spell_id, entity_file FROM spell_related_extra_entities ORDER BY id")
    {
        if let Ok(rows) =
            stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        {
            for (sid, f) in rows.flatten() {
                if let Some(&idx) = spells_by_id.get(&sid) {
                    index.spells[idx].related_extra_entities.push(f);
                }
            }
        }
    }

    let mut origins_seen = BTreeSet::new();
    for ent in &index.entities {
        if !ent.source_origin.trim().is_empty() {
            origins_seen.insert(ent.source_origin.clone());
        }
    }
    for sp in &index.spells {
        if !sp.source_origin.trim().is_empty() {
            origins_seen.insert(sp.source_origin.clone());
        }
    }
    index.all_origins = sorted_origins(origins_seen);

    // Ensure built-in spell extra_entities group is populated even for DBs built earlier.
    if !index.spells.is_empty() && !index.groups.contains_key(SPELL_EXTRA_ENTITY_GROUP) {
        let mut extra_keys = BTreeSet::new();
        for sp in &index.spells {
            for ex in sp.extra_entities.iter().chain(sp.related_extra_entities.iter()) {
                let resolved = index
                    .lookup_entity_idx(ex)
                    .map(|idx| index.entities[idx].entity_key.clone())
                    .unwrap_or_else(|| ex.clone());
                extra_keys.insert(resolved);
            }
        }
        if !extra_keys.is_empty() {
            index
                .groups
                .insert(SPELL_EXTRA_ENTITY_GROUP.to_string(), extra_keys);
        }
    }
    if !index.spells.is_empty() && !index.groups.contains_key(SPELL_PROJECTILE_GROUP) {
        let mut proj_keys = BTreeSet::new();
        for sp in &index.spells {
            for link in &sp.projectiles {
                if let Some(ref f) = link.entity_file {
                    let resolved = index
                        .lookup_entity_idx(f)
                        .map(|idx| index.entities[idx].entity_key.clone())
                        .unwrap_or_else(|| f.clone());
                    proj_keys.insert(resolved);
                }
            }
            for (rel_f, _) in &sp.related_projectiles {
                let resolved = index
                    .lookup_entity_idx(rel_f)
                    .map(|idx| index.entities[idx].entity_key.clone())
                    .unwrap_or_else(|| rel_f.clone());
                proj_keys.insert(resolved);
            }
        }
        if !proj_keys.is_empty() {
            index
                .groups
                .insert(SPELL_PROJECTILE_GROUP.to_string(), proj_keys);
        }
    }

    let initial_lang = index.active_language.clone();
    apply_language_to_index(&mut index, &initial_lang);

    Ok(index)
}

/// Orders dataset origins with `"vanilla"` first followed by sorted mod names.
pub(super) fn sorted_origins(set: BTreeSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    if set.contains("vanilla") {
        out.push("vanilla".to_string());
    }
    for o in set {
        if o != "vanilla" {
            out.push(o);
        }
    }
    out
}

fn load_groups_into_index(conn: &Connection, index: &mut NoitaIndex) {
    if let Ok(mut stmt) = conn.prepare("SELECT name FROM entity_groups_v2") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for gname in rows.flatten() {
                index.groups.entry(gname).or_default();
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare("SELECT group_name, entity_key FROM entity_group_members_v2")
    {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (gname, key) in rows.flatten() {
                index.groups.entry(gname).or_default().insert(key);
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare(
        "SELECT g.name, COALESCE(ce.child_key, e.entity_key) FROM groups g
         LEFT JOIN group_members gm ON gm.group_id = g.id
         LEFT JOIN entities e ON e.id = gm.entity_id
         LEFT JOIN child_entities ce ON ce.id = gm.child_entity_id",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        }) {
            for (gname, ekey) in rows.flatten() {
                let set = index.groups.entry(gname).or_default();
                if let Some(k) = ekey {
                    set.insert(k);
                }
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare("SELECT name FROM spell_groups") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for gname in rows.flatten() {
                index.spell_groups.entry(gname).or_default();
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare("SELECT group_name, action_id FROM spell_group_members") {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (gname, aid) in rows.flatten() {
                index.spell_groups.entry(gname).or_default().insert(aid);
            }
        }
    }
}

/// Persists entity groups back into `db_path` (updating both v2 and legacy tables when present).
pub fn sync_groups_to_sqlite(
    db_path: &Path,
    groups: &BTreeMap<String, BTreeSet<String>>,
    entity_by_key: &HashMap<String, usize>,
    entities: &[IndexedEntity],
) -> Result<(), String> {
    if let Some(parent) = db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut conn = Connection::open(db_path).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS entity_groups_v2 (name TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS entity_group_members_v2 (group_name TEXT NOT NULL, entity_key TEXT NOT NULL, PRIMARY KEY (group_name, entity_key));",
    )
    .map_err(|e| e.to_string())?;

    let has_legacy_groups: bool = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='groups'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
        > 0;

    let tx = conn.transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM entity_group_members_v2", [])
        .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM entity_groups_v2", [])
        .map_err(|e| e.to_string())?;

    if has_legacy_groups {
        tx.execute("DELETE FROM group_members", [])
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM groups", [])
            .map_err(|e| e.to_string())?;
    }

    for (gname, keys) in groups {
        tx.execute(
            "INSERT OR IGNORE INTO entity_groups_v2 (name) VALUES (?1)",
            params![gname],
        )
        .map_err(|e| e.to_string())?;
        for k in keys {
            tx.execute(
                "INSERT OR IGNORE INTO entity_group_members_v2 (group_name, entity_key) VALUES (?1, ?2)",
                params![gname, k],
            )
            .map_err(|e| e.to_string())?;
        }
        if has_legacy_groups {
            tx.execute("INSERT INTO groups (name) VALUES (?1)", params![gname])
                .map_err(|e| e.to_string())?;
            let gid: i64 = tx
                .query_row(
                    "SELECT id FROM groups WHERE name = ?1",
                    params![gname],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;
            for k in keys {
                if let Some(&idx) = entity_by_key.get(k) {
                    let ent = &entities[idx];
                    if ent.source_origin == "vanilla" {
                        let (eid, ceid) = if ent.is_child {
                            (ent.parent_entity_id.unwrap_or(0), ent.id)
                        } else {
                            (ent.id, 0)
                        };
                        tx.execute(
                            "INSERT OR IGNORE INTO group_members (group_id, entity_id, child_entity_id) VALUES (?1, ?2, ?3)",
                            params![gid, eid, ceid],
                        )
                        .map_err(|e| e.to_string())?;
                    }
                }
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Persists spell groups back into `db_path`.
pub fn sync_spell_groups_to_sqlite(
    db_path: &Path,
    spell_groups: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), String> {
    if let Some(parent) = db_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut conn = Connection::open(db_path).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS spell_groups (name TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS spell_group_members (group_name TEXT NOT NULL, action_id TEXT NOT NULL, PRIMARY KEY (group_name, action_id));",
    )
    .map_err(|e| e.to_string())?;

    let tx = conn.transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM spell_group_members", [])
        .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM spell_groups", [])
        .map_err(|e| e.to_string())?;

    for (gname, action_ids) in spell_groups {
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
    tx.commit().map_err(|e| e.to_string())
}
