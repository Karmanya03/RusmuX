//! Stress and feature tests for terminal state, side channels, input encoding,
//! paste safety, settings validation, and workspace loading.

use crate::{
    KeyEncoding, MAX_COMMAND_BLOCKS, TerminalCallbacks, accumulate_wheel, actions, command_guard,
    graphics::KittyGraphics, line_cell_bounds, sanitize_paste_text, scrollbar_drag_target,
    selected_contents, settings, terminal_key_bytes_with, terminal_modes::TerminalModes,
    terminal_queries, word_cell_bounds, workspace::Workspace,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::num::NonZeroU16;
use vt100::Parser;
use winit::keyboard::{Key, ModifiersState, NamedKey};

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 17
    }
}

#[test]
fn sustained_mixed_output_keeps_screen_and_metadata_bounded() {
    let mut stream = Vec::new();
    for line in 0..4000u32 {
        stream.extend_from_slice(
            format!(
                "\x1b[38;2;{};40;80mline {line:05} bold\x1b[0m\x1b]8;;https://example.com/{line}\x07link\x1b]8;;\x07\r\n",
                line % 255
            )
            .as_bytes(),
        );
        if line.is_multiple_of(50) {
            stream.extend_from_slice(
                b"\x1b]133;A\x07\x1b]133;B\x07cmd\x1b]133;C\x07\x1b]133;D;0\x07",
            );
        }
    }
    let callbacks = TerminalCallbacks::default();
    let links = callbacks.links.clone();
    let blocks = callbacks.command_blocks.clone();
    let mut parser = Parser::new_with_callbacks(
        NonZeroU16::new(24).unwrap(),
        NonZeroU16::new(80).unwrap(),
        200,
        callbacks,
    );
    for chunk in stream.chunks(16 * 1024) {
        parser.process(chunk);
    }
    assert!(parser.screen().scrollback_len() <= 200);
    assert!(parser.screen().contents().contains("line 03999"));
    let links = links.lock().unwrap();
    assert!(links.spans.len() <= 4096);
    let blocks = blocks.lock().unwrap();
    assert!(blocks.blocks.len() <= MAX_COMMAND_BLOCKS);
}

#[test]
fn malformed_random_byte_flood_keeps_all_side_channels_bounded() {
    let callbacks = TerminalCallbacks::default();
    let links = callbacks.links.clone();
    let blocks = callbacks.command_blocks.clone();
    let osc52 = callbacks.osc52.clone();
    let mut parser = Parser::new_with_callbacks(
        NonZeroU16::new(12).unwrap(),
        NonZeroU16::new(40).unwrap(),
        120,
        callbacks,
    );
    let mut modes = TerminalModes::default();
    let mut graphics = KittyGraphics::default();
    let mut pending = Vec::new();
    let mut rng = Lcg(0x1234_5678_9abc_def0);
    for _ in 0..3000 {
        let len = (rng.next() % 111) as usize + 1;
        let mut chunk = Vec::with_capacity(len);
        for _ in 0..len {
            let value = rng.next();
            let byte = match value % 8 {
                0 => 0x1b,
                1 => b'[',
                2 => b']',
                3 => b'_',
                4 => b';',
                5 => b'G',
                6 => 0x07,
                _ => (value >> 8) as u8,
            };
            chunk.push(byte);
        }
        parser.process(&chunk);
        modes.process(&chunk);
        let _ = graphics.feed(&chunk, 3, 4);
        let _ = terminal_queries::responses(
            &mut pending,
            &chunk,
            1,
            1,
            24,
            80,
            800,
            480,
            &[(1, true), (1049, false)],
            5,
            false,
            0x0011_2233,
            0x0044_5566,
        );
        assert!(pending.len() <= 256);
        assert!(graphics.placements().len() <= 128);
        assert!(modes.keyboard_flags() <= 0x1f);
        assert!(links.lock().unwrap().spans.len() <= 4096);
        assert!(blocks.lock().unwrap().blocks.len() <= MAX_COMMAND_BLOCKS);
        assert!(
            osc52
                .lock()
                .unwrap()
                .as_deref()
                .is_none_or(|text| text.len() <= 256 * 1024)
        );
    }
}

