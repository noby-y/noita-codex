//! Layered virtual filesystem mapping `data/` and `mods/<name>/...` paths across vanilla and enabled mods.

use crate::xml_tolerant::parse_file;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Virtual path entry resolved to a concrete file on disk and tagged with its origin layer.
#[derive(Debug, Clone)]
pub struct VirtualFile {
    pub rel_path: String,
    pub disk_path: PathBuf,
    pub source_origin: String,
}

/// Candidate mod folder discovered automatically from local `mods/` or Steam Workshop directories.
#[derive(Debug, Clone)]
pub struct DiscoveredMod {
    pub name: String,
    pub mod_data_dir: Option<PathBuf>,
    pub actions_lua_path: Option<PathBuf>,
    pub translations_csv_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct ModLayerInfo {
    root: PathBuf,
    scan_root: PathBuf,
    label: String,
    canonical_id: String,
    exact_aliases: Vec<String>,
    collapsed_aliases: Vec<String>,
}

impl ModLayerInfo {
    fn new(configured_dir: &Path, label: &str) -> Self {
        let root = effective_mod_root(configured_dir);
        let scan_root = configured_dir.to_path_buf();
        let folder_name = root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let mod_xml_name = parse_mod_xml_name(&root.join("mod.xml"));
        let is_workshop_id =
            !folder_name.is_empty() && folder_name.chars().all(|c| c.is_ascii_digit());

        let (verified_prefix, script_mentions) = detect_mod_script_prefixes(&root);

        let canonical_id = verified_prefix
            .or_else(|| {
                if !folder_name.is_empty()
                    && !is_workshop_id
                    && !is_generic_mod_subdir(&folder_name)
                {
                    Some(folder_name.clone())
                } else {
                    None
                }
            })
            .or_else(|| {
                mod_xml_name
                    .as_ref()
                    .filter(|s| !s.is_empty() && !s.contains('/') && !s.contains('\\'))
                    .cloned()
            })
            .or_else(|| {
                let l = label.trim();
                if !l.is_empty() && !l.contains('/') && !l.contains('\\') {
                    Some(l.to_string())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| {
                if folder_name.is_empty() {
                    "mod".to_string()
                } else {
                    folder_name.clone()
                }
            });

        let mut exact_aliases = Vec::new();
        let mut collapsed_aliases = Vec::new();
        let mut push_alias = |raw: &str| {
            let low = raw.trim().to_ascii_lowercase();
            if low.is_empty() {
                return;
            }
            if !exact_aliases.contains(&low) {
                exact_aliases.push(low.clone());
            }
            let collapsed = collapse_alias(&low);
            if collapsed.len() >= 3
                && !collapsed.chars().all(|c| c.is_ascii_digit())
                && !collapsed_aliases.contains(&collapsed)
            {
                collapsed_aliases.push(collapsed);
            }
        };

        push_alias(&canonical_id);
        push_alias(&folder_name);
        push_alias(label);
        if let Some(ref xml_name) = mod_xml_name {
            push_alias(xml_name);
        }
        for m in &script_mentions {
            push_alias(m);
        }

        Self {
            root,
            scan_root,
            label: label.to_string(),
            canonical_id,
            exact_aliases,
            collapsed_aliases,
        }
    }

    fn matches_alias(&self, seg: &str) -> bool {
        let low = seg.trim().to_ascii_lowercase();
        if low.is_empty() {
            return false;
        }
        if self.exact_aliases.iter().any(|a| a == &low) {
            return true;
        }
        let collapsed = collapse_alias(&low);
        collapsed.len() >= 3
            && !collapsed.chars().all(|c| c.is_ascii_digit())
            && self.collapsed_aliases.iter().any(|a| a == &collapsed)
    }
}

#[derive(Debug, Clone)]
pub struct LayeredVfs {
    pub vanilla_data_dir: Option<PathBuf>,
    vanilla_is_data_root: bool,
    mod_layers: Vec<ModLayerInfo>,
    xml_index: BTreeMap<String, VirtualFile>,
    xml_index_lower: HashMap<String, String>,
}

impl LayeredVfs {
    pub fn scan(vanilla_data_dir: Option<PathBuf>, mod_layers: Vec<(PathBuf, String)>) -> Self {
        let mut xml_index = BTreeMap::new();
        let vanilla_is_data_root = vanilla_data_dir
            .as_deref()
            .map(is_vanilla_data_root)
            .unwrap_or(false);

        if let Some(ref vdir) = vanilla_data_dir {
            Self::collect_vanilla_xml_tree(vdir, vanilla_is_data_root, &mut xml_index);
        }

        let vanilla_nested = vanilla_data_dir.as_ref().map(|v| v.join("data"));
        let mut resolved_layers = Vec::with_capacity(mod_layers.len());
        for (mod_dir, label) in mod_layers {
            let info = ModLayerInfo::new(&mod_dir, &label);
            if let Some(ref vdir) = vanilla_data_dir {
                if same_dir(&info.root, vdir) || same_dir(&info.scan_root, vdir) {
                    continue;
                }
            }
            if let Some(ref vn) = vanilla_nested {
                if same_dir(&info.root, vn) || same_dir(&info.scan_root, vn) {
                    continue;
                }
            }
            Self::collect_mod_xml_tree(&info, &mut xml_index);
            resolved_layers.push(info);
        }

        let mut xml_index_lower = HashMap::with_capacity(xml_index.len());
        for k in xml_index.keys() {
            xml_index_lower.insert(k.to_ascii_lowercase(), k.clone());
        }

        Self {
            vanilla_data_dir,
            vanilla_is_data_root,
            mod_layers: resolved_layers,
            xml_index,
            xml_index_lower,
        }
    }

    fn collect_vanilla_xml_tree(
        root: &Path,
        is_data_root: bool,
        out: &mut BTreeMap<String, VirtualFile>,
    ) {
        if !root.exists() {
            return;
        }
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|e| e.eq_ignore_ascii_case("xml"))
                    .unwrap_or(false)
                {
                    if let Ok(rel) = path.strip_prefix(root) {
                        let rel_norm = normalize_vanilla_rel_path(rel, is_data_root);
                        out.insert(
                            rel_norm.clone(),
                            VirtualFile {
                                rel_path: rel_norm,
                                disk_path: path,
                                source_origin: "vanilla".to_string(),
                            },
                        );
                    }
                }
            }
        }
    }

