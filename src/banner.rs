#![allow(clippy::needless_range_loop)]

use std::time::{SystemTime, UNIX_EPOCH};

pub const BANNER_TITLE: &str = "RUSMUX // CYBER DECK";

const TIPS: &[&str] = &[
    "Verify the prompt before you paste a command.",
    "Lock the screen before you walk away.",
    "Never paste tokens or passwords into shared shells.",
    "Check the link before you press Ctrl+Click.",
    "Keep local history off unless you need it.",
    "Read the flags before you run a script as admin.",
    "Compare listening ports with the services you expect.",
    "Treat pasted commands and clipboard text as untrusted.",
];

const ART_GLYPHS: &[u8] = b"01<>[]{}#/\\=+*";

const ART_FAMILIES: &[&str] = &["sigil", "shield", "radar", "circuit", "lock", "terminal"];

const SIGIL_PAIRS: &[&str] = &[
    "##", "@@", "%%", "++", "::", "//", "\\\\", "[]", "<>", "~~", "**", "==",
];

const SHIELD_SIGILS: &[&[&str]] = &[
    &["  .--.  ", " /    \\ ", "|  ()  |", " \\    / ", "  '--'  "],
    &["  ____  ", " |    | ", " | [] | ", " |____| ", "        "],
    &[
        "  /\\/\\  ",
        "  \\  /  ",
        "  /  \\  ",
        " /----\\ ",
        "  ----  ",
    ],
    &[
        "   /\\   ",
        "  /  \\  ",
        " | <> | ",
        "  \\  /  ",
        "   \\/   ",
    ],
    &["  .--.  ", " |><|   ", " |  |   ", "  '--'  ", "        "],
    &[
        "   /\\   ",
        " _/  \\_ ",
        " \\    / ",
        "  \\  /  ",
        "   \\/   ",
    ],
];

const LOCK_KEYHOLES: &[&[&str]] = &[
    &[" .--. ", " |  | ", " |  | ", " |  | ", " '--' "],
    &["  __  ", " /  \\ ", " \\  / ", "  ||  ", "  ||  "],
    &["  /\\  ", " /  \\ ", " \\  / ", "  \\/  ", "  ()  "],
    &["  []  ", "  ||  ", "  ()  ", "  ||  ", "  []  "],
    &["  ..  ", " (  ) ", "  ||  ", " /  \\ ", "      "],
];

