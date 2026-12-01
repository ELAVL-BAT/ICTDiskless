//! Images view: image catalog, version tree, active edit/install sessions, and job modals.

use crate::commands::{CommandBus, ConsoleCommand};
use crate::state::{format_bytes, UiSnapshot};
use crate::views::{pill_badge, render_jobs_strip};
use egui::{Color32, RichText, Ui};
use ictd_api::dto::{
    CommitSessionRequest, CreateEmptyImageRequest, ImageDto, ImportImageRequest,
    StartSessionRequest,
};
use ictd_common::FirmwareKind;

/// Persistent UI state for the Images tab and its modals.
#[derive(Debug)]
pub struct ImagesViewState {
    pub show_create_empty: bool,
    pub empty_slug: String,
    pub empty_display_name: String,
    pub empty_firmware: FirmwareKind,

    pub show_import_modal: bool,
    pub import_path: String,
    pub import_display_name: String,
    pub import_slug: String,
    pub import_move_file: bool,
    pub import_skip_validation: bool,

    pub start_session_modal: Option<StartSessionDraft>,
    pub commit_session_modal: Option<CommitSessionDraft>,
}

#[derive(Debug, Clone)]
pub struct StartSessionDraft {
    pub image_id: i64,
    pub image_name: String,
    pub kind: String,
    pub client_id: Option<i64>,
    pub size_gb: u64,
}

#[derive(Debug, Clone)]
pub struct CommitSessionDraft {
    pub image_id: i64,
    pub session_id: i64,
    pub image_name: String,
    pub comment: String,
    pub activate: bool,
}

impl Default for ImagesViewState {
    fn default() -> Self {
        Self {
            show_create_empty: false,
            empty_slug: String::new(),
            empty_display_name: String::new(),
            empty_firmware: FirmwareKind::Uefi,
            show_import_modal: false,
            import_path: String::new(),
            import_display_name: String::new(),
            import_slug: String::new(),
            import_move_file: false,
            import_skip_validation: false,
            start_session_modal: None,
            commit_session_modal: None,
        }
    }
}

/// Renders the Images view.
pub fn show(ui: &mut Ui, snap: &UiSnapshot, state: &mut ImagesViewState, bus: &CommandBus) {
    ui.horizontal(|ui| {
        ui.heading("Images");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("+ Import VHDX").clicked() {
                state.show_import_modal = true;
            }
            if ui.button("+ Create Empty Image").clicked() {
                state.show_create_empty = true;
            }
        });
    });
    ui.add_space(6.0);

    render_jobs_strip(ui, &snap.active_jobs, bus);

    if snap.images.is_empty() {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(
                RichText::new("No images found. Import an existing VHDX or create an empty image for iSCSI install mode.")
                    .weak(),
            );
        });
    } else {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for img in &snap.images {
                    render_image_card(ui, snap, img, state, bus);
                    ui.add_space(8.0);
                }
            });
    }

    render_create_empty_modal(ui, state, bus);
    render_import_modal(ui, state, bus);
    render_start_session_modal(ui, snap, state, bus);
    render_commit_session_modal(ui, state, bus);
}

