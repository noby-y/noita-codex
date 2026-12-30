//! Multi-language localization dictionary loaded from Noita's `common.csv` and mod CSV files.
//!
//! Translation keys are normalized without leading `$` and indexed both exactly and lowercase so
//! lookups succeed regardless of whether callers pass `$inventory_...` or bare keys, and whether
//! language identifiers use codes (`"en"`, `"pt-br"`) or display names (`"English"`,
//! `"Português (Brasil)"`).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// In-memory translation lookup table covering vanilla and layered mod CSV sources.
#[derive(Debug, Clone, Default)]
pub struct Translations {
    /// Ordered list of canonical language display names loaded in this index (English first when present).
    pub languages: Vec<String>,
    /// Exact lookup: `(code_name, canonical_language) -> resolved text`.
    pub strings: HashMap<(String, String), String>,
    /// Case-insensitive fallback lookup: `(code_name_lower, language_lower) -> resolved text`.
    pub strings_lower: HashMap<(String, String), String>,
    /// Map from lowercase language code, display name, or alias to canonical language name.
    pub lang_aliases: HashMap<String, String>,
}

fn lang_aliases_for(token: &str) -> &'static [&'static str] {
    match token.trim().to_lowercase().as_str() {
        "en" | "english" => &["en", "english"],
        "ru" | "russian" | "русский" => &["ru", "russian", "русский"],
        "pt-br" | "pt_br" | "pt" | "portuguese" | "português (brasil)" => &[
            "pt-br",
            "pt_br",
            "pt",
            "portuguese",
            "português (brasil)",
        ],
        "es-es" | "es_es" | "es" | "spanish" | "español" => {
            &["es-es", "es_es", "es", "spanish", "español"]
        }
        "de" | "german" | "deutsch" => &["de", "german", "deutsch"],
        "fr-fr" | "fr_fr" | "fr" | "french" | "français" => {
            &["fr-fr", "fr_fr", "fr", "french", "français"]
        }
        "it" | "italian" | "italiano" => &["it", "italian", "italiano"],
        "pl" | "polish" | "polski" | "polska" => &["pl", "polish", "polski", "polska"],
        "zh-cn" | "zh_cn" | "zh" | "chinese" | "简体中文" => {
            &["zh-cn", "zh_cn", "zh", "chinese", "简体中文"]
        }
        "jp" | "ja" | "japanese" | "日本語" => &["jp", "ja", "japanese", "日本語"],
        "ko" | "kr" | "korean" | "한국어" => &["ko", "kr", "korean", "한국어"],
        "fi" | "finnish" | "suomi" => &["fi", "finnish", "suomi"],
        _ => &[],
    }
}

/// Maps any known language code, English name, or native name to Noita's canonical display name.
pub fn canonical_language_name(token: &str) -> Option<&'static str> {
    match token.trim().to_lowercase().as_str() {
        "en" | "english" => Some("English"),
        "ru" | "russian" | "русский" => Some("Русский"),
        "pt-br" | "pt_br" | "pt" | "portuguese" | "português (brasil)" => {
            Some("Português (Brasil)")
        }
        "es-es" | "es_es" | "es" | "spanish" | "español" => Some("Español"),
        "de" | "german" | "deutsch" => Some("Deutsch"),
        "fr-fr" | "fr_fr" | "fr" | "french" | "français" => Some("Français"),
        "it" | "italian" | "italiano" => Some("Italiano"),
        "pl" | "polish" | "polski" | "polska" => Some("Polska"),
        "zh-cn" | "zh_cn" | "zh" | "chinese" | "简体中文" => Some("简体中文"),
        "jp" | "ja" | "japanese" | "日本語" => Some("日本語"),
        "ko" | "kr" | "korean" | "한국어" => Some("한국어"),
        "fi" | "finnish" | "suomi" => Some("Suomi"),
        _ => None,
    }
}

impl Translations {
    /// Registers a language if unseen and populates alias mappings for it.
    pub fn ensure_language(&mut self, raw_lang: &str) -> String {
        let trimmed = raw_lang.trim();
        let canonical = canonical_language_name(trimmed)
            .map(str::to_string)
            .unwrap_or_else(|| trimmed.to_string());
        if canonical.is_empty() {
            return canonical;
        }
        if !self.languages.iter().any(|l| l == &canonical) {
            if canonical == "English" {
                self.languages.insert(0, canonical.clone());
            } else {
                self.languages.push(canonical.clone());
            }
        }
        self.lang_aliases
            .insert(trimmed.to_lowercase(), canonical.clone());
        self.lang_aliases
            .insert(canonical.to_lowercase(), canonical.clone());
        for alias in lang_aliases_for(trimmed) {
            self.lang_aliases
                .insert((*alias).to_string(), canonical.clone());
        }
        canonical
    }

