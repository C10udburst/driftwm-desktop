//! MIME types and the themed-icon candidate chain (D8).
//!
//! The metadata stack is GLib's own — `gtk4::gio::content_type_guess` and the icon names GLib
//! suggests for a content type — with per-family fallbacks appended so an icon theme
//! that lacks `model-stl` still paints something.

use std::path::Path;

use gtk4::gio::prelude::*;

/// `inode/directory` for a folder, GLib's guess otherwise. `None`/empty means unknown.
pub fn mime_of(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "inode/directory".to_string();
    }
    let (mime, _uncertain) = gtk4::gio::content_type_guess(Some(path), None);
    mime.to_string()
}

/// Candidate icon names, best first. Resolution against the live theme happens in
/// `ui::icon_window`; this list is pure and unit-testable.
pub fn icon_candidates(mime: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |name: Option<String>| {
        if let Some(n) = name {
            if !n.is_empty() && !out.contains(&n) {
                out.push(n);
            }
        }
    };

    if mime == "inode/directory" {
        push(Some("folder".into()));
        push(Some("inode-directory".into()));
        push(Some("text-x-generic".into()));
        return out;
    }

    // 1. The names GLib's content-type icon carries (usually 1–3).
    let icon = gtk4::gio::content_type_get_icon(mime);
    if let Some(themed) = icon.downcast_ref::<gtk4::gio::ThemedIcon>() {
        for n in themed.names() {
            push(Some(n.to_string()));
        }
    }

    // 2. The mime slug: `model/stl` → `model-stl`.
    push(Some(mime.replace('/', "-")));

    // 3. The generic category icon: `image-x-generic`, `text-x-generic`, …
    push(gtk4::gio::content_type_get_generic_icon_name(mime).map(|s| s.to_string()));

    // 4. Per-family fallbacks, then a catch-all, so the chain never ends empty.
    let family = mime.split('/').next().unwrap_or("");
    match family {
        "image" => push_all(&mut out, ["image-x-generic", "image"]),
        "video" => push_all(&mut out, ["video-x-generic", "video"]),
        "audio" => push_all(&mut out, ["audio-x-generic", "audio"]),
        "text" => push_all(&mut out, ["text-x-generic", "text-plain"]),
        "model" => push_all(&mut out, ["model-stl", "image-x-generic", "text-x-generic"]),
        "application"
            if ["compressed", "archive", "zip", "tar", "gzip", "xz", "7z"]
                .iter()
                .any(|t| mime.contains(t)) =>
        {
            push_all(
                &mut out,
                ["package-x-generic", "application-x-tar", "application-zip"],
            )
        }
        _ => {}
    }
    push_all(&mut out, ["text-x-generic"]);
    out
}

fn push_all(out: &mut Vec<String>, names: impl IntoIterator<Item = &'static str>) {
    for n in names {
        if !out.iter().any(|have| have == n) {
            out.push(n.to_string());
        }
    }
}

/// Icon-name chain for a `.desktop` launcher: its own `Icon=`, then the executable-ish
/// generics. Kept separate because a launcher's mime type says nothing about its icon.
pub fn launcher_candidates(entry_icon: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(i) = entry_icon {
        let i = i.trim();
        if !i.is_empty() {
            out.push(i.to_string());
        }
    }
    push_all(
        &mut out,
        ["application-x-desktop", "application-x-executable"],
    );
    out
}

/// `ThemedIcon` names of a content type, for the `open_with`/properties rows.
pub fn generic_icon_of(mime: &str) -> String {
    gtk4::gio::content_type_get_generic_icon_name(mime)
        .map(|s| s.to_string())
        .unwrap_or_else(|| "text-x-generic".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_lead_with_the_folder_icon() {
        let c = icon_candidates("inode/directory");
        assert_eq!(c.first().map(String::as_str), Some("folder"));
        assert!(c.iter().any(|n| n == "inode-directory"));
    }

    #[test]
    fn every_chain_ends_with_a_catch_all() {
        for mime in [
            "application/pdf",
            "model/stl",
            "video/mp4",
            "audio/flac",
            "text/plain",
            "image/png",
            "application/vnd.rar",
            "application/x-shellscript",
            "weird/nothing",
            "",
        ] {
            let c = icon_candidates(mime);
            assert!(c.iter().any(|n| n == "text-x-generic"), "{mime}: {c:?}");
            assert!(!c.is_empty());
            // No duplicates, in order.
            let mut dedup = c.clone();
            dedup.dedup();
            assert_eq!(dedup, c, "{mime} has duplicate candidates");
        }
    }

    #[test]
    fn family_fallbacks_appear_for_their_own_family() {
        assert!(icon_candidates("image/png")
            .iter()
            .any(|n| n == "image-x-generic"));
        assert!(icon_candidates("video/mp4")
            .iter()
            .any(|n| n == "video-x-generic"));
        assert!(icon_candidates("audio/ogg")
            .iter()
            .any(|n| n == "audio-x-generic"));
        assert!(icon_candidates("application/gzip")
            .iter()
            .any(|n| n == "package-x-generic"));
    }

    #[test]
    fn mime_slug_is_always_a_candidate() {
        assert!(icon_candidates("application/pdf")
            .iter()
            .any(|n| n == "application-pdf"));
    }

    #[test]
    fn launcher_icon_wins_over_the_generics() {
        let c = launcher_candidates(Some("firefox"));
        assert_eq!(c[0], "firefox");
        assert_eq!(c[1], "application-x-desktop");
        assert_eq!(c[2], "application-x-executable");
        assert_eq!(launcher_candidates(Some("  "))[0], "application-x-desktop");
        assert_eq!(launcher_candidates(None)[0], "application-x-desktop");
    }

    #[test]
    fn guessing_a_type_does_not_panic_without_a_mime_db() {
        // The result depends on the host's shared-mime-info; the contract is only that
        // it answers, and that a path with a known suffix is not reported as a directory.
        let m = mime_of(Path::new("/definitely/not/here/report.pdf"), false);
        assert_ne!(m, "inode/directory");
    }
}
