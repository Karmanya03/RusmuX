const MAX_PENDING: usize = 256;

/// Tracks private terminal modes that the screen parser does not expose.
/// Input remains bounded and is scanned only for CSI mode set/reset reports.
#[derive(Default)]
pub struct TerminalModes {
    pending: Vec<u8>,
    focus_reporting: bool,
    synchronized_updates: bool,
}

impl TerminalModes {
    pub fn focus_reporting(&self) -> bool {
        self.focus_reporting
    }

    pub fn synchronized_updates(&self) -> bool {
        self.synchronized_updates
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
            if matches!(self.pending[end], b'h' | b'l') {
                let enabled = self.pending[end] == b'h';
                let params = &self.pending[index + 2..end];
                if let Some(params) = params.strip_prefix(b"?") {
                    for mode in params.split(|byte| *byte == b';') {
                        match mode {
                            b"1004" => self.focus_reporting = enabled,
                            b"2026" => self.synchronized_updates = enabled,
                            _ => {}
                        }
                    }
                }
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
}
