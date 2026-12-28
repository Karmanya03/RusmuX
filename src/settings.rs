use crate::{fonts, storage};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const MAX_PREFERENCES_BYTES: u64 = 64 * 1024;

pub struct ThemePreset {
    pub name: &'static str,
    pub background: &'static str,
    pub foreground: &'static str,
    pub accent: &'static str,
}

pub const THEMES: &[ThemePreset] = &[
    ThemePreset {
        name: "Midnight",
        background: "#101118",
        foreground: "#D9DCE5",
        accent: "#89B4FA",
    },
    ThemePreset {
        name: "Matrix",
        background: "#07110B",
        foreground: "#B7FFB0",
        accent: "#39FF88",
    },
    ThemePreset {
        name: "Cyberpunk",
        background: "#0D0B1F",
        foreground: "#E6E6FF",
        accent: "#FF2E97",
    },
    ThemePreset {
        name: "Nord",
        background: "#2E3440",
        foreground: "#D8DEE9",
        accent: "#88C0D0",
    },
    ThemePreset {
        name: "Catppuccin",
        background: "#1E1E2E",
        foreground: "#CDD6F4",
        accent: "#CBA6F7",
    },
    ThemePreset {
        name: "Dracula",
        background: "#282A36",
        foreground: "#F8F8F2",
        accent: "#BD93F9",
    },
    ThemePreset {
        name: "Paper",
        background: "#FAFAFA",
        foreground: "#1F2430",
        accent: "#0E7490",
    },
    ThemePreset {
        name: "Kali",
        background: "#0B0F14",
        foreground: "#E4E9F2",
        accent: "#2BD576",
    },
    ThemePreset {
        name: "Tokyo Night",
        background: "#1A1B26",
        foreground: "#C0CAF5",
        accent: "#7AA2F7",
    },
    ThemePreset {
        name: "Gruvbox",
        background: "#282828",
        foreground: "#EBDBB2",
        accent: "#FABD2F",
    },
    ThemePreset {
        name: "Solarized Dark",
        background: "#002B36",
        foreground: "#93A1A1",
        accent: "#268BD2",
    },
];

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

impl CursorShape {
    pub fn label(self) -> &'static str {
        match self {
            Self::Block => "Block",
            Self::Bar => "Bar",
            Self::Underline => "Underline",
        }
    }

    pub fn shifted(self, direction: i8) -> Self {
        let order = [Self::Block, Self::Bar, Self::Underline];
        let current = order.iter().position(|shape| *shape == self).unwrap_or(0) as i32;
        let next = (current + i32::from(direction)).rem_euclid(order.len() as i32) as usize;
        order[next]
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub font_family: String,
    pub font_size: u8,
    pub scrollback: usize,
    pub unlimited_scrollback: bool,
    pub background: String,
    pub foreground: String,
    pub accent: String,
    pub high_contrast: bool,
    pub local_history_enabled: bool,
    pub efficiency_mode: bool,
    pub window_padding: u8,
    pub window_decorations: bool,
    pub remember_window_size: bool,
    pub window_width: u32,
    pub window_height: u32,
    pub cursor_shape: CursorShape,
    pub cursor_blink: bool,
    pub show_scrollbar: bool,
    pub copy_on_select: bool,
    pub mouse_click_cursor: bool,
    pub startup_banner: bool,
    pub bell_enabled: bool,
    pub allow_osc52: bool,
    pub paste_guard: bool,
    pub restore_session: bool,
    pub restore_scrollback: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_family: "auto".into(),
            font_size: 15,
            scrollback: 10_000,
            unlimited_scrollback: false,
            background: "#101118".into(),
            foreground: "#D9DCE5".into(),
            accent: "#89B4FA".into(),
            high_contrast: false,
            local_history_enabled: false,
            efficiency_mode: false,
            window_padding: 18,
            window_decorations: true,
            remember_window_size: true,
            window_width: 1024,
            window_height: 700,
            cursor_shape: CursorShape::Block,
            cursor_blink: true,
            show_scrollbar: true,
            copy_on_select: false,
            mouse_click_cursor: true,
            startup_banner: true,
            bell_enabled: true,
            allow_osc52: false,
            paste_guard: true,
            restore_session: true,
            restore_scrollback: false,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let source = storage::read_limited_string(path, MAX_PREFERENCES_BYTES, "preferences file")?;
        let mut settings: Self = toml::from_str(&source)
            .with_context(|| format!("parsing preferences file {}", path.display()))?;
        if !fonts::is_known_font_name(&settings.font_family) {
            eprintln!("rusmux: saved font family is no longer supported; using auto");
            settings.font_family = "auto".into();
        }
        settings.validate()?;
        Ok(settings)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let text = toml::to_string_pretty(self).context("serializing preferences")?;
        storage::write_private_atomic(path, &text)
    }

    pub fn validate(&self) -> Result<()> {
        if !fonts::is_known_font_name(&self.font_family) {
            bail!("font_family must be \"auto\" or a supported font family name");
        }
        if !(10..=32).contains(&self.font_size) {
            bail!("font_size must be between 10 and 32");
        }
        if !(1_000..=100_000).contains(&self.scrollback) {
            bail!("scrollback must be between 1000 and 100000 lines");
        }
        if self.window_padding > 24 {
            bail!("window_padding must be between 0 and 24 pixels");
        }
        if !(480..=7680).contains(&self.window_width) || !(320..=4320).contains(&self.window_height)
        {
            bail!("saved window size is outside the supported range");
        }
        for (name, value) in [
            ("background", &self.background),
            ("foreground", &self.foreground),
            ("accent", &self.accent),
        ] {
            parse_color(value).with_context(|| format!("invalid {name} color"))?;
        }
        Ok(())
    }

    /// Scrollback capacity passed to the terminal parser. Unlimited mode keeps
    /// every row since the parser was created (or since unlimited mode was
    /// enabled for it).
    pub fn effective_scrollback(&self) -> usize {
        if self.unlimited_scrollback {
            usize::MAX
        } else {
            self.scrollback
        }
    }

    pub fn colors(&self) -> (u32, u32, u32) {
        if self.high_contrast {
            return (0x0000_0000, 0x00FF_FFFF, 0x00FF_FF00);
        }
        (
            parse_color(&self.background).unwrap_or(0x0010_1118),
            parse_color(&self.foreground).unwrap_or(0x00D9_DCE5),
            parse_color(&self.accent).unwrap_or(0x0089_B4FA),
        )
    }

    pub fn theme_index(&self) -> Option<usize> {
        THEMES.iter().position(|theme| {
            self.background == theme.background
                && self.foreground == theme.foreground
                && self.accent == theme.accent
        })
    }

    pub fn theme_name(&self) -> &'static str {
        self.theme_index()
            .map(|index| THEMES[index].name)
            .unwrap_or("Custom")
    }

    pub fn apply_theme(&mut self, index: usize) {
        let theme = &THEMES[index % THEMES.len()];
        self.background = theme.background.into();
        self.foreground = theme.foreground.into();
        self.accent = theme.accent.into();
    }
}

