//! Icon size presets (§6) and the per-item overrides that ride with them.
//!
//! A preset is two numbers the UI needs — the themed icon's pixel size and the label's
//! font scale — never a window geometry: the window is measured from the label with
//! Pango, so the theme's own fonts keep their say.

use serde::{Deserialize, Serialize};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum IconSize {
    Sm,
    #[default]
    Md,
    Lg,
    Xl,
}

impl IconSize {
    pub const ALL: &[IconSize] = &[IconSize::Sm, IconSize::Md, IconSize::Lg, IconSize::Xl];

    /// Themed icon edge, device-independent px (`gtk::Image::set_pixel_size`).
    pub fn px(self) -> i32 {
        match self {
            IconSize::Sm => 32,
            IconSize::Md => 48,
            IconSize::Lg => 72,
            IconSize::Xl => 96,
        }
    }

    /// Label font scale against the theme font — applied through CSS on the label, so
    /// the family stays the user's.
    pub fn label_scale(self) -> f64 {
        match self {
            IconSize::Sm => 0.85,
            IconSize::Md => 1.00,
            IconSize::Lg => 1.15,
            IconSize::Xl => 1.30,
        }
    }

    /// Spelling in config, state and CLI arguments.
    pub fn id(self) -> &'static str {
        match self {
            IconSize::Sm => "sm",
            IconSize::Md => "md",
            IconSize::Lg => "lg",
            IconSize::Xl => "xl",
        }
    }

    pub fn parse(s: &str) -> Option<IconSize> {
        match s.trim().to_ascii_lowercase().as_str() {
            "sm" | "small" => Some(IconSize::Sm),
            "md" | "medium" | "default" => Some(IconSize::Md),
            "lg" | "large" => Some(IconSize::Lg),
            "xl" | "extra-large" | "xlarge" => Some(IconSize::Xl),
            _ => None,
        }
    }

    /// Vertical extent of an icon-plus-label window before the label's own height:
    /// the icon plus the gap above and below it.
    pub fn icon_block_height(self) -> i32 {
        self.px() + 20
    }

    /// The next preset down, or `self`.
    pub fn smaller(self) -> IconSize {
        IconSize::ALL
            .iter()
            .filter(|s| **s < self)
            .max()
            .copied()
            .unwrap_or(self)
    }

    /// The next preset up, or `self`.
    pub fn larger(self) -> IconSize {
        IconSize::ALL
            .iter()
            .filter(|s| **s > self)
            .min()
            .copied()
            .unwrap_or(self)
    }
}

impl std::fmt::Display for IconSize {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.id())
    }
}

impl std::str::FromStr for IconSize {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        IconSize::parse(s).ok_or_else(|| format!("unknown icon size {s:?}, expected sm|md|lg|xl"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_match_the_plan() {
        assert_eq!(
            IconSize::ALL.iter().map(|s| s.px()).collect::<Vec<_>>(),
            vec![32, 48, 72, 96]
        );
        let scales: Vec<f32> = IconSize::ALL
            .iter()
            .map(|s| s.label_scale() as f32)
            .collect();
        assert_eq!(scales, vec![0.85, 1.0, 1.15, 1.30]);
        assert_eq!(IconSize::default(), IconSize::Md);
    }

    #[test]
    fn parses_the_cli_spellings() {
        for (s, want) in [
            ("sm", IconSize::Sm),
            ("SM", IconSize::Sm),
            ("small", IconSize::Sm),
            ("md", IconSize::Md),
            ("lg", IconSize::Lg),
            ("xl", IconSize::Xl),
        ] {
            assert_eq!(IconSize::parse(s), Some(want), "{s}");
        }
        assert_eq!(IconSize::parse("xxl"), None);
        assert!("xxl".parse::<IconSize>().is_err());
    }

    #[test]
    fn state_and_toml_use_the_short_names() {
        assert_eq!(serde_json::to_string(&IconSize::Lg).unwrap(), "\"lg\"");
        assert_eq!(IconSize::Xl.id(), "xl");
        // TOML's document root is a table, so a preset appears as the value of a key.
        #[derive(Deserialize)]
        struct Cfg {
            icon_size: IconSize,
        }
        let parsed: Cfg = toml::from_str("icon_size = \"xl\"").unwrap();
        assert_eq!(parsed.icon_size, IconSize::Xl);
    }

    #[test]
    fn ladder_steps_one_preset_at_a_time() {
        assert_eq!(IconSize::Sm.smaller(), IconSize::Sm);
        assert_eq!(IconSize::Sm.larger(), IconSize::Md);
        assert_eq!(IconSize::Lg.smaller(), IconSize::Md);
        assert_eq!(IconSize::Xl.larger(), IconSize::Xl);
    }
}
