//! Main `eframe::App`, background 1s polling thread, and async command worker.

use crate::api_client::ApiClient;
use crate::commands::{CommandBus, ConsoleCommand};
use crate::startup::ConnectionConfig;
use crate::state::{is_job_terminal, BannerMessage, UiSnapshot};
use crate::views;
use crate::views::clients::ClientsViewState;
use crate::views::images::ImagesViewState;
use crate::views::logs::LogsViewState;
use crate::views::network::NetworkViewState;
use crate::views::settings::SettingsViewState;
use crate::views::wizard::WizardState;
use egui::{Color32, RichText};
use ictd_api::dto::JobStatusDto;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveTab {
    #[default]
    Dashboard,
    Clients,
    Images,
    Network,
    Settings,
    Logs,
}

impl ActiveTab {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Clients => "Clients",
            Self::Images => "Images",
            Self::Network => "Network",
            Self::Settings => "Settings",
            Self::Logs => "Logs",
        }
    }
}

/// Top-level `eframe` application state.
pub struct IctdConsoleApp {
    conn: ConnectionConfig,
    snapshot: Arc<Mutex<UiSnapshot>>,
    bus: CommandBus,
    stop_flag: Arc<AtomicBool>,
    poll_wake_tx: Sender<()>,

    active_tab: ActiveTab,
    clients_state: ClientsViewState,
    images_state: ImagesViewState,
    network_state: NetworkViewState,
    settings_state: SettingsViewState,
    logs_state: LogsViewState,
    wizard_state: WizardState,
}

impl IctdConsoleApp {
    /// Initializes background polling and command worker threads without blocking the UI.
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>, conn: ConnectionConfig) -> Self {
        let client = ApiClient::new(conn.admin_api_port, conn.token.clone());
        let snapshot = Arc::new(Mutex::new(UiSnapshot::default()));
        let tracked_jobs = Arc::new(Mutex::new(HashMap::<String, JobStatusDto>::new()));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (poll_wake_tx, poll_wake_rx) = mpsc::channel::<()>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<ConsoleCommand>();

        spawn_poller_thread(
            client.clone(),
            Arc::clone(&snapshot),
            Arc::clone(&tracked_jobs),
            Arc::clone(&stop_flag),
            poll_wake_rx,
            cc.egui_ctx.clone(),
        );

        spawn_worker_thread(
            client,
            Arc::clone(&snapshot),
            tracked_jobs,
            cmd_rx,
            poll_wake_tx.clone(),
            cc.egui_ctx.clone(),
        );

        Self {
            conn,
            snapshot,
            bus: CommandBus::new(cmd_tx),
            stop_flag,
            poll_wake_tx,
            active_tab: ActiveTab::Dashboard,
            clients_state: ClientsViewState::default(),
            images_state: ImagesViewState::default(),
            network_state: NetworkViewState::default(),
            settings_state: SettingsViewState::default(),
            logs_state: LogsViewState::default(),
            wizard_state: WizardState::default(),
        }
    }
}

impl Drop for IctdConsoleApp {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        let _ = self.poll_wake_tx.send(());
    }
}

