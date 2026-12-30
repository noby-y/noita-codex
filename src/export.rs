//! Result table serialization into TSV, CSV, and Markdown formats.

use crate::config::ExportPreferences;
use crate::db::NoitaIndex;
use crate::query::QueryRow;
use serde::{Deserialize, Serialize};

/// Output file / clipboard format for exported query results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportFormat {
    TsvTxt,
    Csv,
    Markdown,
}

impl ExportFormat {
    /// Human-readable label shown in the Export dialog.
    pub fn label(&self) -> &'static str {
        match self {
            ExportFormat::TsvTxt => "Plain Tab-Separated (.txt)",
            ExportFormat::Csv => "Comma-Separated (.csv)",
            ExportFormat::Markdown => "Markdown Table (.md)",
        }
    }

    /// Default file extension matching this export format.
    pub fn extension(&self) -> &'static str {
        match self {
            ExportFormat::TsvTxt => "txt",
            ExportFormat::Csv => "csv",
            ExportFormat::Markdown => "md",
        }
    }
}

/// Dataset kind supported by the export modal and quick clipboard export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportTarget {
    Entities,
    Spells,
}

/// Borrowed slice of query rows and dynamic filter columns ready for export formatting.
pub enum ExportSource<'a> {
    Entities {
        rows: &'a [QueryRow],
        cols: &'a [String],
    },
    Spells {
        rows: &'a [QueryRow],
        cols: &'a [String],
    },
}

impl<'a> ExportSource<'a> {
    /// Returns the dataset domain corresponding to this source payload.
    pub fn target(&self) -> ExportTarget {
        match self {
            ExportSource::Entities { .. } => ExportTarget::Entities,
            ExportSource::Spells { .. } => ExportTarget::Spells,
        }
    }
}

/// Selectable entity metadata columns for export configuration.
pub const ENTITY_EXPORT_COLUMNS: &[(&str, &str)] = &[
    ("entity_key", "Entity Path (key)"),
    ("name", "Name"),
    ("display_name", "Display Name"),
    ("description", "Description"),
    ("source_file", "Source File"),
    ("source_origin", "Origin (Vanilla/Mod)"),
    ("tags", "Tags"),
];

/// Selectable spell metadata columns for export configuration.
pub const SPELL_EXPORT_COLUMNS: &[(&str, &str)] = &[
    ("action_id", "Action ID"),
    ("display_name", "Display Name"),
    ("spell_type", "Type"),
    ("mana", "Mana"),
    ("max_uses", "Max Uses"),
    ("price", "Price"),
    ("source_origin", "Origin (Vanilla/Mod)"),
    ("sprite", "Sprite Path"),
];

/// Formats either entity or spell query results according to the user's export preferences.
pub fn build_export_text(
    index: &NoitaIndex,
    source: ExportSource<'_>,
    prefs: &ExportPreferences,
) -> String {
    match source {
        ExportSource::Entities { rows, cols } => build_entity_export_text(index, rows, cols, prefs),
        ExportSource::Spells { rows, cols } => build_spell_export_text(index, rows, cols, prefs),
    }
}

fn build_entity_export_text(
    index: &NoitaIndex,
    results: &[QueryRow],
    active_filter_cols: &[String],
    prefs: &ExportPreferences,
) -> String {
    let mut headers = Vec::new();
    for col in &prefs.entity_columns {
        headers.push(col.clone());
    }
    if prefs.include_active_filter_cols {
        for fc in active_filter_cols {
            headers.push(fc.clone());
        }
    }
    if headers.is_empty() {
        headers.push("entity_key".to_string());
    }

    let mut rows = Vec::with_capacity(results.len());
    for res in results {
        let ent = &index.entities[res.item_idx];
        let mut cells = Vec::with_capacity(headers.len());
        for col in &prefs.entity_columns {
            let val = match col.as_str() {
                "entity_key" => ent.entity_key.clone(),
                "name" => ent.name.clone(),
                "display_name" => ent.display_name.clone().unwrap_or_default(),
                "description" => ent.description.clone().unwrap_or_default(),
                "source_file" => ent.source_file.clone(),
                "source_origin" => ent.source_origin.clone(),
                "tags" => ent.tags.join(", "),
                _ => String::new(),
            };
            cells.push(val);
        }
        if prefs.include_active_filter_cols {
            for mv in &res.matched_values {
                cells.push(mv.clone());
            }
        }
        if cells.is_empty() {
            cells.push(ent.entity_key.clone());
        }
        rows.push(cells);
    }

    format_table(
        &headers,
        &rows,
        prefs.format,
        prefs.include_headers && !(prefs.format == ExportFormat::TsvTxt && headers.len() == 1),
    )
}

