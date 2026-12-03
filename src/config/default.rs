//! The compiled-in default assets. Users get a file *and* these: nothing in the
//! program requires a config file to exist, and a locale or menu translation PR needs
//! no rebuild beyond `cargo build` (the packaged tree also ships them under
//! `$out/share/driftwm-desktop/` for editing in place).

/// `assets/menu.default.toml` — also what `config init` writes.
pub const MENU_DEFAULT: &str = include_str!("../../assets/menu.default.toml");

/// Built-in catalogues; on disk they stay editable JSON (translation PRs stay trivial).
pub const LOCALES: &[(&str, &str)] = &[
    ("en", include_str!("../../assets/locales/en.json")),
    ("pl", include_str!("../../assets/locales/pl.json")),
];