impl eframe::App for IctdConsoleApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut clear_banner = false;

        let Ok(mut snap) = self.snapshot.lock() else {
            return;
        };

        // Top navigation bar
        egui::TopBottomPanel::top("top_nav_bar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("ICTDiskless Console").strong().size(17.0));
                ui.separator();

                for tab in [
                    ActiveTab::Dashboard,
                    ActiveTab::Clients,
                    ActiveTab::Images,
                    ActiveTab::Network,
                    ActiveTab::Settings,
                    ActiveTab::Logs,
                ] {
                    let selected = self.active_tab == tab;
                    let text = if tab == ActiveTab::Clients && !snap.clients.is_empty() {
                        format!("{} ({})", tab.label(), snap.clients.len())
                    } else {
                        tab.label().to_string()
                    };
                    if ui.selectable_label(selected, text).clicked() {
                        self.active_tab = tab;
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (badge_text, badge_color) = if snap.connected {
                        ("CONNECTED", Color32::from_rgb(46, 165, 86))
                    } else {
                        ("DISCONNECTED", Color32::from_rgb(195, 65, 55))
                    };
                    views::pill_badge(ui, badge_text, badge_color, Color32::WHITE);
                    ui.label(
                        RichText::new(format!(
                            "127.0.0.1:{} ({})",
                            self.conn.admin_api_port,
                            self.conn.config_dir.display()
                        ))
                        .small()
                        .weak(),
                    );
                });
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(err) = &snap.connection_error {
                egui::Frame::new()
                    .fill(Color32::from_rgb(155, 45, 45))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("Server connection error: {err}"))
                                    .color(Color32::WHITE)
                                    .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Retry").clicked() {
                                        self.bus.send(ConsoleCommand::RefreshNow);
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(6.0);
            }

            if let Some(banner) = &snap.banner {
                let bg = if banner.is_error {
                    Color32::from_rgb(160, 48, 48)
                } else if banner.restart_required {
                    Color32::from_rgb(145, 95, 20)
                } else {
                    Color32::from_rgb(38, 125, 68)
                };
                egui::Frame::new()
                    .fill(bg)
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&banner.text).color(Color32::WHITE));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("Dismiss").clicked() {
                                        clear_banner = true;
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(6.0);
            }

            views::wizard::show(ui, &snap, &mut self.wizard_state, &self.bus);

            match self.active_tab {
                ActiveTab::Dashboard => {
                    views::dashboard::show(ui, &snap, &self.bus, &mut self.wizard_state.open);
                }
                ActiveTab::Clients => {
                    views::clients::show(ui, &snap, &mut self.clients_state, &self.bus);
                }
                ActiveTab::Images => {
                    views::images::show(ui, &snap, &mut self.images_state, &self.bus);
                }
                ActiveTab::Network => {
                    views::network::show(ui, &snap, &mut self.network_state, &self.bus);
                }
                ActiveTab::Settings => {
                    views::settings::show(ui, &snap, &mut self.settings_state, &self.bus);
                }
                ActiveTab::Logs => {
                    views::logs::show(ui, &snap, &mut self.logs_state);
                }
            }
        });

        if clear_banner {
            snap.banner = None;
        }
    }
}

