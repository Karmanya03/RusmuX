use std::time::{SystemTime, UNIX_EPOCH};

pub const BANNER_TITLE: &str = "RUSMUX // CYBER DECK";

const TIPS: &[&str] = &[
    "Verify the prompt before you paste a command.",
    "Lock the screen before you walk away.",
    "Never paste tokens or passwords into shared shells.",
    "Check the link before you press Ctrl+Click.",
    "Keep local history off unless you need it.",
    "Read the flags before you run a script as admin.",
];

const ART_GLYPHS: &[u8] = b"01<>[]{}#/\\=+*";

const ARTS: &[(&str, &[&str])] = &[
    (
        "shield",
        &[
            "    .----------------.",
            "   /  .------------.  \\",
            "  |  /   __    __   \\  |",
            "  | |   /  \\  /  \\   | |",
            "  | |   \\  /  \\  /   | |",
            "  |  \\   \\/    \\/   /  |",
            "  |   '------------'   |",
            "   \\  '------------'  /",
            "    '----------------'",
            "      /|  LOCKED  |\\",
            "     /_|__________|_\\",
        ],
    ),
    (
        "skull",
        &[
            "      .-\"\"\"\"\"-.",
            "    .'  _   _  '.",
            "   /  (o)  (o)   \\",
            "  |       ._.      |",
            "  |    .-'   '-.   |",
            "  |   /  _   _  \\  |",
            "   \\  '-------'  /",
            "    '-.__.___.-'",
            "      /|     |\\",
            "     /_|_____|_\\",
        ],
    ),
    (
        "padlock",
        &[
            "       .------.",
            "      /  ____  \\",
            "     |  /    \\  |",
            "     |  '----'  |",
            "    .------------.",
            "    |  .------.  |",
            "    |  |  ()  |  |",
            "    |  |  []  |  |",
            "    |  '------'  |",
            "    '------------'",
        ],
    ),
    (
        "radar",
        &[
            "         .-''''-.",
            "     .-''  .--.  ''-.",
            "    /    .'    '.    \\",
            "   |    /  ..    \\    |",
            "   |   |  (())    |   |",
            "   |    \\        /    |",
            "    \\    '.____.'    /",
            "     '-..______..-'",
            "         |    |",
            "         '----'",
        ],
    ),
    (
        "terminal",
        &[
            "    .--------------------------.",
            "    | o o o        rusmux://   |",
            "    |--------------------------|",
            "    |  > whoami                |",
            "    |  operator                |",
            "    |  > status                |",
            "    |  [ OK ] local session    |",
            "    |  > _                      |",
            "    '--------------------------'",
        ],
    ),
    (
        "ghost",
        &[
            "       .-----.",
            "     .' .-. .-.",
            "    /   | | | |   \\",
            "   |    '-' '-'    |",
            "   |   .-------.   |",
            "   |   | ^   ^ |   |",
            "   |   |  ---  |   |",
            "    \\  '-------'  /",
            "     '-.__.___.-'",
        ],
    ),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionBanner {
    pub username: String,
    pub machine: String,
    pub platform: String,
    pub shell: String,
    pub wish: &'static str,
    pub tip: &'static str,
    pub art_name: &'static str,
    pub art: Vec<String>,
}

impl SessionBanner {
    /// Build a banner for this launch. Only allowlisted local identity values
    /// (username, machine name, detected shell) are used; no environment dump,
    /// network data, home paths, or command history is read.
    pub fn new(shell: String) -> Self {
        let seed = seed_from_clock();
        Self::from_seed(seed, local_hour(), &shell, |name| std::env::var(name).ok())
    }

    pub fn from_seed(
        seed: u64,
        hour: u32,
        shell: &str,
        env: impl Fn(&str) -> Option<String>,
    ) -> Self {
        let username = read_identity(&env, &["USERNAME", "USER", "LOGNAME"], "operator", 20);
        let machine = read_identity(&env, &["COMPUTERNAME", "HOSTNAME"], "local-device", 28);
        let platform = format!("{} / {}", os_label(), arch_label());
        let shell = sanitize_identity(shell, 16).unwrap_or_else(|| "shell".into());
        let tip = TIPS[(mix(seed) as usize) % TIPS.len()];
        let (art_name, art) = build_art(seed);
        Self {
            username,
            machine,
            platform,
            shell,
            wish: time_wish(hour),
            tip,
            art_name,
            art,
        }
    }
}

fn read_identity(
    env: &impl Fn(&str) -> Option<String>,
    keys: &[&str],
    fallback: &str,
    max_chars: usize,
) -> String {
    keys.iter()
        .filter_map(|key| env(key))
        .find_map(|value| sanitize_identity(&value, max_chars))
        .unwrap_or_else(|| fallback.to_owned())
}

/// Keep short printable ASCII identity text. Controls, bidi overrides,
/// whitespace, shell metacharacters, and non-ASCII noise are dropped.
pub fn sanitize_identity(input: &str, max_chars: usize) -> Option<String> {
    let mut output = String::new();
    for ch in input.trim().chars() {
        if output.chars().count() >= max_chars {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            output.push(ch);
        }
    }
    (!output.is_empty()).then_some(output)
}

fn os_label() -> String {
    let label = match std::env::consts::OS {
        "windows" => "Windows",
        "linux" => "Linux",
        "macos" => "macOS",
        "freebsd" | "openbsd" | "netbsd" => "BSD",
        other => other,
    };
    sanitize_identity(label, 16).unwrap_or_else(|| "system".into())
}

fn arch_label() -> String {
    sanitize_identity(std::env::consts::ARCH, 16).unwrap_or_else(|| "unknown".into())
}

/// Time-aware greeting for the local hour (0-23).
pub fn time_wish(hour: u32) -> &'static str {
    match hour % 24 {
        5..=11 => "Good morning. Boot clean, stay sharp, and trust nothing unverified.",
        12..=16 => "Good afternoon. Keep your keys close and your logs closer.",
        17..=21 => "Good evening. Perimeter steady; review the logs before you log off.",
        _ => "Late-night watch. Stay quiet, stay curious, and verify every packet.",
    }
}

