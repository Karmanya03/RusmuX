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
    QuickAction {
        title: "Running services",
        group: ActionGroup::Security,
        unix_command: "systemctl list-units --type=service --state=running --no-pager 2>/dev/null | head -n 40 || service --status-all 2>/dev/null | head -n 40",
        windows_command: "Get-Service | Where-Object Status -eq Running | Sort-Object Name | Select-Object -First 40 Name, DisplayName | Format-Table -AutoSize",
    },
    QuickAction {
        title: "Startup programs",
        group: ActionGroup::Security,
        unix_command: "systemctl list-unit-files --state=enabled --no-pager 2>/dev/null | head -n 40 || ls -1 ~/.config/autostart /etc/xdg/autostart 2>/dev/null | head -n 40",
        windows_command: "Get-CimInstance Win32_StartupCommand | Select-Object Name, Location, Command | Format-Table -AutoSize",
    },
    QuickAction {
        title: "Scheduled tasks",
        group: ActionGroup::Security,
        unix_command: "crontab -l 2>/dev/null; ls -1 /etc/cron.d 2>/dev/null; systemctl list-timers --all --no-pager 2>/dev/null | head -n 25",
        windows_command: "Get-ScheduledTask | Where-Object State -ne Disabled | Select-Object -First 25 TaskName, State | Format-Table -AutoSize",
    },
    QuickAction {
        title: "SSH keys and config",
        group: ActionGroup::Security,
        unix_command: "ls -la ~/.ssh 2>/dev/null; [ -f ~/.ssh/config ] && grep -E '^[[:space:]]*(Host|HostName|User) ' ~/.ssh/config | head -n 40",
        windows_command: "Get-ChildItem \"$env:USERPROFILE\\.ssh\" -ErrorAction SilentlyContinue | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize",
    },
    QuickAction {
        title: "Recent sign-ins",
        group: ActionGroup::Security,
        unix_command: "last -n 15 2>/dev/null || journalctl -n 15 --no-pager 2>/dev/null",
        windows_command: "Get-WinEvent -FilterHashtable @{LogName='Security'; Id=4624,4625} -MaxEvents 12 -ErrorAction SilentlyContinue | Select-Object TimeCreated, Id, ProviderName | Format-Table -AutoSize",
    },
    QuickAction {
        title: "Kernel hardening",
        group: ActionGroup::Security,
        unix_command: "uname -r; sysctl kernel.randomize_va_space kernel.kptr_restrict kernel.yama.ptrace_scope 2>/dev/null; getenforce 2>/dev/null || aa-status --enabled 2>/dev/null || true",
        windows_command: "Get-CimInstance -Namespace root\\Microsoft\\Windows\\DeviceGuard -ClassName Win32_DeviceGuard -ErrorAction SilentlyContinue | Select-Object VirtualizationBasedSecurityStatus, SecurityServicesRunning | Format-List",
    },
    QuickAction {
        title: "Network neighbors",
        group: ActionGroup::Security,
        unix_command: "ip neigh 2>/dev/null || arp -an 2>/dev/null | head -n 40",
        windows_command: "Get-NetNeighbor -ErrorAction SilentlyContinue | Where-Object State -ne Unreachable | Sort-Object IPAddress | Select-Object -First 40 IPAddress, LinkLayerAddress, State | Format-Table -AutoSize",
    },
    QuickAction {
        title: "Secret-like env names",
        group: ActionGroup::Security,
        unix_command: "env | cut -d= -f1 | grep -Ei 'pass|secret|token|key|cred' | sort -u | head -n 40",
        windows_command: "Get-ChildItem Env: | Where-Object { $_.Name -match 'pass|secret|token|key|cred' } | Select-Object -ExpandProperty Name",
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
            "Running services",
            "Startup programs",
            "Scheduled tasks",
            "SSH keys and config",
            "Recent sign-ins",
            "Kernel hardening",
            "Network neighbors",
            "Secret-like env names",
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

    #[test]
    fn security_actions_stay_read_only() {
        for action in QUICK_ACTIONS
            .iter()
            .filter(|action| action.group == ActionGroup::Security)
        {
            for command in [action.unix_command, action.windows_command] {
                let lower = command.to_ascii_lowercase();
                for forbidden in [
                    "rm -rf",
                    "mkfs",
                    "shutdown",
                    "reboot",
                    "remove-item -recurse",
                    "stop-service",
                    "disable-",
                    "sudo ",
                    "kill ",
                    "set-executionpolicy",
                ] {
                    assert!(
                        !lower.contains(forbidden),
                        "security action {:?} must stay read-only: {command:?}",
                        action.title
                    );
                }
                assert!(
                    !command
                        .split_whitespace()
                        .next()
                        .is_some_and(|head| matches!(head, "|>" | ">" | ">&" | "|")),
                    "security action {:?} must not start with a redirect or pipe",
                    action.title
                );
            }
        }
    }
}