fn build_spell_export_text(
    index: &NoitaIndex,
    results: &[QueryRow],
    active_filter_cols: &[String],
    prefs: &ExportPreferences,
) -> String {
    let mut headers = Vec::new();
    for col in &prefs.spell_columns {
        headers.push(col.clone());
    }
    if prefs.include_active_filter_cols {
        for fc in active_filter_cols {
            headers.push(fc.clone());
        }
    }
    if headers.is_empty() {
        headers.push("action_id".to_string());
    }

    let mut rows = Vec::with_capacity(results.len());
    for res in results {
        let sp = &index.spells[res.item_idx];
        let mut cells = Vec::with_capacity(headers.len());
        for col in &prefs.spell_columns {
            let val = match col.as_str() {
                "action_id" => sp.action_id.clone(),
                "display_name" => sp.display_name.clone().unwrap_or_default(),
                "spell_type" => sp.spell_type.clone(),
                "mana" => sp.mana.map(|n| n.to_string()).unwrap_or_default(),
                "max_uses" => sp.max_uses.map(|n| n.to_string()).unwrap_or_default(),
                "price" => sp.price.map(|n| n.to_string()).unwrap_or_default(),
                "source_origin" => sp.source_origin.clone(),
                "sprite" => sp.sprite.clone(),
                _ => sp.properties.get(col).cloned().unwrap_or_default(),
            };
            cells.push(val);
        }
        if prefs.include_active_filter_cols {
            for mv in &res.matched_values {
                cells.push(mv.clone());
            }
        }
        rows.push(cells);
    }

    format_table(&headers, &rows, prefs.format, prefs.include_headers)
}

fn format_table(
    headers: &[String],
    rows: &[Vec<String>],
    format: ExportFormat,
    include_headers: bool,
) -> String {
    match format {
        ExportFormat::TsvTxt => {
            let mut lines = Vec::new();
            if include_headers {
                lines.push(headers.join("\t"));
            }
            for r in rows {
                let sanitized: Vec<String> = r
                    .iter()
                    .map(|c| c.replace(['\t', '\n', '\r'], " "))
                    .collect();
                lines.push(sanitized.join("\t"));
            }
            lines.join("\n")
        }
        ExportFormat::Csv => {
            let mut wtr = csv::Writer::from_writer(Vec::new());
            if include_headers {
                let _ = wtr.write_record(headers);
            }
            for r in rows {
                let _ = wtr.write_record(r);
            }
            let bytes = wtr.into_inner().unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        ExportFormat::Markdown => {
            let widths: Vec<usize> = (0..headers.len())
                .map(|i| {
                    let h_w = headers[i].len();
                    let r_w = rows
                        .iter()
                        .filter_map(|r| r.get(i))
                        .map(|c| c.len())
                        .max()
                        .unwrap_or(0);
                    h_w.max(r_w).max(3)
                })
                .collect();

            let format_row = |cells: &[String]| -> String {
                let padded: Vec<String> = (0..headers.len())
                    .map(|i| {
                        let raw = cells.get(i).map(|s| s.replace('|', "\\|")).unwrap_or_default();
                        format!(" {:<width$} ", raw, width = widths[i])
                    })
                    .collect();
                format!("|{}|", padded.join("|"))
            };

            let mut out = Vec::new();
            out.push(format_row(headers));
            let sep: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
            out.push(format_row(&sep));
            for r in rows {
                out.push(format_row(r));
            }
            out.join("\n")
        }
    }
}