const TERMINAL_VERBS: &[&str] = &[
    "verify", "scan", "trace", "audit", "probe", "hash", "guard", "watch",
];
const TERMINAL_NOUNS: &[&str] = &[
    "session", "keys", "packets", "logs", "links", "ports", "shell", "certs",
];
const TERMINAL_PLACES: &[&str] = &["local", "deck", "term", "lab"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionBanner {
    pub username: String,
    pub machine: String,
    pub platform: String,
    pub shell: String,
    pub local_time: String,
    pub wish: &'static str,
    pub tip: &'static str,
    pub art_name: &'static str,
    pub art_style: u8,
    pub art: Vec<String>,
}

impl SessionBanner {
    /// Build a banner for this launch. Only allowlisted local identity values
    /// (username, machine name, detected shell) and the local clock are used;
    /// no environment dump, network data, home paths, or command history is read.
    pub fn new(shell: String) -> Self {
        let seed = seed_from_clock();
        let (hour, _) = local_clock();
        let mut banner = Self::from_seed(seed, hour, &shell, |name| std::env::var(name).ok());
        banner.local_time = local_time_label();
        banner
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
        let (art_name, art, art_style) = build_art(seed);
        let hour = hour % 24;
        Self {
            username,
            machine,
            platform,
            shell,
            local_time: format!("{hour:02}:00"),
            wish: time_wish(hour),
            tip,
            art_name,
            art_style,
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

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self { state: seed | 1 }
    }

    fn next_u64(&mut self) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        self.state
    }

    fn usize(&mut self, max: usize) -> usize {
        if max == 0 {
            0
        } else {
            (self.next_u64() as usize) % max
        }
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next_u64() % 100 < percent
    }
}

fn build_art(seed: u64) -> (&'static str, Vec<String>, u8) {
    let mixed = mix(seed);
    let family = (mixed as usize) % ART_FAMILIES.len();
    let name = ART_FAMILIES[family];
    let mut rng = Rng::new(mix(seed ^ 0xA5A5_5A5A));
    let mut lines = match name {
        "sigil" => gen_sigil(&mut rng),
        "shield" => gen_shield(&mut rng),
        "radar" => gen_radar(&mut rng),
        "circuit" => gen_circuit(&mut rng),
        "lock" => gen_lock(&mut rng),
        _ => gen_terminal(&mut rng),
    };
    let strip_len = 20 + rng.usize(11);
    lines.push(random_glyph_row(mix(seed ^ 0x3C3C_C3C3), strip_len));
    let art = lines
        .into_iter()
        .take(14)
        .map(|line| trim_art_line(&line, 40))
        .collect();
    let style = (mix(seed ^ 0x55AA_1234) % 4) as u8;
    (name, art, style)
}

fn empty_grid(width: usize, height: usize) -> Vec<Vec<char>> {
    vec![vec![' '; width]; height]
}

fn render_grid(grid: &[Vec<char>]) -> Vec<String> {
    grid.iter()
        .map(|row| row.iter().collect::<String>().trim_end().to_owned())
        .collect()
}

fn trim_art_line(line: &str, max_chars: usize) -> String {
    line.chars()
        .take(max_chars)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

fn gen_sigil(rng: &mut Rng) -> Vec<String> {
    let cols = 7usize;
    let rows = 6 + rng.usize(3);
    let pair = SIGIL_PAIRS[rng.usize(SIGIL_PAIRS.len())];
    let border = format!(".{}.", "-".repeat(cols * 2));
    let mut lines = vec![border.clone()];
    for _ in 0..rows {
        let mut bits = [false; 4];
        for bit in &mut bits {
            *bit = rng.chance(58);
        }
        if !bits.iter().any(|value| *value) {
            bits[rng.usize(4)] = true;
        }
        let mut row = String::from("|");
        for col in 0..cols {
            let index = if col < 4 { col } else { cols - 1 - col };
            row.push_str(if bits[index] { pair } else { "  " });
        }
        row.push('|');
        lines.push(row);
    }
    lines.push(border);
    lines.push(format!("SIGIL // {:04X}", rng.next_u64() as u16));
    lines
}

fn gen_shield(rng: &mut Rng) -> Vec<String> {
    const HEIGHT: usize = 12;
    const WIDTH: usize = 31;
    const CENTER: i32 = 15;
    let widths: [i32; HEIGHT] = [10, 13, 14, 14, 14, 14, 13, 12, 10, 8, 5, 2];
    let mut grid = empty_grid(WIDTH, HEIGHT);
    let mut jitter = [0i32; HEIGHT];
    for row in 2..10 {
        if rng.chance(45) {
            jitter[row] = if rng.chance(50) { 0 } else { -1 };
        }
    }
    for row in 0..HEIGHT {
        let half = (widths[row] + jitter[row]).max(2);
        let left = (CENTER - half).max(0) as usize;
        let right = (CENTER + half).min(WIDTH as i32 - 1) as usize;
        for col in left..=right {
            grid[row][col] = if row == 0 || row == HEIGHT - 1 {
                '-'
            } else if col == left || col == right {
                '#'
            } else {
                ' '
            };
        }
        if row == 0 || row == HEIGHT - 1 {
            grid[row][left] = '.';
            grid[row][right] = '.';
        }
        for col in left + 2..right.saturating_sub(1) {
            if grid[row][col] == ' ' && rng.chance(8) {
                grid[row][col] = ['.', ':', ',', '+', '"'][rng.usize(5)];
            }
        }
    }
    let sigil = SHIELD_SIGILS[rng.usize(SHIELD_SIGILS.len())];
    let sigil_row = 3 + rng.usize(3);
    let sigil_col = (CENTER - 3) as usize;
    for (dy, line) in sigil.iter().enumerate() {
        for (dx, ch) in line.chars().enumerate() {
            let row = sigil_row + dy;
            let col = sigil_col + dx;
            if row < HEIGHT && col < WIDTH && ch != ' ' {
                grid[row][col] = ch;
            }
        }
    }
    render_grid(&grid)
}

fn gen_radar(rng: &mut Rng) -> Vec<String> {
    const WIDTH: usize = 15;
    const HEIGHT: usize = 13;
    let cx = 7i32;
    let cy = 6i32;
    let mut grid = empty_grid(WIDTH, HEIGHT);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let dx = x as i32 - cx;
            let dy = y as i32 - cy;
            let distance = ((dx * dx + dy * dy) as f64).sqrt();
            grid[y][x] = if (5.4..=6.3).contains(&distance) {
                '#'
            } else if (y as i32 == cy || x as i32 == cx) && (x + y) % 2 == 0 && distance < 5.4 {
                '.'
            } else if distance < 5.2 && distance > 1.2 && rng.chance(5) {
                ':'
            } else {
                ' '
            };
        }
    }
    let angle = (rng.usize(360) as f64).to_radians();
    for step in 1..=5 {
        let x = (cx as f64 + angle.cos() * f64::from(step)).round() as i32;
        let y = (cy as f64 + angle.sin() * f64::from(step)).round() as i32;
        if x >= 0 && x < WIDTH as i32 && y >= 0 && y < HEIGHT as i32 {
            grid[y as usize][x as usize] = if angle.cos() >= 0.0 { '\\' } else { '/' };
        }
    }
    for _ in 0..(3 + rng.usize(4)) {
        let blip_angle = (rng.usize(360) as f64).to_radians();
        let blip_radius = 1.8 + rng.usize(32) as f64 / 10.0;
        let x = (cx as f64 + blip_angle.cos() * blip_radius).round() as i32;
        let y = (cy as f64 + blip_angle.sin() * blip_radius).round() as i32;
        if x > 0 && x < WIDTH as i32 - 1 && y > 0 && y < HEIGHT as i32 - 1 {
            grid[y as usize][x as usize] = '*';
        }
    }
    grid[cy as usize][cx as usize] = 'o';
    render_grid(&grid)
}

