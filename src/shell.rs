use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    PowerShell7,
    WindowsPowerShell,
    Cmd,
    Bash,
    Zsh,
    Fish,
    Sh,
    Other,
}

impl ShellKind {
    pub fn from_program(program: &str) -> Self {
        let lower = program.to_ascii_lowercase();
        let name = lower.rsplit(['/', '\\']).next().unwrap_or(lower.as_str());
        let name = name.strip_suffix(".exe").unwrap_or(name);
        match name {
            "pwsh" => Self::PowerShell7,
            "powershell" => Self::WindowsPowerShell,
            "cmd" => Self::Cmd,
            "bash" => Self::Bash,
            "zsh" => Self::Zsh,
            "fish" => Self::Fish,
            "sh" | "dash" | "ash" | "ksh" | "mksh" | "busybox" => Self::Sh,
            _ => Self::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PowerShell7 => "PowerShell 7",
            Self::WindowsPowerShell => "Windows PowerShell",
            Self::Cmd => "Command Prompt",
            Self::Bash => "Bash",
            Self::Zsh => "Zsh",
            Self::Fish => "Fish",
            Self::Sh => "POSIX shell",
            Self::Other => "shell",
        }
    }

    pub fn uses_powershell_or_cmd(self) -> bool {
        matches!(
            self,
            Self::PowerShell7 | Self::WindowsPowerShell | Self::Cmd
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellProfile {
    pub program: String,
    pub kind: ShellKind,
}

/// Short, friendly tab name for a shell program (for example `pwsh.exe` ->
/// `PowerShell`, `/bin/zsh` -> `zsh`).
pub fn short_name(program: &str) -> String {
    match ShellKind::from_program(program) {
        ShellKind::PowerShell7 | ShellKind::WindowsPowerShell => "PowerShell".into(),
        ShellKind::Cmd => "cmd".into(),
        ShellKind::Bash => "bash".into(),
        ShellKind::Zsh => "zsh".into(),
        ShellKind::Fish => "fish".into(),
        ShellKind::Sh => "sh".into(),
        ShellKind::Other => {
            let lower = program.to_ascii_lowercase();
            let name = lower.rsplit(['/', '\\']).next().unwrap_or("shell");
            let name = name.strip_suffix(".exe").unwrap_or(name);
            if name.is_empty() {
                "shell".into()
            } else {
                name.chars().take(16).collect()
            }
        }
    }
}

impl ShellProfile {
    pub fn new(program: impl Into<String>) -> Self {
        let program = program.into();
        let kind = ShellKind::from_program(&program);
        Self { program, kind }
    }

    pub fn display_name(&self) -> String {
        format!("{} ({})", self.kind.label(), self.program)
    }

    /// Arguments that make the shell run one command and then exit.
    pub fn command_args(&self, command: &str) -> Vec<String> {
        match self.kind {
            ShellKind::PowerShell7 | ShellKind::WindowsPowerShell => {
                vec!["-NoLogo".into(), "-Command".into(), command.into()]
            }
            ShellKind::Cmd => vec!["/D".into(), "/C".into(), command.into()],
            ShellKind::Bash | ShellKind::Zsh | ShellKind::Fish | ShellKind::Sh => {
                vec!["-l".into(), "-c".into(), command.into()]
            }
            ShellKind::Other => {
                if cfg!(windows) {
                    vec!["/C".into(), command.into()]
                } else {
                    vec!["-c".into(), command.into()]
                }
            }
        }
    }
}

pub fn platform_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else {
        "Unix"
    }
}

/// Detect the best shell for this machine:
/// Windows prefers PowerShell 7, then Windows PowerShell, then cmd.exe.
/// Unix prefers `$SHELL`, then the login shell in `/etc/passwd`, then the
/// platform fallback list (zsh first on macOS, bash first on Linux).
pub fn detect() -> ShellProfile {
    #[cfg(windows)]
    {
        detect_windows()
    }
    #[cfg(unix)]
    {
        detect_unix()
    }
    #[cfg(not(any(windows, unix)))]
    {
        ShellProfile::new("sh")
    }
}

#[cfg(windows)]
fn find_windows_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(name))
        .find(|path| path.is_file())
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn select_windows_shell(
    powershell7: Option<PathBuf>,
    windows_powershell: Option<PathBuf>,
    command_prompt: Option<PathBuf>,
) -> String {
    powershell7
        .or(windows_powershell)
        .or(command_prompt)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|| "cmd.exe".into())
}