    fn collect_mod_xml_tree(layer: &ModLayerInfo, out: &mut BTreeMap<String, VirtualFile>) {
        let root = &layer.root;
        if !root.exists() {
            return;
        }
        let standalone_data_root =
            same_dir(root, &layer.scan_root) && is_data_only_folder(root);
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|e| e.eq_ignore_ascii_case("xml"))
                    .unwrap_or(false)
                {
                    let Ok(rel) = path.strip_prefix(root) else {
                        continue;
                    };
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    // Explicitly ignore mod.xml and compatibility.xml in the mod root folder
                    if !rel_str.contains('/')
                        && (rel_str.eq_ignore_ascii_case("mod.xml")
                            || rel_str.eq_ignore_ascii_case("compatibility.xml"))
                    {
                        continue;
                    }

                    let rel_norm = normalize_mod_rel_path(
                        &rel_str,
                        &layer.canonical_id,
                        standalone_data_root,
                    );
                    out.insert(
                        rel_norm.clone(),
                        VirtualFile {
                            rel_path: rel_norm,
                            disk_path: path,
                            source_origin: layer.label.clone(),
                        },
                    );
                }
            }
        }
    }

    pub fn xml_files(&self) -> Vec<&VirtualFile> {
        self.xml_index.values().collect()
    }

    pub fn resolve_virtual(&self, virtual_path: &str) -> Option<PathBuf> {
        let clean = virtual_path.trim().replace('\\', "/");
        let trimmed = clean.trim_start_matches("./").trim_start_matches('/');
        if trimmed.is_empty() {
            return None;
        }

        if let Some(vf) = self.xml_index.get(trimmed) {
            return Some(vf.disk_path.clone());
        }
        if let Some(real_key) = self.xml_index_lower.get(&trimmed.to_ascii_lowercase()) {
            if let Some(vf) = self.xml_index.get(real_key) {
                return Some(vf.disk_path.clone());
            }
        }

        // Handle mods/<mod_id>/<rest> paths (e.g. mods/Apotheosis/files/ui_gfx/.../*.png)
        if let Some(after_mods) = strip_prefix_ascii_ci(trimmed, "mods/") {
            if let Some((mod_seg, rest)) = after_mods.split_once('/') {
                if !rest.is_empty() {
                    // Pass 1: Alias-matched enabled mod layers (newest-first)
                    for layer in self.mod_layers.iter().rev() {
                        if layer.matches_alias(mod_seg) {
                            if let Some(found) = probe_mod_layer_rest(&layer.root, rest) {
                                return Some(found);
                            }
                        }
                    }
                    // Pass 2: Fallback across all enabled mod layers (handles renamed mods)
                    for layer in self.mod_layers.iter().rev() {
                        if !layer.matches_alias(mod_seg) {
                            if let Some(found) = probe_mod_layer_rest(&layer.root, rest) {
                                return Some(found);
                            }
                        }
                    }
                }
            }
        }

        // Check mod overlays newest-first for direct data/... or files/... paths, then vanilla
        for layer in self.mod_layers.iter().rev() {
            if let Some(found) = probe_mod_root(&layer.root, trimmed) {
                return Some(found);
            }
            if layer.scan_root != layer.root {
                if let Some(found) = probe_root(&layer.scan_root, trimmed, false) {
                    return Some(found);
                }
            }
        }
        if let Some(ref vdir) = self.vanilla_data_dir {
            return probe_root(vdir, trimmed, self.vanilla_is_data_root);
        }
        None
    }

    pub fn source_for_xml(&self, rel_path: &str) -> Option<&VirtualFile> {
        let clean = rel_path.trim().replace('\\', "/");
        let trimmed = clean.trim_start_matches("./").trim_start_matches('/');
        self.xml_index.get(trimmed).or_else(|| {
            self.xml_index_lower
                .get(&trimmed.to_ascii_lowercase())
                .and_then(|k| self.xml_index.get(k))
        })
    }

    pub fn default_translations_csv(&self) -> Option<PathBuf> {
        default_vanilla_translations_csv(self.vanilla_data_dir.as_deref())
    }

    pub fn default_gun_actions_lua(&self) -> Option<PathBuf> {
        self.resolve_virtual("data/scripts/gun/gun_actions.lua")
    }
}

