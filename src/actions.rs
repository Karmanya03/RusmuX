use crate::shell::ShellKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionGroup {
    Development,
    Security,
}

pub struct QuickAction {
    pub title: &'static str,
    pub group: ActionGroup,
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

    pub fn group_label(&self) -> &'static str {
        match self.group {
            ActionGroup::Development => "Development",
            ActionGroup::Security => "Security",
        }
    }
}

pub const QUICK_ACTIONS: &[QuickAction] = &[
    QuickAction {
        title: "Rust format",
        group: ActionGroup::Development,
        unix_command: "cargo fmt --all -- --check",
        windows_command: "cargo fmt --all -- --check",
    },
    QuickAction {
        title: "Strict Clippy",
        group: ActionGroup::Development,
        unix_command: "cargo clippy --all-targets --locked -- -D warnings",
        windows_command: "cargo clippy --all-targets --locked -- -D warnings",
    },
    QuickAction {
        title: "Rust tests",
        group: ActionGroup::Development,
        unix_command: "cargo test --locked",
        windows_command: "cargo test --locked",
    },
    QuickAction {
        title: "Dependency audit",
        group: ActionGroup::Development,
        unix_command: "cargo audit",
        windows_command: "cargo audit",
    },
    QuickAction {
        title: "Git status",
        group: ActionGroup::Development,
        unix_command: "git status --short --branch",
        windows_command: "git status --short --branch",
    },
    QuickAction {
        title: "Git whitespace",
        group: ActionGroup::Development,
        unix_command: "git diff --check",
        windows_command: "git diff --check",
    },
    QuickAction {
        title: "System info",
        group: ActionGroup::Development,
        unix_command: "uname -a",
        windows_command: "Get-CimInstance Win32_OperatingSystem | Select-Object Caption, Version, OSArchitecture",
    },
    QuickAction {
        title: "Disk usage",
        group: ActionGroup::Development,
        unix_command: "df -h",
        windows_command: "Get-PSDrive -PSProvider FileSystem",
    },
    QuickAction {
        title: "Listening ports",
        group: ActionGroup::Security,
        unix_command: "ss -tulpn 2>/dev/null || netstat -tulpn 2>/dev/null",
        windows_command: "Get-NetTCPConnection -State Listen | Sort-Object LocalPort | Format-Table -AutoSize",
    },
    QuickAction {
        title: "Active connections",
        group: ActionGroup::Security,
        unix_command: "ss -tunap 2>/dev/null || netstat -tunap 2>/dev/null",
        windows_command: "Get-NetTCPConnection | Where-Object State -eq Established | Sort-Object RemoteAddress | Format-Table -AutoSize",
    },
    QuickAction {
        title: "User and privileges",
        group: ActionGroup::Security,
        unix_command: "id && whoami",
        windows_command: "whoami /priv",
    },
    QuickAction {
        title: "Firewall status",
        group: ActionGroup::Security,
        unix_command: "ufw status 2>/dev/null || firewall-cmd --state 2>/dev/null || nft list ruleset 2>/dev/null | head -n 60",
        windows_command: "Get-NetFirewallProfile | Select-Object Name, Enabled, DefaultInboundAction, DefaultOutboundAction | Format-Table -AutoSize",
    },
    QuickAction {
        title: "Network configuration",
        group: ActionGroup::Security,
        unix_command: "ip -brief addr 2>/dev/null && ip route 2>/dev/null",
        windows_command: "Get-NetIPConfiguration | Format-Table -AutoSize",
    },
    QuickAction {
        title: "Logged-in sessions",
        group: ActionGroup::Security,
        unix_command: "who -a 2>/dev/null || w",
        windows_command: "query user 2>$null; if ($LASTEXITCODE -ne 0) { Write-Output 'No interactive sessions reported' }",
    },
    QuickAction {
        title: "Top processes",
        group: ActionGroup::Security,
        unix_command: "ps aux --sort=-%cpu 2>/dev/null | head -n 16",
        windows_command: "Get-Process | Sort-Object CPU -Descending | Select-Object -First 15 Name, Id, CPU, WorkingSet64 | Format-Table -AutoSize",
    },
    QuickAction {
        title: "Listening sockets (UDP)",
        group: ActionGroup::Security,
        unix_command: "ss -lunp 2>/dev/null || netstat -lunp 2>/dev/null",
        windows_command: "Get-NetUDPEndpoint | Sort-Object LocalPort | Format-Table -AutoSize",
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

    #[test]
    fn security_actions_cover_core_local_checks_without_placeholders() {
        let titles: Vec<&str> = QUICK_ACTIONS
            .iter()
            .filter(|action| action.group == ActionGroup::Security)
            .map(|action| action.title)
            .collect();
        for expected in [
            "Listening ports",
            "Active connections",
            "User and privileges",
            "Firewall status",
            "Network configuration",
            "Logged-in sessions",
            "Top processes",
            "Listening sockets (UDP)",
        ] {
            assert!(
                titles.contains(&expected),
                "missing security action {expected}"
            );
        }
        for action in QUICK_ACTIONS {
            assert!(!action.unix_command.trim().is_empty());
            assert!(!action.windows_command.trim().is_empty());
        }
    }
}