fn build_art(seed: u64) -> (&'static str, Vec<String>) {
    let mixed = mix(seed);
    let (name, template) = ARTS[(mixed as usize) % ARTS.len()];
    let mut lines = template
        .iter()
        .map(|line| (*line).to_owned())
        .collect::<Vec<_>>();
    lines.push(random_glyph_row(mix(seed ^ 0xA5A5_5A5A), 27));
    lines.push(random_glyph_row(mix(seed ^ 0x3C3C_C3C3), 27));
    (name, lines)
}

fn random_glyph_row(seed: u64, length: usize) -> String {
    let mut state = seed | 1;
    let mut row = String::with_capacity(length);
    for _ in 0..length {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let index = (state as usize) % ART_GLYPHS.len();
        row.push(char::from(ART_GLYPHS[index]));
    }
    row
}

fn mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn seed_from_clock() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos() as u64);
    nanos ^ (u64::from(std::process::id()) << 32)
}

/// Local wall-clock hour (0-23) for the greeting.
pub fn local_hour() -> u32 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;

        let mut time: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetLocalTime(&mut time) };
        u32::from(time.wHour).min(23)
    }
    #[cfg(unix)]
    {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        let mut timestamp = seconds as libc::time_t;
        let mut local: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&mut timestamp, &mut local) }.is_null() {
            ((seconds / 3_600) % 24) as u32
        } else {
            local.tm_hour.clamp(0, 23) as u32
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        ((seconds / 3_600) % 24) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_value(name: &str, value: &str) -> Option<String> {
        (name == "USER" || name == "COMPUTERNAME").then(|| value.to_owned())
    }

    #[test]
    fn identity_values_are_sanitized_and_bounded() {
        assert_eq!(
            sanitize_identity("  karmanya  ", 20).as_deref(),
            Some("karmanya")
        );
        assert_eq!(
            sanitize_identity("bad\nname\u{1b}[31m;rm -rf /", 20).as_deref(),
            Some("badname31mrm-rf")
        );
        assert_eq!(sanitize_identity("\u{202e}\u{0007}", 20), None);
        assert_eq!(
            sanitize_identity("abcdefghijklmnopqrstuvwxyz", 8).as_deref(),
            Some("abcdefgh")
        );
    }

    #[test]
    fn banner_uses_only_allowlisted_identity_values() {
        let banner = SessionBanner::from_seed(7, 9, "zsh", |name| match name {
            "USER" => Some("Karma\n\u{1b}[31m".into()),
            "COMPUTERNAME" => Some("CYBER-DECK 01; rm".into()),
            "AWS_SECRET_ACCESS_KEY" => Some("must-not-appear".into()),
            _ => None,
        });
        assert_eq!(banner.username, "Karma31m");
        assert_eq!(banner.machine, "CYBER-DECK01rm");
        assert_eq!(banner.shell, "zsh");
        assert!(!format!("{banner:?}").contains("must-not-appear"));
        assert!(banner.platform.contains(" / ") && !banner.platform.contains('\\'));
    }

    #[test]
    fn banners_fall_back_when_identity_is_missing_or_unsafe() {
        let banner = SessionBanner::from_seed(1, 3, "shell", |_| None);
        assert_eq!(banner.username, "operator");
        assert_eq!(banner.machine, "local-device");
        assert_eq!(banner.shell, "shell");
    }

    #[test]
    fn time_wishes_cover_every_hour_block() {
        assert!(time_wish(5).starts_with("Good morning"));
        assert!(time_wish(11).starts_with("Good morning"));
        assert!(time_wish(12).starts_with("Good afternoon"));
        assert!(time_wish(16).starts_with("Good afternoon"));
        assert!(time_wish(17).starts_with("Good evening"));
        assert!(time_wish(21).starts_with("Good evening"));
        assert!(time_wish(22).starts_with("Late-night"));
        assert!(time_wish(0).starts_with("Late-night"));
        assert!(time_wish(4).starts_with("Late-night"));
        assert!(time_wish(23).starts_with("Late-night"));
    }

    #[test]
    fn random_art_is_bounded_and_varies_between_seeds() {
        let env = |name: &str| env_value(name, "tester");
        let first = SessionBanner::from_seed(11, 12, "bash", env);
        let second = SessionBanner::from_seed(12, 12, "bash", env);
        assert!(first.art.len() <= 14);
        assert!(first.art.iter().all(|line| line.chars().count() <= 40));
        assert_ne!(first.art, second.art);
        let same = SessionBanner::from_seed(11, 12, "bash", env);
        assert_eq!(first.art, same.art);
        assert!(same.art.last().is_some_and(|line| line.len() == 27));
    }

    #[test]
    fn banner_struct_never_contains_control_characters() {
        let banner = SessionBanner::from_seed(99, 20, "pwsh", |name| {
            env_value("USER", "a\u{202e}b").filter(|_| name == "USER")
        });
        for value in [
            &banner.username,
            &banner.machine,
            &banner.platform,
            &banner.shell,
        ] {
            assert!(!value.chars().any(char::is_control));
        }
        for line in &banner.art {
            assert!(line.chars().all(|ch| ch.is_ascii_graphic() || ch == ' '));
        }
    }
}
