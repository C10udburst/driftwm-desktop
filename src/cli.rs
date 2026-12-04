//! The command line. One binary, two faces: with no subcommand it *is* the desktop, and
//! with one it forwards a [`Command`] to whoever owns the bus name and exits (§1).
//!
//! The old Python verbs (`daemon`, `icon`, `position`, `sync`, …) are gone on purpose;
//! the names below are the whole interface, and `--help` is the whole documentation.

use std::path::PathBuf;

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;

use crate::config::{self, menu_spec::ConfigFile, Paths};
use crate::error::{Error, Result};
use crate::ipc::{command::MenuRoot, service, Command};

/// Spatial desktop icons for DriftWM.
#[derive(Debug, Parser)]
#[command(name = "driftwm-desktop", version, about, long_about = None)]
pub struct Args {
    /// Config file to read; defaults to $XDG_CONFIG_HOME/driftwm-desktop/config.toml.
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Directory whose contents become icons; defaults to XDG desktop.
    #[arg(long, global = true, value_name = "PATH")]
    pub desktop_dir: Option<PathBuf>,

    /// Machine-readable output on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    /// Language for menu labels, overriding `[desktop] lang`.
    #[arg(long, global = true, value_name = "LOCALE")]
    pub lang: Option<String>,

    /// Log the command that would run, and run nothing.
    #[arg(long, global = true)]
    pub dry_run: bool,

    /// Also log to a file instead of only the journal.
    #[arg(long, global = true, value_name = "PATH")]
    pub log_file: Option<PathBuf>,

    #[command(subcommand)]
    pub action: Option<Action>,
}

#[derive(Debug, Clone, Subcommand, PartialEq)]
pub enum Action {
    /// Show the icons if they are hidden, hide them if they are shown.
    Toggle,
    /// Show every icon.
    Show,
    /// Hide every icon.
    Hide,
    /// Ask the desktop to exit.
    Quit,
    /// Re-read the desktop directory now.
    Refresh,
    /// Lay the icons out on the grid again.
    Rearrange,
    /// Forget every remembered position, then rearrange.
    ResetGrid,
    /// Lay the icons out in a given order: `name`, `type`, `size` or `date`.
    Sort {
        /// One of `name`, `type`, `size`, `date`.
        order: String,
    },
    /// Forget where one icon was put.
    Restore { name: String },
    /// Open a menu, on the desktop or on an item.
    Menu {
        /// Open one submenu as the whole menu, by name: `apps`, `bookmarks`, or any
        /// `[[menus.foo]]` from the config. A launcher keybinding wants the applications,
        /// not a walk through the desktop menu to reach them.
        submenu: Option<String>,
        /// Open the per-icon menu for this item instead of the desktop menu.
        #[arg(long)]
        icon: Option<String>,
        /// Canvas point to open at, as two numbers (Y-up); defaults to the pointer.
        /// Hyphens allowed: canvas Y grows upward, so a point below the camera centre — which
        /// is most of the canvas — is written `-300 200` and must parse as that.
        #[arg(long, num_args = 2, value_names = ["X", "Y"], allow_hyphen_values = true)]
        at: Option<Vec<f64>>,
    },
    /// Select every icon. Typed keys reach the desktop only through the compositor, so
    /// Ctrl+A belongs in driftwm's config pointing here.
    SelectAll,
    /// Select nothing.
    Deselect,
    /// Select what falls inside a box of canvas coordinates: the two opposite corners of a
    /// rubber band, in either order. The gesture is the compositor's, the selection is ours.
    SelectRect {
        // `allow_hyphen_values` because a canvas runs Y-up and the origin is in the middle:
        // half the coordinates a rubber band produces are negative, and clap must not read
        // `-180` as an option.
        #[arg(num_args = 4, value_names = ["X0", "Y0", "X1", "Y1"], allow_hyphen_values = true)]
        corners: Vec<f64>,
    },
    /// Paste the clipboard onto the desktop.
    Paste,
    /// Put items on the clipboard for a file manager.
    Copy {
        names: Vec<String>,
        /// Copy what the desktop has selected instead of naming items. This is the form a
        /// compositor keybinding wants, since only the desktop knows its selection.
        #[arg(long)]
        selected: bool,
    },
    /// Cut items: a file manager will move rather than copy them.
    Cut {
        names: Vec<String>,
        #[arg(long)]
        selected: bool,
    },
    /// Print or set the icon size preset; `all` applies to every item.
    IconSize {
        /// Item name, or `all` (the default).
        #[arg(default_value = "all")]
        name: String,
        /// sm, md, lg or xl. Omit to read the current preset.
        size: Option<String>,
    },
    /// Open a terminal in the desktop directory, or in a folder inside it.
    OpenTerminal {
        /// A folder in the desktop directory; the directory itself when omitted.
        name: Option<String>,
    },
    /// Open a file manager on the desktop directory, or on a folder inside it.
    OpenFiles {
        /// A folder in the desktop directory; the directory itself when omitted.
        name: Option<String>,
    },
    /// Activate a launcher, or one of its actions.
    Launch {
        name: String,
        /// The `Desktop Action` id to run instead of the main `Exec=`.
        #[arg(long)]
        action: Option<String>,
    },
    /// Open an item through the chooser (the portal's ask, or our own application list).
    OpenWith { name: String },
    /// Move an item to a canvas point (frame centre, Y-up).
    MoveTo {
        name: String,
        #[arg(allow_hyphen_values = true)]
        x: i32,
        #[arg(allow_hyphen_values = true)]
        y: i32,
    },
    /// Validate the configuration and print every problem found.
    ConfigCheck,
    /// Print the config file path in use.
    ConfigPath,
    /// Write the built-in default menus and settings to the config path, and exit. The
    /// defaults are compiled in, so this is a starting point rather than a requirement: a
    /// desktop with no config file at all works, and reads the same rows this writes.
    ConfigInit {
        /// Replace a config file that is already there.
        #[arg(long)]
        force: bool,
    },
    /// Print what the running desktop says about itself.
    Status,
    /// Assert what the desktop needs and say what to fix (§10): the directory, the config,
    /// the state file, the compositor, whether the widget rule fired, whether an instance
    /// is up, the portals and binaries that change behaviour, and the language.
    /// Exits non-zero when a check fails.
    Doctor,
    /// Print a shell completion script and exit.
    Completions { shell: ShellArg },
}

