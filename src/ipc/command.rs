//! The command contract: one enum, three front-ends.
//!
//! The CLI parses argv into a [`Command`], the D-Bus layer decodes the same JSON, and the
//! running instance executes it on the UI thread. Nothing else in the program invents its
//! own verb list (§D3).

use serde::{Deserialize, Serialize};

/// Which menu tree to open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MenuRoot {
    Desktop,
    Icon,
    /// One submenu by name — a `[[menus.foo]]` table or a built-in dynamic list — opened as
    /// a root, which is what `driftwm-desktop menu apps` asks for.
    Named(String),
}

/// Everything another process may ask of the desktop.
///
/// Names are file names inside the desktop directory, never absolute paths: a command
/// crossing a process boundary must not be able to reach outside the desktop, and the
/// instance resolving the name is the one that knows where its desktop is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "command", content = "args")]
pub enum Command {
    /// Show the icons if hidden, hide them if shown.
    Toggle,
    Show,
    Hide,
    Quit,
    /// Re-read the desktop directory.
    Refresh,
    /// Lay every item out on the grid from scratch.
    Rearrange,
    /// Forget every remembered position.
    ResetGrid,
    /// Lay the icons out in one of the four orders `model::sort` knows.
    Sort {
        order: String,
    },
    /// Forget one item's remembered position.
    Restore {
        name: String,
    },
    /// Open a menu at a screen point, optionally on an item.
    Menu {
        root: MenuRoot,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<[f64; 2]>,
    },
    /// Paste the clipboard onto the desktop (§6.1).
    Paste,
    /// Put items on the clipboard, for a file manager to pick up.
    Copy {
        names: Vec<String>,
        cut: bool,
    },
    /// Put whatever the desktop currently has selected on the clipboard. This is the verb
    /// a compositor keybinding reaches for: the selection lives inside the desktop, so a
    /// key pressed anywhere can only be forwarded as "copy what is selected", never as a
    /// list of names.
    CopySelection {
        cut: bool,
    },
    /// Select every item on the desktop. A desktop widget is not the keyboard focus, so a
    /// Ctrl+A typed anywhere reaches the desktop only as a forwarded verb — which is what
    /// this is for, and why the key itself belongs in the compositor's config.
    SelectAll,
    /// Select nothing.
    Deselect,
    /// Select what falls inside a box, which is a rubber-band selection.
    ///
    /// The box is two opposite corners in canvas units, in either order, so the caller does
    /// not have to know which way its own Y runs — and the caller has to be the compositor,
    /// because a drag that starts on empty canvas never reaches a client at all.
    SelectRect {
        corners: [f64; 4],
    },
    /// Set the preset for one item, or for every item when `name` is absent. Reading it
    /// back is what `--json` prints.
    IconSize {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<String>,
    },
    /// Activate a launcher, or one of its `Desktop Action` entries.
    Launch {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
    },
    /// Open an item through the chooser: the portal's ask, or our own list when no portal
    /// is running. A keybinding for "open this with…" should not have to drive a menu.
    OpenWith {
        name: String,
    },
    /// Move an item to a canvas point (frame centre, Y-up).
    MoveTo {
        name: String,
        at: [i32; 2],
    },
    /// Open a terminal in the desktop directory, or in a folder inside it. A keybinding for
    /// "a terminal where my desktop is" is the reason this is a verb and not only a menu row.
    OpenTerminal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Open a file manager on the desktop directory, or on a folder inside it.
    OpenFiles {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Validate the config file and report.
    ConfigCheck,
}

impl Command {
    /// Commands that need a running desktop, as opposed to ones this process can answer
    /// by itself (`config check`, `--version`, completions).
    pub fn needs_instance(&self) -> bool {
        !matches!(self, Command::ConfigCheck)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }

    pub fn from_json(text: &str) -> crate::Result<Command> {
        serde_json::from_str(text).map_err(crate::Error::from)
    }