fn gen_circuit(rng: &mut Rng) -> Vec<String> {
    const WIDTH: usize = 33;
    const HEIGHT: usize = 11;
    let mut grid = empty_grid(WIDTH, HEIGHT);
    for lane in (0..HEIGHT).step_by(2) {
        let start = 1 + rng.usize(3);
        let mut x = start;
        while x < WIDTH - 2 {
            let run = 3 + rng.usize(7);
            let end = (x + run).min(WIDTH - 2);
            for col in x..=end {
                grid[lane][col] = '-';
            }
            grid[lane][x] = '+';
            grid[lane][end] = if rng.chance(55) { 'o' } else { '+' };
            if rng.chance(55) && lane > 0 && end < WIDTH - 3 {
                grid[lane - 1][end] = '|';
            }
            if rng.chance(55) && lane + 1 < HEIGHT && end < WIDTH - 3 {
                grid[lane + 1][end] = '|';
            }
            x = end + 2 + rng.usize(4);
        }
    }
    for _ in 0..(1 + rng.usize(3)) {
        let col = 3 + rng.usize(WIDTH - 6);
        for row in 0..HEIGHT {
            if grid[row][col] == ' ' {
                grid[row][col] = '|';
            } else if grid[row][col] == '-' {
                grid[row][col] = '+';
            }
        }
    }
    for _ in 0..(1 + rng.usize(2)) {
        let chip_row = (rng.usize(HEIGHT / 2)) * 2;
        let chip_col = 3 + rng.usize(WIDTH - 10);
        let chip = if rng.chance(50) { "[###]" } else { "[=@=]" };
        for (offset, ch) in chip.chars().enumerate() {
            grid[chip_row][chip_col + offset] = ch;
        }
    }
    render_grid(&grid)
}