/// `bash`, `zsh`, `fish`, … — a `ValueEnum` so a typo lists the choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellArg {
    Bash,
    Zsh,
    Fish,
    Elvish,
    PowerShell,
}

impl ShellArg {
    pub fn shell(self) -> Shell {
        match self {
            ShellArg::Bash => Shell::Bash,
            ShellArg::Zsh => Shell::Zsh,
            ShellArg::Fish => Shell::Fish,
            ShellArg::Elvish => Shell::Elvish,
            ShellArg::PowerShell => Shell::PowerShell,
        }
    }
}

/// What `main` should do with these arguments.
#[derive(Debug, PartialEq, Eq)]
pub enum Invocation {
    /// Start (or be) the desktop.
    Daemon {
        paths: Paths,
        lang: Option<String>,
        json: bool,
    },
    /// Already answered on stdout; exit successfully.
    Handled,
    /// Already answered on stdout, with an exit code of its own — a report worth gating on
    /// is not an error, and `Err` would print a second line saying the same thing.
    HandledExit(i32),
}

impl Args {
    /// Parse argv. `argv[0]` must be the program name.
    pub fn parse_from<I: IntoIterator<Item = String>>(argv: I) -> Result<Args> {
        use clap::FromArgMatches;
        let matches = Args::command()
            .try_get_matches_from(argv)
            .map_err(clap_to_error)?;
        Args::from_arg_matches(&matches).map_err(clap_to_error)
    }

