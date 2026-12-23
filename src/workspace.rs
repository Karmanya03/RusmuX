use crate::storage;
use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_WORKSPACE_BYTES: u64 = 1024 * 1024;
const MAX_TABS: usize = 32;
const MAX_TITLE_CHARS: usize = 64;
pub const MAX_SCROLLBACK_SNAPSHOT_BYTES: usize = 32 * 1024;
const MAX_SCROLLBACK_SNAPSHOT_ENCODED_BYTES: usize = MAX_SCROLLBACK_SNAPSHOT_BYTES / 3 * 4 + 4;
pub const MAX_TOTAL_SCROLLBACK_BYTES: usize = 256 * 1024;
pub const MIN_SPLIT_RATIO: f32 = 0.2;
pub const MAX_SPLIT_RATIO: f32 = 0.8;

fn default_split_ratio() -> f32 {
    0.5
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workspace {
    pub tabs: Vec<WorkspaceTab>,
    pub active_tab: usize,
    pub active_right_pane: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkspaceTab {
    pub custom_title: Option<String>,
    pub split: bool,
    #[serde(default = "default_split_ratio")]
    pub split_ratio: f32,
    #[serde(default)]
    pub left_directory: Option<PathBuf>,
    #[serde(default)]
    pub right_directory: Option<PathBuf>,
    /// Optional base64 plain-text tail of the pane's output, saved only when
    /// the user opts in to scrollback restoration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_scrollback: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_scrollback: Option<String>,
}

impl WorkspaceTab {
    pub fn left_scrollback_bytes(&self) -> Option<Vec<u8>> {
        self.left_scrollback
            .as_deref()
            .and_then(|value| decode_scrollback(value).ok())
    }

    pub fn right_scrollback_bytes(&self) -> Option<Vec<u8>> {
        self.right_scrollback
            .as_deref()
            .and_then(|value| decode_scrollback(value).ok())
    }
}

pub fn encode_scrollback(bytes: &[u8]) -> Result<String> {
    if bytes.len() > MAX_SCROLLBACK_SNAPSHOT_BYTES {
        bail!("scrollback snapshot exceeds its size limit");
    }
    validate_scrollback_text(bytes)?;
    Ok(STANDARD_NO_PAD.encode(bytes))
}

fn decode_scrollback(value: &str) -> Result<Vec<u8>> {
    if value.len() > MAX_SCROLLBACK_SNAPSHOT_ENCODED_BYTES {
        bail!("scrollback snapshot exceeds its size limit");
    }
    let bytes = STANDARD_NO_PAD
        .decode(value)
        .context("scrollback snapshot is not valid base64")?;
    if bytes.len() > MAX_SCROLLBACK_SNAPSHOT_BYTES {
        bail!("scrollback snapshot exceeds its size limit");
    }
    validate_scrollback_text(&bytes)?;
    Ok(bytes)
}

fn validate_scrollback_text(bytes: &[u8]) -> Result<()> {
    let text = std::str::from_utf8(bytes).context("scrollback snapshot is not valid UTF-8")?;
    for ch in text.chars() {
        if ch == '\n' || ch == '\t' {
            continue;
        }
        if ch.is_control()
            || matches!(
                ch as u32,
                0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
            )
        {
            bail!("scrollback snapshot contains unsupported control characters");
        }
    }
    Ok(())
}

impl Workspace {
    pub fn load(path: &Path) -> Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let source = storage::read_limited_string(path, MAX_WORKSPACE_BYTES, "workspace file")?;
        let workspace: Self = toml::from_str(&source)
            .with_context(|| format!("parsing workspace file {}", path.display()))?;
        workspace.validate()?;
        Ok(Some(workspace))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let text = toml::to_string_pretty(self).context("serializing workspace")?;
        storage::write_private_atomic(path, &text)
    }

    fn validate(&self) -> Result<()> {
        if self.tabs.is_empty() || self.tabs.len() > MAX_TABS {
            bail!("workspace must contain between 1 and {MAX_TABS} tabs");
        }
        if self.active_tab >= self.tabs.len() {
            bail!("workspace active tab is out of range");
        }
        if self.active_right_pane && !self.tabs[self.active_tab].split {
            bail!("workspace active pane is missing");
        }
        let mut total_scrollback_bytes = 0usize;
        for tab in &self.tabs {
            if !tab.split_ratio.is_finite()
                || !(MIN_SPLIT_RATIO..=MAX_SPLIT_RATIO).contains(&tab.split_ratio)
            {
                bail!("workspace contains an invalid split ratio");
            }
            if let Some(title) = &tab.custom_title
                && (title.trim().is_empty()
                    || title.chars().count() > MAX_TITLE_CHARS
                    || title.chars().any(char::is_control))
            {
                bail!("workspace contains an invalid custom tab title");
            }
            for directory in [&tab.left_directory, &tab.right_directory]
                .into_iter()
                .flatten()
            {
                if directory.as_os_str().len() > 4096 || !directory.is_absolute() {
                    bail!("workspace contains an invalid working directory");
                }
            }
            if tab.right_directory.is_some() && !tab.split {
                bail!("workspace contains a right-pane directory without a split");
            }
            if tab.right_scrollback.is_some() && !tab.split {
                bail!("workspace contains right-pane scrollback without a split");
            }
            for scrollback in [&tab.left_scrollback, &tab.right_scrollback]
                .into_iter()
                .flatten()
            {
                let bytes = decode_scrollback(scrollback)?;
                total_scrollback_bytes = total_scrollback_bytes
                    .checked_add(bytes.len())
                    .context("workspace scrollback size overflow")?;
                if total_scrollback_bytes > MAX_TOTAL_SCROLLBACK_BYTES {
                    bail!("workspace scrollback snapshots exceed the total size limit");
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_SCROLLBACK_SNAPSHOT_BYTES, Workspace, WorkspaceTab, encode_scrollback};

    fn tab(custom_title: Option<&str>, split: bool) -> WorkspaceTab {
        WorkspaceTab {
            custom_title: custom_title.map(str::to_owned),
            split,
            split_ratio: 0.5,
            left_directory: None,
            right_directory: None,
            left_scrollback: None,
            right_scrollback: None,
        }
    }

    #[test]
    fn workspace_round_trips_layout_and_active_pane() {
        let path =
            std::env::temp_dir().join(format!("rusmux-workspace-{}.toml", std::process::id()));
        let workspace = Workspace {
            tabs: vec![
                WorkspaceTab {
                    custom_title: Some("Editor".into()),
                    split: true,
                    split_ratio: 0.65,
                    left_directory: Some(std::env::temp_dir()),
                    right_directory: None,
                    left_scrollback: Some(encode_scrollback(b"hello\nworld").unwrap()),
                    right_scrollback: None,
                },
                tab(None, false),
            ],
            active_tab: 0,
            active_right_pane: true,
        };
        workspace.save(&path).unwrap();
        let loaded = Workspace::load(&path).unwrap().unwrap();
        assert_eq!(loaded.tabs[0].custom_title.as_deref(), Some("Editor"));
        assert!(loaded.tabs[0].split);
        assert_eq!(loaded.tabs[0].split_ratio, 0.65);
        assert_eq!(loaded.tabs[0].left_directory, Some(std::env::temp_dir()));
        assert_eq!(
            loaded.tabs[0].left_scrollback_bytes().as_deref(),
            Some(&b"hello\nworld"[..])
        );
        assert!(!loaded.tabs[1].split);
        assert_eq!(loaded.active_tab, 0);
        assert!(loaded.active_right_pane);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn workspace_rejects_an_active_missing_pane() {
        let workspace = Workspace {
            tabs: vec![tab(None, false)],
            active_tab: 0,
            active_right_pane: true,
        };
        assert!(workspace.validate().is_err());
    }

    #[test]
    fn workspace_rejects_oversized_files() {
        let path = std::env::temp_dir().join(format!(
            "rusmux-workspace-large-{}.toml",
            std::process::id()
        ));
        std::fs::write(&path, "x".repeat(1100 * 1024)).unwrap();
        assert!(Workspace::load(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn older_workspace_files_default_split_proportions_to_equal() {
        let workspace: Workspace = toml::from_str(
            r#"
                active_tab = 0
                active_right_pane = false

                [[tabs]]
                custom_title = "Old layout"
                split = true
            "#,
        )
        .unwrap();

        assert_eq!(workspace.tabs[0].split_ratio, 0.5);
        assert_eq!(workspace.tabs[0].left_directory, None);
        assert_eq!(workspace.tabs[0].left_scrollback, None);
        assert_eq!(workspace.tabs[0].right_scrollback, None);
    }

    #[test]
    fn scrollback_snapshots_are_plain_bounded_text() {
        assert!(encode_scrollback(b"line one\nline two\tok").is_ok());
        assert!(encode_scrollback(b"bad\x1b[31mescape").is_err());
        assert!(encode_scrollback(b"bad\x07bell").is_err());
        assert!(encode_scrollback(b"bad\xe2\x80\xaedir").is_err());
        assert!(encode_scrollback(&vec![b'a'; MAX_SCROLLBACK_SNAPSHOT_BYTES + 1]).is_err());
    }

    #[test]
    fn workspace_rejects_forged_scrollback_payloads() {
        let mut workspace = Workspace {
            tabs: vec![tab(None, true)],
            active_tab: 0,
            active_right_pane: false,
        };
        workspace.tabs[0].left_scrollback = Some("not-base64!!".into());
        assert!(workspace.validate().is_err());
        workspace.tabs[0].left_scrollback = Some(encode_scrollback(b"safe").unwrap());
        assert!(workspace.validate().is_ok());
        workspace.tabs[0].right_scrollback = Some(encode_scrollback(b"safe").unwrap());
        assert!(workspace.validate().is_ok());
        workspace.tabs[0].split = false;
        assert!(workspace.validate().is_err());
    }
}
