//! Background job progress tracking for long operations (image import, session commit).

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Pending,
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobStatus {
    pub id: String,
    pub kind: String,
    pub state: JobState,
    pub percent: u8,
    pub message: String,
}

pub struct JobManager {
    seq: AtomicU64,
    jobs: RwLock<HashMap<String, JobStatus>>,
}

impl Default for JobManager {
    fn default() -> Self {
        Self::new()
    }
}

impl JobManager {
    #[must_use]
    pub fn new() -> Self {
        Self {
            seq: AtomicU64::new(1),
            jobs: RwLock::new(HashMap::new()),
        }
    }

    pub fn create(&self, kind: &str, message: &str) -> String {
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let id = format!("job-{n}");
        self.jobs.write().insert(
            id.clone(),
            JobStatus {
                id: id.clone(),
                kind: kind.to_string(),
                state: JobState::Pending,
                percent: 0,
                message: message.to_string(),
            },
        );
        id
    }

    pub fn update(&self, id: &str, state: JobState, percent: u8, message: &str) {
        if let Some(job) = self.jobs.write().get_mut(id) {
            job.state = state;
            job.percent = percent.min(100);
            job.message = message.to_string();
        }
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<JobStatus> {
        self.jobs.read().get(id).cloned()
    }

    /// Spawns a blocking background job on Tokio's blocking pool.
    pub fn spawn_blocking_job<F>(self: &Arc<Self>, kind: &str, initial_msg: &str, f: F) -> String
    where
        F: FnOnce(&Arc<Self>, &str) -> Result<String, String> + Send + 'static,
    {
        let id = self.create(kind, initial_msg);
        let mgr = Arc::clone(self);
        let id_clone = id.clone();
        tokio::task::spawn_blocking(move || {
            mgr.update(&id_clone, JobState::Running, 1, "Starting...");
            match f(&mgr, &id_clone) {
                Ok(done_msg) => mgr.update(&id_clone, JobState::Done, 100, &done_msg),
                Err(err_msg) => mgr.update(&id_clone, JobState::Failed, 100, &err_msg),
            }
        });
        id
    }
}
