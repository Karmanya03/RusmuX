use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SCAN_DIRS: usize = 2_000;
const MAX_SCAN_ENTRIES: usize = 20_000;
const MAX_SCAN_DEPTH: usize = 4;

/// Curated, ordinary monospace families that look good in a terminal.
/// Deliberately excludes novelty/display fonts.
pub struct FontFamily {
    pub name: &'static str,
    /// Regular-weight file names to look for (case-insensitive).
    pub files: &'static [&'static str],
}

pub const FONT_FAMILIES: &[FontFamily] = &[
    FontFamily {
        name: "Cascadia Mono",
        files: &["CascadiaMono.ttf", "CascadiaMono-Regular.ttf"],
    },
    FontFamily {
        name: "Cascadia Code",
        files: &["CascadiaCode.ttf", "CascadiaCode-Regular.ttf"],
    },
    FontFamily {
        name: "Consolas",
        files: &["consola.ttf"],
    },
    FontFamily {
        name: "Lucida Console",
        files: &["lucon.ttf"],
    },
    FontFamily {
        name: "JetBrains Mono",
        files: &[
            "JetBrainsMono-Regular.ttf",
            "JetBrainsMono-Regular.otf",
            "JetBrainsMono.ttf",
        ],
    },
    FontFamily {
        name: "Fira Code",
        files: &[
            "FiraCode-Regular.ttf",
            "FiraCode-Regular.otf",
            "FiraCode.ttf",
        ],
    },
    FontFamily {
        name: "Source Code Pro",
        files: &["SourceCodePro-Regular.ttf", "SourceCodePro-Regular.otf"],
    },
    FontFamily {
        name: "IBM Plex Mono",
        files: &["IBMPlexMono-Regular.ttf", "IBMPlexMono-Regular.otf"],
    },
    FontFamily {
        name: "Roboto Mono",
        files: &[
            "RobotoMono-Regular.ttf",
            "RobotoMono-Regular.otf",
            "RobotoMono-VariableFont_wght.ttf",
        ],
    },
    FontFamily {
        name: "Hack",
        files: &["Hack-Regular.ttf", "Hack-Regular.otf"],
    },
    FontFamily {
        name: "Inconsolata",
        files: &["Inconsolata-Regular.ttf", "Inconsolata.otf"],
    },
    FontFamily {
        name: "Anonymous Pro",
        files: &["AnonymousPro-Regular.ttf", "AnonymousPro-Regular.otf"],
    },
    FontFamily {
        name: "Droid Sans Mono",
        files: &["DroidSansMono.ttf"],
    },
    FontFamily {
        name: "DejaVu Sans Mono",
        files: &["DejaVuSansMono.ttf"],
    },
    FontFamily {
        name: "Liberation Mono",
        files: &["LiberationMono-Regular.ttf"],
    },
    FontFamily {
        name: "Noto Sans Mono",
        files: &[
            "NotoSansMono-Regular.ttf",
            "NotoSansMono-Regular.otf",
            "NotoSansMono[wdth,wght].ttf",
            "NotoSansMono-VariableFont_wdth,wght.ttf",
            "NotoSansMono-VF.ttf",
        ],
    },
    FontFamily {
        name: "Ubuntu Mono",
        files: &["UbuntuMono-R.ttf", "UbuntuMono-Regular.ttf"],
    },
    FontFamily {
        name: "Cousine",
        files: &["Cousine-Regular.ttf"],
    },
    FontFamily {
        name: "Menlo",
        files: &["Menlo.ttc"],
    },
    FontFamily {
        name: "SF Mono",
        files: &["SFMono-Regular.otf", "SFMono-Regular.ttf"],
    },
    FontFamily {
        name: "Monaco",
        files: &["Monaco.ttf", "Monaco.otf"],
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontCandidate {
    pub name: &'static str,
    pub path: PathBuf,
}

pub fn is_known_font_name(name: &str) -> bool {
    name == "auto" || FONT_FAMILIES.iter().any(|family| family.name == name)
}

fn platform_default_order() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &[
            "Noto Sans Mono",
            "Cascadia Mono",
            "Cascadia Code",
            "Consolas",
            "Lucida Console",
            "JetBrains Mono",
            "Fira Code",
            "Source Code Pro",
            "Hack",
            "Liberation Mono",
            "Ubuntu Mono",
            "IBM Plex Mono",
            "Roboto Mono",
            "Inconsolata",
            "Anonymous Pro",
            "Droid Sans Mono",
            "Cousine",
            "DejaVu Sans Mono",
            "Menlo",
            "SF Mono",
            "Monaco",
        ]
    }
    #[cfg(target_os = "macos")]
    {
        &[
            "Noto Sans Mono",
            "SF Mono",
            "Menlo",
            "Monaco",
            "JetBrains Mono",
            "Cascadia Mono",
            "Cascadia Code",
            "Fira Code",
            "Source Code Pro",
            "Hack",
            "Liberation Mono",
            "Ubuntu Mono",
            "IBM Plex Mono",
            "Roboto Mono",
            "Inconsolata",
            "Anonymous Pro",
            "Droid Sans Mono",
            "Cousine",
            "DejaVu Sans Mono",
            "Consolas",
            "Lucida Console",
        ]
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        &[
            "Noto Sans Mono",
            "JetBrains Mono",
            "Liberation Mono",
            "Ubuntu Mono",
            "Fira Code",
            "Source Code Pro",
            "Hack",
            "IBM Plex Mono",
            "Roboto Mono",
            "Inconsolata",
            "Droid Sans Mono",
            "Anonymous Pro",
            "Cousine",
            "DejaVu Sans Mono",
            "Cascadia Mono",
            "Cascadia Code",
            "Consolas",
            "Lucida Console",
            "Menlo",
            "SF Mono",
            "Monaco",
        ]
    }
}