pub fn default_vanilla_translations_csv(vanilla_data_dir: Option<&Path>) -> Option<PathBuf> {
    let vdir = vanilla_data_dir?;
    let is_data_root = is_vanilla_data_root(vdir);
    for rel in ["data/translations/common.csv", "translations/common.csv"] {
        if let Some(found) = probe_root(vdir, rel, is_data_root) {
            return Some(found);
        }
    }
    if let Some(parent) = vdir.parent() {
        for rel in ["data/translations/common.csv", "translations/common.csv"] {
            let cand = parent.join(rel);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

pub fn effective_mod_root(dir: &Path) -> PathBuf {
    let fname = dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if is_generic_mod_subdir(fname) {
        if let Some(parent) = dir.parent() {
            if parent.join("mod.xml").is_file()
                || parent.join("compatibility.xml").is_file()
                || (parent.join("data").is_dir() && parent.join("files").is_dir())
            {
                return parent.to_path_buf();
            }
        }
    }
    dir.to_path_buf()
}

pub fn infer_mod_root_from_file(file_path: &Path) -> Option<PathBuf> {
    let mut cur = file_path.parent();
    for _ in 0..5 {
        let dir = cur?;
        if dir.join("mod.xml").is_file()
            || dir.join("compatibility.xml").is_file()
            || dir.join("data").is_dir()
            || dir.join("files").is_dir()
        {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

fn is_generic_mod_subdir(name: &str) -> bool {
    name.eq_ignore_ascii_case("data")
        || name.eq_ignore_ascii_case("mod_data")
        || name.eq_ignore_ascii_case("files")
}

fn is_data_only_folder(dir: &Path) -> bool {
    let name = dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
    name.eq_ignore_ascii_case("data") || name.eq_ignore_ascii_case("mod_data")
}

fn collapse_alias(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn detect_mod_script_prefixes(root: &Path) -> (Option<String>, Vec<String>) {
    let candidates = [
        root.join("init.lua"),
        root.join("files/actions.lua"),
        root.join("actions.lua"),
        root.join("files/scripts/gun/gun_actions.lua"),
    ];
    let mut verified: Option<String> = None;
    let mut mentions: Vec<String> = Vec::new();

    for path in candidates {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > 512 * 1024 {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let bytes = text.as_bytes();
        let mut idx = 0usize;
        while let Some(pos) = text[idx..].find("mods/") {
            let start = idx + pos + 5;
            let rest = &text[start..];
            let mut seg_end = None;
            for (i, ch) in rest.char_indices() {
                if ch == '/' {
                    seg_end = Some(i);
                    break;
                }
                if ch == '"' || ch == '\'' || ch == '\\' || ch.is_whitespace() {
                    break;
                }
            }
            if let Some(se) = seg_end {
                let seg = &rest[..se];
                if !seg.is_empty() && seg.len() <= 96 {
                    if !mentions.iter().any(|m| m.eq_ignore_ascii_case(seg)) {
                        mentions.push(seg.to_string());
                    }
                    if verified.is_none() {
                        let after_seg = &rest[se + 1..];
                        let rel_end = after_seg
                            .find(|c: char| c == '"' || c == '\'' || c.is_whitespace() || c == ')')
                            .unwrap_or(after_seg.len());
                        let rel = after_seg[..rel_end].trim();
                        if !rel.is_empty()
                            && !rel.contains("..")
                            && probe_file_ci(root, rel).is_some()
                        {
                            verified = Some(seg.to_string());
                        }
                    }
                }
            }
            idx = (start).min(bytes.len());
            if idx >= text.len() {
                break;
            }
        }
    }

    (verified, mentions)
}

pub fn parse_mod_xml_name(mod_xml_path: &Path) -> Option<String> {
    let root = parse_file(mod_xml_path).ok()?;
    let target = if root.tag.eq_ignore_ascii_case("Mod") {
        Some(&root)
    } else {
        root.children
            .iter()
            .find(|c| c.tag.eq_ignore_ascii_case("Mod"))
    }?;
    let name = target.get("name")?.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

pub fn resolve_mod_name_near_path(path: &Path) -> String {
    let candidates = [
        path.join("mod.xml"),
        path.parent().map(|p| p.join("mod.xml")).unwrap_or_default(),
        path.parent()
            .and_then(|p| p.parent())
            .map(|p| p.join("mod.xml"))
            .unwrap_or_default(),
    ];
    for cand in &candidates {
        if cand.is_file() {
            if let Some(name) = parse_mod_xml_name(cand) {
                return name;
            }
        }
    }
    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if is_generic_mod_subdir(fname) {
        if let Some(pname) = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
        {
            if !pname.is_empty() {
                return pname.to_string();
            }
        }
    }
    if fname.is_empty() {
        "Custom Mod".to_string()
    } else {
        fname.to_string()
    }
}

pub fn find_mod_translations_csv(mod_root: &Path) -> Option<PathBuf> {
    let root = effective_mod_root(mod_root);
    [
        "translations/common.csv",
        "data/translations/common.csv",
        "mod_data/translations/common.csv",
        "files/translations/common.csv",
        "translations.csv",
        "common.csv",
    ]
    .iter()
    .map(|rel| root.join(rel))
    .find(|p| p.is_file())
    .or_else(|| find_file_bounded(&root, &["common.csv", "translations.csv"], 4))
}

pub fn inspect_mod_folder(mod_root: &Path) -> Option<DiscoveredMod> {
    if !mod_root.is_dir() {
        return None;
    }

    let root = effective_mod_root(mod_root);
    let mod_xml = root.join("mod.xml");
    let has_mod_xml = mod_xml.is_file();
    let has_compat_xml = root.join("compatibility.xml").is_file();

    let name = if has_mod_xml {
        parse_mod_xml_name(&mod_xml).unwrap_or_else(|| resolve_mod_name_near_path(&root))
    } else {
        resolve_mod_name_near_path(&root)
    };

    let has_mod_content_dir = has_mod_xml
        || has_compat_xml
        || ["mod_data", "data", "files", "entities"]
            .iter()
            .any(|sub| root.join(sub).is_dir())
        || is_generic_mod_subdir(root.file_name().and_then(|s| s.to_str()).unwrap_or(""));

    let mod_data_dir = if has_mod_content_dir {
        Some(root.clone())
    } else {
        None
    };

    let actions_lua_path = [
        "files/actions.lua",
        "files/scripts/gun/gun_actions.lua",
        "data/scripts/gun/gun_actions.lua",
        "mod_data/scripts/gun/gun_actions.lua",
        "scripts/gun/gun_actions.lua",
        "actions.lua",
        "gun_actions.lua",
    ]
    .iter()
    .map(|rel| root.join(rel))
    .find(|p| p.is_file())
    .or_else(|| find_file_bounded(&root, &["gun_actions.lua", "actions.lua"], 4));

    let translations_csv_path = find_mod_translations_csv(&root);

    if !has_mod_xml
        && !has_compat_xml
        && mod_data_dir.is_none()
        && actions_lua_path.is_none()
        && translations_csv_path.is_none()
    {
        return None;
    }

    Some(DiscoveredMod {
        name,
        mod_data_dir,
        actions_lua_path,
        translations_csv_path,
    })
}

pub fn scan_mods_directory(mods_root: &Path) -> Vec<DiscoveredMod> {
    if !mods_root.is_dir() {
        return Vec::new();
    }
    // If user pointed directly at a single mod folder containing mod.xml, inspect it directly
    if mods_root.join("mod.xml").is_file() {
        return inspect_mod_folder(mods_root).into_iter().collect();
    }

    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(mods_root) else {
        return out;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        if let Some(m) = inspect_mod_folder(&dir) {
            out.push(m);
        }
    }
    out
}

pub fn auto_detect_mods(vanilla_data_dir: Option<&Path>) -> Vec<DiscoveredMod> {
    let mut scan_roots: Vec<PathBuf> = Vec::new();
    let mut steam_roots: Vec<PathBuf> = Vec::new();

    if let Some(vdir) = vanilla_data_dir {
        scan_roots.push(vdir.join("mods"));
        if let Some(parent) = vdir.parent() {
            scan_roots.push(parent.join("mods"));
        }
        // Derive steamapps from vanilla path if inside Steam
        let mut cur = Some(vdir);
        for _ in 0..5 {
            if let Some(p) = cur {
                if p.file_name().and_then(|s| s.to_str()) == Some("steamapps") {
                    scan_roots.push(p.join("workshop/content/881100"));
                    let vdf = p.join("libraryfolders.vdf");
                    if vdf.is_file() {
                        parse_libraryfolders_vdf(&vdf, &mut steam_roots);
                    }
                    break;
                }
                cur = p.parent();
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let bases = [
            PathBuf::from(r"C:\Program Files (x86)\Steam"),
            PathBuf::from(r"C:\Program Files\Steam"),
            PathBuf::from(r"D:\SteamLibrary"),
        ];
        for b in bases {
            steam_roots.push(b.clone());
        }
        scan_roots.push(PathBuf::from(r"C:\Program Files\GOG Galaxy\Games\Noita\mods"));
        scan_roots.push(PathBuf::from(r"C:\GOG Games\Noita\mods"));
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let h = PathBuf::from(home);
            steam_roots.push(h.join(".local/share/Steam"));
            steam_roots.push(h.join(".steam/steam"));
            steam_roots.push(h.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let h = PathBuf::from(home);
            steam_roots.push(h.join("Library/Application Support/Steam"));
        }
    }

    let mut parsed_libs = Vec::new();
    for sroot in &steam_roots {
        let vdf1 = sroot.join("steamapps/libraryfolders.vdf");
        let vdf2 = sroot.join("config/libraryfolders.vdf");
        if vdf1.is_file() {
            parse_libraryfolders_vdf(&vdf1, &mut parsed_libs);
        }
        if vdf2.is_file() {
            parse_libraryfolders_vdf(&vdf2, &mut parsed_libs);
        }
    }
    steam_roots.extend(parsed_libs);

    for sroot in steam_roots {
        scan_roots.push(sroot.join("steamapps/common/Noita/mods"));
        scan_roots.push(sroot.join("steamapps/workshop/content/881100"));
    }

    let mut unique_roots: Vec<PathBuf> = Vec::new();
    for r in scan_roots {
        if r.is_dir() && !unique_roots.iter().any(|existing| same_dir(existing, &r)) {
            unique_roots.push(r);
        }
    }

    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut found = Vec::new();
    for r in unique_roots {
        for m in scan_mods_directory(&r) {
            let dedup_key = format!(
                "{}|{}|{}",
                m.name.to_lowercase(),
                m.mod_data_dir
                    .as_ref()
                    .and_then(|p| fs::canonicalize(p).ok().or_else(|| Some(p.clone())))
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                m.actions_lua_path
                    .as_ref()
                    .and_then(|p| fs::canonicalize(p).ok().or_else(|| Some(p.clone())))
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            );
            if seen_keys.insert(dedup_key) {
                found.push(m);
            }
        }
    }
    found
}

fn parse_libraryfolders_vdf(vdf_path: &Path, out: &mut Vec<PathBuf>) {
    let Ok(text) = fs::read_to_string(vdf_path) else {
        return;
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("\"path\"") {
            let val = rest.trim().trim_matches('"').replace("\\\\", "\\");
            if !val.is_empty() {
                out.push(PathBuf::from(val));
            }
        }
    }
}

fn find_file_bounded(root: &Path, targets: &[&str], max_depth: usize) -> Option<PathBuf> {
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < max_depth {
                    subdirs.push((path, depth + 1));
                }
            } else if let Some(fname) = path.file_name().and_then(|s| s.to_str()) {
                if targets.iter().any(|t| fname.eq_ignore_ascii_case(t)) {
                    return Some(path);
                }
            }
        }
        stack.extend(subdirs);
    }
    None
}

const KNOWN_VANILLA_SUBDIRS: &[&str] = &[
    "audio",
    "biome",
    "biome_impl",
    "buildings_gfx",
    "enemies_gfx",
    "entities",
    "fonts",
    "items_gfx",
    "magic_numbers",
    "materials",
    "particles",
    "props_gfx",
    "ragdolls",
    "scripts",
    "shaders",
    "translations",
    "ui_gfx",
    "vegetation",
    "videos",
    "weather_gfx",
];

/// Returns `true` when `root` directly holds unpacked vanilla data contents
/// (regardless of whether the folder itself is named `data/`, `data_code/`, etc.),
/// and `false` when `root` is a parent directory containing a `data/` subfolder.
fn is_vanilla_data_root(root: &Path) -> bool {
    let mut has_data_subdir = false;
    let mut has_populated_data_subdir = false;
    let mut has_vanilla_subdir = false;
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if name.eq_ignore_ascii_case("data") {
                        has_data_subdir = true;
                        if p.join("entities").is_dir()
                            || p.join("scripts").is_dir()
                            || p.join("translations").is_dir()
                        {
                            has_populated_data_subdir = true;
                        }
                    } else if KNOWN_VANILLA_SUBDIRS
                        .iter()
                        .any(|k| name.eq_ignore_ascii_case(k))
                    {
                        has_vanilla_subdir = true;
                    }
                }
            }
        }
    }
    if has_populated_data_subdir {
        return false;
    }
    if has_vanilla_subdir {
        return true;
    }
    if has_data_subdir {
        return false;
    }
    let root_name = root.file_name().and_then(|n| n.to_str()).unwrap_or("");
    root_name.eq_ignore_ascii_case("data") || root_name.eq_ignore_ascii_case("mod_data")
}

fn normalize_vanilla_rel_path(rel: &Path, is_data_root: bool) -> String {
    let s = rel.to_string_lossy().replace('\\', "/");
    if is_data_root && strip_prefix_ascii_ci(&s, "data/").is_none() {
        format!("data/{s}")
    } else {
        s
    }
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn normalize_mod_rel_path(rel_str: &str, canonical_mod_id: &str, standalone_data: bool) -> String {
    if let Some(rest) = strip_prefix_ascii_ci(rel_str, "data/") {
        return format!("data/{rest}");
    }
    if let Some(rest) = strip_prefix_ascii_ci(rel_str, "mod_data/") {
        return format!("data/{rest}");
    }
    if standalone_data {
        return format!("data/{rel_str}");
    }
    format!("mods/{canonical_mod_id}/{rel_str}")
}

fn probe_file_ci(root: &Path, rel: &str) -> Option<PathBuf> {
    let direct = root.join(rel);
    if direct.is_file() {
        return Some(direct);
    }
    let mut cur = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() {
        return None;
    }
    for (idx, part) in parts.iter().enumerate() {
        let is_last = idx + 1 == parts.len();
        let exact = cur.join(part);
        if (is_last && exact.is_file()) || (!is_last && exact.is_dir()) {
            cur = exact;
            continue;
        }
        let Ok(entries) = fs::read_dir(&cur) else {
            return None;
        };
        let mut matched = None;
        for entry in entries.flatten() {
            let p = entry.path();
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.eq_ignore_ascii_case(part)
                && ((is_last && p.is_file()) || (!is_last && p.is_dir()))
            {
                matched = Some(p);
                break;
            }
        }
        cur = matched?;
    }
    if cur.is_file() {
        Some(cur)
    } else {
        None
    }
}

fn probe_mod_layer_rest(mod_root: &Path, rest: &str) -> Option<PathBuf> {
    if let Some(found) = probe_file_ci(mod_root, rest) {
        return Some(found);
    }
    let lower = rest.to_ascii_lowercase();
    if !lower.starts_with("files/") && !lower.starts_with("data/") {
        if let Some(found) = probe_file_ci(mod_root, &format!("files/{rest}")) {
            return Some(found);
        }
        if let Some(found) = probe_file_ci(mod_root, &format!("data/{rest}")) {
            return Some(found);
        }
    }
    None
}

fn probe_mod_root(mod_root: &Path, trimmed: &str) -> Option<PathBuf> {
    if let Some(found) = probe_file_ci(mod_root, trimmed) {
        return Some(found);
    }
    if let Some(without_data) = strip_prefix_ascii_ci(trimmed, "data/") {
        if mod_root.join("mod_data").is_dir() {
            if let Some(found) = probe_file_ci(&mod_root.join("mod_data"), without_data) {
                return Some(found);
            }
        }
        if is_data_only_folder(mod_root) {
            if let Some(found) = probe_file_ci(mod_root, without_data) {
                return Some(found);
            }
        }
    }
    None
}

fn probe_root(root: &Path, trimmed: &str, treat_as_data_root: bool) -> Option<PathBuf> {
    if let Some(found) = probe_file_ci(root, trimmed) {
        return Some(found);
    }
    if treat_as_data_root || is_data_only_folder(root) {
        if let Some(without_data) = strip_prefix_ascii_ci(trimmed, "data/") {
            if let Some(found) = probe_file_ci(root, without_data) {
                return Some(found);
            }
        }
    }
    None
}

pub fn auto_detect_noita_data_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("data"));
        candidates.push(cwd);
    }
    #[cfg(target_os = "windows")]
    {
        candidates.push(PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\Noita\data"));
        candidates.push(PathBuf::from(r"D:\SteamLibrary\steamapps\common\Noita\data"));
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let h = PathBuf::from(home);
            candidates.push(h.join(".local/share/Steam/steamapps/common/Noita/data"));
            candidates.push(h.join(".steam/steam/steamapps/common/Noita/data"));
            candidates.push(h.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Noita/data"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let h = PathBuf::from(home);
            candidates.push(h.join("Library/Application Support/Steam/steamapps/common/Noita/data"));
        }
    }

    candidates.into_iter().find(|p| {
        p.join("scripts/gun/gun_actions.lua").is_file()
            || p.join("data/scripts/gun/gun_actions.lua").is_file()
    })
}
