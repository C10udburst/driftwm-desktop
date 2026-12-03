//! Paste onto the desktop (§6.1): one implementation behind the `paste` menu item, the
//! `Paste` D-Bus method and `driftwm-desktop paste`, so a driftwm keybinding pastes
//! identically to a click.
//!
//! The planner is pure — it takes the clipboard content and a "does this exist" oracle
//! and returns jobs — so the collision rule, the cut-means-move rule and the
//! directory-into-itself refusal are all covered by `cargo test` with no clipboard and no
//! display.

use std::path::{Path, PathBuf};

use crate::error::Error;
use crate::fs::clip::ClipContent;

/// One file operation the planner decided to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Copy {
        src: PathBuf,
        dst: PathBuf,
    },
    Move {
        src: PathBuf,
        dst: PathBuf,
    },
    /// Bytes from the clipboard (an image with no source file).
    Write {
        dst: PathBuf,
        bytes: Vec<u8>,
    },
    /// Text from the clipboard, written under a name the user typed.
    WriteText {
        dst: PathBuf,
        text: String,
    },
    /// A single `http(s)` URI, as a `.desktop` link file.
    Link {
        dst: PathBuf,
        url: String,
    },
}

impl Job {
    pub fn destination(&self) -> &Path {
        match self {
            Job::Copy { dst, .. }
            | Job::Move { dst, .. }
            | Job::Write { dst, .. }
            | Job::WriteText { dst, .. }
            | Job::Link { dst, .. } => dst,
        }
    }
}

/// What a paste will do, and what it refused to do and why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub jobs: Vec<Job>,
    /// Sources refused with the reason shown to the user — a directory pasted into
    /// itself is a refusal, not a silent skip (§6.1).
    pub refused: Vec<(PathBuf, String)>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }
}

/// Plan a file paste. `cut` turns the copies into moves; collisions become
/// `name (2).ext`; a directory pasted into the desktop it already sits on is refused.
pub fn plan_files(
    paths: &[PathBuf],
    cut: bool,
    desktop: &Path,
    exists: &dyn Fn(&Path) -> bool,
) -> Plan {
    let mut plan = Plan::default();
    for src in paths {
        if src == desktop {
            plan.refused
                .push((src.clone(), "a folder cannot be pasted into itself".into()));
            continue;
        }
        if src.starts_with(desktop) && src.is_dir() {
            // Moving the desktop's own subfolder onto the desktop root would be a cycle.
            plan.refused
                .push((src.clone(), "a folder cannot be pasted into itself".into()));
            continue;
        }
        if !src.try_exists().unwrap_or(false) {
            // The clipboard named something that is no longer there — moved, unmounted,
            // deleted elsewhere. Say so instead of queueing a job that must fail (§6.1).
            plan.refused
                .push((src.clone(), "it is no longer there".into()));
            continue;
        }
        let Some(name) = src.file_name() else {
            continue;
        };
        let name = name.to_string_lossy().into_owned();
        let (stem, ext) = split_name(&name);
        let dst = unique_name_with(desktop, &stem, &ext, exists);
        plan.jobs.push(if cut {
            Job::Move {
                src: src.clone(),
                dst,
            }
        } else {
            Job::Copy {
                src: src.clone(),
                dst,
            }
        });
    }
    plan
}

/// Plan a write of clipboard bytes (an image) under the name the dialog returned.
pub fn plan_bytes(
    bytes: Vec<u8>,
    mime: &str,
    desktop: &Path,
    typed: &str,
    exists: &dyn Fn(&Path) -> bool,
) -> Plan {
    let name = name_for(typed, "Image", extension_of(mime), exists);
    Plan {
        jobs: vec![Job::Write {
            dst: desktop.join(name),
            bytes,
        }],
        refused: Vec::new(),
    }
}