#[cfg(windows)]
fn detect_windows() -> ShellProfile {
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let powershell7 = program_files
        .map(|path| path.join("PowerShell").join("7").join("pwsh.exe"))
        .filter(|path| path.is_file())
        .or_else(|| find_windows_program("pwsh.exe"));
    let system_root = std::env::var_os("SystemRoot").map(PathBuf::from);
    let windows_powershell = system_root
        .as_ref()
        .map(|root| {
            root.join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        })
        .filter(|path| path.is_file())
        .or_else(|| find_windows_program("powershell.exe"));
    let command_prompt = std::env::var_os("COMSPEC")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            system_root
                .map(|root| root.join("System32").join("cmd.exe"))
                .filter(|path| path.is_file())
        })
        .or_else(|| find_windows_program("cmd.exe"));
    ShellProfile::new(select_windows_shell(
        powershell7,
        windows_powershell,
        command_prompt,
    ))
}

#[cfg(unix)]
fn detect_unix() -> ShellProfile {
    let env_shell = std::env::var_os("SHELL").map(PathBuf::from);
    let passwd_shell = login_shell_from_passwd();
    let fallbacks = unix_fallback_shells();
    let selected = select_unix_shell(env_shell, passwd_shell, &fallbacks, |path| path.is_file());
    ShellProfile::new(selected.to_string_lossy().into_owned())
}

#[cfg(unix)]
fn login_shell_from_passwd() -> Option<PathBuf> {
    let user = std::env::var_os("USER").or_else(|| std::env::var_os("LOGNAME"))?;
    let user = user.to_str()?;
    let contents = std::fs::read_to_string("/etc/passwd").ok()?;
    parse_passwd_shell(&contents, user).map(PathBuf::from)
}

#[cfg_attr(not(unix), allow(dead_code))]
pub fn parse_passwd_shell(contents: &str, user: &str) -> Option<String> {
    for line in contents.lines() {
        let mut fields = line.split(':');
        let name = fields.next()?;
        if name != user {
            continue;
        }
        let shell = fields.nth(5)?;
        if !shell.is_empty() {
            return Some(shell.to_owned());
        }
    }
    None
}

#[cfg(unix)]
fn unix_fallback_shells() -> Vec<PathBuf> {
    let paths: &[&str] = if cfg!(target_os = "macos") {
        &["/bin/zsh", "/bin/bash", "/bin/sh"]
    } else {
        &[
            "/bin/bash",
            "/usr/bin/bash",
            "/bin/zsh",
            "/usr/bin/zsh",
            "/bin/fish",
            "/usr/bin/fish",
            "/bin/sh",
            "/usr/bin/sh",
        ]
    };
    paths.iter().map(PathBuf::from).collect()
}

