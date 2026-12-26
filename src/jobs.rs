//! Background jobs (downloads, conversions, batch edits) with progress reporting.

use crate::events::{Event, Events};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: u64,
    pub title: String,
    pub status: JobStatus,
    pub progress: f64,
    pub message: String,
    /// The file it made, for "Show in folder".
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
    /// For one step of a batch: its share of the progress bar and a prefix for its messages.
    part: Option<(f64, f64, Arc<str>)>,
}

impl JobHandle {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// A handle for one step of a batch job: its progress fills `from..to` of the bar and its
    /// messages start with `prefix` ("3/20 · Downloading… 40%").
    pub fn part(&self, from: f64, to: f64, prefix: &str) -> JobHandle {
        JobHandle { id: self.id, cancel: self.cancel.clone(), part: Some((from, to, prefix.into())) }
    }
}

impl Jobs {
    pub fn new(events: Arc<Events>) -> Self {
        Self { events, inner: Mutex::new(Inner { jobs: Vec::new(), next_id: 1, cancels: HashMap::new(), last_emit: HashMap::new() }) }
    }

    pub fn start(&self, title: &str) -> JobHandle {
        let cancel = Arc::new(AtomicBool::new(false));
        let id = {
            let mut g = self.inner.lock();
            let id = g.next_id;
            g.next_id += 1;
            g.jobs.push(Job {
                id,
                title: title.into(),
                status: JobStatus::Running,
                progress: 0.0,
                message: "Starting…".into(),
                result_path: None,
            });
            // Keep the list short: drop the oldest finished jobs.
            while g.jobs.len() > 40 {
                if let Some(pos) = g.jobs.iter().position(|j| j.status != JobStatus::Running) {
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
        JobHandle { id, cancel, part: None }
    }

    fn update(&self, id: u64, force: bool, f: impl FnOnce(&mut Job)) {
        let should_emit = {
            let mut g = self.inner.lock();
            if let Some(job) = g.jobs.iter_mut().find(|j| j.id == id) {
                f(job);
            }
            let now = Instant::now();
            let due = g.last_emit.get(&id).is_none_or(|t| now.duration_since(*t) > Duration::from_millis(150));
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
        let mut message = message.into();
        let mut progress = progress;
        if let Some((from, to, prefix)) = &h.part {
            progress = from + progress.clamp(0.0, 1.0) * (to - from);
            message = format!("{prefix} · {message}");
        }
        self.update(h.id, false, |j| {
            j.progress = progress.clamp(0.0, 1.0);
            j.message = message;
        });
    }

    pub fn done(&self, h: &JobHandle, message: impl Into<String>, result_path: Option<String>) {
        let message = message.into();
        self.update(h.id, true, |j| {
            j.status = JobStatus::Done;
            j.progress = 1.0;
            j.message = message;
            j.result_path = result_path;
        });
    }

    pub fn fail(&self, h: &JobHandle, error: impl Into<String>) {
        let error = error.into();
        let cancelled = h.cancelled();
        self.update(h.id, true, |j| {
            j.status = if cancelled { JobStatus::Cancelled } else { JobStatus::Failed };
            j.message = if cancelled { "Cancelled".into() } else { error };
        });
    }

    pub fn cancel(&self, id: u64) {
        if let Some(flag) = self.inner.lock().cancels.get(&id) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub fn clear_finished(&self) {
        {
            let mut g = self.inner.lock();
            g.jobs.retain(|j| j.status == JobStatus::Running);
            let running: Vec<u64> = g.jobs.iter().map(|j| j.id).collect();
            g.cancels.retain(|id, _| running.contains(id));
            g.last_emit.retain(|id, _| running.contains(id));
        }
        self.emit();
    }

    pub fn list(&self) -> Vec<Job> {
        self.inner.lock().jobs.clone()
    }

    fn emit(&self) {
        self.events.emit(Event::JobsUpdated(self.list()));
    }
}