fn spawn_poller_thread(
    client: ApiClient,
    snapshot: Arc<Mutex<UiSnapshot>>,
    tracked_jobs: Arc<Mutex<HashMap<String, JobStatusDto>>>,
    stop_flag: Arc<AtomicBool>,
    wake_rx: Receiver<()>,
    ctx: egui::Context,
) {
    thread::spawn(move || {
        let mut tick_count: u64 = 0;
        while !stop_flag.load(Ordering::Relaxed) {
            poll_once(&client, &snapshot, &tracked_jobs, tick_count);
            ctx.request_repaint();
            tick_count = tick_count.wrapping_add(1);

            match wake_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(()) => {
                    // Drain coalesced wakeups before polling immediately.
                    while wake_rx.try_recv().is_ok() {}
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

fn poll_once(
    client: &ApiClient,
    snapshot: &Arc<Mutex<UiSnapshot>>,
    tracked_jobs: &Arc<Mutex<HashMap<String, JobStatusDto>>>,
    tick_count: u64,
) {
    let status_res = client.get_status();
    let clients_res = client.list_clients();
    let images_res = client.list_images();
    let events_res = client.list_events(200);
    let interfaces_res = client.list_interfaces();
    let settings_res = client.get_settings();

    // Poll firewall status on startup and every 10 ticks (~10 s) so we don't spawn netsh every second.
    let fw_ok = if tick_count.is_multiple_of(10) {
        Some(ictd_winapi::firewall_rules_present())
    } else {
        None
    };

    // Poll active (non-terminal) jobs without holding lock during HTTP calls.
    let pending_job_ids: Vec<String> = tracked_jobs
        .lock()
        .map(|map| {
            map.iter()
                .filter(|(_, job)| !is_job_terminal(job))
                .map(|(id, _)| id.clone())
                .collect()
        })
        .unwrap_or_default();

    let mut updated_jobs = Vec::new();
    for job_id in pending_job_ids {
        if let Ok(job) = client.get_job(&job_id) {
            updated_jobs.push(job);
        }
    }

    let all_jobs: Vec<JobStatusDto> = if let Ok(mut map) = tracked_jobs.lock() {
        for job in updated_jobs {
            map.insert(job.id.clone(), job);
        }
        let mut vals: Vec<JobStatusDto> = map.values().cloned().collect();
        vals.sort_by(|a, b| b.id.cmp(&a.id));
        vals
    } else {
        Vec::new()
    };

    let Ok(mut snap) = snapshot.lock() else {
        return;
    };

    if let Some(fw) = fw_ok {
        snap.firewall_rules_ok = Some(fw);
    }
    snap.active_jobs = all_jobs;
    snap.last_updated = Some(Instant::now());

    match status_res {
        Ok(status) => {
            snap.connected = true;
            snap.connection_error = None;
            snap.status = Some(status);
        }
        Err(err) => {
            snap.connected = false;
            snap.connection_error = Some(err);
        }
    }

    if let Ok(clients) = clients_res {
        let now = Instant::now();
        let total_r: u64 = clients.iter().map(|c| c.bytes_read).sum();
        let total_w: u64 = clients.iter().map(|c| c.bytes_written).sum();
        if let Some((prev_t, prev_r, prev_w)) = snap.prev_io_sample {
            let dt = now.duration_since(prev_t).as_secs_f64();
            if dt > 0.1 {
                let r_mbs = (total_r.saturating_sub(prev_r) as f64) / (1024.0 * 1024.0 * dt);
                let w_mbs = (total_w.saturating_sub(prev_w) as f64) / (1024.0 * 1024.0 * dt);
                if snap.io_history_mb_s.len() >= 60 {
                    snap.io_history_mb_s.pop_front();
                }
                snap.io_history_mb_s.push_back((r_mbs, w_mbs));
            }
        }
        snap.prev_io_sample = Some((now, total_r, total_w));
        snap.clients = clients;
    }
    if let Ok(images) = images_res {
        snap.images = images;
    }
    if let Ok(events) = events_res {
        snap.events = events;
    }
    if let Ok(interfaces) = interfaces_res {
        snap.interfaces = interfaces;
    }
    if let Ok(settings) = settings_res {
        snap.settings = Some(settings);
    }
}

fn spawn_worker_thread(
    client: ApiClient,
    snapshot: Arc<Mutex<UiSnapshot>>,
    tracked_jobs: Arc<Mutex<HashMap<String, JobStatusDto>>>,
    cmd_rx: Receiver<ConsoleCommand>,
    poll_wake_tx: Sender<()>,
    ctx: egui::Context,
) {
    thread::spawn(move || {
        while let Ok(cmd) = cmd_rx.recv() {
            let banner = execute_command(&client, &tracked_jobs, &snapshot, cmd);
            if let Some(msg) = banner {
                if let Ok(mut snap) = snapshot.lock() {
                    if msg.restart_required {
                        snap.restart_required = true;
                    }
                    snap.banner = Some(msg);
                }
            }
            let _ = poll_wake_tx.send(());
            ctx.request_repaint();
        }
    });
}

fn execute_command(
    client: &ApiClient,
    tracked_jobs: &Arc<Mutex<HashMap<String, JobStatusDto>>>,
    snapshot: &Arc<Mutex<UiSnapshot>>,
    cmd: ConsoleCommand,
) -> Option<BannerMessage> {
    match cmd {
        ConsoleCommand::RefreshNow => None,
        ConsoleCommand::DismissJob(job_id) => {
            if let Ok(mut map) = tracked_jobs.lock() {
                map.remove(&job_id);
            }
            if let Ok(mut snap) = snapshot.lock() {
                snap.active_jobs.retain(|j| j.id != job_id);
            }
            None
        }
        ConsoleCommand::PreRegisterClient(req) => match client.create_client(&req) {
            Ok(c) => Some(ok_banner(format!(
                "Pre-registered client {} ({})",
                c.name, c.mac
            ))),
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::UpdateClient { id, req, summary } => match client.update_client(id, &req) {
            Ok(_) => Some(ok_banner(summary)),
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::DeleteClient { id, name } => match client.delete_client(id) {
            Ok(()) => Some(ok_banner(format!("Deleted client {name}"))),
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::ClientAction {
            id,
            action,
            text,
            summary,
        } => {
            let body = text.map(|t| ictd_api::dto::ClientActionRequest { text: Some(t) });
            match client.client_action(id, &action, body.as_ref()) {
                Ok(()) => Some(ok_banner(summary)),
                Err(e) => Some(err_banner(e)),
            }
        }
        ConsoleCommand::CreateEmptyImage(req) => match client.create_empty_image(&req) {
            Ok(img) => Some(ok_banner(format!(
                "Created empty image '{}' ({})",
                img.display_name, img.slug
            ))),
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::ImportImage(req) => match client.import_image(&req) {
            Ok(started) => {
                register_new_job(client, tracked_jobs, &started.job_id);
                Some(ok_banner(format!(
                    "Started VHDX import job {} for '{}'",
                    started.job_id, req.display_name
                )))
            }
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::ActivateVersion {
            image_id,
            version_id,
            label,
        } => match client.activate_version(image_id, version_id) {
            Ok(()) => Some(ok_banner(format!("Activated {label}"))),
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::RetireVersion {
            image_id,
            version_id,
            label,
        } => match client.retire_version(image_id, version_id) {
            Ok(()) => Some(ok_banner(format!("Retired {label}"))),
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::PrepareAllClients {
            image_id,
            image_name,
        } => match client.prepare_clients(image_id) {
            Ok(queued) => Some(ok_banner(format!(
                "Queued L1 pre-provisioning for {queued} client(s) on '{image_name}'"
            ))),
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::StartSession { image_id, req } => {
            match client.start_session(image_id, &req) {
                Ok(sess) => Some(ok_banner(format!(
                    "Started {} session #{} for client #{}",
                    sess.kind, sess.id, sess.client_id
                ))),
                Err(e) => Some(err_banner(e)),
            }
        }
        ConsoleCommand::CommitSession {
            image_id,
            session_id,
            req,
        } => match client.commit_session(image_id, session_id, &req) {
            Ok(started) => {
                register_new_job(client, tracked_jobs, &started.job_id);
                Some(ok_banner(format!(
                    "Started commit job {} for session #{session_id}",
                    started.job_id
                )))
            }
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::DiscardSession {
            image_id,
            session_id,
        } => match client.discard_session(image_id, session_id) {
            Ok(()) => Some(ok_banner(format!("Discarded session #{session_id}"))),
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::SaveSettings(cfg) => match client.put_settings(&cfg) {
            Ok(resp) => {
                if resp.restart_required {
                    Some(BannerMessage {
                        is_error: false,
                        text: "Settings saved. Server restart required for bind IP / DHCP / port changes.".to_string(),
                        restart_required: true,
                    })
                } else {
                    Some(ok_banner("Settings saved successfully.".to_string()))
                }
            }
            Err(e) => Some(err_banner(e)),
        },
        ConsoleCommand::AddFirewallRules { server_exe } => {
            match ictd_winapi::add_firewall_rules(&server_exe) {
                Ok(()) => {
                    if let Ok(mut snap) = snapshot.lock() {
                        snap.firewall_rules_ok = Some(ictd_winapi::firewall_rules_present());
                    }
                    Some(ok_banner(format!(
                        "Added Windows Firewall rules for {}",
                        server_exe.display()
                    )))
                }
                Err(e) => Some(err_banner(format!("Failed to add firewall rules: {e}"))),
            }
        }
    }
}

fn register_new_job(
    client: &ApiClient,
    tracked_jobs: &Arc<Mutex<HashMap<String, JobStatusDto>>>,
    job_id: &str,
) {
    if let Ok(job) = client.get_job(job_id) {
        if let Ok(mut map) = tracked_jobs.lock() {
            map.insert(job.id.clone(), job);
        }
    }
}

fn ok_banner(text: String) -> BannerMessage {
    BannerMessage {
        is_error: false,
        text,
        restart_required: false,
    }
}

fn err_banner(text: String) -> BannerMessage {
    BannerMessage {
        is_error: true,
        text,
        restart_required: false,
    }
}