/// Pick the first usable shell from `$SHELL`, the passwd login shell, then the
/// fallback list. Reject nonexistent paths and non-interactive shells such as
/// `nologin` or `false`.
#[cfg_attr(not(unix), allow(dead_code))]
pub fn select_unix_shell(
    env_shell: Option<PathBuf>,
    passwd_shell: Option<PathBuf>,
    fallbacks: &[PathBuf],
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    env_shell
        .into_iter()
        .chain(passwd_shell)
        .chain(fallbacks.iter().cloned())
        .find(|path| is_usable_shell(path, &exists))
        .unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

#[cfg_attr(not(unix), allow(dead_code))]
fn is_usable_shell(path: &Path, exists: &impl Fn(&Path) -> bool) -> bool {
    if !path.has_root() {
        return false;
    }
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    let lower = lower.strip_suffix(".exe").unwrap_or(&lower);
    if matches!(lower, "false" | "nologin" | "sync") {
        return false;
    }
    exists(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_program_classifies_windows_and_unix_shells() {
        assert_eq!(ShellKind::from_program("pwsh.exe"), ShellKind::PowerShell7);
        assert_eq!(
            ShellKind::from_program(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            ShellKind::PowerShell7
        );
        assert_eq!(
            ShellKind::from_program(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
            ShellKind::WindowsPowerShell
        );
        assert_eq!(
            ShellKind::from_program(r"C:\Windows\System32\cmd.exe"),
            ShellKind::Cmd
        );
        assert_eq!(ShellKind::from_program("/bin/bash"), ShellKind::Bash);
        assert_eq!(ShellKind::from_program("/bin/zsh"), ShellKind::Zsh);
        assert_eq!(ShellKind::from_program("/usr/bin/fish"), ShellKind::Fish);
        assert_eq!(ShellKind::from_program("/bin/sh"), ShellKind::Sh);
        assert_eq!(ShellKind::from_program("/usr/bin/nu"), ShellKind::Other);
    }

    #[test]
    fn windows_shell_preference_is_powershell7_then_windows_powershell_then_cmd() {
        assert_eq!(
            select_windows_shell(
                Some(PathBuf::from("pwsh.exe")),
                Some(PathBuf::from("powershell.exe")),
                Some(PathBuf::from("cmd.exe")),
            ),
            "pwsh.exe"
        );
        assert_eq!(
            select_windows_shell(
                None,
                Some(PathBuf::from("powershell.exe")),
                Some(PathBuf::from("cmd.exe")),
            ),
            "powershell.exe"
        );
        assert_eq!(
            select_windows_shell(None, None, Some(PathBuf::from("cmd.exe"))),
            "cmd.exe"
        );
    }

    #[test]
    fn unix_shell_prefers_env_then_passwd_then_fallback() {
        let env = Some(PathBuf::from("/home/user/.local/bin/fish"));
        let passwd = Some(PathBuf::from("/bin/zsh"));
        let fallbacks = vec![PathBuf::from("/bin/bash"), PathBuf::from("/bin/sh")];
        let exists = |path: &Path| {
            [
                "/home/user/.local/bin/fish",
                "/bin/zsh",
                "/bin/bash",
                "/bin/sh",
            ]
            .contains(&path.to_str().unwrap_or_default())
        };
        assert_eq!(
            select_unix_shell(env.clone(), passwd.clone(), &fallbacks, exists),
            PathBuf::from("/home/user/.local/bin/fish")
        );

        let exists_without_env = |path: &Path| path != Path::new("/home/user/.local/bin/fish");
        assert_eq!(
            select_unix_shell(env, passwd.clone(), &fallbacks, exists_without_env),
            PathBuf::from("/bin/zsh")
        );

        // A missing `$SHELL` and unusable passwd shells fall back to the
        // platform list, skipping `nologin` and `false`.
        let env_bad = Some(PathBuf::from("/usr/sbin/nologin"));
        let passwd_bad = Some(PathBuf::from("/usr/bin/false"));
        let exists_fallback = |path: &Path| {
            [
                "/usr/sbin/nologin",
                "/usr/bin/false",
                "/bin/bash",
                "/bin/sh",
            ]
            .contains(&path.to_str().unwrap_or_default())
        };
        assert_eq!(
            select_unix_shell(env_bad, passwd_bad, &fallbacks, exists_fallback),
            PathBuf::from("/bin/bash")
        );
    }

    #[test]
    fn passwd_parser_returns_login_shell() {
        let passwd = "root:x:0:0:root:/root:/bin/bash\n\
                      alice:x:1000:1000:Alice:/home/alice:/bin/zsh\n\
                      bob:x:1001:1001:Bob:/home/bob:/usr/bin/fish\n";
        assert_eq!(
            parse_passwd_shell(passwd, "alice").as_deref(),
            Some("/bin/zsh")
        );
        assert_eq!(
            parse_passwd_shell(passwd, "bob").as_deref(),
            Some("/usr/bin/fish")
        );
        assert_eq!(parse_passwd_shell(passwd, "missing"), None);
    }

    #[test]
    fn shell_short_names_are_friendly() {
        assert_eq!(
            short_name(r"C:\\Program Files\\PowerShell\\7\\pwsh.exe"),
            "PowerShell"
        );
        assert_eq!(
            short_name(r"C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe"),
            "PowerShell"
        );
        assert_eq!(short_name(r"C:\\Windows\\System32\\cmd.exe"), "cmd");
        assert_eq!(short_name("/bin/zsh"), "zsh");
        assert_eq!(short_name("/usr/bin/fish"), "fish");
        assert_eq!(short_name("/opt/tools/nu"), "nu");
    }

    #[test]
    fn command_arguments_match_shell_family() {
        assert_eq!(
            ShellProfile::new("pwsh.exe").command_args("cargo test --locked"),
            vec!["-NoLogo", "-Command", "cargo test --locked"]
        );
        assert_eq!(
            ShellProfile::new("cmd.exe").command_args("dir"),
            vec!["/D", "/C", "dir"]
        );
        for shell in ["/bin/bash", "/bin/zsh", "/usr/bin/fish", "/bin/sh"] {
            assert_eq!(
                ShellProfile::new(shell).command_args("cargo test --locked"),
                vec!["-l", "-c", "cargo test --locked"]
            );
        }
    }
}