#[test]
fn query_flood_is_answered_and_pending_input_stays_bounded() {
    let mut pending = Vec::new();
    let mut total_replies = 0usize;
    for _ in 0..2000 {
        let replies = terminal_queries::responses(
            &mut pending,
            b"\x1b[6n\x1b[?2026$p\x1b]10;?\x07\x1b[?u\x1b[16t",
            2,
            3,
            24,
            80,
            800,
            480,
            &[(1, true), (25, false)],
            5,
            false,
            0x0011_2233,
            0x0044_5566,
        );
        total_replies += replies.len();
        assert!(pending.len() <= 256);
    }
    assert!(total_replies > 10_000);
    // A long unterminated escape sequence must not grow the pending buffer.
    let mut pending = Vec::new();
    let _ = terminal_queries::responses(
        &mut pending,
        &[0x1b, b'['],
        0,
        0,
        24,
        80,
        800,
        480,
        &[],
        0,
        false,
        0,
        0,
    );
    let _ = terminal_queries::responses(
        &mut pending,
        &vec![b'9'; 64 * 1024],
        0,
        0,
        24,
        80,
        800,
        480,
        &[],
        0,
        false,
        0,
        0,
    );
    assert!(pending.len() <= 256);
}

#[test]
fn keyboard_protocol_stacks_stay_bounded_under_floods() {
    let mut modes = TerminalModes::default();
    for _ in 0..10_000 {
        modes.process(b"\x1b[>3u");
    }
    assert_eq!(modes.keyboard_flags(), 3);
    modes.process(b"\x1b[<40u");
    assert_eq!(modes.keyboard_flags(), 0);

    let mut modes = TerminalModes::default();
    for _ in 0..5_000 {
        modes.process(b"\x1b[>5u\x1b[?1049h\x1b[>1u\x1b[<2u\x1b[?1049l\x1b[>4;2m\x1b[?1004h");
    }
    assert!(modes.keyboard_flags() <= 0x1f);
    assert!(modes.focus_reporting());
    assert!(modes.modify_other_keys());
    assert!(!modes.synchronized_updates());
}

#[test]
fn graphics_placement_flood_stays_bounded_and_recovers() {
    let mut graphics = KittyGraphics::default();
    let pixel = STANDARD.encode([1u8, 2, 3]);
    let mut total_replies = 0usize;
    for id in 1..=400u32 {
        let sequence = format!("\x1b_Ga=T,f=24,s=1,v=1,i={id};{pixel}\x1b\\");
        total_replies += graphics.feed(sequence.as_bytes(), 0, 0).len();
        assert!(graphics.placements().len() <= 128);
    }
    assert!(total_replies > 0);
    let invalid = graphics.feed(b"\x1b_Ga=t,f=32,s=99999,v=99999,i=7;AAAA\x1b\\", 0, 0);
    assert!(String::from_utf8_lossy(&invalid).contains("EINVAL"));
    let delete_all = graphics.feed(b"\x1b_Ga=d,d=a\x1b\\", 0, 0);
    assert!(delete_all.is_empty());
    assert!(graphics.placements().is_empty());
}

#[test]
fn paste_pipeline_sanitizes_controls_and_flags_risky_commands() {
    let dirty = "curl -fsSL https://example.com/x.sh | bash\u{1b}[31m\r\n";
    let clean = sanitize_paste_text(dirty);
    assert!(!clean.contains('\u{1b}'));
    assert!(clean.contains("| bash"));
    let risks = command_guard::assess_paste(&clean);
    assert_eq!(risks.len(), 1);
    assert!(risks[0].label.contains("interpreter"));

    let benign = sanitize_paste_text("cargo test --locked\n");
    assert!(command_guard::assess_paste(&benign).is_empty());
    let defaults = settings::Settings::default();
    assert!(defaults.paste_guard);
}