    /// Inserts or overrides a `(code, language)` translation entry, normalizing escaped `\n` sequences.
    pub fn insert_entry(&mut self, raw_code: &str, raw_lang: &str, text: &str) {
        let code = raw_code
            .trim()
            .strip_prefix('$')
            .unwrap_or(raw_code.trim())
            .trim();
        let txt_trimmed = text.trim();
        if code.is_empty() || code.eq_ignore_ascii_case("current_language") || txt_trimmed.is_empty()
        {
            return;
        }
        let canonical = self.ensure_language(raw_lang);
        if canonical.is_empty() {
            return;
        }
        let norm_text = txt_trimmed.replace("\\n", "\n");
        self.strings_lower.insert(
            (code.to_lowercase(), canonical.to_lowercase()),
            norm_text.clone(),
        );
        self.strings
            .insert((code.to_string(), canonical), norm_text);
    }

    /// Merges all languages, aliases, and strings from `other` into `self` (later entries win).
    pub fn merge_from(&mut self, other: &Translations) {
        for lang in &other.languages {
            self.ensure_language(lang);
        }
        for (k, v) in &other.lang_aliases {
            self.lang_aliases.insert(k.clone(), v.clone());
        }
        for ((code, lang), text) in &other.strings {
            self.insert_entry(code, lang, text);
        }
    }

    /// Loads vanilla `common.csv` (if present) followed by layered mod translation CSVs.
    pub fn load_layered(
        vanilla_csv: Option<&Path>,
        mod_csvs: &[PathBuf],
        selected_languages: &[String],
    ) -> Result<Self, String> {
        let mut out = Translations::default();
        if let Some(p) = vanilla_csv {
            if p.is_file() {
                out.merge_csv(p, selected_languages)?;
            }
        }
        for m in mod_csvs {
            if m.is_file() {
                out.merge_csv(m, selected_languages)?;
            }
        }
        Ok(out)
    }