pub fn font_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(windows)]
    {
        if let Some(windir) = std::env::var_os("WINDIR") {
            dirs.push(PathBuf::from(windir).join("Fonts"));
        } else {
            dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(
                PathBuf::from(local)
                    .join("Microsoft")
                    .join("Windows")
                    .join("Fonts"),
            );
        }
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/System/Library/Fonts/Supplemental"));
        dirs.push(PathBuf::from("/Library/Fonts"));
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join("Library/Fonts"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
            dirs.push(PathBuf::from(data_home).join("fonts"));
        } else if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(&home).join(".local/share/fonts"));
            dirs.push(PathBuf::from(home).join(".fonts"));
        }
    }
    dirs
}

/// Discover available curated fonts in platform default order.
pub fn discover_fonts() -> Vec<FontCandidate> {
    discover_fonts_in(&font_directories())
}

pub fn discover_fonts_in(directories: &[PathBuf]) -> Vec<FontCandidate> {
    let wanted: HashSet<String> = FONT_FAMILIES
        .iter()
        .flat_map(|family| family.files.iter().map(|file| file.to_ascii_lowercase()))
        .collect();
    let mut found_by_file: std::collections::HashMap<String, PathBuf> =
        std::collections::HashMap::new();
    let mut budget = ScanBudget {
        dirs: 0,
        entries: 0,
    };
    for directory in directories {
        scan_directory(directory, 0, &wanted, &mut found_by_file, &mut budget);
    }
    let mut available: Vec<FontCandidate> = Vec::new();
    for family in FONT_FAMILIES {
        for file in family.files {
            if let Some(path) = found_by_file.get(&file.to_ascii_lowercase()) {
                available.push(FontCandidate {
                    name: family.name,
                    path: path.clone(),
                });
                break;
            }
        }
    }
    // Stable platform preference order, followed by any remaining curated fonts.
    let order = platform_default_order();
    available.sort_by_key(|candidate| {
        order
            .iter()
            .position(|name| *name == candidate.name)
            .unwrap_or(order.len())
    });
    available
}

