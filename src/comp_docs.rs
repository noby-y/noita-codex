//! Embedded engine component schema loader (`comp_docs/*.json`), default parsing, and SQL type coercion.

use include_dir::{include_dir, Dir};
use regex::Regex;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Bundled `comp_docs/*.json` schema files compiled directly into the binary.
pub static EMBEDDED_COMP_DOCS: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/comp_docs");

/// Synthetic component name used for entity `<_Transform>` elements.
pub const TRANSFORM_COMPONENT: &str = "_Transform";
/// Synthetic attribute key storing a component's enabled flag (`_enabled`).
pub const META_ENABLED: &str = "_enabled";
/// Synthetic attribute key storing component-level tags (`_tags`).
pub const META_TAGS: &str = "_tags";
/// XML attribute instructing inheritance resolution to drop a component from the base entity.
pub const META_REMOVE_FROM_BASE: &str = "_remove_from_base";

/// SQLite storage affinity assigned to an attribute leaf in [`ComponentDocs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlType {
    Integer,
    Real,
    Text,
}

impl SqlType {
    /// Returns the SQLite column type keyword for schema generation.
    pub fn as_sql(&self) -> &'static str {
        match self {
            SqlType::Integer => "INTEGER",
            SqlType::Real => "REAL",
            SqlType::Text => "TEXT",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DefaultValue {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
}

impl DefaultValue {
    pub fn display_string(&self) -> String {
        match self {
            DefaultValue::Null => String::new(),
            DefaultValue::Int(v) => v.to_string(),
            DefaultValue::Float(v) => {
                if v.fract() == 0.0 {
                    format!("{v:.1}")
                } else {
                    v.to_string()
                }
            }
            DefaultValue::Text(s) => s.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Leaf {
    pub path: String,
    pub sql_type: SqlType,
    pub default: DefaultValue,
    pub raw_default_value: String,
    pub comment: String,
    pub is_container: bool,
    pub raw_type: String,
}

impl Leaf {
    pub fn default_display(&self) -> String {
        let s = self.default.display_string();
        if !s.is_empty() {
            s
        } else {
            self.raw_default_value.clone()
        }
    }
}

#[derive(Debug, Clone)]
pub struct ComponentDoc {
    pub name: String,
    pub is_component: bool,
    pub leaves: BTreeMap<String, Leaf>,
    pub leaf_order: Vec<String>,
}

impl ComponentDoc {
    pub fn nested_prefix(&self, tag: &str) -> Option<String> {
        let prefix = format!("{tag}.");
        if self.leaves.keys().any(|k| k.starts_with(&prefix)) {
            Some(prefix)
        } else {
            None
        }
    }

    pub fn container(&self, tag: &str) -> Option<&Leaf> {
        self.leaves.get(tag).filter(|l| l.is_container)
    }
}

#[derive(Debug, Clone)]
pub struct ComponentDocs {
    pub docs: BTreeMap<String, ComponentDoc>,
}

impl ComponentDocs {
    pub fn load_embedded() -> Result<Self, String> {
        let mut raw: HashMap<String, RawComponentJson> = HashMap::new();
        for file in EMBEDDED_COMP_DOCS.files() {
            if file.path().extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let text = file
                .contents_utf8()
                .ok_or_else(|| format!("non-UTF8 comp_doc {}", file.path().display()))?;
            let parsed: RawComponentJson = serde_json::from_str(text)
                .map_err(|e| format!("invalid json in {}: {e}", file.path().display()))?;
            raw.insert(parsed.name.clone(), parsed);
        }

        if raw.is_empty() {
            return Err("No embedded comp_docs JSON files found".to_string());
        }

        let mut docs = BTreeMap::new();
        for name in raw.keys() {
            let mut stack = vec![name.as_str()];
            docs.insert(name.clone(), build_doc(name, &raw, &mut stack));
        }

        let xform_leaves_def = [
            ("position.x", SqlType::Real, DefaultValue::Float(0.0)),
            ("position.y", SqlType::Real, DefaultValue::Float(0.0)),
            ("rotation", SqlType::Real, DefaultValue::Float(0.0)),
            ("scale.x", SqlType::Real, DefaultValue::Float(1.0)),
            ("scale.y", SqlType::Real, DefaultValue::Float(1.0)),
        ];
        let mut xform_leaves = BTreeMap::new();
        let mut xform_order = Vec::new();
        for (path, sql_type, default) in xform_leaves_def {
            xform_order.push(path.to_string());
            let default_str = default.display_string();
            xform_leaves.insert(
                path.to_string(),
                Leaf {
                    path: path.to_string(),
                    sql_type,
                    default,
                    raw_default_value: default_str,
                    comment: String::new(),
                    is_container: false,
                    raw_type: "types::xform".to_string(),
                },
            );
        }
        docs.insert(
            TRANSFORM_COMPONENT.to_string(),
            ComponentDoc {
                name: TRANSFORM_COMPONENT.to_string(),
                is_component: true,
                leaves: xform_leaves,
                leaf_order: xform_order,
            },
        );

        Ok(Self { docs })
    }

    pub fn get(&self, name: &str) -> Option<&ComponentDoc> {
        self.docs.get(name)
    }

    pub fn lookup_attr_doc(&self, comp_type: &str, attr_path: &str) -> Option<&Leaf> {
        let doc = self.docs.get(comp_type)?;
        let clean_path = attr_path.split('#').next().unwrap_or(attr_path);
        doc.leaves.get(clean_path)
    }

    pub fn components(&self) -> impl Iterator<Item = &ComponentDoc> {
        self.docs.values().filter(|d| d.is_component)
    }
}

#[derive(Debug, Deserialize)]
struct RawComponentJson {
    name: String,
    #[serde(default)]
    base: String,
    #[serde(default)]
    fields: Vec<RawFieldJson>,
}

#[derive(Debug, Deserialize)]
struct RawFieldJson {
    name: String,
    #[serde(default)]
    raw_type: String,
    #[serde(default)]
    default_value: String,
    #[serde(default)]
    comment: String,
}

fn scalar_type(raw_type: &str) -> Option<SqlType> {
    match raw_type {
        "bool" | "LensValue<bool>" | "int" | "int8" | "int16" | "int32" | "int64" | "uint8"
        | "uint16" | "uint32" | "uint32_t" | "uint64" | "unsigned int" | "LensValue<int>"
        | "EntityID" | "EntityTypeID" => Some(SqlType::Integer),
        "float" | "double" | "LensValue<float>" => Some(SqlType::Real),
        "std::string" | "std_string" | "USTRING" | "StatusEffectType" | "EntityTags"
        | "ComponentTags" => Some(SqlType::Text),
        _ => None,
    }
}

fn composite_suffixes(raw_type: &str) -> Option<&'static [(&'static str, SqlType)]> {
    match raw_type {
        "vec2" | "types::vector2" | "b2Vec2" => {
            Some(&[("x", SqlType::Real), ("y", SqlType::Real)])
        }
        "ivec2" => Some(&[("x", SqlType::Integer), ("y", SqlType::Integer)]),
        "ValueRange" => Some(&[("min", SqlType::Real), ("max", SqlType::Real)]),
        "ValueRangeInt" => Some(&[("min", SqlType::Integer), ("max", SqlType::Integer)]),
        "types::aabb" => Some(&[
            ("min_x", SqlType::Real),
            ("min_y", SqlType::Real),
            ("max_x", SqlType::Real),
            ("max_y", SqlType::Real),
        ]),
        "types::iaabb" => Some(&[
            ("min_x", SqlType::Integer),
            ("min_y", SqlType::Integer),
            ("max_x", SqlType::Integer),
            ("max_y", SqlType::Integer),
        ]),
        "types::fcolor" => Some(&[
            ("r", SqlType::Real),
            ("g", SqlType::Real),
            ("b", SqlType::Real),
            ("a", SqlType::Real),
        ]),
        "types::xform" => Some(&[
            ("position.x", SqlType::Real),
            ("position.y", SqlType::Real),
            ("rotation", SqlType::Real),
            ("scale.x", SqlType::Real),
            ("scale.y", SqlType::Real),
        ]),
        _ => None,
    }
}

fn is_container_type(raw_type: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"^(std::vector|std::set|VEC_|VECTOR_|MAP_|.*ArrayInline$|.*_VEC$|.*_MAP$|MATERIAL_VEC_DOUBLES|STATS_KEY_VALUE_MAP|VISITED_VEC|POLYGON_VEC|IKLimbStateVec|AI_STATE_STACK|ENTITY_VEC)",
        )
        .unwrap()
    });
    re.is_match(raw_type)
}