fn gen_lock(rng: &mut Rng) -> Vec<String> {
    const WIDTH: usize = 29;
    const HEIGHT: usize = 12;
    const CENTER: i32 = 14;
    let mut grid = empty_grid(WIDTH, HEIGHT);
    let half = 8 + rng.usize(3) as i32;
    let leg = (half - 3).max(3);
    let top_left = (CENTER - leg) as usize;
    let top_right = (CENTER + leg) as usize;
    grid[0][top_left] = '.';
    grid[0][top_right] = '.';
    for col in top_left + 1..top_right {
        grid[0][col] = '-';
    }
    let open_shackle = rng.chance(25);
    for row in 1..=4 {
        grid[row][top_left] = '|';
        grid[row][top_right] = '|';
    }
    if open_shackle {
        grid[1][top_right] = ' ';
        grid[2][top_right] = ' ';
    }
    let left = (CENTER - half) as usize;
    let right = (CENTER + half) as usize;
    for row in 4..HEIGHT {
        grid[row][left] = if row == 4 || row == HEIGHT - 1 {
            '.'
        } else {
            '|'
        };
        grid[row][right] = if row == 4 || row == HEIGHT - 1 {
            '.'
        } else {
            '|'
        };
        if row == 4 || row == HEIGHT - 1 {
            for col in left + 1..right {
                grid[row][col] = '-';
            }
        } else {
            for col in left + 2..right - 1 {
                if rng.chance(7) {
                    grid[row][col] = ['.', ':', '*', '"'][rng.usize(4)];
                }
            }
        }
    }
    for &(row, col) in &[
        (6, left + 2),
        (6, right - 2),
        (HEIGHT - 2, left + 2),
        (HEIGHT - 2, right - 2),
    ] {
        grid[row][col] = '*';
    }
    let keyhole = LOCK_KEYHOLES[rng.usize(LOCK_KEYHOLES.len())];
    let key_row = 5 + rng.usize(2);
    let key_col = (CENTER - 3) as usize;
    for (dy, line) in keyhole.iter().enumerate() {
        for (dx, ch) in line.chars().enumerate() {
            let row = key_row + dy;
            let col = key_col + dx;
            if row < HEIGHT - 1 && col < WIDTH && ch != ' ' {
                grid[row][col] = ch;
            }
        }
    }
    render_grid(&grid)
}

fn gen_terminal(rng: &mut Rng) -> Vec<String> {
    let width = 27 + rng.usize(8);
    let height = 8 + rng.usize(3);
    let inner = width - 2;
    let place = TERMINAL_PLACES[rng.usize(TERMINAL_PLACES.len())];
    let mut lines = Vec::new();
    lines.push(format!("+{}+", "-".repeat(inner)));
    lines.push(format!(
        "|{:<width$}|",
        format!(" o o o  rusmux://{place}"),
        width = inner
    ));
    lines.push(format!("|{}+|", "-".repeat(inner)));
    let body_rows = height.saturating_sub(4).max(3);
    let verb = TERMINAL_VERBS[rng.usize(TERMINAL_VERBS.len())];
    let noun = TERMINAL_NOUNS[rng.usize(TERMINAL_NOUNS.len())];
    let mut body = vec![
        format!(" > {verb} {noun}"),
        format!(
            "   [{}{}] {}%",
            "#".repeat(3 + rng.usize(5)),
            "-".repeat(4),
            20 + rng.usize(80)
        ),
        format!(
            " [ OK ] {} {}",
            TERMINAL_VERBS[rng.usize(TERMINAL_VERBS.len())],
            TERMINAL_NOUNS[rng.usize(TERMINAL_NOUNS.len())]
        ),
    ];
    while body.len() < body_rows {
        let extra_verb = TERMINAL_VERBS[rng.usize(TERMINAL_VERBS.len())];
        let extra_noun = TERMINAL_NOUNS[rng.usize(TERMINAL_NOUNS.len())];
        body.push(format!(" > {extra_verb} {extra_noun}"));
    }
    for line in body.into_iter().take(body_rows) {
        let clipped: String = line.chars().take(inner).collect();
        lines.push(format!("|{clipped:<inner$}|"));
    }
    lines.push(format!("+{}+", "-".repeat(inner)));
    lines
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

fn local_clock() -> (u32, u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;

        // SAFETY: `SYSTEMTIME` is plain data, and `GetLocalTime` writes one
        // valid value through the borrowed pointer.
        let mut time: SYSTEMTIME = SYSTEMTIME::default();
        unsafe { GetLocalTime(&mut time) };
        (
            u32::from(time.wHour).min(23),
            u32::from(time.wMinute).min(59),
        )
    }
    #[cfg(unix)]
    {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        let timestamp = seconds as libc::time_t;
        // SAFETY: `libc::tm` is plain C data, so an all-zero value is valid.
        let mut local: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: both pointers refer to live stack values and `localtime_r`
        // writes at most one `libc::tm` into `local`.
        if unsafe { libc::localtime_r(&timestamp, &mut local) }.is_null() {
            (
                ((seconds / 3_600) % 24) as u32,
                ((seconds / 60) % 60) as u32,
            )
        } else {
            (
                local.tm_hour.clamp(0, 23) as u32,
                local.tm_min.clamp(0, 59) as u32,
            )
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_secs());
        (
            ((seconds / 3_600) % 24) as u32,
            ((seconds / 60) % 60) as u32,
        )
    }
}