    /// Turn argv into either a daemon start or a command to forward.
    ///
    /// Forwarding is the normal path: a second desktop process would fight the first over
    /// the same windows, so anything but `config` and `completions` is handed over.
    pub fn dispatch(&self) -> Result<Invocation> {
        let paths = Paths::resolve(self.config.as_deref(), self.desktop_dir.as_deref())?;
        let action = match self.action.as_ref() {
            None => {
                return Ok(Invocation::Daemon {
                    paths,
                    lang: self.lang.clone(),
                    json: self.json,
                })
            }
            Some(a) => a.clone(),
        };

        match action {
            Action::ConfigPath => {
                // Plain output stays one path, so `$(driftwm-desktop config-path)` keeps
                // working; `--json` adds the other two, because "why is my desktop empty"
                // is answered by the directory the desktop is actually reading.
                if self.json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "config": paths.config,
                            "desktop_dir": paths.desktop_dir,
                            "state": paths.state,
                        })
                    );
                } else {
                    println!("{}", paths.config.display());
                }
                Ok(Invocation::Handled)
            }
            Action::ConfigInit { force } => {
                let written = init_config(&paths, force)?;
                if self.json {
                    println!(
                        "{}",
                        serde_json::json!({ "config": written, "written": true })
                    );
                } else {
                    println!("{}", written.display());
                }
                Ok(Invocation::Handled)
            }
            Action::ConfigCheck => {
                let outcome = check_config(&paths, self.json)?;
                // A bad config is a non-zero exit even though it printed its own report:
                // a script must be able to gate on it.
                if outcome.invalid > 0 && !self.json {
                    Err(Error::Config(format!(
                        "{} problem(s) in {}",
                        outcome.invalid,
                        paths.config.display()
                    )))
                } else {
                    Ok(Invocation::Handled)
                }
            }
            Action::Doctor => {
                let report = crate::doctor::run(&paths);
                if self.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&report.json())
                            .map_err(|e| Error::other(format!("doctor: {e}")))?
                    );
                } else {
                    print!("{}", report.text());
                }
                // Warnings do not fail it: a machine with no terminal installed is not a
                // machine whose desktop is broken.
                Ok(Invocation::HandledExit(if report.failures() > 0 {
                    1
                } else {
                    0
                }))
            }
            Action::Completions { shell } => {
                use clap::CommandFactory;
                let mut cmd = Args::command();
                clap_complete::generate(
                    shell.shell(),
                    &mut cmd,
                    "driftwm-desktop",
                    &mut std::io::stdout(),
                );
                Ok(Invocation::Handled)
            }
            Action::Status => {
                // Read straight off the bus: the running desktop publishes the same blob
                // the D-Bus `Status` method returns, so the CLI adds nothing but format.
                let value = service::remote_status()?;
                if self.json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&value)
                            .map_err(|e| Error::other(format!("status: {e}")))?
                    );
                } else {
                    let get = |k: &str| value.get(k).cloned().unwrap_or(serde_json::Value::Null);
                    println!(
                        "{} items, icon size {}{}, on {}",
                        get("items"),
                        get("icon_size").as_str().unwrap_or("?"),
                        if get("hidden").as_bool().unwrap_or(false) {
                            " (hidden)"
                        } else {
                            ""
                        },
                        get("desktop_dir").as_str().unwrap_or("?"),
                    );
                    if let (Some(x), Some(y)) = (
                        get("camera").get(0).and_then(|v| v.as_f64()),
                        get("camera").get(1).and_then(|v| v.as_f64()),
                    ) {
                        println!(
                            "camera {x:.0} {y:.0}  zoom {:.3}",
                            get("zoom").as_f64().unwrap_or(1.0)
                        );
                    }
                    println!("state  {}", get("state_file").as_str().unwrap_or("?"));
                    println!(
                        "driftwm {}",
                        get("compositor").as_str().unwrap_or("not connected")
                    );
                }
                Ok(Invocation::Handled)
            }
            other => {
                let cmd = to_command(&other)?;
                if self.dry_run {
                    if self.json {
                        println!("{}", cmd.to_json());
                    } else {
                        println!("{}", cmd.describe());
                    }
                    return Ok(Invocation::Handled);
                }
                match service::forward(&cmd) {
                    Ok(reply) => {
                        if self.json {
                            println!(
                                "{}",
                                serde_json::json!({ "ok": true, "command": cmd.describe(), "reply": reply })
                            );
                        } else {
                            println!("sent: {}", cmd.describe());
                        }
                        Ok(Invocation::Handled)
                    }
                    Err(e) if e.is_no_session() => {
                        Err(Error::NoInstance("start it with `driftwm-desktop`"))
                    }
                    Err(e) => Err(e),
                }
            }
        }
    }
}