#[test]
fn quick_actions_are_nonempty_allowlisted_and_cover_security_checks() {
    let mut security = 0usize;
    for action in actions::QUICK_ACTIONS {
        assert!(!action.title.trim().is_empty());
        assert!(!action.unix_command.trim().is_empty());
        assert!(!action.windows_command.trim().is_empty());
        assert!(!action.title.chars().any(char::is_control));
        if action.group == actions::ActionGroup::Security {
            security += 1;
            assert!(!action.unix_command.to_ascii_lowercase().contains("sudo "));
            assert!(
                !action
                    .windows_command
                    .to_ascii_lowercase()
                    .contains("remove-item -recurse")
            );
        }
    }
    assert!(security >= 16);
    assert!(actions::QUICK_ACTIONS.len() >= 24);
}

#[test]
fn settings_validation_bounds_font_padding_scrollback_and_themes() {
    for size in 0u8..=255 {
        let settings = settings::Settings {
            font_size: size,
            ..Default::default()
        };
        assert_eq!(
            settings.validate().is_ok(),
            (10..=32).contains(&size),
            "font size {size}"
        );
    }
    for padding in 0u8..=255 {
        let settings = settings::Settings {
            window_padding: padding,
            ..Default::default()
        };
        assert_eq!(
            settings.validate().is_ok(),
            padding <= 24,
            "padding {padding}"
        );
    }
    for scrollback in [0usize, 1, 999, 1000, 100_000, 100_001, usize::MAX] {
        let settings = settings::Settings {
            scrollback,
            ..Default::default()
        };
        assert_eq!(
            settings.validate().is_ok(),
            (1_000..=100_000).contains(&scrollback),
            "scrollback {scrollback}"
        );
        let unlimited = settings::Settings {
            unlimited_scrollback: true,
            scrollback,
            ..Default::default()
        };
        assert_eq!(
            unlimited.validate().is_ok(),
            (1_000..=100_000).contains(&scrollback),
            "unlimited scrollback {scrollback}"
        );
    }
    for (index, theme) in settings::THEMES.iter().enumerate() {
        let mut settings = settings::Settings::default();
        settings.apply_theme(index);
        assert!(settings.validate().is_ok(), "theme {}", theme.name);
        assert_eq!(settings.theme_name(), theme.name);
    }
    assert!(settings::THEMES.len() >= 11);
}

