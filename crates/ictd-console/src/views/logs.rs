//! Logs view: live event table with level filter and search box.

use crate::state::UiSnapshot;
use crate::views::pill_badge;
use egui::{Color32, RichText, Ui};
use egui_extras::{Column, TableBuilder};
use ictd_api::dto::EventDto;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogLevelFilter {
    #[default]
    All,
    Info,
    Warn,
    Error,
}

impl LogLevelFilter {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Persistent filter state for the Logs tab.
#[derive(Debug, Default)]
pub struct LogsViewState {
    pub level_filter: LogLevelFilter,
    pub search_text: String,
}

/// Renders the Logs view.
pub fn show(ui: &mut Ui, snap: &UiSnapshot, state: &mut LogsViewState) {
    ui.horizontal(|ui| {
        ui.heading("Event Logs");
        ui.separator();
        ui.label("Level:");
        egui::ComboBox::from_id_salt("logs_level_filter")
            .selected_text(state.level_filter.label())
            .show_ui(ui, |ui| {
                for opt in [
                    LogLevelFilter::All,
                    LogLevelFilter::Info,
                    LogLevelFilter::Warn,
                    LogLevelFilter::Error,
                ] {
                    ui.selectable_value(&mut state.level_filter, opt, opt.label());
                }
            });

        ui.label("Search:");
        ui.add(
            egui::TextEdit::singleline(&mut state.search_text)
                .hint_text("kind, message, client id...")
                .desired_width(240.0),
        );
    });

    ui.add_space(6.0);

    let needle = state.search_text.trim().to_ascii_lowercase();
    let filtered: Vec<&EventDto> = snap
        .events
        .iter()
        .filter(|ev| matches_event(ev, state.level_filter, &needle))
        .collect();

    let avail_h = (ui.available_height() - 8.0).max(220.0);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_height(avail_h);
        TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(175.0).at_least(130.0)) // Time
            .column(Column::initial(65.0).at_least(55.0)) // Level
            .column(Column::initial(70.0).at_least(55.0)) // Client
            .column(Column::initial(155.0).at_least(100.0)) // Kind
            .column(Column::remainder().at_least(200.0)) // Message
            .header(24.0, |mut header| {
                for col in ["Timestamp", "Level", "Client", "Kind", "Message"] {
                    header.col(|ui| {
                        ui.strong(col);
                    });
                }
            })
            .body(|body| {
                body.rows(22.0, filtered.len(), |mut row| {
                    let ev = filtered[row.index()];
                    row.col(|ui| {
                        ui.label(RichText::new(&ev.ts).monospace().small());
                    });
                    row.col(|ui| {
                        let (fill, fg) = match ev.level.as_str() {
                            "error" => (Color32::from_rgb(175, 45, 45), Color32::WHITE),
                            "warn" => (Color32::from_rgb(190, 125, 25), Color32::WHITE),
                            _ => (Color32::from_rgb(55, 110, 175), Color32::WHITE),
                        };
                        pill_badge(ui, &ev.level, fill, fg);
                    });
                    row.col(|ui| {
                        let cstr = ev
                            .client_id
                            .map(|id| format!("#{id}"))
                            .unwrap_or_else(|| "-".to_string());
                        ui.label(RichText::new(cstr).monospace().small());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&ev.kind).monospace().small());
                    });
                    row.col(|ui| {
                        ui.label(&ev.message);
                    });
                });
            });
    });
}

fn matches_event(ev: &EventDto, lvl: LogLevelFilter, needle: &str) -> bool {
    let lvl_ok = match lvl {
        LogLevelFilter::All => true,
        LogLevelFilter::Info => ev.level.eq_ignore_ascii_case("info"),
        LogLevelFilter::Warn => ev.level.eq_ignore_ascii_case("warn"),
        LogLevelFilter::Error => ev.level.eq_ignore_ascii_case("error"),
    };
    if !lvl_ok {
        return false;
    }
    if needle.is_empty() {
        return true;
    }
    ev.kind.to_ascii_lowercase().contains(needle)
        || ev.message.to_ascii_lowercase().contains(needle)
        || ev
            .client_id
            .is_some_and(|id| id.to_string().contains(needle))
}