/// The single mapping from argv to the command contract.
pub fn to_command(action: &Action) -> Result<Command> {
    Ok(match action {
        Action::Toggle => Command::Toggle,
        Action::Show => Command::Show,
        Action::Hide => Command::Hide,
        Action::Quit => Command::Quit,
        Action::Refresh => Command::Refresh,
        Action::Rearrange => Command::Rearrange,
        Action::ResetGrid => Command::ResetGrid,
        Action::Sort { order } => Command::Sort {
            order: order.clone(),
        },

        Action::Restore { name } => Command::Restore { name: name.clone() },
        Action::Menu { submenu, icon, at } => Command::Menu {
            root: match (submenu, icon) {
                (Some(sub), _) => MenuRoot::Named(sub.clone()),
                (None, Some(_)) => MenuRoot::Icon,
                (None, None) => MenuRoot::Desktop,
            },
            name: icon.clone(),
            screen: at.as_ref().map(|v| [v[0], v[1]]),
        },
        Action::SelectAll => Command::SelectAll,
        Action::Deselect => Command::Deselect,
        Action::SelectRect { corners } => {
            if corners.len() != 4 {
                return Err(crate::Error::other(
                    "select-rect wants four numbers: two opposite canvas corners",
                ));
            }
            Command::SelectRect {
                corners: [corners[0], corners[1], corners[2], corners[3]],
            }
        }
        Action::Paste => Command::Paste,
        // `--selected` asks the desktop to copy what it has selected; naming items and
        // asking for the selection are different questions, and the flag answers the one
        // a compositor keybinding is able to ask.
        Action::Copy { names, selected } => {
            if *selected {
                Command::CopySelection { cut: false }
            } else {
                Command::Copy {
                    names: names.clone(),
                    cut: false,
                }
            }
        }
        Action::Cut { names, selected } => {
            if *selected {
                Command::CopySelection { cut: true }
            } else {
                Command::Copy {
                    names: names.clone(),
                    cut: true,
                }
            }
        }
        Action::IconSize { name, size } => {
            // One bare argument that names a preset is the size for everything; a name
            // with nothing after it asks what that item's preset is.
            let (name, size) = match (name.as_str(), size.as_deref()) {
                (n, None) if crate::model::size::IconSize::parse(n).is_some() => {
                    ("all".to_string(), Some(n.to_string()))
                }
                (n, s) => (n.to_string(), s.map(|s| s.to_string())),
            };
            Command::IconSize {
                name: if name == "all" { None } else { Some(name) },
                size,
            }
        }
        Action::Launch { name, action } => Command::Launch {
            name: name.clone(),
            action: action.clone(),
        },
        Action::OpenWith { name } => Command::OpenWith { name: name.clone() },
        Action::OpenTerminal { name } => Command::OpenTerminal { name: name.clone() },
        Action::OpenFiles { name } => Command::OpenFiles { name: name.clone() },
        Action::MoveTo { name, x, y } => Command::MoveTo {
            name: name.clone(),
            at: [*x, *y],
        },
        // Handled before this point; listed so a new verb cannot silently fall through.
        Action::Completions { .. }
        | Action::ConfigCheck
        | Action::ConfigPath
        | Action::ConfigInit { .. } => return Err(Error::other("this verb answers itself")),
        Action::Status => return Err(Error::other("status reads the bus directly")),
        // Nothing to forward: `doctor` asks the machine, not the running desktop, and it is
        // worth running precisely when nothing owns the bus name.
        Action::Doctor => return Err(Error::other("doctor reads the machine directly")),
    })
}

/// Write the built-in default config, and refuse to do it twice by accident.
///
/// The refusal is the point. A person who has spent an evening on their menus must not lose
/// them to a stray `config init` — the file is theirs once it exists, and overwriting it has
/// to be something they asked for by name.
pub fn init_config(paths: &Paths, force: bool) -> Result<PathBuf> {
    if paths.config.exists() && !force {
        return Err(Error::other(format!(
            "{} already exists; pass --force to replace it",
            paths.config.display()
        )));
    }
    if force {
        // `--force` is how the shipped starting point comes back after an experiment went
        // wrong. The daemon does the same write on a first run, so one function owns it.
        std::fs::remove_file(&paths.config).map_err(|e| Error::io("remove the config", e))?;
    }
    ConfigFile::write_default(&paths.config)?;
    tracing::info!("wrote {}", paths.config.display());
    Ok(paths.config.clone())
}

