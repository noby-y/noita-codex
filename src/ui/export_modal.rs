//! Modal dialog for configuring column selection and exporting results to clipboard or disk.

use crate::config::UserConfig;
use crate::db::NoitaIndex;
use crate::export::{
    build_export_text, ExportFormat, ExportSource, ExportTarget, ENTITY_EXPORT_COLUMNS,
    SPELL_EXPORT_COLUMNS,
};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// State for the floating results-export modal and background save file dialog.
pub struct ExportModal {
    pub open: bool,
    pub target: ExportTarget,
    pub feedback: Option<String>,
    save_rx: Option<Receiver<(Option<PathBuf>, String)>>,
}

impl Default for ExportModal {
    fn default() -> Self {
        Self {
            open: false,
            target: ExportTarget::Entities,
            feedback: None,
            save_rx: None,
        }
    }
}

impl ExportModal {
    /// Opens the export window configured for `target` and clears prior feedback.
    pub fn open_for(&mut self, target: ExportTarget) {
        self.target = target;
        self.open = true;
        self.feedback = None;
    }

    /// Polls any pending save dialog and renders the export configuration window if open.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        index: &NoitaIndex,
        config: &mut UserConfig,
        source: Option<ExportSource<'_>>,
    ) {
        if let Some(rx) = self.save_rx.take() {
            match rx.try_recv() {
                Ok((maybe_path, text_to_save)) => {
                    if let Some(path) = maybe_path {
                        if let Some(parent) = path.parent() {
                            config.export_prefs.last_export_dir = Some(parent.to_path_buf());
                            config.save();
                        }
                        match std::fs::write(&path, &text_to_save) {
                            Ok(_) => {
                                self.feedback = Some(format!("Saved to {}", path.display()));
                            }
                            Err(e) => {
                                self.feedback = Some(format!("Save failed: {e}"));
                            }
                        }
                    }
                }
                Err(TryRecvError::Empty) => {
                    self.save_rx = Some(rx);
                }
                Err(TryRecvError::Disconnected) => {}
            }
        }

        if !self.open {
            return;
        }
        let mut is_open = self.open;
        let mut changed = false;

        egui::Window::new("Export Results")
            .open(&mut is_open)
            .default_width(640.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Format:");
                    for fmt in [ExportFormat::TsvTxt, ExportFormat::Csv, ExportFormat::Markdown] {
                        if ui
                            .selectable_label(config.export_prefs.format == fmt, fmt.label())
                            .clicked()
                        {
                            config.export_prefs.format = fmt;
                            changed = true;
                        }
                    }
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(&mut config.export_prefs.include_headers, "Include header row")
                        .changed()
                    {
                        changed = true;
                    }
                    if ui
                        .checkbox(
                            &mut config.export_prefs.include_active_filter_cols,
                            "Include active filtered value columns",
                        )
                        .changed()
                    {
                        changed = true;
                    }
                });

                ui.separator();
                ui.label("Columns to export (remembered across sessions):");
                ui.horizontal_wrapped(|ui| {
                    let (available, selected) = match self.target {
                        ExportTarget::Entities => {
                            (ENTITY_EXPORT_COLUMNS, &mut config.export_prefs.entity_columns)
                        }
                        ExportTarget::Spells => {
                            (SPELL_EXPORT_COLUMNS, &mut config.export_prefs.spell_columns)
                        }
                    };
                    for (key, label) in available {
                        let mut present = selected.iter().any(|k| k == key);
                        if ui.checkbox(&mut present, *label).changed() {
                            if present {
                                selected.push((*key).to_string());
                            } else {
                                selected.retain(|k| k != key);
                            }
                            changed = true;
                        }
                    }
                });

                if changed {
                    config.save();
                }

                let effective_source = source.unwrap_or(match self.target {
                    ExportTarget::Entities => ExportSource::Entities {
                        rows: &[],
                        cols: &[],
                    },
                    ExportTarget::Spells => ExportSource::Spells {
                        rows: &[],
                        cols: &[],
                    },
                });
                let full_text = build_export_text(index, effective_source, &config.export_prefs);

                let preview: String = full_text.lines().take(8).collect::<Vec<_>>().join("\n");
                ui.separator();
                ui.label("Preview (first 8 lines):");
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut preview.as_str())
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY),
                        );
                    });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("Copy to Clipboard").clicked() {
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            if cb.set_text(full_text.clone()).is_ok() {
                                self.feedback = Some("Copied export to clipboard.".to_string());
                            }
                        }
                    }
                    let save_busy = self.save_rx.is_some();
                    if ui
                        .add_enabled(!save_busy, egui::Button::new("Save to File..."))
                        .clicked()
                    {
                        let ext = config.export_prefs.format.extension().to_string();
                        let filter_label = config.export_prefs.format.label().to_string();
                        let start_dir = config
                            .export_prefs
                            .last_export_dir
                            .as_deref()
                            .or_else(|| config.db_output_path.parent())
                            .and_then(|p| p.ancestors().find(|a| a.is_dir()))
                            .map(|p| p.to_path_buf());
                        let text_clone = full_text.clone();
                        let egui_ctx = ctx.clone();
                        let (tx, rx) = mpsc::channel();
                        self.save_rx = Some(rx);
                        std::thread::spawn(move || {
                            let mut dlg = rfd::FileDialog::new()
                                .set_file_name(format!("noita_export.{ext}"))
                                .add_filter(&filter_label, &[ext.as_str()]);
                            if let Some(ref dir) = start_dir {
                                dlg = dlg.set_directory(dir);
                            }
                            let path = dlg.save_file();
                            let _ = tx.send((path, text_clone));
                            egui_ctx.request_repaint();
                        });
                    }
                    if save_busy {
                        ui.label("Waiting for save dialog...");
                    } else if let Some(ref fb) = self.feedback {
                        ui.label(fb);
                    }
                });
            });
        self.open = is_open;
    }
}
