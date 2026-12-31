//! Line-level tokenizer for the advanced query language.

use super::types::{
    is_spell_scope, AdvCmpOp, EntityField, HighlightKind, HighlightSpan, QueryDomain,
    QuerySyntaxError, SpellField,
};
use crate::query::Combinator;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RawTokKind {
    LParen,
    RParen,
    And,
    Or,
    Xor,
    Not,
    CmpSym(AdvCmpOp),
    FilterHead {
        prefix: String,
        alias: Option<usize>,
        attr: String,
        is_entity_field: bool,
    },
    Quoted(String),
    Word(String),
    SyntheticCombine(Combinator),
    SyntheticLParen,
    SyntheticRParen,
}

#[derive(Debug, Clone)]
pub(super) struct RawTok {
    pub kind: RawTokKind,
    pub line_idx: usize,
    pub start: usize,
    pub end: usize,
}

impl RawTok {
    pub(super) fn is_synthetic(&self) -> bool {
        matches!(
            self.kind,
            RawTokKind::SyntheticCombine(_)
                | RawTokKind::SyntheticLParen
                | RawTokKind::SyntheticRParen
        )
    }

    pub(super) fn is_stopper_for_value(&self) -> bool {
        matches!(
            self.kind,
            RawTokKind::RParen
                | RawTokKind::And
                | RawTokKind::Or
                | RawTokKind::Xor
                | RawTokKind::Not
                | RawTokKind::FilterHead { .. }
                | RawTokKind::SyntheticCombine(_)
                | RawTokKind::SyntheticLParen
                | RawTokKind::SyntheticRParen
        )
    }

    pub(super) fn starts_expr(&self) -> bool {
        matches!(
            self.kind,
            RawTokKind::LParen
                | RawTokKind::SyntheticLParen
                | RawTokKind::Not
                | RawTokKind::FilterHead { .. }
                | RawTokKind::Quoted(_)
                | RawTokKind::Word(_)
        )
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'*'
}

fn is_ident_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'*'
}

fn is_attr_cont(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'*'
}

fn is_logic_delim_before(bytes: &[u8], i: usize) -> bool {
    i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'(')
}

fn is_logic_delim_after(bytes: &[u8], end: usize) -> bool {
    end >= bytes.len() || matches!(bytes[end], b' ' | b'\t' | b')')
}

pub(super) struct LexLineOutput {
    pub toks: Vec<RawTok>,
    pub highlights: Vec<HighlightSpan>,
    pub error: Option<QuerySyntaxError>,
}