fn build_doc<'a>(
    name: &str,
    raw: &'a HashMap<String, RawComponentJson>,
    stack: &mut Vec<&'a str>,
) -> ComponentDoc {
    let doc = &raw[name];
    let mut leaves = BTreeMap::new();
    let mut leaf_order = Vec::new();
    for field in &doc.fields {
        expand_field(field, "", raw, stack, &mut leaves, &mut leaf_order);
    }
    ComponentDoc {
        name: name.to_string(),
        is_component: doc.base == "Component",
        leaves,
        leaf_order,
    }
}

fn expand_field<'a>(
    field: &RawFieldJson,
    prefix: &str,
    raw: &'a HashMap<String, RawComponentJson>,
    stack: &mut Vec<&'a str>,
    leaves: &mut BTreeMap<String, Leaf>,
    leaf_order: &mut Vec<String>,
) {
    let raw_type = field.raw_type.as_str();
    let path = format!("{prefix}{}", field.name);

    if let Some(sql_type) = scalar_type(raw_type) {
        let default = parse_default(&field.default_value, sql_type, raw_type);
        leaf_order.push(path.clone());
        leaves.insert(
            path.clone(),
            Leaf {
                path,
                sql_type,
                default,
                raw_default_value: field.default_value.clone(),
                comment: field.comment.clone(),
                is_container: false,
                raw_type: field.raw_type.clone(),
            },
        );
        return;
    }

    if raw_type.ends_with("::Enum") {
        let default = if field.default_value.trim().is_empty() {
            DefaultValue::Null
        } else {
            DefaultValue::Text(field.default_value.trim().to_string())
        };
        leaf_order.push(path.clone());
        leaves.insert(
            path.clone(),
            Leaf {
                path,
                sql_type: SqlType::Text,
                default,
                raw_default_value: field.default_value.clone(),
                comment: field.comment.clone(),
                is_container: false,
                raw_type: field.raw_type.clone(),
            },
        );
        return;
    }

    if let Some(suffixes) = composite_suffixes(raw_type) {
        let defaults = parse_composite_defaults(raw_type, &field.default_value, suffixes);
        for (suffix, sql_type) in suffixes {
            let leaf_path = format!("{path}.{suffix}");
            let default = defaults
                .get(*suffix)
                .cloned()
                .unwrap_or(DefaultValue::Null);
            let sub_default_str = {
                let ds = default.display_string();
                if ds.is_empty() {
                    field.default_value.clone()
                } else {
                    ds
                }
            };
            leaf_order.push(leaf_path.clone());
            leaves.insert(
                leaf_path.clone(),
                Leaf {
                    path: leaf_path,
                    sql_type: *sql_type,
                    default,
                    raw_default_value: sub_default_str,
                    comment: field.comment.clone(),
                    is_container: false,
                    raw_type: field.raw_type.clone(),
                },
            );
        }
        return;
    }

    if let Some(embedded) = raw.get(raw_type) {
        if stack.contains(&embedded.name.as_str()) {
            return;
        }
        stack.push(embedded.name.as_str());
        let nested_prefix = format!("{path}.");
        for sub in &embedded.fields {
            expand_field(sub, &nested_prefix, raw, stack, leaves, leaf_order);
        }
        stack.pop();
        return;
    }

    if is_container_type(raw_type) {
        leaf_order.push(path.clone());
        leaves.insert(
            path.clone(),
            Leaf {
                path,
                sql_type: SqlType::Text,
                default: DefaultValue::Null,
                raw_default_value: field.default_value.clone(),
                comment: field.comment.clone(),
                is_container: true,
                raw_type: field.raw_type.clone(),
            },
        );
    }
}