/// Plan a write of clipboard text. `.txt` is appended unless the typed name already has
/// an extension.
pub fn plan_text(
    text: String,
    desktop: &Path,
    typed: &str,
    exists: &dyn Fn(&Path) -> bool,
) -> Plan {
    let name = name_for(typed, "Text", "txt", exists);
    Plan {
        jobs: vec![Job::WriteText {
            dst: desktop.join(name),
            text,
        }],
        refused: Vec::new(),
    }
}

/// Plan a `.desktop` link file for a single URL.
pub fn plan_url(url: String, desktop: &Path, typed: &str, exists: &dyn Fn(&Path) -> bool) -> Plan {
    let name = name_for(typed, "Shortcut", "desktop", exists);
    Plan {
        jobs: vec![Job::Link {
            dst: desktop.join(name),
            url,
        }],
        refused: Vec::new(),
    }
}

/// The suggested name for the save-as dialog (§6.1).
pub fn suggestion(content: &ClipContent, i18n: &crate::ui::I18n) -> Option<String> {
    match content {
        ClipContent::Image { .. } => Some(i18n.tr("image_suggestion", &[])),
        ClipContent::Text(_) => Some(i18n.tr("text_suggestion", &[])),
        ClipContent::Url(_) => Some(i18n.tr("link_suggestion", &[])),
        ClipContent::Files { .. } | ClipContent::Nothing => None,
    }
}

/// `report.tar.gz` → `("report.tar", "gz")`; a dotfile has no extension.
pub fn split_name(name: &str) -> (String, String) {
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), name[i + 1..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

/// `image/png` → `png`, `text/plain` → `txt`, anything unknown → `bin`.
pub fn extension_of(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "text/plain" => "txt",
        "application/pdf" => "pdf",
        _ => "bin",
    }
}

/// Honour a typed extension: `Photo` + `png` → `Photo.png`; `Photo.jpg` stays itself;
/// a name with any extension in it is left alone.
pub fn name_for(
    typed: &str,
    stem_fallback: &str,
    extension: &str,
    exists: &dyn Fn(&Path) -> bool,
) -> String {
    let typed = typed.trim();
    let (stem, ext) = if typed.is_empty() {
        (stem_fallback.to_string(), extension.to_string())
    } else {
        let (s, e) = split_name(typed);
        if e.is_empty() {
            (s, extension.to_string())
        } else {
            (s, e)
        }
    };
    // `unique_name` works on a directory, so the check is done against the same oracle.
    let path = unique_name_with(Path::new(""), &stem, &ext, &|p| {
        exists(p.file_name().map(Path::new).unwrap_or(p))
    });
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{stem}.{ext}"))
}

/// [`unique_name`] against an injected existence oracle, so the plan is testable.
fn unique_name_with(
    dir: &Path,
    stem: &str,
    extension: &str,
    exists: &dyn Fn(&Path) -> bool,
) -> PathBuf {
    let suffix = if extension.is_empty() {
        String::new()
    } else {
        format!(".{}", extension.trim_start_matches('.'))
    };
    let mut n: u32 = 0;
    loop {
        // `report.txt`, `report (2).txt`, `report (3).txt` — the number goes *before* the
        // extension, and `(1)` never appears: with `report.txt` taken, the copy is `(2)`.
        let name = if n == 0 {
            format!("{stem}{suffix}")
        } else {
            format!("{stem} ({n}){suffix}")
        };
        let path = dir.join(name);
        if !exists(&path) {
            return path;
        }
        n = if n == 0 { 2 } else { n + 1 };
        if n > 10_000 {
            return dir.join(format!("{stem}-{}{suffix}", std::process::id()));
        }
    }
}

