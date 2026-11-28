//! Background jobs (downloads, conversions, batch edits) with progress reporting.

use crate::util;
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use crate::events::Events;

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: u64,
    /// "download" | "convert" | "tags"
    pub kind: String,
    pub title: String,
    /// "running" | "done" | "error" | "cancelled"
    pub status: String,
    pub progress: f64,
    pub message: String,
    pub created_at: i64,
    pub result_path: Option<String>,
}

struct Inner {
    jobs: Vec<Job>,
    next_id: u64,
    cancels: HashMap<u64, Arc<AtomicBool>>,
    last_emit: HashMap<u64, Instant>,
}

pub struct Jobs {
    events: Arc<Events>,
    inner: Mutex<Inner>,
}

/// Handle a worker uses to report on its job.
#[derive(Clone)]
pub struct JobHandle {
    pub id: u64,
    pub cancel: Arc<AtomicBool>,
}

impl JobHandle {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

impl Jobs {
    pub fn new(events: Arc<Events>) -> Self {
        Self { events, inner: Mutex::new(Inner { jobs: Vec::new(), next_id: 1, cancels: HashMap::new(), last_emit: HashMap::new() }) }
    }

    pub fn start(&self, kind: &str, title: &str) -> JobHandle {
        let cancel = Arc::new(AtomicBool::new(false));
        let id = {
            let mut g = self.inner.lock();
            let id = g.next_id;
            g.next_id += 1;
            g.jobs.push(Job {
                id,
                kind: kind.into(),
                title: title.into(),
                status: "running".into(),
                progress: 0.0,
                message: "Starting…".into(),
                created_at: util::now(),
                result_path: None,
            });
            // Keep the list short: drop the oldest finished jobs.
            while g.jobs.len() > 40 {
                if let Some(pos) = g.jobs.iter().position(|j| j.status != "running") {
                    let old = g.jobs.remove(pos);
                    g.cancels.remove(&old.id);
                    g.last_emit.remove(&old.id);
                } else {
                    break;
                }
            }
            g.cancels.insert(id, cancel.clone());
            id
        };
        self.emit();
        JobHandle { id, cancel }
    }

    fn update(&self, id: u64, force: bool, f: impl FnOnce(&mut Job)) {
        let should_emit = {
            let mut g = self.inner.lock();
            if let Some(job) = g.jobs.iter_mut().find(|j| j.id == id) {
                f(job);
            }
            let now = Instant::now();
            let due = g.last_emit.get(&id).map_or(true, |t| now.duration_since(*t) > Duration::from_millis(150));
            if force || due {
                g.last_emit.insert(id, now);
                true
            } else {
                false
            }
        };
        if should_emit {
            self.emit();
        }
    }

    pub fn progress(&self, h: &JobHandle, progress: f64, message: impl Into<String>) {
        let message = message.into();
        self.update(h.id, false, |j| {
            j.progress = progress.clamp(0.0, 1.0);
            j.message = message;
        });
    }

    pub fn done(&self, h: &JobHandle, message: impl Into<String>, result_path: Option<String>) {
        let message = message.into();
        self.update(h.id, true, |j| {
            j.status = "done".into();
            j.progress = 1.0;
            j.message = message;
            j.result_path = result_path;
        });
    }

    pub fn fail(&self, h: &JobHandle, error: impl Into<String>) {
        let error = error.into();
        let cancelled = h.cancelled();
        self.update(h.id, true, |j| {
            j.status = if cancelled { "cancelled".into() } else { "error".into() };
            j.message = if cancelled { "Cancelled".into() } else { error };
        });
    }

    pub fn cancel(&self, id: u64) {
        if let Some(flag) = self.inner.lock().cancels.get(&id) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub fn clear_finished(&self) {
        self.inner.lock().jobs.retain(|j| j.status == "running");
        self.emit();
    }

    pub fn list(&self) -> Vec<Job> {
        self.inner.lock().jobs.clone()
    }

    fn emit(&self) {
        let list = self.list();
        self.events.emit("jobs-updated", list);
    }
}
