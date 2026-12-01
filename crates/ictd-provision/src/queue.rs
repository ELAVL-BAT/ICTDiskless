//! Single-worker serialized provisioning queue (§9.8).
//!
//! Ensures at most one `virtdisk` attach runs at any moment.

use crate::inject::{provision_client_layer_with_progress, ProvisionRequest};
use crate::{ProvisionError, ProvisionStatus};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use tracing::{error, info};

/// Result produced when a client L1 provisioning job succeeds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvisionOutcome {
    pub client_id: i64,
    pub layer_path: PathBuf,
}

/// Callback invoked by the worker when a provisioning job finishes.
pub type CompletionCallback = Arc<dyn Fn(i64, Result<ProvisionOutcome, String>) + Send + Sync>;

type JobRunner =
    Box<dyn Fn(&ProvisionRequest, &mut dyn FnMut(&str)) -> Result<PathBuf, ProvisionError> + Send>;

enum WorkerMsg {
    Job(ProvisionRequest),
    Shutdown,
}

/// Single-threaded background worker queue for L1 provisioning.
pub struct ProvisionQueue {
    tx: mpsc::Sender<WorkerMsg>,
    statuses: Arc<Mutex<HashMap<i64, ProvisionStatus>>>,
    worker: Option<JoinHandle<()>>,
}

impl ProvisionQueue {
    /// Spawns the single provisioning worker using the real Win32 virtdisk/hive pipeline.
    #[must_use]
    pub fn spawn(on_complete: CompletionCallback) -> Self {
        Self::spawn_with_runner(
            on_complete,
            Box::new(|req, on_step| provision_client_layer_with_progress(req, on_step)),
        )
    }

    /// Spawns the worker queue with a custom runner function (useful for deterministic testing).
    #[must_use]
    pub fn spawn_with_runner(on_complete: CompletionCallback, runner: JobRunner) -> Self {
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        let statuses = Arc::new(Mutex::new(HashMap::new()));
        let worker_statuses = Arc::clone(&statuses);

        let worker = std::thread::spawn(move || {
            while let Ok(msg) = rx.recv() {
                let req = match msg {
                    WorkerMsg::Job(req) => req,
                    WorkerMsg::Shutdown => break,
                };

                let client_id = req.client_id;
                {
                    let mut guard = worker_statuses.lock();
                    guard.insert(
                        client_id,
                        ProvisionStatus::InProgress {
                            step: "starting".into(),
                        },
                    );
                }

                let mut update_step = |step: &str| {
                    let mut guard = worker_statuses.lock();
                    guard.insert(
                        client_id,
                        ProvisionStatus::InProgress {
                            step: step.to_string(),
                        },
                    );
                };

                let outcome = match runner(&req, &mut update_step) {
                    Ok(layer_path) => {
                        info!(
                            client_id,
                            layer = %layer_path.display(),
                            "provisioning worker completed client"
                        );
                        worker_statuses
                            .lock()
                            .insert(client_id, ProvisionStatus::Ready);
                        Ok(ProvisionOutcome {
                            client_id,
                            layer_path,
                        })
                    }
                    Err(err) => {
                        let reason = err.to_string();
                        error!(client_id, error = %reason, "provisioning worker failed");
                        worker_statuses.lock().insert(
                            client_id,
                            ProvisionStatus::Failed {
                                reason: reason.clone(),
                            },
                        );
                        Err(reason)
                    }
                };

                on_complete(client_id, outcome);
            }
        });

        Self {
            tx,
            statuses,
            worker: Some(worker),
        }
    }

    /// Enqueues a client provisioning job and marks its status as `Pending`.
    pub fn enqueue(&self, req: ProvisionRequest) -> Result<(), ProvisionError> {
        let client_id = req.client_id;
        {
            let mut guard = self.statuses.lock();
            guard.insert(client_id, ProvisionStatus::Pending);
        }

        if self.tx.send(WorkerMsg::Job(req)).is_err() {
            let mut guard = self.statuses.lock();
            guard.insert(
                client_id,
                ProvisionStatus::Failed {
                    reason: "provision worker queue is closed".into(),
                },
            );
            return Err(ProvisionError::QueueClosed);
        }

        Ok(())
    }

    /// Returns the current provisioning status for `client_id`, if tracked.
    #[must_use]
    pub fn status(&self, client_id: i64) -> Option<ProvisionStatus> {
        self.statuses.lock().get(&client_id).cloned()
    }

    /// Returns a snapshot of all tracked provisioning statuses.
    #[must_use]
    pub fn all_statuses(&self) -> HashMap<i64, ProvisionStatus> {
        self.statuses.lock().clone()
    }
}

impl Drop for ProvisionQueue {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkerMsg::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inject::DEFAULT_VOLUME_TIMEOUT;
    use ictd_common::ClientName;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn sample_request(client_id: i64) -> ProvisionRequest {
        ProvisionRequest {
            client_id,
            client_name: ClientName::parse(&format!("LAB1-PC{client_id:02}")).unwrap(),
            parent_vhdx: PathBuf::from(r"D:\ICTDiskless\images\win11\v001.vhdx"),
            layer_path: PathBuf::from(format!(
                r"D:\ICTDiskless\clients\{client_id:04}\layer-win11-v001.vhdx"
            )),
            old_layer_path: None,
            server_ip: "192.168.100.1".into(),
            http_port: 8080,
            agent_token: "tok".into(),
            volume_timeout: DEFAULT_VOLUME_TIMEOUT,
        }
    }

    #[test]
    fn serializes_jobs_updates_status_and_invokes_callback() {
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let completed = Arc::new(Mutex::new(Vec::new()));

        let active_clone = Arc::clone(&active);
        let max_clone = Arc::clone(&max_active);
        let completed_clone = Arc::clone(&completed);

        let queue = ProvisionQueue::spawn_with_runner(
            Arc::new(move |client_id, res| {
                completed_clone.lock().push((client_id, res));
            }),
            Box::new(move |req, on_step| {
                let prev = active_clone.fetch_add(1, Ordering::SeqCst);
                max_clone.fetch_max(prev + 1, Ordering::SeqCst);
                on_step("working");
                std::thread::sleep(Duration::from_millis(20));
                active_clone.fetch_sub(1, Ordering::SeqCst);
                if req.client_id == 2 {
                    return Err(ProvisionError::NoWindowsVolume);
                }
                Ok(req.layer_path.clone())
            }),
        );

        queue.enqueue(sample_request(1)).unwrap();
        queue.enqueue(sample_request(2)).unwrap();
        queue.enqueue(sample_request(3)).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while completed.lock().len() < 3 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }

        let results = completed.lock().clone();
        assert_eq!(results.len(), 3);
        assert_eq!(max_active.load(Ordering::SeqCst), 1);

        assert_eq!(queue.status(1), Some(ProvisionStatus::Ready));
        assert!(matches!(
            queue.status(2),
            Some(ProvisionStatus::Failed { .. })
        ));
        assert_eq!(queue.status(3), Some(ProvisionStatus::Ready));
        assert_eq!(queue.all_statuses().len(), 3);
    }
}