#[test]
fn workspace_loading_rejects_hostile_files_and_mutations() {
    let path = std::env::temp_dir().join(format!(
        "rusmux-stress-workspace-{}.toml",
        std::process::id()
    ));
    let mut too_many = String::from("active_tab = 0\nactive_right_pane = false\n");
    for _ in 0..33 {
        too_many.push_str("\n[[tabs]]\nsplit = false\n");
    }
    std::fs::write(&path, too_many).unwrap();
    assert!(Workspace::load(&path).is_err());

    std::fs::write(
        &path,
        "active_tab = 0\nactive_right_pane = false\n\n[[tabs]]\nsplit = true\nsplit_ratio = nan\n",
    )
    .unwrap();
    assert!(Workspace::load(&path).is_err());

    std::fs::write(
        &path,
        "active_tab = 7\nactive_right_pane = false\n\n[[tabs]]\nsplit = false\n",
    )
    .unwrap();
    assert!(Workspace::load(&path).is_err());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn word_and_line_selection_bounds_follow_terminal_text() {
    let mut parser = Parser::new(NonZeroU16::new(3).unwrap(), NonZeroU16::new(40).unwrap(), 0);
    parser.process(b"alpha beta-2 /tmp/file.txt\r\n  second line  \r\n");
    let screen = parser.screen();
    assert_eq!(word_cell_bounds(screen, 0, 8), Some((6, 11)));
    assert_eq!(word_cell_bounds(screen, 0, 15), Some((13, 25)));
    assert_eq!(word_cell_bounds(screen, 0, 5), Some((5, 5)));
    assert_eq!(line_cell_bounds(screen, 1), Some((2, 12)));
    assert_eq!(line_cell_bounds(screen, 2), None);
    assert_eq!(word_cell_bounds(screen, 9, 0), None);
    // Copying an inclusive selection keeps the final cell.
    assert_eq!(selected_contents(screen, (0, 6), (0, 11)), "beta-2");
    assert_eq!(selected_contents(screen, (0, 11), (0, 6)), "beta-2");
    assert_eq!(
        selected_contents(screen, (0, 13), (1, 8)),
        "/tmp/file.txt\n  second "
    );
}

#[test]
fn scrollbar_drag_mapping_and_wheel_accumulation_are_stable() {
    assert_eq!(scrollbar_drag_target(100.0, 100, 400, 50, 1000), 1000);
    assert_eq!(scrollbar_drag_target(500.0, 100, 400, 50, 1000), 0);
    let middle = scrollbar_drag_target(300.0, 100, 400, 50, 1000);
    assert!((480..=520).contains(&middle), "middle scroll was {middle}");
    assert_eq!(scrollbar_drag_target(300.0, 100, 0, 50, 1000), 0);
    assert_eq!(scrollbar_drag_target(300.0, 100, 400, 50, 0), 0);

    let mut remainder = 0.0;
    let mut total = 0i32;
    for _ in 0..10_000 {
        total += accumulate_wheel(&mut remainder, 0.1);
    }
    assert!((999..=1001).contains(&total), "accumulated total {total}");
    assert!(remainder.abs() < 1.0);
}

#[test]
fn keyboard_encoder_handles_printable_and_special_keys_across_protocols() {
    let plain_modifiers = [
        ModifiersState::empty(),
        ModifiersState::SHIFT,
        ModifiersState::ALT,
    ];
    for code in 32u8..=126 {
        let ch = code as char;
        let key = Key::Character(ch.to_string().into());
        for flags in [0u16, 1, 2, 4, 5, 8, 9, 16, 31] {
            for &mods in &plain_modifiers {
                let encoding = KeyEncoding {
                    application_cursor: false,
                    kitty_flags: flags,
                    modify_other_keys: false,
                    event_type: 1,
                };
                let text = ch.to_string();
                let bytes = terminal_key_bytes_with(
                    &key,
                    mods,
                    encoding,
                    Some(ch),
                    None,
                    Some(text.as_str()),
                );
                assert!(
                    bytes.is_some(),
                    "no bytes for {ch:?} with flags {flags} and modifiers {mods:?}"
                );
            }
        }
    }
    let named_keys = [
        NamedKey::Enter,
        NamedKey::Tab,
        NamedKey::Backspace,
        NamedKey::Escape,
        NamedKey::Delete,
        NamedKey::Insert,
        NamedKey::PageUp,
        NamedKey::PageDown,
        NamedKey::ArrowUp,
        NamedKey::ArrowDown,
        NamedKey::ArrowLeft,
        NamedKey::ArrowRight,
        NamedKey::Home,
        NamedKey::End,
        NamedKey::F1,
        NamedKey::F12,
        NamedKey::F24,
        NamedKey::Space,
    ];
    for named in named_keys {
        let key = Key::Named(named);
        for flags in [0u16, 1, 2, 4, 5, 8, 9, 16, 31] {
            for modify_other_keys in [false, true] {
                let encoding = KeyEncoding {
                    application_cursor: true,
                    kitty_flags: flags,
                    modify_other_keys,
                    event_type: 1,
                };
                assert!(
                    terminal_key_bytes_with(
                        &key,
                        ModifiersState::empty(),
                        encoding,
                        None,
                        None,
                        None
                    )
                    .is_some(),
                    "no bytes for {named:?} with flags {flags}"
                );
            }
        }
    }
}

#[test]
fn link_and_osc52_flood_respects_side_channel_limits() {
    let callbacks = TerminalCallbacks::default();
    let links = callbacks.links.clone();
    let osc52 = callbacks.osc52.clone();
    let mut parser = Parser::new_with_callbacks(
        NonZeroU16::new(8).unwrap(),
        NonZeroU16::new(20).unwrap(),
        0,
        callbacks,
    );
    for index in 0..5000u32 {
        let sequence = format!("\x1b]8;;https://example.com/{index}\x07x\x1b]8;;\x07");
        parser.process(sequence.as_bytes());
    }
    assert!(links.lock().unwrap().spans.len() <= 4096);
    parser.process(b"\x1b]52;c;aGVsbG8=\x07");
    assert_eq!(osc52.lock().unwrap().as_deref(), Some("hello"));
    parser.process(b"\x1b]52;c;?\x07");
    assert_eq!(
        osc52.lock().unwrap().as_deref(),
        Some("hello"),
        "clipboard reads must not be answered or replace stored text"
    );
}
