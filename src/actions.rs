use crate::shell::ShellKind;

pub struct QuickAction {
    pub title: &'static str,
    pub unix_command: &'static str,
    pub windows_command: &'static str,
}

impl QuickAction {
    /// Show the command that matches the detected shell family.
    pub fn command_for(&self, kind: ShellKind) -> &'static str {
        if kind.uses_powershell_or_cmd() {
            self.windows_command
        } else {
            self.unix_command
        }
    }
}

pub const QUICK_ACTIONS: &[QuickAction] = &[
    QuickAction {
        title: "Rust format",
        unix_command: "cargo fmt --all -- --check",
        windows_command: "cargo fmt --all -- --check",
    },
    QuickAction {
        title: "Strict Clippy",
        unix_command: "cargo clippy --all-targets --locked -- -D warnings",
        windows_command: "cargo clippy --all-targets --locked -- -D warnings",
    },
    QuickAction {
        title: "Rust tests",
        unix_command: "cargo test --locked",
        windows_command: "cargo test --locked",
    },
    QuickAction {
        title: "Dependency audit",
        unix_command: "cargo audit (requires cargo-audit)",
        windows_command: "cargo audit (requires cargo-audit)",
    },
    QuickAction {
        title: "Git status",
        unix_command: "git status --short --branch",
        windows_command: "git status --short --branch",
    },
    QuickAction {
        title: "Git whitespace",
        unix_command: "git diff --check",
        windows_command: "git diff --check",
    },
    QuickAction {
        title: "System info",
        unix_command: "uname -a",
        windows_command: "Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, OSArchitecture",
    },
    QuickAction {
        title: "Disk usage",
        unix_command: "df -h",
        windows_command: "Get-PSDrive -PSProvider FileSystem",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_action_commands_follow_the_detected_shell() {
        let system_info = QUICK_ACTIONS
            .iter()
            .find(|action| action.title == "System info")
            .expect("system information action exists");
        assert_eq!(
            system_info.command_for(ShellKind::PowerShell7),
            "Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, OSArchitecture"
        );
        assert_eq!(
            system_info.command_for(ShellKind::WindowsPowerShell),
            "Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, OSArchitecture"
        );
        assert_eq!(system_info.command_for(ShellKind::Bash), "uname -a");
        assert_eq!(system_info.command_for(ShellKind::Zsh), "uname -a");
    }
}