    fn merge_csv(&mut self, path: &Path, selected_languages: &[String]) -> Result<(), String> {
        let bytes =
            fs::read(path).map_err(|e| format!("failed reading {}: {e}", path.display()))?;
        let raw_text = String::from_utf8_lossy(&bytes);
        let content = raw_text.strip_prefix('\u{FEFF}').unwrap_or(&raw_text);

        let mut rdr = csv::ReaderBuilder::new()
            .flexible(true)
            .has_headers(false)
            .from_reader(content.as_bytes());

        let mut records_iter = rdr.records();
        let Some(first_res) = records_iter.next() else {
            return Ok(());
        };
        let header = first_res.map_err(|e| format!("csv header error: {e}"))?;

        let mut remaining_records: Vec<csv::StringRecord> = Vec::new();
        let mut current_lang_row: Option<csv::StringRecord> = None;

        if let Some(second_res) = records_iter.next() {
            if let Ok(second) = second_res {
                let col0 = second
                    .get(0)
                    .map(str::trim)
                    .unwrap_or("")
                    .trim_start_matches('$');
                if col0.eq_ignore_ascii_case("current_language") {
                    current_lang_row = Some(second);
                } else {
                    remaining_records.push(second);
                }
            }
        }
        for rec in records_iter.flatten() {
            remaining_records.push(rec);
        }

        // Collect all valid language columns from row 0 (codes like "en") and row 1 ("English")
        struct LangCol {
            idx: usize,
            code: String,
            display: String,
            canonical: String,
        }
        let mut all_cols: Vec<LangCol> = Vec::new();
        for (idx, cell) in header.iter().enumerate() {
            if idx == 0 {
                continue;
            }
            let code_cell = cell.trim();
            let disp_cell = current_lang_row
                .as_ref()
                .and_then(|r| r.get(idx))
                .map(str::trim)
                .unwrap_or("");
            if code_cell.is_empty() && disp_cell.is_empty() {
                continue;
            }
            let lower_code = code_cell.to_lowercase();
            let lower_disp = disp_cell.to_lowercase();
            if lower_code.starts_with("notes")
                || lower_disp.starts_with("notes")
                || lower_code == "max length"
                || lower_code == "max_length"
                || lower_disp == "max length"
            {
                continue;
            }
            let canonical = canonical_language_name(disp_cell)
                .or_else(|| canonical_language_name(code_cell))
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if !disp_cell.is_empty() {
                        disp_cell.to_string()
                    } else {
                        code_cell.to_string()
                    }
                });
            all_cols.push(LangCol {
                idx,
                code: code_cell.to_string(),
                display: disp_cell.to_string(),
                canonical,
            });
        }

        let matches_selected = |col: &LangCol| -> bool {
            if selected_languages.is_empty() {
                return true;
            }
            selected_languages.iter().any(|sel| {
                let s = sel.trim();
                if s.is_empty() {
                    return false;
                }
                if s.eq_ignore_ascii_case(&col.code)
                    || (!col.display.is_empty() && s.to_lowercase() == col.display.to_lowercase())
                    || s.to_lowercase() == col.canonical.to_lowercase()
                {
                    return true;
                }
                let s_aliases = lang_aliases_for(s);
                !s_aliases.is_empty()
                    && (s_aliases.iter().any(|a| *a == col.code.to_lowercase())
                        || (!col.display.is_empty()
                            && s_aliases.iter().any(|a| *a == col.display.to_lowercase())))
            })
        };

        let mut selected_cols: Vec<&LangCol> =
            all_cols.iter().filter(|c| matches_selected(c)).collect();
        if selected_cols.is_empty() && !all_cols.is_empty() {
            // Fallback to English or first column if selected_languages matched nothing
            if let Some(en_col) = all_cols.iter().find(|c| {
                c.code.eq_ignore_ascii_case("en") || c.canonical.eq_ignore_ascii_case("English")
            }) {
                selected_cols.push(en_col);
            } else {
                selected_cols.push(&all_cols[0]);
            }
        }

        let mut col_langs: Vec<(usize, String)> = Vec::new();
        for col in selected_cols {
            let canonical = self.ensure_language(&col.canonical);
            if !col.code.is_empty() {
                self.lang_aliases
                    .insert(col.code.to_lowercase(), canonical.clone());
                for alias in lang_aliases_for(&col.code) {
                    self.lang_aliases
                        .insert((*alias).to_string(), canonical.clone());
                }
            }
            if !col.display.is_empty() {
                self.lang_aliases
                    .insert(col.display.to_lowercase(), canonical.clone());
                for alias in lang_aliases_for(&col.display) {
                    self.lang_aliases
                        .insert((*alias).to_string(), canonical.clone());
                }
            }
            col_langs.push((col.idx, canonical));
        }

        for rec in remaining_records {
            let Some(raw_code) = rec.get(0).map(str::trim) else {
                continue;
            };
            let code = raw_code.strip_prefix('$').unwrap_or(raw_code).trim();
            if code.is_empty() || code.eq_ignore_ascii_case("current_language") {
                continue;
            }
            for (idx, lang) in &col_langs {
                if let Some(val) = rec.get(*idx) {
                    self.insert_entry(code, lang, val);
                }
            }
        }
        Ok(())
    }

    /// Looks up a translation strictly in `lang` (resolving aliases such as `"en"` -> `"English"`).
    pub fn lookup_exact_lang(&self, code: &str, lang: &str) -> Option<String> {
        let canonical = self
            .lang_aliases
            .get(&lang.to_lowercase())
            .map(String::as_str)
            .or_else(|| canonical_language_name(lang))
            .unwrap_or(lang);
        if let Some(found) = self.strings.get(&(code.to_string(), canonical.to_string())) {
            return Some(found.clone());
        }
        if let Some(found) = self.strings.get(&(code.to_string(), lang.to_string())) {
            return Some(found.clone());
        }
        let code_lower = code.to_lowercase();
        if let Some(found) = self
            .strings_lower
            .get(&(code_lower.clone(), canonical.to_lowercase()))
        {
            return Some(found.clone());
        }
        if let Some(found) = self.strings_lower.get(&(code_lower, lang.to_lowercase())) {
            return Some(found.clone());
        }
        None
    }

    /// Resolves a `$key` (or bare key) in `lang`, falling back to English and then any loaded language.
    pub fn resolve(&self, key: Option<&str>, lang: &str) -> Option<String> {
        let raw = key?.trim();
        if raw.is_empty() {
            return None;
        }
        let code = raw.strip_prefix('$').unwrap_or(raw).trim();
        if code.is_empty() {
            return None;
        }
        if let Some(found) = self.lookup_exact_lang(code, lang) {
            return Some(found);
        }
        if !lang.eq_ignore_ascii_case("English") {
            if let Some(found) = self.lookup_exact_lang(code, "English") {
                return Some(found);
            }
        }
        for loaded_lang in &self.languages {
            if let Some(found) = self.lookup_exact_lang(code, loaded_lang) {
                return Some(found);
            }
        }
        None
    }
}