fn render_image_card(
    ui: &mut Ui,
    snap: &UiSnapshot,
    img: &ImageDto,
    state: &mut ImagesViewState,
    bus: &CommandBus,
) {
    let assigned_clients = snap
        .clients
        .iter()
        .filter(|c| c.image_id == Some(img.id))
        .count();
    let has_open_session = img.sessions.iter().any(|s| s.state == "open");

    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&img.display_name).size(16.0).strong());
            ui.label(RichText::new(format!("({})", img.slug)).monospace().weak());

            let fw_color = match img.firmware {
                FirmwareKind::Uefi => Color32::from_rgb(45, 115, 195),
                FirmwareKind::Bios => Color32::from_rgb(130, 95, 175),
            };
            pill_badge(ui, img.firmware.as_db_str(), fw_color, Color32::WHITE);
            ui.label(RichText::new(format!("Assigned clients: {assigned_clients}")).small());

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        !has_open_session,
                        egui::Button::new("Start Install Session"),
                    )
                    .clicked()
                {
                    state.start_session_modal = Some(StartSessionDraft {
                        image_id: img.id,
                        image_name: img.display_name.clone(),
                        kind: "install".to_string(),
                        client_id: snap.clients.first().map(|c| c.id),
                        size_gb: 80,
                    });
                }

                let can_edit = !has_open_session && img.active_version_id.is_some();
                if ui
                    .add_enabled(can_edit, egui::Button::new("Start Edit Session"))
                    .on_disabled_hover_text(
                        "Requires an active version and no existing open session",
                    )
                    .clicked()
                {
                    state.start_session_modal = Some(StartSessionDraft {
                        image_id: img.id,
                        image_name: img.display_name.clone(),
                        kind: "edit".to_string(),
                        client_id: snap.clients.first().map(|c| c.id),
                        size_gb: 80,
                    });
                }

                if ui
                    .add_enabled(
                        img.active_version_id.is_some(),
                        egui::Button::new("Prepare All Clients"),
                    )
                    .clicked()
                {
                    bus.send(ConsoleCommand::PrepareAllClients {
                        image_id: img.id,
                        image_name: img.display_name.clone(),
                    });
                }
            });
        });

        ui.separator();

        // Version tree
        ui.label(RichText::new("Versions").strong());
        if img.versions.is_empty() {
            ui.label(
                RichText::new(
                    "No versions yet — start an Install Session to install Windows over iSCSI.",
                )
                .small()
                .weak(),
            );
        } else {
            let mut versions_sorted = img.versions.clone();
            versions_sorted.sort_by_key(|v| v.version);

            egui::Grid::new(format!("img_versions_{}", img.id))
                .striped(true)
                .num_columns(7)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Version").strong());
                    ui.label(RichText::new("Status").strong());
                    ui.label(RichText::new("Parent").strong());
                    ui.label(RichText::new("Virtual Size").strong());
                    ui.label(RichText::new("Created").strong());
                    ui.label(RichText::new("Comment").strong());
                    ui.label(RichText::new("Actions").strong());
                    ui.end_row();

                    for ver in &versions_sorted {
                        let is_active = img.active_version_id == Some(ver.id);
                        let is_retired = ver.state == "retired";
                        let indent = if ver.parent_version_id.is_some() {
                            "  └─ "
                        } else {
                            ""
                        };
                        ui.label(RichText::new(format!("{indent}v{:03}", ver.version)).monospace());

                        ui.horizontal(|ui| {
                            if is_active {
                                pill_badge(
                                    ui,
                                    "ACTIVE",
                                    Color32::from_rgb(46, 165, 86),
                                    Color32::WHITE,
                                );
                            } else if is_retired {
                                pill_badge(
                                    ui,
                                    "RETIRED",
                                    Color32::from_rgb(115, 115, 125),
                                    Color32::WHITE,
                                );
                            } else {
                                pill_badge(
                                    ui,
                                    &ver.state,
                                    Color32::from_rgb(70, 105, 155),
                                    Color32::WHITE,
                                );
                            }
                        });

                        let parent_str = ver
                            .parent_version_id
                            .and_then(|pid| versions_sorted.iter().find(|v| v.id == pid))
                            .map(|p| format!("v{:03}", p.version))
                            .unwrap_or_else(|| "-".to_string());
                        ui.label(RichText::new(parent_str).monospace());
                        ui.label(format_bytes(ver.virtual_size.max(0) as u64));
                        ui.label(RichText::new(&ver.created_at).small());
                        ui.label(ver.comment.as_deref().unwrap_or("-"));

                        ui.horizontal(|ui| {
                            if !is_active && !is_retired && ui.small_button("Activate").clicked() {
                                bus.send(ConsoleCommand::ActivateVersion {
                                    image_id: img.id,
                                    version_id: ver.id,
                                    label: format!("{} v{:03}", img.display_name, ver.version),
                                });
                            }
                            if !is_active && !is_retired && ui.small_button("Retire").clicked() {
                                bus.send(ConsoleCommand::RetireVersion {
                                    image_id: img.id,
                                    version_id: ver.id,
                                    label: format!("{} v{:03}", img.display_name, ver.version),
                                });
                            }
                        });
                        ui.end_row();
                    }
                });
        }

        // Active / recent sessions
        let visible_sessions: Vec<_> = img
            .sessions
            .iter()
            .filter(|s| s.state == "open" || s.state == "committing")
            .collect();
        if !visible_sessions.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("Active Sessions").strong());
            for sess in visible_sessions {
                let client_label = snap
                    .clients
                    .iter()
                    .find(|c| c.id == sess.client_id)
                    .map(|c| format!("{} ({})", c.name, c.mac))
                    .unwrap_or_else(|| format!("Client #{}", sess.client_id));

                ui.horizontal(|ui| {
                    pill_badge(
                        ui,
                        &format!("{} ({})", sess.kind.to_uppercase(), sess.state),
                        Color32::from_rgb(200, 120, 30),
                        Color32::WHITE,
                    );
                    ui.label(format!(
                        "Session #{}  |  Client: {}  |  Size: {}",
                        sess.id,
                        client_label,
                        format_bytes(sess.virtual_size.max(0) as u64)
                    ));
                    if sess.state == "open" {
                        if ui.small_button("Commit...").clicked() {
                            state.commit_session_modal = Some(CommitSessionDraft {
                                image_id: img.id,
                                session_id: sess.id,
                                image_name: img.display_name.clone(),
                                comment: String::new(),
                                activate: true,
                            });
                        }
                        if ui.small_button("Discard").clicked() {
                            bus.send(ConsoleCommand::DiscardSession {
                                image_id: img.id,
                                session_id: sess.id,
                            });
                        }
                    }
                });
            }
        }
    });
}

