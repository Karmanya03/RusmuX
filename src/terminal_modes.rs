const MAX_PENDING: usize = 256;
const MAX_KEYBOARD_STACK: usize = 32;
const MAX_KEYBOARD_FLAGS: u16 = 0x1f;

#[derive(Default)]
struct KeyboardScreen {
    flags: u16,
    stack: Vec<u16>,
}

impl KeyboardScreen {
    fn push(&mut self, flags: u16) {
        if self.stack.len() >= MAX_KEYBOARD_STACK {
            self.stack.remove(0);
        }
        self.stack.push(self.flags);
        self.flags = flags & MAX_KEYBOARD_FLAGS;
    }

    fn pop(&mut self, count: usize) {
        for _ in 0..count {
            match self.stack.pop() {
                Some(flags) => self.flags = flags,
                None => {
                    self.flags = 0;
                    break;
                }
            }
        }
        if self.stack.is_empty() {
            self.flags = 0;
        }
    }

    fn set(&mut self, flags: u16, mode: u16) {
        let flags = flags & MAX_KEYBOARD_FLAGS;
        match mode {
            2 => self.flags |= flags,
            3 => self.flags &= !flags,
            _ => self.flags = flags,
        }
        self.flags &= MAX_KEYBOARD_FLAGS;
    }
}

/// Tracks private terminal modes that the screen parser does not expose.
/// Input remains bounded and is scanned only for CSI mode and keyboard reports.
#[derive(Default)]
pub struct TerminalModes {
    pending: Vec<u8>,
    focus_reporting: bool,
    synchronized_updates: bool,
    alternate_screen: bool,
    keyboard_main: KeyboardScreen,
    keyboard_alt: KeyboardScreen,
    modify_other_keys: bool,
}

fn parse_u16(value: &[u8]) -> Option<u16> {
    if value.is_empty() || !value.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut result = 0u32;
    for digit in value {
        result = result
            .saturating_mul(10)
            .saturating_add(u32::from(digit - b'0'));
        if result > u32::from(u16::MAX) {
            return None;
        }
    }
    Some(result as u16)
}

impl TerminalModes {
    pub fn focus_reporting(&self) -> bool {
        self.focus_reporting
    }

    pub fn synchronized_updates(&self) -> bool {
        self.synchronized_updates
    }

    pub fn keyboard_flags(&self) -> u16 {
        if self.alternate_screen {
            self.keyboard_alt.flags
        } else {
            self.keyboard_main.flags
        }
    }

    pub fn modify_other_keys(&self) -> bool {
        self.modify_other_keys
    }

    fn keyboard_screen_mut(&mut self) -> &mut KeyboardScreen {
        if self.alternate_screen {
            &mut self.keyboard_alt
        } else {
            &mut self.keyboard_main
        }
    }

    fn process_keyboard(&mut self, params: &[u8], final_byte: u8) {
        let mut fields = params.split(|byte| *byte == b';');
        let first = fields.next().unwrap_or_default();
        let second = fields.next().unwrap_or_default();
        if final_byte == b'm' {
            if let Some(rest) = first.strip_prefix(b">")
                && rest == b"4"
            {
                self.modify_other_keys = parse_u16(second).is_some_and(|mode| mode > 0);
            }
            return;
        }
        if final_byte != b'u' {
            return;
        }
        if let Some(rest) = first.strip_prefix(b">") {
            let flags = parse_u16(rest).unwrap_or(0);
            self.keyboard_screen_mut().push(flags);
        } else if let Some(rest) = first.strip_prefix(b"<") {
            let count = if rest.is_empty() {
                1
            } else {
                parse_u16(rest).map_or(1, |value| usize::from(value).clamp(1, MAX_KEYBOARD_STACK))
            };
            self.keyboard_screen_mut().pop(count);
        } else if let Some(rest) = first.strip_prefix(b"=") {
            let flags = parse_u16(rest).unwrap_or(0);
            let mode = parse_u16(second).unwrap_or(1);
            self.keyboard_screen_mut().set(flags, mode);
        }
    }

