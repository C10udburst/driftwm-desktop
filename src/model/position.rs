//! The state file: schema v2, nothing else (§11).
//!
//! Widgets never enter driftwm's session store, so this file is the only durability
//! layer icon positions have. An unrecognised or missing file is not a failure: the
//! store starts empty (logged at `info`) and the grid rebuilds positions on first run.
//! Unknown keys — ours from a future version, or anyone else's — survive a round trip,
//! so a downgrade loses nothing it did not already ignore.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Error, Result};
use crate::model::grid::Point;
use crate::model::size::IconSize;

pub const VERSION: u32 = 2;

/// One item's stored placement: the frame centre, and nothing else.
///
/// The window's size used to be stored alongside it, for one reason — keeping the top
/// edge still when an item's window changes height. That number is a measurement of the
/// icon preset and the label text, it is recomputed on every layout pass anyway, and the
/// last size we asked for is already in memory; persisting it only made the state file
/// describe things the program can work out, and made every relayout a rewrite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredItem {
    pub x: i32,
    pub y: i32,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl StoredItem {
    pub fn new(point: Point) -> Self {
        Self {
            x: point.0,
            y: point.1,
            extra: Map::new(),
        }
    }

    pub fn point(&self) -> Point {
        (self.x, self.y)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionStore {
    pub version: u32,
    pub desktop_dir: PathBuf,
    /// `[desktop] icon_size`, remembered so a restart keeps the preset before the
    /// first snapshot arrives.
    pub default_size: IconSize,
    /// Per-item overrides; absent means `default_size`.
    pub sizes: BTreeMap<String, IconSize>,
    pub items: BTreeMap<String, StoredItem>,
    /// Per-item visibility — the show/hide feature.
    pub hidden_items: BTreeSet<String>,
    /// The dotfile policy, once the person has toggled it on the desktop. `[desktop]
    /// show_hidden` is the default and this is the override: a row labelled "Show Hidden
    /// Files" has to survive a restart, and a choice the person made is exactly what this
    /// file is for. `None` means they never touched it, so the config still answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_hidden: Option<bool>,
    pub saved_at: i64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for PositionStore {
    fn default() -> Self {
        Self {
            version: VERSION,
            desktop_dir: PathBuf::new(),
            default_size: IconSize::Md,
            sizes: BTreeMap::new(),
            items: BTreeMap::new(),
            hidden_items: BTreeSet::new(),
            show_hidden: None,
            saved_at: 0,
            extra: Map::new(),
        }
    }
}

impl PositionStore {
    /// Read the store. Any problem degrades to an empty store with one log line —
    /// acceptance criterion 4 ("a corrupt state file degrades to fresh grid, no crash").
    pub fn load(path: &Path) -> Self {
        match Self::try_load(path) {
            Ok(Some(store)) => store,
            Ok(None) => {
                tracing::info!(path = %path.display(), "no state file; starting from the grid");
                Self::default()
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), "unreadable state file ({e}); starting from the grid");
                Self::default()
            }
        }
    }

    /// `Ok(None)` when the file does not exist.
    pub fn try_load(path: &Path) -> Result<Option<PositionStore>> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::io("read state file", e)),
        };
        let value: Value = serde_json::from_str(&text).map_err(|source| Error::Json {
            path: path.to_path_buf(),
            source,
        })?;
        let found = value.get("version").and_then(Value::as_u64);
        match found {
            Some(v) if v == VERSION as u64 => {}
            Some(other) => {
                return Err(Error::other(format!(
                    "state file is schema v{other}, this build writes v{VERSION}"
                )))
            }
            None => return Err(Error::other("state file has no `version`")),
        }
        let store: PositionStore = serde_json::from_value(value).map_err(|source| Error::Json {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(Some(Self::strip_legacy(store)))
    }

    /// Drop the keys this build no longer has fields for.
    ///
    /// Unknown keys are kept on purpose, so that a state file written by a newer build
    /// survives a downgrade — which also means a file written by an *older* build keeps
    /// the fields this one deleted, and the flattened `extra` map would carry them straight
    /// back out. Per-item `w`/`h` and the `launches` counters are measurements and tallies,
    /// so they are the two things worth evicting rather than faithfully preserving.
    fn strip_legacy(mut store: PositionStore) -> PositionStore {
        store.extra.remove("launches");
        for item in store.items.values_mut() {
            item.extra.remove("w");
            item.extra.remove("h");
        }
        store
    }

    /// Atomic: temp file in the same directory, then rename.
    pub fn save(&self, path: &Path) -> Result<()> {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(dir) = dir {
            std::fs::create_dir_all(dir).map_err(|e| Error::io("create state dir", e))?;
        }
        let tmp = temp_path(path);
        // Compact: this file is machine-readable state, not something to read over a
        // shoulder, and pretty-printing it doubled its size for nothing.
        let json = serde_json::to_string(self).map_err(|source| Error::Json {
            path: path.to_path_buf(),
            source,
        })?;
        let mut written =
            std::fs::File::create(&tmp).map_err(|e| Error::io("create state tmp", e))?;
        std::io::Write::write_all(&mut written, json.as_bytes())
            .map_err(|e| Error::io("write state tmp", e))?;
        written
            .sync_all()
            .map_err(|e| Error::io("sync state tmp", e))?;
        drop(written);
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            Error::io("replace state file", e)
        })?;
        Ok(())
    }

    pub fn position(&self, name: &str) -> Option<Point> {
        self.items.get(name).map(StoredItem::point)
    }

    pub fn set_position(&mut self, name: &str, point: Point) {
        match self.items.get_mut(name) {
            Some(item) => {
                item.x = point.0;
                item.y = point.1;
            }
            None => {
                self.items.insert(name.to_string(), StoredItem::new(point));
            }
        }
    }

    pub fn forget(&mut self, name: &str) {
        self.items.remove(name);
        self.sizes.remove(name);
        self.hidden_items.remove(name);
    }

    /// The preset in force for one item: its override, else the default.
    pub fn icon_size(&self, name: &str) -> IconSize {
        self.sizes.get(name).copied().unwrap_or(self.default_size)
    }

    /// The desktop's own default, chosen from the icon-size menu. Per-item overrides that
    /// happen to equal the new default are dropped: they no longer say anything.
    pub fn set_default_size(&mut self, size: IconSize) {
        self.default_size = size;
        self.sizes.retain(|_, v| *v != size);
    }

    /// Record an override; one equal to the default is dropped rather than stored, so
    /// the file stays small and "no override" stays distinguishable.
    pub fn set_icon_size(&mut self, name: &str, size: IconSize) {
        if size == self.default_size {
            self.sizes.remove(name);
        } else {
            self.sizes.insert(name.to_string(), size);
        }
    }

    pub fn is_hidden(&self, name: &str) -> bool {
        self.hidden_items.contains(name)
    }

    /// Remember the dotfile choice. `Some` is what the person asked for; `None` hands the
    /// question back to `[desktop] show_hidden`.
    pub fn set_show_hidden(&mut self, show: bool) {
        self.show_hidden = Some(show);
    }

    pub fn set_hidden(&mut self, name: &str, hidden: bool) {
        if hidden {
            self.hidden_items.insert(name.to_string());
        } else {
            self.hidden_items.remove(name);
        }
    }

    pub fn mark_saved_now(&mut self) {
        self.saved_at = now_unix();
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `name.json` → `.name.json.<pid>.<seq>.tmp` in the same directory, so the rename
/// never crosses a filesystem and a crash leaves a dot-file, not a truncated store.
fn temp_path(path: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let file = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "state.json".to_string());
    let tmp = format!(
        ".{file}.{}.{:06}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .join(tmp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "driftwm-desktop-test-{}-{name}.json",
            std::process::id()
        ));
        p
    }

    #[test]
    fn missing_file_is_an_empty_store() {
        let path = tmp("absent");
        let _ = std::fs::remove_file(&path);
        assert!(PositionStore::try_load(&path).unwrap().is_none());
        assert_eq!(PositionStore::load(&path), PositionStore::default());
    }

    #[test]
    fn corrupt_and_foreign_version_files_degrade_to_empty() {
        for body in [
            "not json at all",
            r#"{"items": {"a": [1,2]}}"#,
            r#"{"version": 1, "a": [1,2]}"#,
            "",
        ] {
            let path = tmp("corrupt");
            std::fs::write(&path, body).unwrap();
            assert_eq!(
                PositionStore::load(&path),
                PositionStore::default(),
                "{body:?}"
            );
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn round_trip_keeps_positions_icon_sizes_and_hidden() {
        let path = tmp("roundtrip");
        let mut s = PositionStore {
            desktop_dir: PathBuf::from("/home/me/Desktop"),
            default_size: IconSize::Lg,
            ..Default::default()
        };
        s.set_position("report.pdf", (-280, 120));
        s.set_position("notes.txt", (0, 0));
        s.set_icon_size("report.pdf", IconSize::Xl);
        s.set_icon_size("notes.txt", IconSize::Lg); // equal to default: not stored
        s.set_hidden("archive", true);
        s.mark_saved_now();
        s.save(&path).unwrap();

        let back = PositionStore::try_load(&path).unwrap().unwrap();
        assert_eq!(back, s);
        assert_eq!(back.position("report.pdf"), Some((-280, 120)));
        assert_eq!(back.icon_size("report.pdf"), IconSize::Xl);
        assert_eq!(back.icon_size("notes.txt"), IconSize::Lg);
        assert!(!back.sizes.contains_key("notes.txt"));
        assert!(back.is_hidden("archive"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unknown_keys_survive_a_round_trip() {
        let path = tmp("unknown-keys");
        std::fs::write(
            &path,
            r#"{
  "version": 2,
  "desktop_dir": "/Desktop",
  "default_size": "md",
  "sizes": {},
  "items": { "a.txt": { "x": 1, "y": 2, "w": 3, "h": 4, "monitor": "DP-1" } },
  "hidden_items": [],
  "launches": {},
  "saved_at": 10,
  "future_field": { "nested": true }
}"#,
        )
        .unwrap();
        let mut s = PositionStore::try_load(&path).unwrap().unwrap();
        s.set_position("b.txt", (5, 6));
        s.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["future_field"]["nested"], Value::Bool(true));
        assert_eq!(v["items"]["a.txt"]["monitor"], "DP-1");
        assert!(v["items"].get("b.txt").is_some());

        // Measured sizes and launch tallies are the exception: kept by a newer build,
        // evicted by this one, because the state file is where things we chose are, not
        // where things we could work out are.
        assert_eq!(v["items"]["a.txt"].get("w"), None);
        assert_eq!(v["items"]["a.txt"].get("h"), None);
        assert_eq!(v.get("launches"), None);
        // And it is written without whitespace, because nobody reads it by eye.
        assert!(
            !text.contains("\n  \""),
            "the state file must not be pretty-printed: {text}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_is_atomic_and_leaves_no_temp_files() {
        let path = tmp("atomic");
        let _ = std::fs::remove_file(&path);
        let mut s = PositionStore::default();
        for i in 0..50 {
            s.set_position(&format!("f{i}"), (i, -i));
            s.save(&path).unwrap();
        }
        let dir = path.parent().unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("driftwm-desktop-test") && n.ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        assert_eq!(PositionStore::load(&path).items.len(), 50);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn forget_clears_position_size_and_visibility() {
        let mut s = PositionStore::default();
        s.set_position("a", (1, 1));
        s.set_icon_size("a", IconSize::Xl);
        s.set_hidden("a", true);
        s.forget("a");
        assert!(s.position("a").is_none() && !s.is_hidden("a") && s.sizes.is_empty());
    }
}
