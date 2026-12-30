//! Recursive Noita entity XML resolver supporting `<Base>` inheritance, attribute
//! provenance tracking (`Local`, `Overridden`, `Inherited`), duplicate component
//! disambiguation, and nested container flattening.

use crate::comp_docs::{ComponentDocs, META_REMOVE_FROM_BASE, TRANSFORM_COMPONENT};
use crate::vfs::LayeredVfs;
use crate::xml_tolerant::{parse_file, XmlElement};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginKind {
    Local,
    Overridden,
    Inherited,
}

impl OriginKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            OriginKind::Local => "local",
            OriginKind::Overridden => "overridden",
            OriginKind::Inherited => "inherited",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AttrProvenance {
    pub origin_file: String,
    pub kind: OriginKind,
}

#[derive(Debug, Clone)]
pub struct ComponentInstance {
    pub comp_type: String,
    pub attrs: Vec<(String, String)>,
    pub provenance: HashMap<String, AttrProvenance>,
    pub containers: HashMap<String, Vec<HashMap<String, String>>>,
    pub origin_file: String,
}

impl ComponentInstance {
    pub fn set_attr(&mut self, path: &str, value: String, origin_file: &str, kind: OriginKind) {
        self.provenance.insert(
            path.to_string(),
            AttrProvenance {
                origin_file: origin_file.to_string(),
                kind,
            },
        );
        if let Some((_, existing_val)) = self.attrs.iter_mut().find(|(k, _)| k == path) {
            *existing_val = value;
        } else {
            self.attrs.push((path.to_string(), value));
        }
    }

    pub fn first(&self, path: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == path)
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct BaseRef {
    pub file: String,
    pub found: bool,
}

#[derive(Debug, Clone)]
pub struct ResolvedEntity {
    pub source_file: String,
    pub defined_in: String,
    pub source_origin: String,
    pub name_key: Option<String>,
    pub name: Option<String>,
    pub tags: Vec<String>,
    pub components: Vec<ComponentInstance>,
    pub children: Vec<ResolvedEntity>,
    pub bases: Vec<BaseRef>,
    pub serialize: Option<String>,
}

pub struct EntityResolver<'a> {
    pub vfs: &'a LayeredVfs,
    pub docs: &'a ComponentDocs,
    pub warnings: Vec<(String, String)>,
    cache: HashMap<String, Option<ResolvedEntity>>,
    in_progress: HashSet<String>,
}

impl<'a> EntityResolver<'a> {
    pub fn new(vfs: &'a LayeredVfs, docs: &'a ComponentDocs) -> Self {
        Self {
            vfs,
            docs,
            warnings: Vec::new(),
            cache: HashMap::new(),
            in_progress: HashSet::new(),
        }
    }

    pub fn find_entity_files(&mut self) -> Vec<String> {
        let mut found = Vec::new();
        for vf in self.vfs.xml_files() {
            match parse_file(&vf.disk_path) {
                Ok(el) => {
                    if el.tag == "Entity" {
                        found.push(vf.rel_path.clone());
                    }
                }
                Err(e) => {
                    self.warnings.push((vf.rel_path.clone(), format!("unparseable: {e}")));
                }
            }
        }
        found.sort();
        found
    }

    pub fn find_entity_files_for_origin(&mut self, origin: &str) -> Vec<String> {
        let mut found = Vec::new();
        for vf in self.vfs.xml_files() {
            if vf.source_origin != origin {
                continue;
            }
            match parse_file(&vf.disk_path) {
                Ok(el) => {
                    if el.tag == "Entity" {
                        found.push(vf.rel_path.clone());
                    }
                }
                Err(e) => {
                    self.warnings.push((vf.rel_path.clone(), format!("unparseable: {e}")));
                }
            }
        }
        found.sort();
        found
    }