    pub fn process(&mut self, chunk: &[u8]) {
        self.pending.extend_from_slice(chunk);
        let mut index = 0;
        while index < self.pending.len() {
            if self.pending[index] != 0x1b {
                index += 1;
                continue;
            }
            if index + 1 >= self.pending.len() {
                break;
            }
            if self.pending[index + 1] != b'[' {
                index += 2;
                continue;
            }
            let mut end = index + 2;
            while end < self.pending.len() && !(0x40..=0x7e).contains(&self.pending[end]) {
                end += 1;
            }
            if end == self.pending.len() {
                break;
            }
            let final_byte = self.pending[end];
            if matches!(final_byte, b'h' | b'l') {
                let enabled = final_byte == b'h';
                let params = &self.pending[index + 2..end];
                if let Some(params) = params.strip_prefix(b"?") {
                    for mode in params.split(|byte| *byte == b';') {
                        match mode {
                            b"47" | b"1047" | b"1049" => self.alternate_screen = enabled,
                            b"1004" => self.focus_reporting = enabled,
                            b"2026" => self.synchronized_updates = enabled,
                            _ => {}
                        }
                    }
                }
            } else if matches!(final_byte, b'u' | b'm') {
                let params = self.pending[index + 2..end].to_vec();
                self.process_keyboard(&params, final_byte);
            }
            index = end + 1;
        }
        if index != 0 {
            self.pending.drain(..index);
        }
        if self.pending.len() > MAX_PENDING {
            let excess = self.pending.len() - MAX_PENDING;
            self.pending.drain(..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TerminalModes;

    #[test]
    fn tracks_focus_reporting_without_confusing_other_modes() {
        let mut modes = TerminalModes::default();
        modes.process(b"\x1b[?1000;1006h");
        assert!(!modes.focus_reporting());
        modes.process(b"\x1b[?1004h");
        assert!(modes.focus_reporting());
        modes.process(b"\x1b[?1004l");
        assert!(!modes.focus_reporting());
    }

    #[test]
    fn tracks_focus_mode_across_every_sequence_split() {
        let sequence = b"\x1b[?1004h";
        for split in 0..=sequence.len() {
            let mut modes = TerminalModes::default();
            modes.process(&sequence[..split]);
            modes.process(&sequence[split..]);
            assert!(modes.focus_reporting(), "split point {split}");
        }
    }

    #[test]
    fn tracks_synchronized_updates_across_set_reset_and_chunk_splits() {
        let mut modes = TerminalModes::default();
        modes.process(b"\x1b[?2026;1004h");
        assert!(modes.synchronized_updates());
        assert!(modes.focus_reporting());
        modes.process(b"\x1b[?2026l");
        assert!(!modes.synchronized_updates());

        let sequence = b"\x1b[?2026h";
        for split in 0..=sequence.len() {
            let mut modes = TerminalModes::default();
            modes.process(&sequence[..split]);
            modes.process(&sequence[split..]);
            assert!(modes.synchronized_updates(), "split point {split}");
        }
    }

    #[test]
    fn ignores_non_private_and_non_mode_csi_sequences() {
        let mut modes = TerminalModes::default();
        modes.process(b"\x1b[1004h\x1b[?1004c\x1b[?1004$p");
        assert!(!modes.focus_reporting());
    }

    #[test]
    fn keeps_partial_input_bounded() {
        let mut modes = TerminalModes::default();
        modes.process(&[0x1b, b'[']);
        modes.process(&vec![b'1'; 4096]);
        assert!(modes.pending.len() <= 256);
    }

    #[test]
    fn tracks_kitty_keyboard_push_pop_set_and_queries() {
        let mut modes = TerminalModes::default();
        assert_eq!(modes.keyboard_flags(), 0);
        modes.process(b"\x1b[>5u");
        assert_eq!(modes.keyboard_flags(), 5);
        modes.process(b"\x1b[>1u");
        assert_eq!(modes.keyboard_flags(), 1);
        modes.process(b"\x1b[<u");
        assert_eq!(modes.keyboard_flags(), 5);
        modes.process(b"\x1b[=15;2u");
        assert_eq!(modes.keyboard_flags(), 15);
        modes.process(b"\x1b[=5;3u");
        assert_eq!(modes.keyboard_flags(), 10);
        modes.process(b"\x1b[<9u");
        assert_eq!(modes.keyboard_flags(), 0);
        modes.process(b"\x1b[?u");
        assert_eq!(modes.keyboard_flags(), 0);
    }

    #[test]
    fn tracks_kitty_keyboard_split_sequences_and_limits_the_stack() {
        let sequence = b"\x1b[>7u";
        for split in 0..=sequence.len() {
            let mut modes = TerminalModes::default();
            modes.process(&sequence[..split]);
            modes.process(&sequence[split..]);
            assert_eq!(modes.keyboard_flags(), 7, "split point {split}");
        }
        let mut modes = TerminalModes::default();
        for _ in 0..64 {
            modes.process(b"\x1b[>3u");
        }
        assert_eq!(modes.keyboard_flags(), 3);
        modes.process(b"\x1b[<100u");
        assert_eq!(modes.keyboard_flags(), 0);
    }

    #[test]
    fn keeps_separate_keyboard_modes_for_main_and_alternate_screens() {
        let mut modes = TerminalModes::default();
        modes.process(b"\x1b[>1u\x1b[?1049h\x1b[>5u");
        assert_eq!(modes.keyboard_flags(), 5);
        modes.process(b"\x1b[?1049l");
        assert_eq!(modes.keyboard_flags(), 1);
        modes.process(b"\x1b[?1049h");
        assert_eq!(modes.keyboard_flags(), 5);
        modes.process(b"\x1b[<u\x1b[?1049l");
        assert_eq!(modes.keyboard_flags(), 1);
    }

    #[test]
    fn tracks_modify_other_keys_mode() {
        let mut modes = TerminalModes::default();
        assert!(!modes.modify_other_keys());
        modes.process(b"\x1b[>4;2m");
        assert!(modes.modify_other_keys());
        modes.process(b"\x1b[>4;0m");
        assert!(!modes.modify_other_keys());
        modes.process(b"\x1b[>4m");
        assert!(!modes.modify_other_keys());
    }
}
