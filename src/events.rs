//! Events from background work (library scans, jobs) to the interface.
//!
//! Workers push events here; the interface drains them once per frame. A waker (set by the
//! interface) asks for a repaint, so nothing has to poll while the app is idle.

use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;

type Waker = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub struct Events {
    queue: Mutex<Vec<(String, Value)>>,
    waker: Mutex<Option<Waker>>,
}

impl Events {
    pub fn emit<S: Serialize>(&self, event: &str, payload: S) {
        let value = serde_json::to_value(payload).unwrap_or(Value::Null);
        self.queue.lock().push((event.to_string(), value));
        if let Some(wake) = &*self.waker.lock() {
            wake();
        }
    }

    pub fn set_waker(&self, wake: impl Fn() + Send + Sync + 'static) {
        *self.waker.lock() = Some(Box::new(wake));
    }

    pub fn wake(&self) {
        if let Some(wake) = &*self.waker.lock() {
            wake();
        }
    }

    pub fn drain(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.queue.lock())
    }
}
