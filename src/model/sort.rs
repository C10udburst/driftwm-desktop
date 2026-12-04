//! The order icons are laid out in when the desktop is asked to tidy itself.
//!
//! Sorting was the one menu row that could be observed not working: `rearrange` collected names
//! out of a `HashMap` and compared them only by "is a directory", so five of six items compared
//! equal and the result kept hash order — which changes between runs of the same program on the
//! same files. A row labelled "Sort by Name" that produces a different order every time is worse
//! than a row that does nothing, because the person cannot tell which it was.
//!
//! So the ordering is here, pure, over data the scan already collected, and every mode ends in
//! the name: two files of the same type, size and mtime still have to land in one deterministic
//! order, and a tie broken by name is the only break that means something to the person reading
//! the desktop.

use std::cmp::Ordering;

use crate::model::item::{DesktopItem, ItemKind};

/// How to order the desktop. Parsed from strings the config, the CLI and D-Bus all spell the
/// same way, so `sort size`, `action = "sort_by_size"` and the D-Bus `sort("size")` agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    /// Folders first, then case-insensitive name. The desktop's own default.
    Name,
    /// Folders first, then MIME type, then name — things of a kind stay together.
    Type,
    /// Largest first, then name. Folders are not summed: a folder is not a size, and inventing
    /// one to sort by would put a directory between two files by a number it does not have.
    Size,
    /// Most recently touched first, then name.
    Date,
}

impl SortOrder {
    /// The menu-row id this order answers to, and the CLI/D-Bus spelling.
    pub fn key(self) -> &'static str {
        match self {
            SortOrder::Name => "name",
            SortOrder::Type => "type",
            SortOrder::Size => "size",
            SortOrder::Date => "date",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "name" | "n" => Some(SortOrder::Name),
            "type" | "mime" | "kind" | "t" => Some(SortOrder::Type),
            "size" | "s" => Some(SortOrder::Size),
            "date" | "time" | "mtime" | "d" => Some(SortOrder::Date),
            _ => None,
        }
    }

    /// Every spelling a person could be told about, for completion and error messages.
    pub const ALL: [SortOrder; 4] = [
        SortOrder::Name,
        SortOrder::Type,
        SortOrder::Size,
        SortOrder::Date,
    ];
}

/// A row of the desktop, in the shape the ordering needs. Keeping this apart from
/// [`DesktopItem`] is what makes the tests below table-driven instead of filesystem-driven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sortable {
    pub name: String,
    pub directory: bool,
    pub mime: String,
    pub size: u64,
    /// Milliseconds since the epoch, or `None` for something with no recorded time. Unknown
    /// times sort last rather than first: "newest first" must not put the file nobody could
    /// stat on top.
    pub modified_ms: Option<i64>,
}

impl Sortable {
    pub fn of(item: &DesktopItem, size: u64) -> Self {
        Self {
            name: item.name.clone(),
            directory: item.kind == ItemKind::Directory,
            mime: item.mime.clone(),
            size,
            modified_ms: item
                .mtime
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64),
        }
    }

    pub fn from_name(name: &str) -> Self {
        Self {
            name: name.to_string(),
            directory: false,
            mime: "application/octet-stream".into(),
            size: 0,
            modified_ms: None,
        }
    }
}

/// The name comparison every mode falls back to: case-insensitive, so `beta` precedes `Alpha`
/// the way a person reading the desktop expects rather than the way ASCII says, and never
/// ambiguous, so one input always produces one layout.
fn by_name(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase())
}