pub fn parse_int(text: &str) -> Option<i64> {
    let t = text.trim();
    if t == "true" || t == "True" {
        return Some(1);
    }
    if t == "false" || t == "False" {
        return Some(0);
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        if let Ok(v) = i64::from_str_radix(hex, 16) {
            return Some(v);
        }
    }
    if let Ok(v) = t.parse::<i64>() {
        return Some(v);
    }
    if let Ok(f) = t.parse::<f64>() {
        return Some(f as i64);
    }
    None
}

pub fn parse_float(text: &str) -> Option<f64> {
    let t = text.trim();
    if t == "true" || t == "True" {
        return Some(1.0);
    }
    if t == "false" || t == "False" {
        return Some(0.0);
    }
    t.parse::<f64>().ok()
}

pub fn parse_default(text: &str, sql_type: SqlType, raw_type: &str) -> DefaultValue {
    let mut t = text.trim().to_string();
    if raw_type.starts_with("LensValue") {
        let trimmed = t.trim_matches(|c| c == '[' || c == ']');
        t = trimmed.split(',').next().unwrap_or("").trim().to_string();
    }
    if t.is_empty() {
        return match sql_type {
            SqlType::Text => DefaultValue::Text(String::new()),
            _ => DefaultValue::Null,
        };
    }
    match sql_type {
        SqlType::Text => DefaultValue::Text(t),
        SqlType::Integer => parse_int(&t).map(DefaultValue::Int).unwrap_or(DefaultValue::Null),
        SqlType::Real => parse_float(&t)
            .map(DefaultValue::Float)
            .unwrap_or(DefaultValue::Null),
    }
}

