use crate::storage;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const MAX_WORKSPACE_BYTES: u64 = 128 * 1024;
const MAX_TABS: usize = 32;
const MAX_TITLE_CHARS: usize = 64;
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
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Workspace, WorkspaceTab};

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
                },
                WorkspaceTab {
                    custom_title: None,
                    split: false,
                    split_ratio: 0.5,
                    left_directory: None,
                    right_directory: None,
                },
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
        assert!(!loaded.tabs[1].split);
        assert_eq!(loaded.active_tab, 0);
        assert!(loaded.active_right_pane);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn workspace_rejects_an_active_missing_pane() {
        let workspace = Workspace {
            tabs: vec![WorkspaceTab {
                custom_title: None,
                split: false,
                split_ratio: 0.5,
                left_directory: None,
                right_directory: None,
            }],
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
        std::fs::write(&path, "x".repeat(200 * 1024)).unwrap();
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
    }
}