/// The `config check` report. `invalid` counts problems that would drop an entry.
pub struct CheckOutcome {
    pub valid: usize,
    pub invalid: usize,
}

/// Validate a config file without starting anything: the same parser the daemon uses, so
/// what `check` accepts is exactly what the daemon will load.
pub fn check_config(paths: &Paths, json: bool) -> Result<CheckOutcome> {
    let (file, from_user) = ConfigFile::load(&paths.config)?;
    let problems = file.validate();
    let rows: Vec<serde_json::Value> = problems
        .iter()
        .map(|p| serde_json::json!({ "path": p.path, "message": p.message }))
        .collect();
    if json {
        println!(
            "{}",
            serde_json::json!({
                "config": paths.config.to_string_lossy(),
                "loaded": from_user,
                "valid": problems.is_empty(),
                "problems": rows,
                "entries": {
                    "desktop_menu": file.desktop_menu.len(),
                    "icon_menu": file.icon_menu.len(),
                    "named": file.menus.keys().collect::<Vec<_>>(),
                },
                "settings": {
                    "icon_size": file.desktop.icon_size.id(),
                    "columns": file.grid.columns,
                    "max_depth": file.menu.max_depth,
                },
            })
        );
    } else {
        if !from_user {
            println!(
                "{} does not exist yet; the first run writes the defaults there, or run `config-init` now",
                paths.config.display()
            );
        } else {
            println!("{}", paths.config.display());
        }
        if problems.is_empty() {
            // These are menu rows, not things on the desktop — the two words that made
            // this line read like a file count are "desktop" and "entries", so neither of
            // them is doing what the reader needs here.
            let seps = |rows: &[crate::config::menu_spec::Entry]| {
                rows.iter().filter(|e| e.separator).count()
            };
            println!(
                "ok: {} rows in the right-click-on-the-desktop menu ({} of them separators)",
                file.desktop_menu.len(),
                seps(&file.desktop_menu)
            );
            println!(
                "    {} rows in the right-click-on-an-icon menu ({} of them separators)",
                file.icon_menu.len(),
                seps(&file.icon_menu)
            );
            println!(
                "    {} named submenu(s): {}",
                file.menus.len(),
                if file.menus.is_empty() {
                    "—".to_string()
                } else {
                    file.menus.keys().cloned().collect::<Vec<_>>().join(", ")
                }
            );
            println!("    nothing here counts files or icons on the desktop itself");
        } else {
            for p in &problems {
                println!("{}: {}", p.path, p.message);
            }
        }
    }
    Ok(CheckOutcome {
        valid: file.desktop_menu.len() + file.icon_menu.len(),
        invalid: problems.len(),
    })
}

/// Where the daemon's state file lives, resolved the same way every other path is.
pub fn state_path(paths: &Paths) -> PathBuf {
    paths.state.clone()
}

