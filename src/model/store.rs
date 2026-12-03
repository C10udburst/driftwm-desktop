//! Scanning the desktop dir and diffing two scans — the whole of what inotify feeds
//! into the UI (`manager.py:scan_items` + `on_directory_changed`, in pure Rust).

use std::collections::BTreeMap;
use std::path::Path;

use crate::model::item::{DesktopItem, ItemKind};

/// Everything in `dir` that earns an icon. Dotfiles are skipped unless `show_hidden`,
/// like every other desktop; sockets and fifos never do.
pub fn scan(dir: &Path, show_hidden: bool, lang: &str) -> Vec<DesktopItem> {
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(dir = %dir.display(), "desktop dir unreadable: {e}");
            return Vec::new();
        }
    };
    let mut items: Vec<DesktopItem> = read
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| show_hidden || !file_name(p).starts_with('.'))
        .filter(|p| {
            std::fs::metadata(p)
                .map(|m| m.is_file() || m.is_dir())
                .unwrap_or(false)
        })
        .map(|p| DesktopItem::scan(&p, lang))
        .collect();
    // Folders first, then case-insensitively by name: the order the grid fills in.
    items.sort_by(|a, b| {
        let rank = |i: &DesktopItem| match i.kind {
            ItemKind::Directory => 0u8,
            ItemKind::Launcher => 1,
            ItemKind::File => 2,
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    items
}

/// What one scan owes the next: windows to create, close, and rebuild.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Same name, different face (mtime, `.desktop` contents, kind).
    pub changed: Vec<String>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }
}

/// Compare two scans by name. `changed` needs the new items to carry the new face, so
/// this takes both sides as maps.
pub fn diff(old: &BTreeMap<String, DesktopItem>, new: &BTreeMap<String, DesktopItem>) -> Diff {
    let mut d = Diff::default();
    for (name, item) in new {
        match old.get(name) {
            None => d.added.push(name.clone()),
            Some(prev) if !prev.same_face_pub(item) => d.changed.push(name.clone()),
            Some(_) => {}
        }
    }
    for name in old.keys() {
        if !new.contains_key(name) {
            d.removed.push(name.clone());
        }
    }
    d
}

pub fn index(items: &[DesktopItem]) -> BTreeMap<String, DesktopItem> {
    items.iter().map(|i| (i.name.clone(), i.clone())).collect()
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dw-scan-{}-{tag}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn dotfiles_follow_show_hidden() {
        let dir = sandbox("hidden");
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        std::fs::create_dir(dir.join(".hidden-dir")).unwrap();
        let visible = scan(&dir, false, "en");
        assert_eq!(
            visible.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
            vec!["notes.txt"]
        );
        let all = scan(&dir, true, "en");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, ".hidden-dir", "folders sort first");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn order_is_folders_then_names_case_insensitively() {
        let dir = sandbox("order");
        for n in ["banana.txt", "Apple.txt", "zeta.desktop"] {
            std::fs::write(dir.join(n), "").unwrap();
        }
        for d in ["projects", "Mango"] {
            std::fs::create_dir(dir.join(d)).unwrap();
        }
        let got: Vec<String> = scan(&dir, false, "en")
            .into_iter()
            .map(|i| i.name)
            .collect();
        assert_eq!(
            got,
            vec![
                "Mango",
                "projects",
                "zeta.desktop",
                "Apple.txt",
                "banana.txt"
            ]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unreadable_dir_scans_empty() {
        assert!(scan(Path::new("/definitely/not/a/desktop/dir"), true, "en").is_empty());
    }

    #[test]
    fn diff_reports_added_removed_and_changed() {
        let dir = sandbox("diff");
        std::fs::write(dir.join("a.txt"), "one").unwrap();
        std::fs::write(dir.join("b.txt"), "one").unwrap();
        std::fs::write(dir.join("c.txt"), "one").unwrap();
        let before = index(&scan(&dir, false, "en"));

        std::fs::remove_file(dir.join("c.txt")).unwrap();
        std::fs::write(dir.join("new.txt"), "new").unwrap();
        // `a.txt` rewritten: same name, new mtime, so its window must reload.
        std::fs::write(dir.join("a.txt"), "two and longer").unwrap();
        let after = index(&scan(&dir, false, "en"));

        let d = diff(&before, &after);
        assert_eq!(d.added, vec!["new.txt".to_string()]);
        assert_eq!(d.removed, vec!["c.txt".to_string()]);
        assert_eq!(
            d.changed,
            vec!["a.txt".to_string()],
            "rewritten file changed: {d:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unchanged_scan_diffs_to_nothing() {
        let dir = sandbox("stable");
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        std::fs::create_dir(dir.join("d")).unwrap();
        let a = index(&scan(&dir, false, "en"));
        let b = index(&scan(&dir, false, "en"));
        assert!(diff(&a, &b).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