struct ScanBudget {
    dirs: usize,
    entries: usize,
}

fn scan_directory(
    directory: &Path,
    depth: usize,
    wanted: &HashSet<String>,
    found: &mut std::collections::HashMap<String, PathBuf>,
    budget: &mut ScanBudget,
) {
    if depth > MAX_SCAN_DEPTH || budget.dirs >= MAX_SCAN_DIRS || budget.entries >= MAX_SCAN_ENTRIES
    {
        return;
    }
    budget.dirs += 1;
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if budget.entries >= MAX_SCAN_ENTRIES {
            return;
        }
        budget.entries += 1;
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            scan_directory(&path, depth + 1, wanted, found, budget);
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let lower = file_name.to_ascii_lowercase();
        if !(lower.ends_with(".ttf") || lower.ends_with(".otf") || lower.ends_with(".ttc")) {
            continue;
        }
        if wanted.contains(&lower) {
            found.entry(lower).or_insert(path);
        }
    }
}

pub fn default_candidate(available: &[FontCandidate]) -> Option<&FontCandidate> {
    let order = platform_default_order();
    order
        .iter()
        .find_map(|name| available.iter().find(|candidate| candidate.name == *name))
        .or_else(|| available.first())
}

pub fn candidate_named<'a>(
    available: &'a [FontCandidate],
    name: &str,
) -> Option<&'a FontCandidate> {
    available.iter().find(|candidate| candidate.name == name)
}

/// Pick fallback faces in platform preference order, excluding the primary path.
pub fn fallback_candidates<'a>(
    available: &'a [FontCandidate],
    primary: Option<&Path>,
    limit: usize,
) -> Vec<&'a FontCandidate> {
    let mut seen = HashSet::new();
    if let Some(path) = primary {
        seen.insert(path.to_path_buf());
    }
    let mut result = Vec::new();
    let order = platform_default_order();
    for name in order {
        if result.len() >= limit {
            break;
        }
        if let Some(candidate) = available
            .iter()
            .find(|candidate| candidate.name == *name && seen.insert(candidate.path.clone()))
        {
            result.push(candidate);
        }
    }
    for candidate in available {
        if result.len() >= limit {
            break;
        }
        if seen.insert(candidate.path.clone()) {
            result.push(candidate);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("rusmux-fonts-{name}-{}", std::process::id()))
    }

    #[test]
    fn discovery_finds_curated_fonts_case_insensitively() {
        let dir = temp_dir("discover");
        let _ = fs::remove_dir_all(&dir);
        let nested = dir.join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(dir.join("consola.TTF"), b"x").unwrap();
        fs::write(nested.join("JetBrainsMono-Regular.ttf"), b"x").unwrap();
        fs::write(dir.join("comic.ttf"), b"x").unwrap();

        let available = discover_fonts_in(std::slice::from_ref(&dir));
        let names: Vec<&str> = available.iter().map(|font| font.name).collect();
        assert!(names.contains(&"Consolas"));
        assert!(names.contains(&"JetBrains Mono"));
        assert!(!names.contains(&"Comic Sans MS"));
        assert!(
            available
                .iter()
                .all(|font| font.path.is_file() && font.path.file_name().is_some())
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovery_returns_empty_for_missing_directories_and_ignores_non_fonts() {
        let dir = temp_dir("missing");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("notes.txt"), b"x").unwrap();
        assert!(discover_fonts_in(&[dir.join("nope"), dir.clone()]).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn font_names_are_validated_for_preferences() {
        assert!(is_known_font_name("auto"));
        assert!(is_known_font_name("Cascadia Mono"));
        assert!(!is_known_font_name("Comic Sans MS"));
        assert!(!is_known_font_name("../../evil.ttf"));
    }
}
