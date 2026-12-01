//! Asynchronous UI command definitions dispatched to the background worker thread.

use ictd_api::dto::{
    CommitSessionRequest, CreateClientRequest, CreateEmptyImageRequest, ImportImageRequest,
    StartSessionRequest, UpdateClientRequest,
};
use ictd_common::Config;
use std::path::PathBuf;
use std::sync::mpsc::Sender;

/// Commands emitted by UI buttons and modals and executed off the UI thread.
#[derive(Debug, Clone)]
pub enum ConsoleCommand {
    RefreshNow,
    PreRegisterClient(CreateClientRequest),
    UpdateClient {
        id: i64,
        req: UpdateClientRequest,
        summary: String,
    },
    DeleteClient {
        id: i64,
        name: String,
    },
    ClientAction {
        id: i64,
        action: String,
        text: Option<String>,
        summary: String,
    },
    CreateEmptyImage(CreateEmptyImageRequest),
    ImportImage(ImportImageRequest),
    ActivateVersion {
        image_id: i64,
        version_id: i64,
        label: String,
    },
    RetireVersion {
        image_id: i64,
        version_id: i64,
        label: String,
    },
    PrepareAllClients {
        image_id: i64,
        image_name: String,
    },
    StartSession {
        image_id: i64,
        req: StartSessionRequest,
    },
    CommitSession {
        image_id: i64,
        session_id: i64,
        req: CommitSessionRequest,
    },
    DiscardSession {
        image_id: i64,
        session_id: i64,
    },
    SaveSettings(Config),
    AddFirewallRules {
        server_exe: PathBuf,
    },
    DismissJob(String),
}

/// Non-blocking handle used by views to send commands to the background worker.
#[derive(Clone)]
pub struct CommandBus {
    tx: Sender<ConsoleCommand>,
}

impl CommandBus {
    #[must_use]
    pub fn new(tx: Sender<ConsoleCommand>) -> Self {
        Self { tx }
    }

    pub fn send(&self, cmd: ConsoleCommand) {
        let _ = self.tx.send(cmd);
    }
}