fn parse_composite_defaults(
    raw_type: &str,
    text: &str,
    suffixes: &[(&str, SqlType)],
) -> HashMap<String, DefaultValue> {
    let mut out = HashMap::new();
    if raw_type == "types::xform" {
        out.insert("position.x".to_string(), DefaultValue::Float(0.0));
        out.insert("position.y".to_string(), DefaultValue::Float(0.0));
        out.insert("rotation".to_string(), DefaultValue::Float(0.0));
        out.insert("scale.x".to_string(), DefaultValue::Float(1.0));
        out.insert("scale.y".to_string(), DefaultValue::Float(1.0));
        return out;
    }

    static NUM_RE: OnceLock<Regex> = OnceLock::new();
    let num_re = NUM_RE.get_or_init(|| Regex::new(r"-?\d+(?:\.\d+)?(?:e-?\d+)?").unwrap());
    let numbers: Vec<&str> = num_re.find_iter(text).map(|m| m.as_str()).collect();

    let order: Vec<&str> = if raw_type == "types::aabb" || raw_type == "types::iaabb" {
        vec!["min_x", "min_y", "max_x", "max_y"]
    } else {
        suffixes.iter().map(|(s, _)| *s).collect()
    };

    for (suffix, num) in order.into_iter().zip(numbers.into_iter()) {
        let val = match suffixes.iter().find(|(s, _)| *s == suffix).map(|(_, t)| *t) {
            Some(SqlType::Integer) => parse_int(num).map(DefaultValue::Int).unwrap_or(DefaultValue::Null),
            Some(SqlType::Real) => parse_float(num).map(DefaultValue::Float).unwrap_or(DefaultValue::Null),
            _ => DefaultValue::Text(num.to_string()),
        };
        out.insert(suffix.to_string(), val);
    }
    out
}

#[derive(Debug, Clone)]
pub enum CoercedValue {
    Int(i64),
    Float(f64),
    Text(String),
}

pub fn coerce(value: &str, leaf: &Leaf) -> (CoercedValue, bool) {
    match leaf.sql_type {
        SqlType::Text => (CoercedValue::Text(value.to_string()), true),
        SqlType::Integer => {
            if let Some(n) = parse_int(value) {
                return (CoercedValue::Int(n), true);
            }
            let trimmed = value.trim();
            if (leaf.raw_type == "uint32" || leaf.raw_type == "uint32_t")
                && (trimmed.len() == 6 || trimmed.len() == 8)
                && trimmed.chars().all(|c| c.is_ascii_hexdigit())
            {
                if let Ok(n) = i64::from_str_radix(trimmed, 16) {
                    return (CoercedValue::Int(n), true);
                }
            }
            (CoercedValue::Text(value.to_string()), false)
        }
        SqlType::Real => {
            if let Some(f) = parse_float(value) {
                return (CoercedValue::Float(f), true);
            }
            (CoercedValue::Text(value.to_string()), false)
        }
    }
}