fn render_create_empty_modal(ui: &mut Ui, state: &mut ImagesViewState, bus: &CommandBus) {
    if !state.show_create_empty {
        return;
    }
    let mut close = false;
    egui::Window::new("Create Empty Image (Install Mode)")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            egui::Grid::new("create_empty_img_grid")
                .num_columns(2)
                .spacing([10.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Display Name:");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.empty_display_name)
                            .hint_text("Windows 11 Lab"),
                    );
                    ui.end_row();

                    ui.label("Slug:");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.empty_slug).hint_text("win11-lab"),
                    );
                    ui.end_row();

                    ui.label("Firmware:");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut state.empty_firmware, FirmwareKind::Uefi, "UEFI");
                        ui.radio_value(&mut state.empty_firmware, FirmwareKind::Bios, "BIOS");
                    });
                    ui.end_row();
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let valid = !state.empty_slug.trim().is_empty()
                    && !state.empty_display_name.trim().is_empty();
                if ui.add_enabled(valid, egui::Button::new("Create")).clicked() {
                    bus.send(ConsoleCommand::CreateEmptyImage(CreateEmptyImageRequest {
                        slug: state.empty_slug.trim().to_string(),
                        display_name: state.empty_display_name.trim().to_string(),
                        firmware: state.empty_firmware,
                    }));
                    state.empty_slug.clear();
                    state.empty_display_name.clear();
                    close = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
    if close {
        state.show_create_empty = false;
    }
}

fn render_import_modal(ui: &mut Ui, state: &mut ImagesViewState, bus: &CommandBus) {
    if !state.show_import_modal {
        return;
    }
    let mut close = false;
    egui::Window::new("Import Master VHDX")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            egui::Grid::new("import_vhdx_grid")
                .num_columns(2)
                .spacing([10.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Source VHDX Path:");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.import_path)
                            .hint_text(r"D:\Captures\win11-master.vhdx")
                            .desired_width(320.0),
                    );
                    ui.end_row();

                    ui.label("Display Name:");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.import_display_name)
                            .hint_text("Windows 11 Lab"),
                    );
                    ui.end_row();

                    ui.label("Slug:");
                    ui.add(
                        egui::TextEdit::singleline(&mut state.import_slug).hint_text("win11-lab"),
                    );
                    ui.end_row();
                });

            ui.checkbox(
                &mut state.import_move_file,
                "Move file instead of copying (faster on same volume)",
            );
            ui.checkbox(
                &mut state.import_skip_validation,
                "Skip Windows iSCSI readiness validation",
            );

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let valid = !state.import_path.trim().is_empty()
                    && !state.import_display_name.trim().is_empty()
                    && !state.import_slug.trim().is_empty();
                if ui
                    .add_enabled(valid, egui::Button::new("Start Import"))
                    .clicked()
                {
                    bus.send(ConsoleCommand::ImportImage(ImportImageRequest {
                        path: state.import_path.trim().to_string(),
                        display_name: state.import_display_name.trim().to_string(),
                        slug: state.import_slug.trim().to_string(),
                        move_file: state.import_move_file,
                        skip_validation: state.import_skip_validation,
                    }));
                    state.import_path.clear();
                    state.import_display_name.clear();
                    state.import_slug.clear();
                    close = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
    if close {
        state.show_import_modal = false;
    }
}