    pub fn resolve(&mut self, rel_path: &str) -> Option<ResolvedEntity> {
        if let Some(cached) = self.cache.get(rel_path) {
            return cached.clone();
        }
        if self.in_progress.contains(rel_path) {
            self.warnings.push((
                rel_path.to_string(),
                "base inheritance cycle, base ignored".to_string(),
            ));
            return None;
        }
        let Some(full_path) = self.vfs.resolve_virtual(rel_path) else {
            self.cache.insert(rel_path.to_string(), None);
            return None;
        };
        let element = match parse_file(&full_path) {
            Ok(el) => el,
            Err(e) => {
                self.warnings
                    .push((rel_path.to_string(), format!("unparseable: {e}")));
                self.cache.insert(rel_path.to_string(), None);
                return None;
            }
        };
        if element.tag != "Entity" {
            self.cache.insert(rel_path.to_string(), None);
            return None;
        }

        let origin = self
            .vfs
            .source_for_xml(rel_path)
            .map(|v| v.source_origin.clone())
            .unwrap_or_else(|| "vanilla".to_string());

        self.in_progress.insert(rel_path.to_string());
        let resolved = self.build_entity(&element, rel_path, &origin, true);
        self.in_progress.remove(rel_path);
        self.cache
            .insert(rel_path.to_string(), Some(resolved.clone()));
        Some(resolved)
    }

    fn build_entity(
        &mut self,
        element: &XmlElement,
        source_file: &str,
        source_origin: &str,
        is_root: bool,
    ) -> ResolvedEntity {
        let name_key = element
            .get("name")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut resolved = ResolvedEntity {
            source_file: source_file.to_string(),
            defined_in: source_file.to_string(),
            source_origin: source_origin.to_string(),
            name_key: name_key.clone(),
            name: name_key,
            tags: split_tags(element.get("tags").unwrap_or("")),
            components: Vec::new(),
            children: Vec::new(),
            bases: Vec::new(),
            serialize: element.get("serialize").map(str::to_string),
        };

        for child in &element.children {
            if child.tag == "Base" {
                self.apply_base(child, &mut resolved, source_file);
            } else if child.tag == "Entity" {
                let child_entity = self.build_entity(child, source_file, source_origin, false);
                resolved.children.push(child_entity);
            } else {
                let comp = self.parse_component(child, source_file, OriginKind::Local);
                resolved.components.push(comp);
            }
        }

        if is_root && resolved.name.is_none() {
            let stem = source_file
                .rsplit('/')
                .next()
                .unwrap_or(source_file)
                .trim_end_matches(".xml");
            resolved.name = Some(stem.to_string());
        }
        resolved
    }

    fn apply_base(&mut self, base_el: &XmlElement, target: &mut ResolvedEntity, child_file: &str) {
        let base_file = base_el.get("file").unwrap_or("").trim().to_string();
        if base_file.is_empty() {
            return;
        }
        let Some(mut base_entity) = self.resolve(&base_file) else {
            target.bases.push(BaseRef {
                file: base_file,
                found: false,
            });
            return;
        };

        target.bases.push(BaseRef {
            file: base_file.clone(),
            found: true,
        });

        // Mark inherited components/attrs with Inherited provenance if they were Local in base
        for comp in &mut base_entity.components {
            for prov in comp.provenance.values_mut() {
                if prov.kind == OriginKind::Local {
                    prov.kind = OriginKind::Inherited;
                }
            }
        }

        // Merge base tags before child tags, preserving order & uniqueness
        let mut merged_tags = Vec::new();
        for t in base_entity.tags.into_iter().chain(target.tags.drain(..)) {
            if !merged_tags.contains(&t) {
                merged_tags.push(t);
            }
        }
        target.tags = merged_tags;

        if target.name_key.is_none() && base_entity.name_key.is_some() {
            target.name_key = base_entity.name_key;
            target.name = base_entity.name;
        }
        if target.serialize.is_none() {
            target.serialize = base_entity.serialize;
        }

        let mut base_components = base_entity.components;
        let mut type_cursors: HashMap<String, usize> = HashMap::new();

        for override_el in &base_el.children {
            if override_el.tag == "Entity" {
                let nested = self.build_entity(override_el, child_file, &target.source_origin, false);
                target.children.push(nested);
                continue;
            }
            if override_el.tag == "Base" {
                continue;
            }

            let kth = *type_cursors.get(&override_el.tag).unwrap_or(&0);
            type_cursors.insert(override_el.tag.clone(), kth + 1);

            if let Some(matched_idx) = nth_component_index(&base_components, &override_el.tag, kth) {
                if override_el.get(META_REMOVE_FROM_BASE) == Some("1") {
                    base_components.remove(matched_idx);
                    continue;
                }
                let parsed_override =
                    self.parse_component(override_el, child_file, OriginKind::Overridden);
                let target_comp = &mut base_components[matched_idx];
                for (attr_path, attr_val) in parsed_override.attrs {
                    target_comp.set_attr(&attr_path, attr_val, child_file, OriginKind::Overridden);
                }
                for (cname, rows) in parsed_override.containers {
                    target_comp.containers.insert(cname, rows);
                }
            } else if override_el.get(META_REMOVE_FROM_BASE) != Some("1") {
                let parsed_new =
                    self.parse_component(override_el, child_file, OriginKind::Local);
                base_components.push(parsed_new);
            }
        }

        let mut combined = base_components;
        combined.append(&mut target.components);
        target.components = combined;

        let mut children = base_entity.children;
        for ch in &mut children {
            rewrite_child_source_file(ch, child_file, &target.source_origin);
        }
        children.append(&mut target.children);
        target.children = children;
    }