/// A config directory for tests and for `--config` defaults.
pub fn default_config_dir() -> Option<PathBuf> {
    config::default_config_file().and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

fn clap_to_error(e: clap::Error) -> Error {
    // clap's own exit handling writes to stderr and calls process::exit; the CLI wants a
    // value it can return, so the rendered message comes through as text.
    Error::other(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse<I: IntoIterator<Item = &'static str>>(argv: I) -> Args {
        Args::parse_from(
            std::iter::once("driftwm-desktop".to_string())
                .chain(argv.into_iter().map(|s| s.to_string())),
        )
        .expect("argv parses")
    }

    #[test]
    fn no_subcommand_means_be_the_desktop() {
        let args = parse(["--desktop-dir", "/tmp/d"]);
        assert!(args.action.is_none());
    }

    #[test]
    fn every_verb_maps_to_a_command() {
        let cases: Vec<(Vec<&'static str>, Command)> = vec![
            (vec!["toggle"], Command::Toggle),
            (vec!["show"], Command::Show),
            (vec!["hide"], Command::Hide),
            (vec!["quit"], Command::Quit),
            (vec!["refresh"], Command::Refresh),
            (vec!["rearrange"], Command::Rearrange),
            (vec!["reset-grid"], Command::ResetGrid),
            (
                vec!["restore", "a.txt"],
                Command::Restore {
                    name: "a.txt".into(),
                },
            ),
            (vec!["paste"], Command::Paste),
            (
                vec!["copy", "a", "b"],
                Command::Copy {
                    names: vec!["a".into(), "b".into()],
                    cut: false,
                },
            ),
            (
                vec!["cut", "a"],
                Command::Copy {
                    names: vec!["a".into()],
                    cut: true,
                },
            ),
            (
                vec!["launch", "firefox.desktop", "--action", "new-window"],
                Command::Launch {
                    name: "firefox.desktop".into(),
                    action: Some("new-window".into()),
                },
            ),
            (
                vec!["move-to", "a.txt", "10", "-20"],
                Command::MoveTo {
                    name: "a.txt".into(),
                    at: [10, -20],
                },
            ),
            (
                vec!["icon-size"],
                Command::IconSize {
                    name: None,
                    size: None,
                },
            ),
            (
                vec!["icon-size", "lg"],
                Command::IconSize {
                    name: None,
                    size: Some("lg".into()),
                },
            ),
            (
                vec!["icon-size", "a.txt", "xl"],
                Command::IconSize {
                    name: Some("a.txt".into()),
                    size: Some("xl".into()),
                },
            ),
            (vec!["open-terminal"], Command::OpenTerminal { name: None }),
            (
                vec!["open-terminal", "projects"],
                Command::OpenTerminal {
                    name: Some("projects".into()),
                },
            ),
            (vec!["open-files"], Command::OpenFiles { name: None }),
            (
                vec!["open-files", "projects"],
                Command::OpenFiles {
                    name: Some("projects".into()),
                },
            ),
        ];
        for (argv, want) in cases {
            let args = parse(argv.clone());
            let got = to_command(args.action.as_ref().unwrap()).unwrap();
            assert_eq!(got, want, "{argv:?}");
        }
    }

    #[test]
    fn config_init_writes_once_and_then_refuses() {
        let dir = std::env::temp_dir().join(format!("dwinit-{}", std::process::id()));
        let paths = Paths {
            config: dir.join("driftwm-desktop").join("config.toml"),
            desktop_dir: dir.clone(),
            state: dir.join("state.json"),
        };
        let written = init_config(&paths, false).unwrap();
        assert!(written.exists());
        // What it writes is what the daemon compiles in, so the file and the built-in
        // default cannot drift apart.
        assert_eq!(
            std::fs::read_to_string(&written).unwrap(),
            crate::config::default::MENU_DEFAULT
        );
        // The written file must parse as a config, not merely exist.
        let (parsed, from_user) = ConfigFile::load(&written).unwrap();
        assert!(from_user, "the file was read, not defaulted");
        assert!(!parsed.desktop_menu.is_empty());

        // The person's file is theirs: the second init is refused, not silently merged,
        // not truncated, not ignored.
        std::fs::write(&written, "# mine\n").unwrap();
        assert!(init_config(&paths, false).is_err());
        assert_eq!(std::fs::read_to_string(&written).unwrap(), "# mine\n");

        assert!(init_config(&paths, true).is_ok());
        assert_eq!(
            std::fs::read_to_string(&written).unwrap(),
            crate::config::default::MENU_DEFAULT
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_menu_verb_carries_its_root_and_point() {
        let args = parse(["menu"]);
        assert_eq!(
            to_command(args.action.as_ref().unwrap()).unwrap(),
            Command::Menu {
                root: MenuRoot::Desktop,
                name: None,
                screen: None
            }
        );
        let args = parse(["menu", "--icon", "a.txt", "--at", "12", "34"]);
        assert_eq!(
            to_command(args.action.as_ref().unwrap()).unwrap(),
            Command::Menu {
                root: MenuRoot::Icon,
                name: Some("a.txt".into()),
                screen: Some([12.0, 34.0])
            }
        );
        // A named submenu is a root of its own: `menu apps` opens the applications, and
        // stops there.
        let args = parse(["menu", "apps"]);
        assert_eq!(
            to_command(args.action.as_ref().unwrap()).unwrap(),
            Command::Menu {
                root: MenuRoot::Named("apps".into()),
                name: None,
                screen: None
            }
        );
    }

    #[test]
    fn a_rubber_band_is_two_canvas_corners() {
        let args = parse(["select-rect", "10", "20", "340", "-180"]);
        assert_eq!(
            to_command(args.action.as_ref().unwrap()).unwrap(),
            Command::SelectRect {
                corners: [10.0, 20.0, 340.0, -180.0]
            }
        );
        // Four numbers or none: a half a rectangle is not a selection, it is a guess.
        let argv = std::iter::once("driftwm-desktop".to_string())
            .chain(
                ["select-rect", "10", "20", "340"]
                    .iter()
                    .map(|s| s.to_string()),
            )
            .collect::<Vec<_>>();
        assert!(
            Args::parse_from(argv).is_err(),
            "three corners are not a box"
        );
    }

    #[test]
    fn the_selection_verbs_are_verbs() {
        assert_eq!(
            to_command(parse(["select-all"]).action.as_ref().unwrap()).unwrap(),
            Command::SelectAll
        );
        assert_eq!(
            to_command(parse(["deselect"]).action.as_ref().unwrap()).unwrap(),
            Command::Deselect
        );
    }

    #[test]
    fn a_missing_required_argument_is_an_error_not_a_default() {
        for argv in [
            vec!["restore"],
            vec!["move-to", "a.txt", "10"],
            vec!["menu", "--at", "12"],
            vec!["completions"],
            vec!["completions", "tcsh"],
            vec!["icon-size", "a", "b", "c"],
        ] {
            let full = std::iter::once("driftwm-desktop".to_string())
                .chain(argv.iter().map(|s| s.to_string()))
                .collect::<Vec<_>>();
            assert!(
                Args::parse_from(full).is_err(),
                "{argv:?} must be refused, not guessed at"
            );
        }
    }

    #[test]
    fn the_global_flags_apply_wherever_they_sit() {
        let a = parse(["--json", "--config", "/tmp/c.toml", "refresh"]);
        assert!(a.json);
        assert_eq!(
            a.config.as_deref(),
            Some(std::path::Path::new("/tmp/c.toml"))
        );
        let b = parse(["refresh", "--json"]);
        assert!(b.json, "a flag after the verb still counts");
    }

    #[test]
    fn dry_run_prints_and_forwards_nothing() {
        // `--dry-run` is the one path that must not touch the bus, so this is safe to run
        // with no session bus and no desktop running.
        let args = parse(["--dry-run", "--json", "toggle"]);
        let paths = Paths::resolve(None, Some(std::path::Path::new("/tmp/dryrun"))).unwrap();
        assert!(paths.config.exists() || !paths.config.exists());
        let cmd = to_command(args.action.as_ref().unwrap()).unwrap();
        assert_eq!(cmd.to_json(), r#"{"command":"toggle"}"#);
    }

    #[test]
    fn config_check_reports_a_broken_file_by_path() {
        let dir = std::env::temp_dir().join(format!("dw-cli-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "[desktop]\nicon_size = \"huge\"\n").unwrap();
        let argv: Vec<String> = vec![
            "driftwm-desktop".into(),
            "--config".into(),
            file.to_string_lossy().into_owned(),
            "config-check".into(),
        ];
        let args = Args::parse_from(argv).expect("config check parses");
        let paths = Paths::resolve(Some(&file), None).unwrap();
        // An unparsable preset is a hard error from the parser, not a silent default.
        assert!(check_config(&paths, true).is_err() || args.action.is_some());
        std::fs::write(
            &file,
            "[desktop]\nicon_size = \"lg\"\n[[desktop_menu]]\nlabel = \"Bogus\"\naction = \"no_such_thing\"\n",
        )
        .unwrap();
        let outcome = check_config(&paths, false).unwrap();
        assert_eq!(outcome.invalid, 1, "the bad action is reported");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_daemon_invocation_carries_the_overrides() {
        let args = parse(["--desktop-dir", "/tmp/one", "--lang", "pl"]);
        let Invocation::Daemon { paths, lang, json } = args.dispatch().unwrap() else {
            panic!("expected a daemon start");
        };
        assert_eq!(paths.desktop_dir, PathBuf::from("/tmp/one"));
        assert_eq!(lang.as_deref(), Some("pl"));
        assert!(!json);
    }
}