fn render_start_session_modal(
    ui: &mut Ui,
    snap: &UiSnapshot,
    state: &mut ImagesViewState,
    bus: &CommandBus,
) {
    let Some(mut draft) = state.start_session_modal.take() else {
        return;
    };
    let mut keep_open = true;
    egui::Window::new(format!(
        "Start {} Session — {}",
        draft.kind, draft.image_name
    ))
    .collapsible(false)
    .resizable(false)
    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
    .show(ui.ctx(), |ui| {
        if snap.clients.is_empty() {
            ui.label(
                RichText::new(
                    "No registered clients available. Pre-register or boot a reference PC first.",
                )
                .color(Color32::from_rgb(220, 140, 40)),
            );
        } else {
            egui::Grid::new("start_session_grid")
                .num_columns(2)
                .spacing([10.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Reference Client:");
                    let selected_label = draft
                        .client_id
                        .and_then(|cid| snap.clients.iter().find(|c| c.id == cid))
                        .map(|c| format!("{} ({})", c.name, c.mac))
                        .unwrap_or_else(|| "Select a client...".to_string());
                    egui::ComboBox::from_id_salt("start_session_client")
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for c in &snap.clients {
                                ui.selectable_value(
                                    &mut draft.client_id,
                                    Some(c.id),
                                    format!("{} ({})", c.name, c.mac),
                                );
                            }
                        });
                    ui.end_row();

                    if draft.kind == "install" {
                        ui.label("Disk Size (GB):");
                        ui.add(egui::DragValue::new(&mut draft.size_gb).range(16..=2048));
                        ui.end_row();
                    }
                });
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let can_start = draft.client_id.is_some();
            if ui
                .add_enabled(can_start, egui::Button::new("Start Session"))
                .clicked()
            {
                if let Some(cid) = draft.client_id {
                    bus.send(ConsoleCommand::StartSession {
                        image_id: draft.image_id,
                        req: StartSessionRequest {
                            kind: draft.kind.clone(),
                            client_id: cid,
                            size_gb: if draft.kind == "install" {
                                Some(draft.size_gb)
                            } else {
                                None
                            },
                        },
                    });
                }
                keep_open = false;
            }
            if ui.button("Cancel").clicked() {
                keep_open = false;
            }
        });
    });

    if keep_open {
        state.start_session_modal = Some(draft);
    }
}

fn render_commit_session_modal(ui: &mut Ui, state: &mut ImagesViewState, bus: &CommandBus) {
    let Some(mut draft) = state.commit_session_modal.take() else {
        return;
    };
    let mut keep_open = true;
    egui::Window::new(format!("Commit Session — {}", draft.image_name))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            ui.label("Ensure the reference client has cleanly shut down Windows first.");
            ui.add_space(4.0);
            ui.label("Version comment (optional):");
            ui.add(
                egui::TextEdit::singleline(&mut draft.comment)
                    .hint_text("Installed Office + NIC drivers")
                    .desired_width(320.0),
            );
            ui.checkbox(&mut draft.activate, "Activate new version immediately");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Commit").clicked() {
                    let comment = draft.comment.trim();
                    bus.send(ConsoleCommand::CommitSession {
                        image_id: draft.image_id,
                        session_id: draft.session_id,
                        req: CommitSessionRequest {
                            comment: if comment.is_empty() {
                                None
                            } else {
                                Some(comment.to_string())
                            },
                            activate: draft.activate,
                        },
                    });
                    keep_open = false;
                }
                if ui.button("Cancel").clicked() {
                    keep_open = false;
                }
            });
        });

    if keep_open {
        state.commit_session_modal = Some(draft);
    }
}
