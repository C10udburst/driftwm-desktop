//! One desktop entry — a file, a folder, or a `.desktop` launcher — as the icon window
//! and every menu action need to see it.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::model::entry::{self, Launcher};
use crate::model::mime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ItemKind {
    Directory,
    Launcher,
    File,
}

impl ItemKind {
    pub fn id(self) -> &'static str {
        match self {
            ItemKind::Directory => "dir",
            ItemKind::Launcher => "launcher",
            ItemKind::File => "file",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DesktopItem {
    /// File name inside the desktop dir — the key in the state file, and the window
    /// title we resolve driftwm window ids from (§8: ids are never durable).
    pub name: String,
    pub path: PathBuf,
    pub kind: ItemKind,
    /// What the label shows: the launcher's `Name=`, else the file name.
    pub display_name: String,
    pub mime: String,
    /// Best-first themed icon names; the UI walks them until one resolves (D8).
    pub icon_candidates: Vec<String>,
    pub launcher: Option<Launcher>,
    /// For the inotify diff: a changed mtime means "reload this window".
    pub mtime: Option<SystemTime>,
}

impl DesktopItem {
    /// Read one path. Never fails: an unreadable `.desktop` degrades to a plain file
    /// icon, because one broken launcher must not cost the user their desktop.
    pub fn scan(path: &Path, lang: &str) -> Self {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let is_dir = path.is_dir();
        let launcher = if !is_dir && name.ends_with(".desktop") {
            entry::load(path, lang).ok()
        } else {
            None
        };
        let kind = if is_dir {
            ItemKind::Directory
        } else if launcher.is_some() {
            ItemKind::Launcher
        } else {
            ItemKind::File
        };
        let mime = mime::mime_of(path, is_dir);
        let icon_candidates = match (&launcher, kind) {
            (Some(l), _) => mime::launcher_candidates(l.icon.as_deref()),
            _ => mime::icon_candidates(&mime),
        };
        let display_name = launcher
            .as_ref()
            .map(|l| l.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| strip_desktop_suffix(&name));
        Self {
            name,
            path: path.to_path_buf(),
            kind,
            display_name,
            mime,
            icon_candidates,
            launcher,
            mtime: std::fs::metadata(path).and_then(|m| m.modified()).ok(),
        }
    }

    /// The `gtk::Window` title: exactly the file name, so a window maps back to an item
    /// with no parsing and no ambiguity inside one desktop dir.
    pub fn title(&self) -> &str {
        &self.name
    }

    /// The `.desktop` suffix is noise on a label; everything else keeps its extension,
    /// because users recognise `report.pdf` by it.
    pub fn label(&self) -> &str {
        &self.display_name
    }

    /// True when a change to `other` means this item's window has to be rebuilt.
    pub(crate) fn same_face_pub(&self, other: &DesktopItem) -> bool {
        self.kind == other.kind
            && self.display_name == other.display_name
            && self.mime == other.mime
            && self.icon_candidates == other.icon_candidates
            && self.mtime == other.mtime
            && self.launcher == other.launcher
    }
}

fn strip_desktop_suffix(name: &str) -> String {
    name.strip_suffix(".desktop").unwrap_or(name).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(dir: &Path) -> PathBuf {
        let p = dir.join("driftwm-docs.desktop");
        std::fs::write(
            &p,
            "[Desktop Entry]\nType=Application\nName=DriftWM Docs\nIcon=text-html\nExec=xdg-open https://example.org\n",
        )
        .unwrap();
        p
    }

    #[test]
    fn a_launcher_takes_its_name_and_icon_from_the_entry() {
        let dir = std::env::temp_dir().join(format!("dw-item-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = fixture(&dir);
        let it = DesktopItem::scan(&p, "en");
        assert_eq!(it.kind, ItemKind::Launcher);
        assert_eq!(it.name, "driftwm-docs.desktop");
        assert_eq!(it.title(), "driftwm-docs.desktop");
        assert_eq!(it.label(), "DriftWM Docs");
        assert_eq!(it.icon_candidates[0], "text-html");
        assert_eq!(it.launcher.as_ref().unwrap().argv[0], "xdg-open");
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn a_plain_file_uses_the_mime_chain_and_keeps_its_extension() {
        let dir = std::env::temp_dir().join(format!("dw-item-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("notes.txt");
        std::fs::write(&p, "hi").unwrap();
        let it = DesktopItem::scan(&p, "en");
        assert_eq!(it.kind, ItemKind::File);
        assert_eq!(it.label(), "notes.txt");
        assert!(it.launcher.is_none());
        assert!(it.icon_candidates.iter().any(|n| n == "text-x-generic"));
        std::fs::remove_file(&p).unwrap();
    }

    #[test]
    fn a_broken_desktop_file_is_still_an_item() {
        let dir = std::env::temp_dir().join(format!("dw-item-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("broken.desktop");
        std::fs::write(&p, "this is not a key file at all").unwrap();
        let it = DesktopItem::scan(&p, "en");
        assert_eq!(
            it.kind,
            ItemKind::File,
            "unparseable: no launcher, no crash"
        );
        assert_eq!(it.label(), "broken");
        std::fs::remove_file(&p).unwrap();
    }
}
