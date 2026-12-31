//! Domain-aware advanced boolean query engine, syntax highlighter, and autocomplete.
//!
//! Supports both Entity queries (`<Component>[#N]:<attr>`, entity prefixes like `tag:`/`from:`)
//! and Spell queries (`c:`/`shot_effects:`/`global:` with optional effect ops `add`/`mul`/`set`,
//! `spell:`, `projectile:`, `effect:`) across multi-line expressions using `() > NOT > AND > XOR > OR`.

mod autocomplete;
mod eval;
mod lexer;
mod parser;
mod types;

pub use autocomplete::{compute_completions, compute_spell_completions};
pub use eval::{
    eval_str_op, evaluate_advanced_query, evaluate_advanced_spells, matches_name_pattern,
    smartcase_glob_match,
};
pub use parser::parse_advanced_query_for;
pub use types::{
    AdvCmpOp, AdvColSpec, AdvExpr, CompletionItem, CompletionKind, CompletionSet, EntityField,
    HighlightKind, HighlightSpan, ParsedAdvQuery, QueryDomain, QuerySyntaxError, SpellField,
};
