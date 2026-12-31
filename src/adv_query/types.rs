//! Public AST, token highlighting, syntax error, and autocomplete types for the advanced query engine.

/// Comparison operator usable in entity attribute, entity prefix, and spell filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvCmpOp {
    Eq,
    Neq,
    Lt,
    Le,
    Gt,
    Ge,
    Has,
}

impl AdvCmpOp {
    /// Short display label used in syntax error messages and autocomplete hints.
    pub fn label(&self) -> &'static str {
        match self {
            AdvCmpOp::Eq => "=",
            AdvCmpOp::Neq => "!=",
            AdvCmpOp::Lt => "<",
            AdvCmpOp::Le => "<=",
            AdvCmpOp::Gt => ">",
            AdvCmpOp::Ge => ">=",
            AdvCmpOp::Has => "has",
        }
    }
}

/// Top-level entity fields addressable via `<field>:` prefixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityField {
    Name,
    DisplayName,
    Description,
    Tag,
    File,
    From,
}

impl EntityField {
    /// Resolves an identifier prefix before `:` to an entity field if valid.
    pub fn from_prefix(s: &str) -> Option<Self> {
        match s {
            "name" => Some(EntityField::Name),
            "display_name" => Some(EntityField::DisplayName),
            "desc" | "description" => Some(EntityField::Description),
            "tag" => Some(EntityField::Tag),
            "file" => Some(EntityField::File),
            "from" => Some(EntityField::From),
            _ => None,
        }
    }

    /// Implicit operator used when writing shorthand `<field>:<value>` without an explicit comparator.
    pub fn default_op(&self) -> AdvCmpOp {
        match self {
            EntityField::Tag
            | EntityField::Name
            | EntityField::DisplayName
            | EntityField::Description
            | EntityField::File
            | EntityField::From => AdvCmpOp::Has,
        }
    }
}

/// Target dataset domain controlling which prefix syntax, `#N` instance selectors, and scopes apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryDomain {
    Entities,
    Spells,
}

/// Returns `true` when `prefix` names a built-in Spell query scope rather than an entity component.
pub fn is_spell_scope(prefix: &str) -> bool {
    matches!(
        prefix,
        "c" | "shot_effects" | "global" | "spell" | "projectile" | "effect"
    )
}

/// Top-level spell fields addressable via `<field>:` prefixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpellField {
    Id,
    Name,
    DisplayName,
    Description,
    SpellType,
    Mana,
    Price,
    MaxUses,
    ExtraEntity,
    From,
}

impl SpellField {
    /// Resolves an identifier prefix before `:` to a spell field if valid.
    pub fn from_prefix(s: &str) -> Option<Self> {
        match s {
            "id" | "action_id" => Some(SpellField::Id),
            "name" => Some(SpellField::Name),
            "display_name" => Some(SpellField::DisplayName),
            "desc" | "description" => Some(SpellField::Description),
            "type" => Some(SpellField::SpellType),
            "mana" => Some(SpellField::Mana),
            "price" => Some(SpellField::Price),
            "max_uses" => Some(SpellField::MaxUses),
            "extra_entity" => Some(SpellField::ExtraEntity),
            "from" => Some(SpellField::From),
            _ => None,
        }
    }

    /// Implicit operator used when writing shorthand `<field>:<value>`.
    pub fn default_op(&self) -> AdvCmpOp {
        match self {
            SpellField::Mana | SpellField::Price | SpellField::MaxUses => AdvCmpOp::Eq,
            SpellField::Id
            | SpellField::Name
            | SpellField::DisplayName
            | SpellField::Description
            | SpellField::SpellType
            | SpellField::ExtraEntity
            | SpellField::From => AdvCmpOp::Has,
        }
    }

    /// Canonical result column key registered when this spell field is queried.
    pub fn column_key(self) -> &'static str {
        match self {
            SpellField::Id => "id",
            SpellField::Name => "name",
            SpellField::DisplayName => "display_name",
            SpellField::Description => "description",
            SpellField::SpellType => "type",
            SpellField::Mana => "mana",
            SpellField::Price => "price",
            SpellField::MaxUses => "max_uses",
            SpellField::ExtraEntity => "extra_entity",
            SpellField::From => "from",
        }
    }
}