/// Local wall-clock label (HH:MM) for the banner detail list.
pub fn local_time_label() -> String {
    let (hour, minute) = local_clock();
    format!("{hour:02}:{minute:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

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
            "USER" => Some("Karma\n\x1b[31m".into()),
            "COMPUTERNAME" => Some("CYBER-DECK 01; rm".into()),
            "AWS_SECRET_ACCESS_KEY" => Some("must-not-appear".into()),
            _ => None,
        });
        assert_eq!(banner.username, "Karma31m");
        assert_eq!(banner.machine, "CYBER-DECK01rm");
        assert_eq!(banner.shell, "zsh");
        assert_eq!(banner.local_time, "09:00");
        assert!(!format!("{banner:?}").contains("must-not-appear"));
        assert!(banner.platform.contains(" / ") && !banner.platform.contains('\\'));
    }

    #[test]
    fn banners_fall_back_when_identity_is_missing_or_unsafe() {
        let banner = SessionBanner::from_seed(1, 3, "shell", |_| None);
        assert_eq!(banner.username, "operator");
        assert_eq!(banner.machine, "local-device");
        assert_eq!(banner.shell, "shell");
        assert_eq!(banner.local_time, "03:00");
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
        assert_eq!(first.art_style, same.art_style);
        let strip_len = same.art.last().map_or(0, |line| line.len());
        assert!((20..=30).contains(&strip_len));
    }

    #[test]
    fn generated_art_uses_all_families_and_never_repeats_a_fixed_logo() {
        let mut families = HashSet::new();
        let mut signatures = HashSet::new();
        for seed in 0..40u64 {
            let banner = SessionBanner::from_seed(seed, 12, "bash", |_| None);
            families.insert(banner.art_name);
            signatures.insert(format!("{}:{}", banner.art_name, banner.art.join("|")));
            assert!(banner.art.len() <= 14);
            assert!(banner.art.iter().all(|line| line.chars().count() <= 40));
            assert!(
                banner
                    .art
                    .iter()
                    .all(|line| { line.chars().all(|ch| ch.is_ascii_graphic() || ch == ' ') })
            );
            assert!(!banner.art_name.is_empty());
        }
        assert!(families.len() >= 5, "families: {families:?}");
        assert!(signatures.len() >= 30, "unique arts: {}", signatures.len());
    }

    #[test]
    fn banner_struct_never_contains_control_characters() {
        let banner = SessionBanner::from_seed(99, 20, "pwsh", |name| {
            env_value("USER", "a\u{202e}b").filter(|_| name == "USER")
        });
        let art_name = banner.art_name.to_owned();
        for value in [
            &banner.username,
            &banner.machine,
            &banner.platform,
            &banner.shell,
            &banner.local_time,
            &art_name,
        ] {
            assert!(!value.chars().any(char::is_control));
        }
        for line in &banner.art {
            assert!(line.chars().all(|ch| ch.is_ascii_graphic() || ch == ' '));
        }
    }
}
