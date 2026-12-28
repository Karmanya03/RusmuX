const MAX_QUERY_PENDING: usize = 256;

/// Consume a bounded copy of terminal output and build replies for supported
/// terminal queries. The original byte stream remains untouched for vt100.
#[allow(clippy::too_many_arguments)]
pub fn responses(
    pending: &mut Vec<u8>,
    chunk: &[u8],
    cursor_row: u16,
    cursor_col: u16,
    rows: u16,
    cols: u16,
    pixel_width: u16,
    pixel_height: u16,
    private_modes: &[(u16, bool)],
    keyboard_flags: u16,
    modify_other_keys: bool,
    foreground: u32,
    background: u32,
) -> Vec<u8> {
    pending.extend_from_slice(chunk);
    let mut output = Vec::new();
    let mut index = 0;
    while index < pending.len() {
        if pending[index] != 0x1b {
            index += 1;
            continue;
        }
        if index + 1 >= pending.len() {
            break;
        }
        match pending[index + 1] {
            b'[' => {
                let mut end = index + 2;
                while end < pending.len() && !(0x40..=0x7e).contains(&pending[end]) {
                    end += 1;
                }
                if end >= pending.len() {
                    break;
                }
                let params = &pending[index + 2..end];
                match (pending[end], params) {
                    (b'n', b"6") => output.extend_from_slice(
                        format!("\x1b[{};{}R", cursor_row + 1, cursor_col + 1).as_bytes(),
                    ),
                    (b'n', b"5") => output.extend_from_slice(b"\x1b[0n"),
                    (b'n', b"?6") => output.extend_from_slice(
                        format!("\x1b[?{};{}R", cursor_row + 1, cursor_col + 1).as_bytes(),
                    ),
                    (b'c', b"") | (b'c', b"0") => output.extend_from_slice(b"\x1b[?1;2c"),
                    (b'c', b">") | (b'c', b">0") => output.extend_from_slice(b"\x1b[>0;276;0c"),
                    (b'u', b"?") => {
                        output.extend_from_slice(format!("\x1b[?{keyboard_flags}u").as_bytes())
                    }
                    (b'm', b"?4") => {
                        let mode = u8::from(modify_other_keys) * 2;
                        output.extend_from_slice(format!("\x1b[>4;{mode}m").as_bytes());
                    }
                    (b't', b"14") if pixel_width > 0 && pixel_height > 0 => output
                        .extend_from_slice(
                            format!("\x1b[4;{pixel_height};{pixel_width}t").as_bytes(),
                        ),
                    (b't', b"16")
                        if cols > 0 && rows > 0 && pixel_width > 0 && pixel_height > 0 =>
                    {
                        let cell_width = pixel_width / cols;
                        let cell_height = pixel_height / rows;
                        output.extend_from_slice(
                            format!("\x1b[6;{cell_height};{cell_width}t").as_bytes(),
                        )
                    }
                    (b't', b"18") => {
                        output.extend_from_slice(format!("\x1b[8;{rows};{cols}t").as_bytes())
                    }
                    (b't', b"19") => {
                        output.extend_from_slice(format!("\x1b[9;{rows};{cols}t").as_bytes())
                    }
                    (b'p', params) if params.starts_with(b"?") && params.ends_with(b"$") => {
                        let mode = &params[1..params.len() - 1];
                        if !mode.is_empty() && mode.iter().all(u8::is_ascii_digit) {
                            let status = std::str::from_utf8(mode)
                                .ok()
                                .and_then(|value| value.parse::<u16>().ok())
                                .and_then(|mode| {
                                    private_modes
                                        .iter()
                                        .find(|(known, _)| *known == mode)
                                        .map(|(_, enabled)| if *enabled { 1 } else { 2 })
                                })
                                .unwrap_or(0);
                            output.extend_from_slice(b"\x1b[?");
                            output.extend_from_slice(mode);
                            output.extend_from_slice(format!(";{status}$y").as_bytes());
                        }
                    }
                    (b'p', params) if params.ends_with(b"$") => {
                        let mode = &params[..params.len() - 1];
                        if !mode.is_empty() && mode.iter().all(u8::is_ascii_digit) {
                            output.extend_from_slice(b"\x1b[");
                            output.extend_from_slice(mode);
                            output.extend_from_slice(b";0$y");
                        }
                    }
                    _ => {}
                }
                index = end + 1;
            }
            b']' => {
                let mut end = index + 2;
                let mut terminator = None;
                while end < pending.len() {
                    if pending[end] == 0x07 {
                        terminator = Some((end, end + 1));
                        break;
                    }
                    if pending[end] == 0x1b {
                        if end + 1 >= pending.len() {
                            break;
                        }
                        if pending[end + 1] == b'\\' {
                            terminator = Some((end, end + 2));
                            break;
                        }
                    }
                    end += 1;
                }
                let Some((body_end, next)) = terminator else {
                    break;
                };
                let body = &pending[index + 2..body_end];
                if let Some(separator) = body.iter().position(|byte| *byte == b';') {
                    let code = &body[..separator];
                    let rest = &body[separator + 1..];
                    if rest == b"?" {
                        let color = match code {
                            b"10" | b"12" => Some(foreground),
                            b"11" => Some(background),
                            _ => None,
                        };
                        if let (Some(color), Ok(code_text)) = (color, std::str::from_utf8(code)) {
                            let red = (color >> 16) & 0xff;
                            let green = (color >> 8) & 0xff;
                            let blue = color & 0xff;
                            output.extend_from_slice(
                                format!(
                                    "\x1b]{};rgb:{red:02x}{red:02x}/{green:02x}{green:02x}/{blue:02x}{blue:02x}\x1b\\",
                                    code_text
                                )
                                .as_bytes(),
                            );
                        }
                    }
                }
                index = next;
            }
            _ => index += 1,
        }
    }
    if index > 0 {
        pending.drain(..index);
    }
    if pending.len() > MAX_QUERY_PENDING {
        let excess = pending.len() - MAX_QUERY_PENDING;
        pending.drain(..excess);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::responses;

    fn query(input: &[u8]) -> Vec<u8> {
        responses(
            &mut Vec::new(),
            input,
            2,
            4,
            24,
            80,
            800,
            480,
            &[(1, true), (25, false), (1004, true), (2004, true)],
            5,
            false,
            0x0011_2233,
            0x0044_5566,
        )
    }

    #[test]
    fn answers_primary_and_secondary_device_attributes() {
        assert_eq!(query(b"\x1b[c\x1b[>c"), b"\x1b[?1;2c\x1b[>0;276;0c");
    }

    #[test]
    fn answers_standard_private_and_status_reports() {
        assert_eq!(
            query(b"\x1b[5n\x1b[6n\x1b[?6n"),
            b"\x1b[0n\x1b[3;5R\x1b[?3;5R"
        );
    }

    #[test]
    fn reports_text_cell_and_pixel_sizes() {
        assert_eq!(
            query(b"\x1b[14t\x1b[16t\x1b[18t\x1b[19t"),
            b"\x1b[4;480;800t\x1b[6;20;10t\x1b[8;24;80t\x1b[9;24;80t"
        );
    }

    #[test]
    fn replies_to_osc_color_queries_and_ignores_unknown_colors() {
        assert_eq!(
            query(b"\x1b]10;?\x1b\\\x1b]11;?\x07\x1b]13;?\x07"),
            b"\x1b]10;rgb:1111/2222/3333\x1b\\\x1b]11;rgb:4444/5555/6666\x1b\\"
        );
    }

    #[test]
    fn omits_pixel_reports_when_the_pty_has_no_pixel_dimensions() {
        let replies = responses(
            &mut Vec::new(),
            b"\x1b[14t\x1b[16t\x1b[18t",
            0,
            0,
            24,
            80,
            0,
            0,
            &[],
            0,
            false,
            0,
            0,
        );
        assert_eq!(replies, b"\x1b[8;24;80t");
    }

    #[test]
    fn preserves_partial_queries_across_output_chunks() {
        let mut pending = Vec::new();
        assert!(
            responses(
                &mut pending,
                b"\x1b[",
                0,
                0,
                24,
                80,
                0,
                0,
                &[],
                0,
                false,
                0,
                0
            )
            .is_empty()
        );
        assert_eq!(
            responses(&mut pending, b"6n", 0, 0, 24, 80, 0, 0, &[], 0, false, 0, 0),
            b"\x1b[1;1R"
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn reports_known_mode_queries_and_bounds_pending_bytes() {
        assert_eq!(
            query(b"\x1b[?2026$p\x1b[?1$p\x1b[?25$p\x1b[?1004$p\x1b[4$p"),
            b"\x1b[?2026;0$y\x1b[?1;1$y\x1b[?25;2$y\x1b[?1004;1$y\x1b[4;0$y"
        );
        let mut pending = Vec::new();
        responses(
            &mut pending,
            &vec![b'x'; 1024],
            0,
            0,
            1,
            1,
            0,
            0,
            &[],
            0,
            false,
            0,
            0,
        );
        assert!(pending.len() <= 256);
    }

    #[test]
    fn reports_kitty_keyboard_flags_and_modify_other_keys_mode() {
        assert_eq!(query(b"\x1b[?u"), b"\x1b[?5u");
        assert_eq!(query(b"\x1b[?4m"), b"\x1b[>4;0m");
        let mut pending = Vec::new();
        let reply = responses(
            &mut pending,
            b"\x1b[?u\x1b[?4m",
            0,
            0,
            24,
            80,
            0,
            0,
            &[],
            3,
            true,
            0,
            0,
        );
        assert_eq!(reply, b"\x1b[?3u\x1b[>4;2m");
    }
}
