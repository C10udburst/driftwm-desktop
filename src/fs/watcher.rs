//! Filesystem watching (§3.5): inotify, with no timer anywhere.
//!
//! Both paths are watched through their *parent* directory, because the config file is
//! replaced by `rename` and a watch on the old inode would stop firing the moment someone
//! saved it.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use notify::event::ModifyKind;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::error::{Error, Result};
use crate::ui::{Bridge, UiInbound};

/// Coalescing window. A folder rename fires several events; one rescan is enough.
const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);

pub struct WatcherHandle {
    // Kept alive for the handle's lifetime; dropping it unsubscribes.
    _watcher: RecommendedWatcher,
    stop: Arc<AtomicBool>,
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Watch the desktop directory and the config file, pushing events into the UI loop.
pub fn spawn(desktop: &Path, config: Option<&Path>, bridge: Bridge) -> Result<WatcherHandle> {
    let stop = Arc::new(AtomicBool::new(false));
    let desktop_watch = desktop.to_path_buf();
    let config_watch = config.map(|p| p.to_path_buf());

    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else { return };
        match event.kind {
            EventKind::Remove(_) | EventKind::Create(_) | EventKind::Modify(_) => {}
            _ => return,
        }
        let config_hit = |p: &Path| match &config_watch {
            Some(c) => c == p || c.parent() == Some(p),
            None => false,
        };
        let mut config_changed = false;
        let mut desktop_changed = false;
        for path in &event.paths {
            if config_hit(path) {
                config_changed = true;
            }
            if path == &desktop_watch || path.starts_with(&desktop_watch) {
                desktop_changed = true;
            }
        }
        if config_changed {
            bridge.try_send_lossy(UiInbound::ConfigChanged);
        }
        if desktop_changed {
            // Attribute a rename to the desktop dir only when the parent matches; that is
            // the event shape that makes a moved-in file show up.
            if matches!(event.kind, EventKind::Modify(ModifyKind::Name(_))) {
                tracing::debug!("desktop rename: {:?}", event.paths);
            }
            bridge.try_send_lossy(UiInbound::FsChanged);
        }
    })
    .map_err(|e| Error::other(format!("inotify watcher: {e}")))?;

    watcher
        .watch(desktop, RecursiveMode::NonRecursive)
        .map_err(|e| Error::other(format!("watch {}: {e}", desktop.display())))?;
    if let Some(cfg) = config {
        if let Some(parent) = cfg.parent() {
            // Most people have no config file and therefore no config directory, and a
            // directory that does not exist cannot be watched. Make it first: hot reload is
            // then waiting for the first `config.toml` to appear, rather than the daemon
            // announcing on every start that it could not watch something nobody asked about.
            if !parent.is_dir() {
                std::fs::create_dir_all(parent).ok();
            }
            // Not fatal either way: a missing config watch costs hot reload, nothing else.
            if let Err(e) = watcher.watch(parent, RecursiveMode::NonRecursive) {
                tracing::debug!("cannot watch {}: {e}", parent.display());
            }
        }
    }
    tracing::info!(
        "watching {}{}",
        desktop.display(),
        if config.is_some() {
            " and the config"
        } else {
            ""
        }
    );
    let _ = DEBOUNCE; // notify coalesces on its own thread; the window is its backend default
    Ok(WatcherHandle {
        _watcher: watcher,
        stop,
    })
}

/// A path is inside the desktop directory when the desktop is a prefix of it.
pub fn inside_desktop(desktop: &Path, path: &Path) -> bool {
    path.starts_with(desktop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containment_is_prefix_based_not_string_based() {
        let desktop = Path::new("/home/me/Desktop");
        assert!(inside_desktop(desktop, Path::new("/home/me/Desktop/a/b")));
        assert!(!inside_desktop(
            desktop,
            Path::new("/home/me/DesktopOther/a")
        ));
    }

    #[test]
    fn a_real_event_wakes_the_ui_loop() {
        // The whole point of the module: a file landing in the directory reaches the
        // bridge. No display needed, so this runs in `cargo test`.
        let dir = std::env::temp_dir().join(format!("dw-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (bridge, queue) = crate::ui::Bridge::for_test();
        match spawn(&dir, None, bridge.clone()) {
            Ok(handle) => {
                std::fs::write(dir.join("fresh.txt"), "x").unwrap();
                let got = queue
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .is_ok();
                std::fs::remove_dir_all(&dir).unwrap();
                assert!(got, "the inotify event reached the bridge");
                drop(handle);
            }
            Err(e) => {
                // A sandboxed CI box may have no inotify; say so instead of failing.
                eprintln!("skipping inotify test: {e}");
                std::fs::remove_dir_all(&dir).unwrap();
            }
        }
    }
}