/// Perform the plan. Returns the paths that landed and one error per failure: a paste of
/// twelve files where one fails still produces eleven (§6.1).
pub fn execute(plan: &Plan) -> (Vec<PathBuf>, Vec<Error>) {
    let mut written = Vec::new();
    let mut errors = Vec::new();
    for job in &plan.jobs {
        let outcome = match job {
            Job::Copy { src, dst } => copy_tree(src, dst),
            Job::Move { src, dst } => std::fs::rename(src, dst).or_else(|_| {
                // Across filesystems rename fails with EXDEV; copy-then-remove is the
                // fallback every file manager uses.
                copy_tree(src, dst)?;
                if src.is_dir() {
                    std::fs::remove_dir_all(src)
                } else {
                    std::fs::remove_file(src)
                }
            }),
            Job::Write { dst, bytes } => std::fs::write(dst, bytes),
            Job::WriteText { dst, text } => std::fs::write(dst, text.as_bytes()),
            Job::Link { dst, url } => std::fs::write(
                dst,
                format!(
                    "[Desktop Entry]\nType=Link\nName={}\nURL={url}\nIcon=text-html\n",
                    dst.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default()
                ),
            ),
        };
        match outcome {
            Ok(()) => written.push(job.destination().to_path_buf()),
            Err(e) => errors.push(Error::io(
                match job {
                    Job::Copy { .. } => "paste copy",
                    Job::Move { .. } => "paste move",
                    Job::Write { .. } => "paste image",
                    Job::WriteText { .. } => "paste text",
                    Job::Link { .. } => "paste link",
                },
                e,
            )),
        }
    }
    (written, errors)
}

fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            let from = entry.path();
            let to = dst.join(entry.file_name());
            if from.is_dir() {
                copy_tree(&from, &to)?;
            } else {
                std::fs::copy(&from, &to)?;
            }
        }
        Ok(())
    } else {
        std::fs::copy(src, dst).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashSet;

    /// A directory stand-in: existence answered from a set, nothing touched on disk.
    struct Fake {
        there: RefCell<HashSet<PathBuf>>,
    }

    impl Fake {
        fn new<I: IntoIterator<Item = &'static str>>(names: I) -> Self {
            Self {
                there: RefCell::new(names.into_iter().map(PathBuf::from).collect::<HashSet<_>>()),
            }
        }
        fn exists(&self) -> impl Fn(&Path) -> bool + '_ {
            |p: &Path| self.there.borrow().contains(&p.to_path_buf())
        }
    }

    /// A source the planner can find: it checks that what the clipboard named is still
    /// there before it plans a job.
    fn real_source(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dw-paste-{}-{name}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, "x").unwrap();
        path
    }

    #[test]
    fn a_cut_paste_moves_and_a_copy_paste_copies() {
        let desktop = Path::new("/Desktop");
        let src = real_source("a.txt");
        let src = src.as_path();
        let plan = plan_files(&[src.to_path_buf()], false, desktop, &|_| false);
        assert_eq!(
            plan.jobs,
            vec![Job::Copy {
                src: src.to_path_buf(),
                dst: desktop.join("a.txt")
            }]
        );
        let plan = plan_files(&[src.to_path_buf()], true, desktop, &|_| false);
        assert_eq!(
            plan.jobs,
            vec![Job::Move {
                src: src.to_path_buf(),
                dst: desktop.join("a.txt")
            }]
        );
    }

    #[test]
    fn collisions_become_numbered_copies() {
        let desktop = Path::new("/Desktop");
        let fake = Fake::new(["/Desktop/a.txt", "/Desktop/a (2).txt"]);
        let src = real_source("a.txt");
        let plan = plan_files(std::slice::from_ref(&src), false, desktop, &fake.exists());
        assert_eq!(plan.jobs[0].destination(), Path::new("/Desktop/a (3).txt"));
        std::fs::remove_dir_all(src.parent().unwrap()).ok();
    }

    #[test]
    fn a_folder_pasted_into_itself_is_refused_not_skipped() {
        let desktop = Path::new("/Desktop");
        let plan = plan_files(&[desktop.to_path_buf()], true, desktop, &|_| false);
        assert!(plan.jobs.is_empty());
        assert_eq!(plan.refused.len(), 1);
        assert!(plan.refused[0].1.contains("itself"));

        let plan = plan_files(
            &[PathBuf::from("/Desktop/projects")],
            true,
            &PathBuf::from("/Desktop/projects"),
            &|_| false,
        );
        assert_eq!(
            plan.refused.len(),
            1,
            "a folder into its own parent still counts"
        );
    }

    #[test]
    fn a_source_that_vanished_is_refused_with_a_reason() {
        let plan = plan_files(
            &[PathBuf::from("/definitely/gone.txt")],
            false,
            Path::new("/Desktop"),
            &|_| false,
        );
        assert!(plan.jobs.is_empty());
        assert_eq!(plan.refused.len(), 1);
    }

    #[test]
    fn typed_names_keep_their_extension_and_suggestions_get_one() {
        let none = |_: &Path| false;
        assert_eq!(name_for("Photo", "Image", "png", &none), "Photo.png");
        assert_eq!(name_for("Photo.jpg", "Image", "png", &none), "Photo.jpg");
        assert_eq!(name_for("", "Text", "txt", &none), "Text.txt");
        assert_eq!(name_for("notes.md", "Text", "txt", &none), "notes.md");
        // A name already taken gets the numbered form.
        let taken = Fake::new(["notes.txt"]);
        assert_eq!(
            name_for("notes", "Text", "txt", &taken.exists()),
            "notes (2).txt"
        );
    }

    #[test]
    fn extension_of_covers_the_mimes_screenshot_tools_use() {
        assert_eq!(extension_of("image/png"), "png");
        assert_eq!(extension_of("image/jpeg"), "jpg");
        assert_eq!(extension_of("image/webp"), "webp");
        assert_eq!(extension_of("application/octet-stream"), "bin");
    }

    #[test]
    fn split_name_leaves_a_dotfile_alone() {
        assert_eq!(
            split_name("archive.tar.gz"),
            ("archive.tar".into(), "gz".into())
        );
        assert_eq!(split_name("report"), ("report".into(), String::new()));
        assert_eq!(split_name(".hidden"), (".hidden".into(), String::new()));
    }

    #[test]
    fn executing_a_plan_writes_files_and_reports_per_entry_failures() {
        let dir = std::env::temp_dir().join(format!("dw-paste-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("source.txt");
        std::fs::write(&src, "hello").unwrap();
        let plan = Plan {
            jobs: vec![
                Job::Copy {
                    src: src.clone(),
                    dst: dir.join("copy.txt"),
                },
                Job::Write {
                    dst: dir.join("image.png"),
                    bytes: vec![1, 2, 3],
                },
                Job::WriteText {
                    dst: dir.join("text.txt"),
                    text: "hi".into(),
                },
                Job::Link {
                    dst: dir.join("link.desktop"),
                    url: "https://example.org".into(),
                },
                Job::Copy {
                    src: dir.join("missing.txt"),
                    dst: dir.join("never.txt"),
                },
            ],
            refused: Vec::new(),
        };
        let (written, errors) = execute(&plan);
        assert_eq!(written.len(), 4, "four landed");
        assert_eq!(
            errors.len(),
            1,
            "the missing source is one error, not a crash"
        );
        assert_eq!(std::fs::read(dir.join("copy.txt")).unwrap(), b"hello");
        assert_eq!(std::fs::read(dir.join("image.png")).unwrap(), vec![1, 2, 3]);
        let link = std::fs::read_to_string(dir.join("link.desktop")).unwrap();
        assert!(link.contains("URL=https://example.org"), "{link}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn executing_a_move_across_the_tree_relocates_a_directory() {
        let dir = std::env::temp_dir().join(format!("dw-paste-mv-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("from/inner")).unwrap();
        std::fs::write(dir.join("from/inner/f.txt"), "x").unwrap();
        let plan = Plan {
            jobs: vec![Job::Move {
                src: dir.join("from"),
                dst: dir.join("to"),
            }],
            refused: Vec::new(),
        };
        let (written, errors) = execute(&plan);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(written, vec![dir.join("to")]);
        assert_eq!(std::fs::read(dir.join("to/inner/f.txt")).unwrap(), b"x");
        assert!(!dir.join("from").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
