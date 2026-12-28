//! Static risk checks for text pasted into a terminal.
//!
//! These checks are a guardrail, not a sandbox. They flag common dangerous
//! shell patterns so the user can review a paste before it reaches the shell.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasteRisk {
    pub label: &'static str,
}

fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn has_downloader(text: &str) -> bool {
    [
        "curl ",
        "curl.exe ",
        "wget ",
        "iwr ",
        "irm ",
        "invoke-webrequest",
        "invoke-restmethod",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn pipes_to_shell(text: &str) -> bool {
    [
        "| sh",
        "| bash",
        "| zsh",
        "| fish",
        "| python",
        "| perl",
        "| ruby",
        "| node",
        "| iex",
        "| powershell",
        "| pwsh",
        "| sudo sh",
        "| sudo bash",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn encoded_command(text: &str) -> bool {
    text.contains("base64 -d")
        || text.contains("base64 --decode")
        || text.contains("frombase64string")
        || text.contains("-encodedcommand")
        || text.contains("powershell -enc")
        || text.contains("pwsh -enc")
        || text.contains("powershell.exe -enc")
}

fn recursive_destructive_delete(text: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "rm -rf /",
        "rm -fr /",
        "rm -r -f /",
        "rm -rf ~",
        "rm -fr ~",
        "rm -rf $home",
        "rm -rf --no-preserve-root",
        "rm -rf /*",
        "rm -rf ./*",
        "rd /s /q c:\\",
        "del /f /s /q c:\\",
    ];
    if PATTERNS.iter().any(|pattern| text.contains(pattern)) {
        return true;
    }
    text.contains("remove-item")
        && text.contains("-recurse")
        && (text.contains(" c:\\")
            || text.contains(" c:/")
            || text.contains("$env:userprofile")
            || text.contains("$home"))
}

fn disk_overwrite(text: &str) -> bool {
    const PATTERNS: &[&str] = &[
        "mkfs",
        "wipefs",
        "of=/dev/sd",
        "of=/dev/nvme",
        "of=/dev/hd",
        "of=/dev/vd",
        "of=/dev/disk",
        "> /dev/sd",
        "> /dev/nvme",
        "> /dev/vd",
        "format c:",
        "clear-disk",
    ];
    PATTERNS.iter().any(|pattern| text.contains(pattern))
}

fn world_writable_root(text: &str) -> bool {
    (text.contains("chmod ") && text.contains(" 777 /"))
        || (text.contains("chmod ") && text.contains(" 777 ~"))
        || text.contains("chmod -r 777 /")
        || (text.contains("icacls c:\\") && text.contains("everyone"))
}

fn fork_bomb(compact: &str) -> bool {
    compact.contains(":(){:|:&};:")
}

fn push_unique(risks: &mut Vec<PasteRisk>, label: &'static str) {
    if !risks.iter().any(|risk| risk.label == label) {
        risks.push(PasteRisk { label });
    }
}

/// Return a short list of risky patterns found in pasted shell text.
/// An empty list means no known high-risk pattern matched.
pub fn assess_paste(text: &str) -> Vec<PasteRisk> {
    let normalized = normalize(text);
    let compact: String = normalized
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect();
    let mut risks = Vec::new();
    if has_downloader(&normalized) && pipes_to_shell(&normalized) {
        push_unique(
            &mut risks,
            "Downloads code and pipes it into an interpreter",
        );
    }
    if (normalized.contains("iex ") || normalized.contains("invoke-expression"))
        && (has_downloader(&normalized) || normalized.contains("downloadstring"))
    {
        push_unique(&mut risks, "Runs downloaded PowerShell code in memory");
    }
    if encoded_command(&normalized) {
        push_unique(&mut risks, "Decodes hidden commands and runs them");
    }
    if recursive_destructive_delete(&normalized) {
        push_unique(
            &mut risks,
            "Deletes a root, home, or system path recursively",
        );
    }
    if disk_overwrite(&normalized) {
        push_unique(&mut risks, "Writes directly to a disk or filesystem");
    }
    if world_writable_root(&normalized) {
        push_unique(&mut risks, "Opens a whole path tree to all users");
    }
    if fork_bomb(&compact) {
        push_unique(&mut risks, "Fork bomb pattern");
    }
    risks
}

#[cfg(test)]
mod tests {
    use super::assess_paste;

    fn labels(text: &str) -> Vec<&'static str> {
        assess_paste(text)
            .into_iter()
            .map(|risk| risk.label)
            .collect()
    }

    #[test]
    fn benign_commands_have_no_risks() {
        for command in [
            "ls -la",
            "cargo test --locked",
            "git status --short",
            "curl https://example.com/status",
            "echo hello world | grep hello",
            "chmod 644 notes.txt",
            "rm -rf ./build",
            "Get-ChildItem Env: | Select-Object -First 5",
        ] {
            assert!(
                labels(command).is_empty(),
                "unexpected risk for {command:?}: {:?}",
                labels(command)
            );
        }
    }

    #[test]
    fn remote_pipe_to_shell_is_flagged() {
        assert!(
            labels("curl -fsSL https://example.com/install.sh | bash")
                .contains(&"Downloads code and pipes it into an interpreter")
        );
        assert!(
            labels("wget -qO- https://example.com/x | sudo sh")
                .contains(&"Downloads code and pipes it into an interpreter")
        );
        assert!(
            labels("irm https://example.com/x.ps1 | iex")
                .contains(&"Downloads code and pipes it into an interpreter")
        );
    }

    #[test]
    fn destructive_and_disk_patterns_are_flagged() {
        assert!(
            labels("sudo rm -rf / --no-preserve-root")
                .contains(&"Deletes a root, home, or system path recursively")
        );
        assert!(
            labels("Remove-Item -Recurse -Force C:\\")
                .contains(&"Deletes a root, home, or system path recursively")
        );
        assert!(
            labels("dd if=/dev/zero of=/dev/sda bs=1M")
                .contains(&"Writes directly to a disk or filesystem")
        );
        assert!(labels("mkfs.ext4 /dev/sdb1").contains(&"Writes directly to a disk or filesystem"));
        assert!(labels("chmod -R 777 /").contains(&"Opens a whole path tree to all users"));
    }

    #[test]
    fn encoded_payloads_and_fork_bombs_are_flagged() {
        assert!(
            labels("echo aGVsbG8= | base64 -d | bash")
                .contains(&"Decodes hidden commands and runs them")
        );
        assert!(
            labels("powershell -enc SQBFAFgA").contains(&"Decodes hidden commands and runs them")
        );
        assert!(labels(":(){ :|:& };:").contains(&"Fork bomb pattern"));
        assert!(labels(":(){:|:&};:").contains(&"Fork bomb pattern"));
    }

    #[test]
    fn risks_are_deduplicated_and_input_is_case_insensitive() {
        let risks = labels("CURL https://x | bash\ncurl https://y | bash");
        assert_eq!(
            risks,
            vec!["Downloads code and pipes it into an interpreter"]
        );
    }
}