    fn parse_component(
        &self,
        element: &XmlElement,
        origin_file: &str,
        kind: OriginKind,
    ) -> ComponentInstance {
        let comp_type = element.tag.clone();
        let doc = self.docs.get(&comp_type);
        let mut attrs = Vec::new();
        let mut provenance = HashMap::new();
        let mut containers: HashMap<String, Vec<HashMap<String, String>>> = HashMap::new();
        let mut seen: HashMap<String, usize> = HashMap::new();

        let mut push_attr = |raw_path: String, val: String| {
            let count = *seen.get(&raw_path).unwrap_or(&0);
            seen.insert(raw_path.clone(), count + 1);
            let stored_key = if count == 0 {
                raw_path
            } else {
                format!("{raw_path}#{count}")
            };
            provenance.insert(
                stored_key.clone(),
                AttrProvenance {
                    origin_file: origin_file.to_string(),
                    kind,
                },
            );
            attrs.push((stored_key, val));
        };

        for (k, v) in &element.attrs {
            push_attr(k.clone(), v.clone());
        }

        for child in &element.children {
            if let Some(d) = doc {
                if d.container(&child.tag).is_some() {
                    let rows = child
                        .children
                        .iter()
                        .map(|row| row.attrs.iter().cloned().collect())
                        .collect();
                    containers.insert(child.tag.clone(), rows);
                    continue;
                }
                if let Some(prefix) = d.nested_prefix(&child.tag) {
                    flatten_nested_element(child, &prefix, &mut push_attr);
                    continue;
                }
            }
            if child.tag == TRANSFORM_COMPONENT {
                flatten_nested_element(child, "", &mut push_attr);
            } else if !child.attrs.is_empty() {
                let prefix = format!("{}.", child.tag);
                flatten_nested_element(child, &prefix, &mut push_attr);
            }
        }

        ComponentInstance {
            comp_type,
            attrs,
            provenance,
            containers,
            origin_file: origin_file.to_string(),
        }
    }
}

fn flatten_nested_element<F: FnMut(String, String)>(
    el: &XmlElement,
    prefix: &str,
    push_attr: &mut F,
) {
    for (k, v) in &el.attrs {
        push_attr(format!("{prefix}{k}"), v.clone());
    }
    for sub in &el.children {
        let sub_prefix = format!("{prefix}{}.", sub.tag);
        flatten_nested_element(sub, &sub_prefix, push_attr);
    }
}

fn nth_component_index(comps: &[ComponentInstance], comp_type: &str, kth: usize) -> Option<usize> {
    let mut seen = 0;
    for (idx, c) in comps.iter().enumerate() {
        if c.comp_type == comp_type {
            if seen == kth {
                return Some(idx);
            }
            seen += 1;
        }
    }
    None
}

fn split_tags(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn rewrite_child_source_file(
    ent: &mut ResolvedEntity,
    new_source_file: &str,
    new_source_origin: &str,
) {
    ent.source_file = new_source_file.to_string();
    ent.source_origin = new_source_origin.to_string();
    for ch in &mut ent.children {
        rewrite_child_source_file(ch, new_source_file, new_source_origin);
    }
}

