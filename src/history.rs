use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};
use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_HISTORY_ENTRIES: usize = 2_000;
const MAX_HISTORY_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_COMMAND_BYTES: usize = 1_024;
const MAX_OUTPUT_BYTES: usize = 512;
const MAX_SEARCH_RESULTS: usize = 100;

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub timestamp: u64,
    pub command: String,
    pub output: String,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SessionHistory {
    entries: VecDeque<HistoryEntry>,
}

impl SessionHistory {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let size = fs::metadata(path)
            .with_context(|| format!("reading history metadata {}", path.display()))?
            .len();
        if size > MAX_HISTORY_FILE_BYTES {
            bail!("local history exceeds the 8 MiB size limit");
        }
        let source = fs::read_to_string(path)
            .with_context(|| format!("reading local history {}", path.display()))?;
        let mut history = Self::default();
        for (index, line) in source.lines().enumerate() {
            let entry = match decode_entry(line) {
                Ok(entry) => entry,
                Err(err) => {
                    eprintln!(
                        "rusmux: ignoring invalid local history record {} in {}: {err:#}",
                        index + 1,
                        path.display()
                    );
                    continue;
                }
            };
            history.entries.push_back(entry);
            if history.entries.len() > MAX_HISTORY_ENTRIES {
                history.entries.pop_front();
            }
        }
        Ok(history)
    }

    pub fn append(&mut self, entry: HistoryEntry, path: &Path) -> Result<()> {
        if entry.command.len() > MAX_COMMAND_BYTES || entry.output.len() > MAX_OUTPUT_BYTES {
            bail!("history entry exceeds its size limit");
        }
        let parent = path.parent().context("history path has no parent")?;
        fs::create_dir_all(parent)
            .with_context(|| format!("creating history directory {}", parent.display()))?;
        let line = encode_entry(&entry);
        let current_size = match fs::metadata(path) {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("reading local history metadata {}", path.display()));
            }
        };
        if current_size > MAX_HISTORY_FILE_BYTES {
            bail!("local history exceeds the 8 MiB limit; clear it before saving new entries");
        }
        if current_size.saturating_add(line.len() as u64) > MAX_HISTORY_FILE_BYTES {
            self.rewrite(path)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("opening local history {}", path.display()))?;
        file.write_all(line.as_bytes())
            .with_context(|| format!("appending local history {}", path.display()))?;
        file.flush()
            .with_context(|| format!("flushing local history {}", path.display()))?;
        self.entries.push_back(entry);
        while self.entries.len() > MAX_HISTORY_ENTRIES {
            self.entries.pop_front();
        }
        Ok(())
    }

    pub fn search(&self, query: &str) -> Vec<HistoryEntry> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return self
                .entries
                .iter()
                .rev()
                .take(MAX_SEARCH_RESULTS)
                .cloned()
                .collect();
        }
        self.entries
            .iter()
            .rev()
            .filter(|entry| {
                entry.command.to_lowercase().contains(&query)
                    || entry.output.to_lowercase().contains(&query)
            })
            .take(MAX_SEARCH_RESULTS)
            .cloned()
            .collect()
    }

    pub fn clear(&mut self, path: &Path) -> Result<()> {
        if path.exists() {
            fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
        }
        self.entries.clear();
        Ok(())
    }

    fn rewrite(&self, path: &Path) -> Result<()> {
        let parent = path.parent().context("history path has no parent")?;
        fs::create_dir_all(parent)
            .with_context(|| format!("creating history directory {}", parent.display()))?;
        let temp = path.with_file_name(format!("history.log.{}.tmp", std::process::id()));
        let mut text = String::new();
        for entry in &self.entries {
            text.push_str(&encode_entry(entry));
        }
        fs::write(&temp, text).with_context(|| format!("writing {}", temp.display()))?;
        #[cfg(windows)]
        if path.exists() {
            fs::remove_file(path).with_context(|| format!("replacing {}", path.display()))?;
        }
        fs::rename(&temp, path).with_context(|| format!("installing {}", path.display()))?;
        Ok(())
    }

    pub fn entry(
        command: String,
        output: String,
        exit_code: Option<i32>,
        duration_ms: u64,
    ) -> HistoryEntry {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        HistoryEntry {
            timestamp,
            command,
            output,
            exit_code,
            duration_ms,
        }
    }
}

