use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Settings {
    pub font_size: u8,
    pub scrollback: usize,
    pub background: String,
    pub foreground: String,
    pub accent: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font_size: 15,
            scrollback: 10_000,
            background: "#101118".into(),
            foreground: "#D9DCE5".into(),
            accent: "#89B4FA".into(),
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let source = fs::read_to_string(path)
            .with_context(|| format!("reading preferences file {}", path.display()))?;
        let settings: Self = toml::from_str(&source)
            .with_context(|| format!("parsing preferences file {}", path.display()))?;
        settings.validate()?;
        Ok(settings)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let parent = path.parent().context("preferences path has no parent")?;
        fs::create_dir_all(parent)
            .with_context(|| format!("creating preferences directory {}", parent.display()))?;
        let text = toml::to_string_pretty(self).context("serializing preferences")?;
        let temp = path.with_file_name(format!("config.toml.{}.tmp", std::process::id()));
        fs::write(&temp, text).with_context(|| format!("writing {}", temp.display()))?;
        #[cfg(windows)]
        if path.exists() {
            fs::remove_file(path).with_context(|| format!("replacing {}", path.display()))?;
        }
        fs::rename(&temp, path).with_context(|| format!("installing {}", path.display()))?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if !(10..=32).contains(&self.font_size) {
            bail!("font_size must be between 10 and 32");
        }
        if !(1_000..=100_000).contains(&self.scrollback) {
            bail!("scrollback must be between 1000 and 100000 lines");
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

    pub fn colors(&self) -> (u32, u32, u32) {
        (
            parse_color(&self.background).unwrap_or(0x0010_1118),
            parse_color(&self.foreground).unwrap_or(0x00D9_DCE5),
            parse_color(&self.accent).unwrap_or(0x0089_B4FA),
        )
    }
}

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
    use super::{Settings, parse_color};

    #[test]
    fn parses_colors_and_rejects_invalid_input() {
        assert_eq!(parse_color("#89B4FA").unwrap(), 0x89B4FA);
        assert!(parse_color("red").is_err());
    }

    #[test]
    fn validates_font_and_scrollback_bounds() {
        let mut settings = Settings::default();
        assert!(settings.validate().is_ok());
        settings.font_size = 9;
        assert!(settings.validate().is_err());
    }

    #[test]
    fn round_trips_preferences() {
        let path =
            std::env::temp_dir().join(format!("rusmux-settings-{}.toml", std::process::id()));
        let settings = Settings {
            font_size: 18,
            scrollback: 20_000,
            background: "#101118".into(),
            foreground: "#D9DCE5".into(),
            accent: "#89B4FA".into(),
        };
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap();
        assert_eq!(loaded.font_size, settings.font_size);
        assert_eq!(loaded.scrollback, settings.scrollback);
        std::fs::remove_file(path).unwrap();
    }
}
