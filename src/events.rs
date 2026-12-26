//! Events from background work (library scans, jobs) to the interface.
//!
//! Workers push events here; the interface drains them once per frame. A waker (set by the
//! interface) asks for a repaint, so nothing has to poll while the app is idle.

use crate::jobs::Job;
use crate::library::ScanReport;
use parking_lot::Mutex;

pub enum Event {
    /// The library snapshot was rebuilt.
    LibraryUpdated,
    /// Only songs' stats changed in the snapshot.
    StatsUpdated,
    /// A scan started (true) or ended (false).
    ScanState(bool),
    /// Songs whose details were read so far, of how many.
    ScanProgress { done: usize, total: usize },
    /// What a scan found that changed.
    ScanReport(ScanReport),
    Toast { error: bool, message: String },
    /// Every job, as it is now.
    JobsUpdated(Vec<Job>),
}

type Waker = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub struct Events {
    queue: Mutex<Vec<Event>>,
    waker: Mutex<Option<Waker>>,
}

impl Events {
    pub fn emit(&self, event: Event) {
        self.queue.lock().push(event);
        self.wake();
    }

    pub fn set_waker(&self, wake: impl Fn() + Send + Sync + 'static) {
        *self.waker.lock() = Some(Box::new(wake));
    }

    pub fn wake(&self) {
        if let Some(wake) = &*self.waker.lock() {
            wake();
        }
    }

    pub fn drain(&self) -> Vec<Event> {
        std::mem::take(&mut *self.queue.lock())
    }
}