/// Order `rows`, folders first, then by `order`, always finishing with the name.
pub fn order(rows: &[Sortable], mode: SortOrder) -> Vec<String> {
    let mut rows = rows.to_vec();
    rows.sort_by(|a, b| {
        // Folders before files in every mode. A desktop where `projects` has wandered in among
        // the `.png`s is harder to scan than one where the difference in kind is one edge.
        (b.directory.cmp(&a.directory))
            .then_with(|| match mode {
                SortOrder::Name => Ordering::Equal,
                // Emptiness first, then the type itself. In the other order this rule could
                // never fire: `""` already sorts before `"image/png"`, so an unknown MIME would
                // lead the group while the comparison below reported a tie.
                SortOrder::Type => match (a.mime.is_empty(), b.mime.is_empty()) {
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    _ => a.mime.to_lowercase().cmp(&b.mime.to_lowercase()),
                },
                SortOrder::Size => b.size.cmp(&a.size),
                SortOrder::Date => b.modified_ms.cmp(&a.modified_ms).then_with(|| {
                    match (a.modified_ms, b.modified_ms) {
                        (None, Some(_)) => Ordering::Greater,
                        (Some(_), None) => Ordering::Less,
                        _ => Ordering::Equal,
                    }
                }),
            })
            .then_with(|| by_name(&a.name, &b.name))
    });
    rows.into_iter().map(|r| r.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, mime: &str, size: u64, mtime: Option<i64>) -> Sortable {
        Sortable {
            name: name.into(),
            directory: false,
            mime: mime.into(),
            size,
            modified_ms: mtime,
        }
    }

    fn dir(name: &str) -> Sortable {
        Sortable {
            name: name.into(),
            directory: true,
            mime: "inode/directory".into(),
            size: 0,
            modified_ms: None,
        }
    }

    fn rows() -> Vec<Sortable> {
        vec![
            file("zeta.png", "image/png", 10, Some(300)),
            dir("projects"),
            file("Alpha.txt", "text/plain", 500, Some(100)),
            file("beta.txt", "text/plain", 500, Some(200)),
            file("a.md", "text/markdown", 9000, None),
        ]
    }

    #[test]
    fn folders_come_first_in_every_order() {
        for mode in SortOrder::ALL {
            let out = order(&rows(), mode);
            assert_eq!(
                out.first().map(String::as_str),
                Some("projects"),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn name_is_case_insensitive_not_ascii() {
        let out = order(&rows(), SortOrder::Name);
        assert_eq!(
            out,
            vec!["projects", "a.md", "Alpha.txt", "beta.txt", "zeta.png"]
        );
    }

    #[test]
    fn the_same_input_always_gives_the_same_layout() {
        // The bug this module exists for: a `HashMap` iteration order made every run different.
        let mut shuffled = rows();
        shuffled.reverse();
        for mode in SortOrder::ALL {
            assert_eq!(order(&rows(), mode), order(&shuffled, mode), "{mode:?}");
        }
    }

    #[test]
    fn type_groups_by_mime_then_names_inside_the_group() {
        // `image/png` before `text/markdown` before `text/plain`, alphabetically by type and
        // not by whatever the icon theme thinks; inside a type, the name decides.
        let out = order(&rows(), SortOrder::Type);
        assert_eq!(
            out,
            vec!["projects", "zeta.png", "a.md", "Alpha.txt", "beta.txt"]
        );
    }

    #[test]
    fn size_is_largest_first() {
        let out = order(&rows(), SortOrder::Size);
        assert_eq!(
            out,
            vec!["projects", "a.md", "Alpha.txt", "beta.txt", "zeta.png"]
        );
    }

    #[test]
    fn date_is_newest_first_and_the_unknown_time_goes_last() {
        let out = order(&rows(), SortOrder::Date);
        assert_eq!(
            out,
            vec!["projects", "zeta.png", "beta.txt", "Alpha.txt", "a.md"]
        );
    }

    #[test]
    fn ties_break_on_name_so_no_layout_is_a_coin_flip() {
        // Same size, same mime, one mtime each way: only the name can decide, and it must.
        let rows = vec![
            file("bravo.txt", "text/plain", 10, Some(5)),
            file("Alpha.txt", "text/plain", 10, Some(5)),
        ];
        assert_eq!(
            order(&rows, SortOrder::Size),
            vec!["Alpha.txt", "bravo.txt"]
        );
    }

    #[test]
    fn an_unnamed_mime_sorts_after_a_known_one() {
        let rows = vec![
            file("known.png", "image/png", 1, None),
            file("weird", "", 1, None),
        ];
        assert_eq!(order(&rows, SortOrder::Type), vec!["known.png", "weird"]);
    }

    #[test]
    fn every_order_parses_back_from_its_own_key() {
        for mode in SortOrder::ALL {
            assert_eq!(SortOrder::parse(mode.key()), Some(mode), "{}", mode.key());
        }
        assert_eq!(SortOrder::parse("  SIZE "), Some(SortOrder::Size));
        assert_eq!(SortOrder::parse("nonsense"), None);
    }

    #[test]
    fn an_empty_desktop_sorts_to_nothing() {
        for mode in SortOrder::ALL {
            assert!(order(&[], mode).is_empty(), "{mode:?}");
        }
    }
}