fn encode_entry(entry: &HistoryEntry) -> String {
    let status = entry
        .exit_code
        .map_or_else(String::new, |code| code.to_string());
    format!(
        "{}\t{}\t{}\t{}\t{}\n",
        entry.timestamp,
        status,
        entry.duration_ms,
        STANDARD_NO_PAD.encode(entry.command.as_bytes()),
        STANDARD_NO_PAD.encode(entry.output.as_bytes())
    )
}

fn decode_entry(line: &str) -> Result<HistoryEntry> {
    let fields = line.split('\t').collect::<Vec<_>>();
    if fields.len() != 5 {
        bail!("history record has an invalid field count");
    }
    let command = STANDARD_NO_PAD
        .decode(fields[3])
        .context("decoding history command")?;
    let output = STANDARD_NO_PAD
        .decode(fields[4])
        .context("decoding history output")?;
    if command.len() > MAX_COMMAND_BYTES || output.len() > MAX_OUTPUT_BYTES {
        bail!("history record exceeds its size limit");
    }
    Ok(HistoryEntry {
        timestamp: fields[0].parse().context("parsing history timestamp")?,
        exit_code: if fields[1].is_empty() {
            None
        } else {
            Some(fields[1].parse().context("parsing history exit status")?)
        },
        duration_ms: fields[2].parse().context("parsing history duration")?,
        command: String::from_utf8(command).context("history command is not UTF-8")?,
        output: String::from_utf8(output).context("history output is not UTF-8")?,
    })
}

#[cfg(test)]
mod tests {
    use super::{HistoryEntry, SessionHistory};
    use std::io::Write;

    #[test]
    fn history_persists_and_searches_command_and_output() {
        let path = std::env::temp_dir().join(format!("rusmux-history-{}.log", std::process::id()));
        let mut history = SessionHistory::default();
        history
            .append(
                HistoryEntry {
                    timestamp: 1,
                    command: "cargo test".into(),
                    output: "test failed: missing fixture".into(),
                    exit_code: Some(1),
                    duration_ms: 125,
                },
                &path,
            )
            .unwrap();
        let loaded = SessionHistory::load(&path).unwrap();

        assert_eq!(loaded.search("fixture")[0].command, "cargo test");
        assert_eq!(loaded.search("CARGO")[0].exit_code, Some(1));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn clearing_history_removes_persisted_records() {
        let path =
            std::env::temp_dir().join(format!("rusmux-history-clear-{}.log", std::process::id()));
        let mut history = SessionHistory::default();
        history
            .append(
                HistoryEntry {
                    timestamp: 1,
                    command: "echo private".into(),
                    output: String::new(),
                    exit_code: Some(0),
                    duration_ms: 1,
                },
                &path,
            )
            .unwrap();
        history.clear(&path).unwrap();

        assert!(SessionHistory::load(&path).unwrap().search("").is_empty());
    }

    #[test]
    fn loading_history_skips_invalid_records_and_keeps_valid_entries() {
        let path =
            std::env::temp_dir().join(format!("rusmux-history-invalid-{}.log", std::process::id()));
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(file, "invalid record").unwrap();
        drop(file);

        let mut history = SessionHistory::default();
        history
            .append(
                HistoryEntry {
                    timestamp: 2,
                    command: "cargo test".into(),
                    output: "passed".into(),
                    exit_code: Some(0),
                    duration_ms: 10,
                },
                &path,
            )
            .unwrap();
        let loaded = SessionHistory::load(&path).unwrap();

        assert_eq!(loaded.search("cargo")[0].output, "passed");
        std::fs::remove_file(path).unwrap();
    }
}