#[cfg(windows)]
pub fn config_path() -> Result<std::path::PathBuf> {
    let app_data = std::env::var_os("APPDATA")
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|user| {
                std::path::PathBuf::from(user)
                    .join("AppData")
                    .join("Roaming")
                    .into_os_string()
            })
        })
        .context("APPDATA and USERPROFILE are not set")?;
    Ok(std::path::PathBuf::from(app_data)
        .join("RusmuX")
        .join("config.toml"))
}

#[cfg(not(windows))]
pub fn config_path() -> Result<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
        return Ok(std::path::PathBuf::from(path)
            .join("rusmux")
            .join("config.toml"));
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    let mut path = std::path::PathBuf::from(home);
    if cfg!(target_os = "macos") {
        path.push("Library/Application Support/Rusmux");
    } else {
        path.push(".config/rusmux");
    }
    path.push("config.toml");
    Ok(path)
}

pub fn parse_color(value: &str) -> Result<u32> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("expected a six-digit hex color such as #89B4FA");
    }
    u32::from_str_radix(digits, 16).context("parsing hexadecimal color")
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::config_path;
    use super::{CursorShape, Settings, THEMES, parse_color};

    #[test]
    fn parses_colors_and_rejects_invalid_input() {
        assert_eq!(parse_color("#89B4FA").unwrap(), 0x89B4FA);
        assert!(parse_color("red").is_err());
    }

    #[test]
    fn validates_font_and_scrollback_bounds() {
        let mut settings = Settings::default();
        assert!(settings.validate().is_ok());
        assert_eq!(settings.font_family, "auto");
        settings.font_size = 9;
        assert!(settings.validate().is_err());
        settings.font_size = 15;
        settings.font_family = "Comic Sans MS".into();
        assert!(settings.validate().is_err());
        settings.font_family = "../../evil.ttf".into();
        assert!(settings.validate().is_err());
        settings.font_family = "JetBrains Mono".into();
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn unlimited_scrollback_overrides_the_line_limit() {
        let mut settings = Settings::default();
        assert_eq!(settings.effective_scrollback(), 10_000);
        settings.unlimited_scrollback = true;
        settings.scrollback = 2_000;
        assert_eq!(settings.effective_scrollback(), usize::MAX);
        assert!(settings.validate().is_ok());
        settings.unlimited_scrollback = false;
        assert_eq!(settings.effective_scrollback(), 2_000);
    }

    #[test]
    fn validates_window_options() {
        let mut settings = Settings {
            window_padding: 25,
            ..Settings::default()
        };
        assert!(settings.validate().is_err());
        settings.window_padding = 24;
        settings.window_width = 100;
        assert!(settings.validate().is_err());
        settings.window_width = 1024;
        settings.window_height = 9000;
        assert!(settings.validate().is_err());
    }

    #[test]
    fn high_contrast_palette_overrides_custom_terminal_colors() {
        let settings = Settings {
            background: "#FFFFFF".into(),
            foreground: "#000000".into(),
            accent: "#FF00FF".into(),
            high_contrast: true,
            ..Settings::default()
        };

        assert_eq!(settings.colors(), (0x000000, 0xFFFFFF, 0xFFFF00));
    }

    #[test]
    fn round_trips_preferences() {
        let path =
            std::env::temp_dir().join(format!("rusmux-settings-{}.toml", std::process::id()));
        let mut settings = Settings {
            font_family: "Consolas".into(),
            font_size: 18,
            scrollback: 20_000,
            unlimited_scrollback: true,
            high_contrast: true,
            local_history_enabled: true,
            efficiency_mode: true,
            window_padding: 20,
            window_decorations: false,
            copy_on_select: true,
            startup_banner: false,
            bell_enabled: false,
            restore_session: false,
            restore_scrollback: true,
            cursor_shape: CursorShape::Bar,
            cursor_blink: false,
            allow_osc52: true,
            paste_guard: false,
            ..Settings::default()
        };
        let custom = "#010203".to_owned();
        settings.background = custom.clone();
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.font_family, "Consolas");
        assert_eq!(loaded.font_size, settings.font_size);
        assert_eq!(loaded.scrollback, settings.scrollback);
        assert!(loaded.unlimited_scrollback);
        assert_eq!(loaded.efficiency_mode, settings.efficiency_mode);
        assert_eq!(loaded.high_contrast, settings.high_contrast);
        assert_eq!(loaded.local_history_enabled, settings.local_history_enabled);
        assert_eq!(loaded.window_padding, 20);
        assert!(!loaded.window_decorations);
        assert!(loaded.copy_on_select);
        assert!(!loaded.startup_banner);
        assert!(!loaded.bell_enabled);
        assert!(!loaded.restore_session);
        assert!(loaded.restore_scrollback);
        assert_eq!(loaded.cursor_shape, CursorShape::Bar);
        assert!(!loaded.cursor_blink);
        assert!(loaded.allow_osc52);
        assert!(!loaded.paste_guard);
        assert_eq!(loaded.background, custom);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn older_preferences_default_new_window_options() {
        let path = std::env::temp_dir().join(format!(
            "rusmux-settings-legacy-{}.toml",
            std::process::id()
        ));
        std::fs::write(&path, "font_size = 18\n").unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.font_family, "auto");
        assert!(!loaded.efficiency_mode);
        assert!(!loaded.high_contrast);
        assert!(!loaded.local_history_enabled);
        assert_eq!(loaded.window_padding, 18);
        assert!(loaded.window_decorations);
        assert!(loaded.remember_window_size);
        assert_eq!(loaded.cursor_shape, CursorShape::Block);
        assert!(loaded.cursor_blink);
        assert!(!loaded.allow_osc52);
        assert!(loaded.paste_guard);
        assert!(loaded.show_scrollbar);
        assert!(!loaded.copy_on_select);
        assert!(loaded.mouse_click_cursor);
        assert!(loaded.startup_banner);
        assert!(loaded.bell_enabled);
        assert!(loaded.restore_session);
        assert!(!loaded.restore_scrollback);
        assert!(!loaded.unlimited_scrollback);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn removed_saved_font_family_falls_back_to_auto_and_keeps_other_options() {
        let path = std::env::temp_dir().join(format!(
            "rusmux-settings-removed-font-{}.toml",
            std::process::id()
        ));
        std::fs::write(
            &path,
            "font_family = \"DejaVu Sans Mono\"\nfont_size = 18\nhigh_contrast = true\n",
        )
        .unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.font_family, "auto");
        assert_eq!(loaded.font_size, 18);
        assert!(loaded.high_contrast);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn themes_cycle_and_name_custom_colors() {
        let mut settings = Settings::default();
        assert_eq!(settings.theme_name(), "Midnight");
        for (index, theme) in THEMES.iter().enumerate() {
            settings.apply_theme(index);
            assert_eq!(settings.theme_name(), theme.name);
            assert_eq!(settings.theme_index(), Some(index));
        }
        settings.background = "#000001".into();
        assert_eq!(settings.theme_name(), "Custom");
        assert_eq!(settings.theme_index(), None);
        assert_eq!(CursorShape::Block.shifted(1), CursorShape::Bar);
        assert_eq!(CursorShape::Block.shifted(-1), CursorShape::Underline);
    }

    #[cfg(windows)]
    #[test]
    fn windows_config_path_uses_rusmux_under_roaming_appdata() {
        let path = config_path().unwrap();
        assert_eq!(path.file_name().unwrap(), "config.toml");
        assert_eq!(path.parent().unwrap().file_name().unwrap(), "RusmuX");
        assert_eq!(
            path.parent()
                .unwrap()
                .parent()
                .unwrap()
                .file_name()
                .unwrap(),
            "Roaming"
        );
    }
}