    /// One line for logs and for the `--dry-run` output.
    pub fn describe(&self) -> String {
        match self {
            Command::Toggle => "toggle".into(),
            Command::Show => "show".into(),
            Command::Hide => "hide".into(),
            Command::Quit => "quit".into(),
            Command::Refresh => "refresh".into(),
            Command::Rearrange => "rearrange".into(),
            Command::ResetGrid => "reset-grid".into(),
            Command::Sort { order } => format!("sort {order}"),
            Command::Restore { name } => format!("restore {name}"),
            Command::Menu { root, name, .. } => match (root, name) {
                (MenuRoot::Desktop, _) => "menu".into(),
                (MenuRoot::Icon, Some(n)) => format!("menu icon {n}"),
                (MenuRoot::Icon, None) => "menu icon".into(),
                (MenuRoot::Named(sub), _) => format!("menu {sub}"),
            },
            Command::Paste => "paste".into(),
            Command::Copy { names, cut } => {
                format!("{} {}", if *cut { "cut" } else { "copy" }, names.join(" "))
            }
            Command::CopySelection { cut } => {
                format!("{} <selection>", if *cut { "cut" } else { "copy" })
            }
            Command::SelectAll => "select-all".into(),
            Command::Deselect => "deselect".into(),
            Command::SelectRect { corners } => format!(
                "select-rect {} {} {} {}",
                corners[0], corners[1], corners[2], corners[3]
            ),
            Command::IconSize { name, size } => match (name, size) {
                (None, Some(s)) => format!("icon-size {s}"),
                (Some(n), Some(s)) => format!("icon-size {n} {s}"),
                (Some(n), None) => format!("icon-size {n}"),
                (None, None) => "icon-size".into(),
            },
            Command::Launch { name, action } => match action {
                Some(a) => format!("launch {name} --action {a}"),
                None => format!("launch {name}"),
            },
            Command::OpenWith { name } => format!("open-with {name}"),
            Command::MoveTo { name, at } => format!("move-to {name} {} {}", at[0], at[1]),
            Command::OpenTerminal { name } => match name {
                Some(n) => format!("open-terminal {n}"),
                None => "open-terminal".into(),
            },
            Command::OpenFiles { name } => match name {
                Some(n) => format!("open-files {n}"),
                None => "open-files".into(),
            },
            Command::ConfigCheck => "config check".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_survives_a_json_round_trip() {
        let all = vec![
            Command::Toggle,
            Command::Show,
            Command::Hide,
            Command::Quit,
            Command::Refresh,
            Command::Rearrange,
            Command::ResetGrid,
            Command::Sort {
                order: "size".into(),
            },
            Command::Restore {
                name: "a.txt".into(),
            },
            Command::Menu {
                root: MenuRoot::Icon,
                name: Some("a.txt".into()),
                screen: Some([10.0, -20.0]),
            },
            Command::Paste,
            Command::CopySelection { cut: true },
            Command::Copy {
                names: vec!["a".into(), "b".into()],
                cut: true,
            },
            Command::IconSize {
                name: None,
                size: Some("lg".into()),
            },
            Command::Launch {
                name: "firefox.desktop".into(),
                action: Some("new-window".into()),
            },
            Command::OpenWith {
                name: "report.pdf".into(),
            },
            Command::MoveTo {
                name: "a.txt".into(),
                at: [120, -40],
            },
            Command::OpenTerminal { name: None },
            Command::OpenTerminal {
                name: Some("projects".into()),
            },
            Command::OpenFiles { name: None },
            Command::OpenFiles {
                name: Some("projects".into()),
            },
            Command::ConfigCheck,
        ];
        for cmd in all {
            let json = cmd.to_json();
            let back = Command::from_json(&json).expect(&json);
            assert_eq!(cmd, back, "{} round trips", cmd.describe());
        }
    }

    #[test]
    fn only_config_check_answers_itself() {
        assert!(!Command::ConfigCheck.needs_instance());
        assert!(Command::Paste.needs_instance());
        assert!(Command::Toggle.needs_instance());
    }

    #[test]
    fn the_wire_format_is_the_documented_shape() {
        // The JSON shape is a public contract: driftwm keybindings call these.
        let json = Command::Menu {
            root: MenuRoot::Desktop,
            name: None,
            screen: None,
        }
        .to_json();
        assert_eq!(json, r#"{"command":"menu","args":{"root":"desktop"}}"#);
        let json = Command::IconSize {
            name: None,
            size: Some("sm".into()),
        }
        .to_json();
        assert_eq!(json, r#"{"command":"icon_size","args":{"size":"sm"}}"#);
    }

    #[test]
    fn a_broken_payload_is_an_error_not_a_panic() {
        assert!(Command::from_json("{}").is_err());
        assert!(Command::from_json(r#"{"command":"frobnicate"}"#).is_err());
        assert!(Command::from_json("").is_err());
    }
}