/// Tokenizes a single source line and emits byte-offset highlight spans relative to `base_offset`.
pub(super) fn lex_line(
    line: &str,
    line_idx: usize,
    base_offset: usize,
    domain: QueryDomain,
) -> LexLineOutput {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut toks = Vec::new();
    let mut highlights = Vec::new();

    while i < bytes.len() {
        let ch_byte = bytes[i];
        if ch_byte == b' ' || ch_byte == b'\t' {
            let start = i;
            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            highlights.push(HighlightSpan {
                start: base_offset + start,
                end: base_offset + i,
                kind: HighlightKind::Whitespace,
            });
            continue;
        }

        if ch_byte == b'(' {
            toks.push(RawTok {
                kind: RawTokKind::LParen,
                line_idx,
                start: base_offset + i,
                end: base_offset + i + 1,
            });
            highlights.push(HighlightSpan {
                start: base_offset + i,
                end: base_offset + i + 1,
                kind: HighlightKind::Paren,
            });
            i += 1;
            continue;
        }

        if ch_byte == b')' {
            toks.push(RawTok {
                kind: RawTokKind::RParen,
                line_idx,
                start: base_offset + i,
                end: base_offset + i + 1,
            });
            highlights.push(HighlightSpan {
                start: base_offset + i,
                end: base_offset + i + 1,
                kind: HighlightKind::Paren,
            });
            i += 1;
            continue;
        }

        if ch_byte == b'"' {
            let start = i;
            i += 1;
            let mut val = String::new();
            let mut closed = false;
            while i < bytes.len() {
                let b = bytes[i];
                if b == b'\\' && i + 1 < bytes.len() {
                    let next_ch = line[i + 1..].chars().next().unwrap();
                    val.push(next_ch);
                    i += 1 + next_ch.len_utf8();
                    continue;
                }
                if b == b'"' {
                    i += 1;
                    closed = true;
                    break;
                }
                let ch = line[i..].chars().next().unwrap();
                val.push(ch);
                i += ch.len_utf8();
            }
            if !closed {
                highlights.push(HighlightSpan {
                    start: base_offset + start,
                    end: base_offset + bytes.len(),
                    kind: HighlightKind::Error,
                });
                return LexLineOutput {
                    toks,
                    highlights,
                    error: Some(QuerySyntaxError {
                        message: "Unclosed string quote '\"'".to_string(),
                        start: base_offset + start,
                        end: base_offset + bytes.len(),
                    }),
                };
            }
            toks.push(RawTok {
                kind: RawTokKind::Quoted(val),
                line_idx,
                start: base_offset + start,
                end: base_offset + i,
            });
            highlights.push(HighlightSpan {
                start: base_offset + start,
                end: base_offset + i,
                kind: HighlightKind::Quoted,
            });
            continue;
        }

        // Two-char comparison operators
        if i + 1 < bytes.len() {
            let pair = &bytes[i..i + 2];
            let two_op = match pair {
                b"!=" => Some(AdvCmpOp::Neq),
                b">=" => Some(AdvCmpOp::Ge),
                b"<=" => Some(AdvCmpOp::Le),
                _ => None,
            };
            if let Some(op) = two_op {
                toks.push(RawTok {
                    kind: RawTokKind::CmpSym(op),
                    line_idx,
                    start: base_offset + i,
                    end: base_offset + i + 2,
                });
                highlights.push(HighlightSpan {
                    start: base_offset + i,
                    end: base_offset + i + 2,
                    kind: HighlightKind::CmpOp,
                });
                i += 2;
                continue;
            }
        }

        // One-char comparison operators
        if matches!(ch_byte, b'=' | b'>' | b'<') {
            let op = match ch_byte {
                b'=' => AdvCmpOp::Eq,
                b'>' => AdvCmpOp::Gt,
                _ => AdvCmpOp::Lt,
            };
            toks.push(RawTok {
                kind: RawTokKind::CmpSym(op),
                line_idx,
                start: base_offset + i,
                end: base_offset + i + 1,
            });
            highlights.push(HighlightSpan {
                start: base_offset + i,
                end: base_offset + i + 1,
                kind: HighlightKind::CmpOp,
            });
            i += 1;
            continue;
        }

        // Logical operators (case-sensitive uppercase only, delimited)
        if is_logic_delim_before(bytes, i) {
            let mut matched_kw: Option<(&str, RawTokKind)> = None;
            for (kw, kind) in [
                ("AND", RawTokKind::And),
                ("XOR", RawTokKind::Xor),
                ("NOT", RawTokKind::Not),
                ("OR", RawTokKind::Or),
            ] {
                if line[i..].starts_with(kw) && is_logic_delim_after(bytes, i + kw.len()) {
                    matched_kw = Some((kw, kind));
                    break;
                }
            }
            if let Some((kw, kind)) = matched_kw {
                let start = i;
                i += kw.len();
                toks.push(RawTok {
                    kind,
                    line_idx,
                    start: base_offset + start,
                    end: base_offset + i,
                });
                highlights.push(HighlightSpan {
                    start: base_offset + start,
                    end: base_offset + i,
                    kind: HighlightKind::LogicOp,
                });
                continue;
            }
        }

        // Try FilterHead: <ident>[#<digits>]:[<attr>]
        if is_ident_start(ch_byte) {
            let start = i;
            let mut j = i + 1;
            while j < bytes.len() && is_ident_cont(bytes[j]) {
                j += 1;
            }
            let prefix_end = j;
            let mut alias_start = None;
            let mut alias_end = None;
            let mut has_hash = false;
            if j < bytes.len() && bytes[j] == b'#' {
                has_hash = true;
                alias_start = Some(j);
                j += 1;
                while j < bytes.len()
                    && !matches!(
                        bytes[j],
                        b':' | b' ' | b'\t' | b'(' | b')' | b'"' | b'=' | b'<' | b'>'
                    )
                {
                    j += 1;
                }
                alias_end = Some(j);
            }
            if j < bytes.len() && bytes[j] == b':' {
                let colon_pos = j;
                let prefix = line[start..prefix_end].to_string();
                let is_entity_field = match domain {
                    QueryDomain::Entities => EntityField::from_prefix(&prefix).is_some(),
                    QueryDomain::Spells => SpellField::from_prefix(&prefix).is_some(),
                };

                let alias = if has_hash {
                    let raw_num = &line[alias_start.unwrap() + 1..alias_end.unwrap()];
                    match raw_num.parse::<usize>() {
                        Ok(n) if n >= 1 => Some(n),
                        _ => {
                            let err_start = base_offset + alias_start.unwrap();
                            let err_end = base_offset + colon_pos + 1;
                            highlights.push(HighlightSpan {
                                start: base_offset + start,
                                end: err_end,
                                kind: HighlightKind::Error,
                            });
                            return LexLineOutput {
                                toks,
                                highlights,
                                error: Some(QuerySyntaxError {
                                    message: format!(
                                        "Invalid component instance '#{raw_num}': expected positive integer (#1, #2, ...)"
                                    ),
                                    start: err_start,
                                    end: err_end,
                                }),
                            };
                        }
                    }
                } else {
                    None
                };

                let disallow_alias =
                    is_entity_field || (domain == QueryDomain::Spells && is_spell_scope(&prefix));
                if disallow_alias && alias.is_some() {
                    highlights.push(HighlightSpan {
                        start: base_offset + start,
                        end: base_offset + colon_pos + 1,
                        kind: HighlightKind::Error,
                    });
                    return LexLineOutput {
                        toks,
                        highlights,
                        error: Some(QuerySyntaxError {
                            message: if domain == QueryDomain::Spells {
                                format!(
                                    "Spell filter '{prefix}:' does not accept a #N instance selector"
                                )
                            } else {
                                format!(
                                    "Entity filter '{prefix}:' does not accept a #N instance selector"
                                )
                            },
                            start: base_offset + start,
                            end: base_offset + colon_pos + 1,
                        }),
                    };
                }

                highlights.push(HighlightSpan {
                    start: base_offset + start,
                    end: base_offset + prefix_end,
                    kind: if is_entity_field {
                        HighlightKind::EntityPrefix
                    } else {
                        HighlightKind::ComponentName
                    },
                });
                if let (Some(as_i), Some(ae_i)) = (alias_start, alias_end) {
                    highlights.push(HighlightSpan {
                        start: base_offset + as_i,
                        end: base_offset + ae_i,
                        kind: HighlightKind::InstanceTag,
                    });
                }
                highlights.push(HighlightSpan {
                    start: base_offset + colon_pos,
                    end: base_offset + colon_pos + 1,
                    kind: HighlightKind::Colon,
                });

                j = colon_pos + 1;
                let attr = if is_entity_field {
                    // Stop right at ':' so attached text/op is lexed as normal tokens
                    String::new()
                } else {
                    let attr_start = j;
                    while j < bytes.len() && is_attr_cont(bytes[j]) {
                        j += 1;
                    }
                    if j > attr_start {
                        highlights.push(HighlightSpan {
                            start: base_offset + attr_start,
                            end: base_offset + j,
                            kind: HighlightKind::AttrName,
                        });
                    }
                    line[attr_start..j].to_string()
                };

                toks.push(RawTok {
                    kind: RawTokKind::FilterHead {
                        prefix,
                        alias,
                        attr,
                        is_entity_field,
                    },
                    line_idx,
                    start: base_offset + start,
                    end: base_offset + j,
                });
                i = j;
                continue;
            }
        }

        // General Word
        let start = i;
        while i < bytes.len() {
            let b = bytes[i];
            if matches!(b, b' ' | b'\t' | b'(' | b')' | b'"' | b'=' | b'<' | b'>') {
                break;
            }
            if b == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                break;
            }
            let ch = line[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
        if i == start {
            // Standalone single char such as '!'
            let ch = line[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
        let word = line[start..i].to_string();
        toks.push(RawTok {
            kind: RawTokKind::Word(word),
            line_idx,
            start: base_offset + start,
            end: base_offset + i,
        });
        highlights.push(HighlightSpan {
            start: base_offset + start,
            end: base_offset + i,
            kind: HighlightKind::BareText,
        });
    }

    LexLineOutput {
        toks,
        highlights,
        error: None,
    }
}

pub(super) fn ends_with_logic_or_lparen(toks: &[RawTok]) -> bool {
    matches!(
        toks.last().map(|t| &t.kind),
        Some(
            RawTokKind::And
                | RawTokKind::Or
                | RawTokKind::Xor
                | RawTokKind::Not
                | RawTokKind::LParen
        )
    )
}

pub(super) fn starts_with_binary_or_rparen(tok: &RawTok) -> bool {
    matches!(
        tok.kind,
        RawTokKind::And | RawTokKind::Or | RawTokKind::Xor | RawTokKind::RParen
    )
}