/// Semantic token category for syntax highlighting in the query editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighlightKind {
    Whitespace,
    Paren,
    LogicOp,
    ComponentName,
    InstanceTag,
    Colon,
    AttrName,
    EntityPrefix,
    CmpOp,
    Quoted,
    Value,
    BareText,
    SpellOp,
    Error,
}

/// Half-open UTF-8 byte range `[start, end)` styled with `kind`.
#[derive(Debug, Clone)]
pub struct HighlightSpan {
    pub start: usize,
    pub end: usize,
    pub kind: HighlightKind,
}

/// Structured parse or lex error with source byte span.
#[derive(Debug, Clone)]
pub struct QuerySyntaxError {
    pub message: String,
    pub start: usize,
    pub end: usize,
}

/// Compiled boolean query expression tree.
#[derive(Debug, Clone)]
pub enum AdvExpr {
    True,
    Not(Box<AdvExpr>),
    And(Box<AdvExpr>, Box<AdvExpr>),
    Or(Box<AdvExpr>, Box<AdvExpr>),
    Xor(Box<AdvExpr>, Box<AdvExpr>),
    BareText {
        value: String,
    },
    EntityFieldFilter {
        field: EntityField,
        op: AdvCmpOp,
        value: String,
        literal_empty: bool,
    },
    SpellFieldFilter {
        field: SpellField,
        op: AdvCmpOp,
        value: String,
        literal_empty: bool,
    },
    SpellScopePresence {
        scope: String,
        key: String,
    },
    ComponentPresence {
        comp_type: String,
        alias: Option<usize>,
    },
    ComponentAttr {
        comp_type: String,
        alias: Option<usize>,
        attr: String,
        op: AdvCmpOp,
        effect_op: Option<String>,
        value: String,
        literal_empty: bool,
    },
}

/// Dynamic result-table column synthesized from a query's attribute/scope predicates.
#[derive(Debug, Clone)]
pub struct AdvColSpec {
    pub header: String,
    pub comp_type: String,
    pub alias: Option<usize>,
    pub attr: String,
}

/// Result of lexing and parsing an advanced query string.
#[derive(Debug, Clone)]
pub struct ParsedAdvQuery {
    pub is_empty: bool,
    pub expr: AdvExpr,
    pub columns: Vec<AdvColSpec>,
    pub highlights: Vec<HighlightSpan>,
    pub error: Option<QuerySyntaxError>,
}

/// Category badge shown next to each item in the autocomplete popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    Component,
    Attribute,
    EntityFilter,
    Operator,
    Keyword,
}

impl CompletionKind {
    /// Compact label displayed in the autocomplete popup badge.
    pub fn label(&self) -> &'static str {
        match self {
            CompletionKind::Component => "comp",
            CompletionKind::Attribute => "attr",
            CompletionKind::EntityFilter => "field",
            CompletionKind::Operator => "op",
            CompletionKind::Keyword => "logic",
        }
    }
}

/// Single autocomplete suggestion with optional `comp_docs` metadata.
#[derive(Debug, Clone)]
pub struct CompletionItem {
    pub display: String,
    pub insert_text: String,
    pub kind: CompletionKind,
    pub doc_type: Option<String>,
    pub doc_default: Option<String>,
    pub doc_comment: Option<String>,
}

impl CompletionItem {
    /// Constructs a suggestion without extra `comp_docs` documentation fields.
    pub(super) fn simple(display: String, insert_text: String, kind: CompletionKind) -> Self {
        Self {
            display,
            insert_text,
            kind,
            doc_type: None,
            doc_default: None,
            doc_comment: None,
        }
    }
}

/// Character replacement range and ranked autocomplete items for the current cursor position.
#[derive(Debug, Clone)]
pub struct CompletionSet {
    pub replace_start_char: usize,
    pub replace_end_char: usize,
    pub items: Vec<CompletionItem>,
}
