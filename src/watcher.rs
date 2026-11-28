//! Watches library folders and folder playlists so the app updates the moment files are
//! added, removed or renamed (in Playr, Explorer, a file manager, a downloader…).

use crate::app_state::Core;
use crate::util;
use notify_debouncer_full::notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{new_debouncer, DebounceEventResult, Debouncer, RecommendedCache};
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

pub type FsWatcher = Debouncer<RecommendedWatcher, RecommendedCache>;

fn relevant(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if util::is_temp_name(&name) {
        return false;
    }
    let ext = util::ext_of(path);
    // Folders (no extension) matter too: a folder of songs may have been moved or deleted.
    ext.is_empty() || util::is_audio_ext(&ext)
}

/// (Re)starts watching every library folder and folder playlist.
pub fn restart(core: &Arc<Core>) {
    // Drop the old watcher first.
    core.watcher.lock().take();
    let weak: Weak<Core> = Arc::downgrade(core);
    let handler = move |res: DebounceEventResult| {
        let Ok(events) = res else { return };
        let interesting = events.iter().any(|e| {
            !matches!(e.event.kind, EventKind::Access(_)) && e.event.paths.iter().any(|p| relevant(p))
        });
        if interesting {
            if let Some(core) = weak.upgrade() {
                core.request_rescan();
            }
        }
    };
    let mut debouncer = match new_debouncer(Duration::from_millis(700), None, handler) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("file watching unavailable: {e}");
            return;
        }
    };
    for (root, recursive) in core.scan_roots() {
        let mode = if recursive { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
        if let Err(e) = debouncer.watch(&root, mode) {
            eprintln!("can't watch {}: {e}", root.display());
        }
    }
    *core.watcher.lock() = Some(debouncer);
}
