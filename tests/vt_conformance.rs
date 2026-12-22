use std::num::NonZeroU16;

fn parser() -> vt100::Parser {
    vt100::Parser::new(
        NonZeroU16::new(3).expect("row count is nonzero"),
        NonZeroU16::new(8).expect("column count is nonzero"),
        8,
    )
}

#[test]
fn printable_text_and_cursor_positioning_match_expected_cells() {
    let mut parser = parser();
    parser.process(b"hello");
    assert_eq!(parser.screen().contents(), "hello");

    parser.process(b"\x1b[2;3H!");
    assert_eq!(parser.screen().cell(1, 2).unwrap().contents(), "!");
}

#[test]
fn erase_to_end_of_line_clears_cells_after_the_cursor() {
    let mut parser = parser();
    parser.process(b"abcdef\x1b[1;3H\x1b[Kx");

    assert_eq!(parser.screen().contents(), "abx");
}

#[test]
fn sgr_and_bracketed_paste_modes_are_reported_by_the_screen() {
    let mut parser = parser();
    parser.process(b"\x1b[31mred\x1b[0m\x1b[?2004h");

    assert_eq!(
        parser.screen().cell(0, 0).unwrap().fgcolor(),
        vt100::Color::Idx(1)
    );
    assert!(parser.screen().bracketed_paste());
}

#[test]
fn scrollback_retains_lines_beyond_the_visible_grid() {
    let mut parser =
        vt100::Parser::new(NonZeroU16::new(2).unwrap(), NonZeroU16::new(8).unwrap(), 8);
    parser.process(b"one\r\ntwo\r\nthree");

    let scrollback_len = parser.screen().scrollback_len();
    assert!(scrollback_len > 0);
    parser.screen_mut().set_scrollback(scrollback_len);
    assert!(parser.screen().contents().contains("one"));
}

#[test]
fn parser_output_is_independent_of_input_chunk_boundaries() {
    let input = b"hello\x1b[2;3H!\x1b[31mred";
    let mut whole = parser();
    whole.process(input);
    let mut chunked = parser();
    for chunk in input.chunks(2) {
        chunked.process(chunk);
    }

    assert_eq!(whole.screen().contents(), chunked.screen().contents());
    assert_eq!(
        whole.screen().cell(0, 0).unwrap().contents(),
        chunked.screen().cell(0, 0).unwrap().contents()
    );
    assert_eq!(
        whole.screen().cell(0, 0).unwrap().fgcolor(),
        chunked.screen().cell(0, 0).unwrap().fgcolor()
    );
}

#[test]
fn insert_and_delete_characters_preserve_the_remaining_line() {
    let mut parser = parser();
    parser.process(b"abcdef\x1b[1;3H\x1b[2@");
    assert_eq!(parser.screen().contents(), "ab  cdef");

    parser.process(b"\x1b[1;4H\x1b[P");
    assert_eq!(parser.screen().contents(), "ab cdef");
}

#[test]
fn erase_display_clears_cells_after_the_cursor() {
    let mut parser = parser();
    parser.process(b"first\r\nsecond\r\nthird\x1b[2;3H\x1b[J");

    assert_eq!(parser.screen().contents(), "first\nse");
}

#[test]
fn scroll_region_keeps_lines_outside_the_region_unchanged() {
    let mut parser = parser();
    parser.process(b"top\r\nmid\r\nbot\x1b[2;3r\x1b[3;1H\r\nnew");

    assert!(parser.screen().contents().starts_with("top"));
    assert!(parser.screen().contents().contains("bot"));
    assert!(parser.screen().contents().contains("new"));
}

#[test]
fn dec_saved_cursor_restores_position_after_movement() {
    let mut parser = parser();
    parser.process(b"\x1b[2;4H\x1b7\x1b[1;1H\x1b8X");

    assert_eq!(parser.screen().cell(1, 3).unwrap().contents(), "X");
}

#[test]
fn alternate_screen_exit_restores_primary_screen() {
    let mut parser = parser();
    parser.process(b"primary\x1b[?1049halt-screen\x1b[?1049l");

    assert!(!parser.screen().alternate_screen());
    assert!(parser.screen().contents().contains("primary"));
    assert!(!parser.screen().contents().contains("alt-screen"));
}

#[test]
fn sgr_reset_clears_bold_underline_and_color_attributes() {
    let mut parser = parser();
    parser.process(b"\x1b[1;4;34mA\x1b[0mB");

    let styled = parser.screen().cell(0, 0).unwrap();
    assert!(styled.bold());
    assert!(styled.underline());
    assert_eq!(styled.fgcolor(), vt100::Color::Idx(4));

    let reset = parser.screen().cell(0, 1).unwrap();
    assert!(!reset.bold());
    assert!(!reset.underline());
    assert_eq!(reset.fgcolor(), vt100::Color::Default);
}

#[test]
fn cursor_relative_sequences_move_by_the_requested_cells() {
    let mut parser = parser();
    parser.process(b"abcdef\x1b[1;5H\x1b[2DX");

    assert_eq!(parser.screen().cell(0, 2).unwrap().contents(), "X");
}

#[test]
fn erase_entire_line_preserves_the_cursor_position() {
    let mut parser = parser();
    parser.process(b"abcdef\x1b[1;4H\x1b[2KX");

    assert_eq!(parser.screen().cell(0, 3).unwrap().contents(), "X");
    for col in (0..8).filter(|col| *col != 3) {
        let contents = parser.screen().cell(0, col).unwrap().contents();
        assert!(contents.is_empty() || contents == " ");
    }
}

#[test]
fn true_color_sgr_is_preserved_in_the_screen_cell() {
    let mut parser = parser();
    parser.process(b"\x1b[38;2;12;34;56mX");

    assert_eq!(
        parser.screen().cell(0, 0).unwrap().fgcolor(),
        vt100::Color::Rgb(12, 34, 56)
    );
}

#[test]
fn automatic_wrap_places_overflow_on_the_next_row() {
    let mut parser = parser();
    parser.process(b"12345678X");

    assert_eq!(parser.screen().cell(1, 0).unwrap().contents(), "X");
}

#[test]
fn erase_character_clears_only_the_requested_range() {
    let mut parser = parser();
    parser.process(b"abcdefgh\x1b[1;3H\x1b[3X");

    assert_eq!(parser.screen().cell(0, 1).unwrap().contents(), "b");
    for col in 2..5 {
        let contents = parser.screen().cell(0, col).unwrap().contents();
        assert!(contents.is_empty() || contents == " ");
    }
    assert_eq!(parser.screen().cell(0, 5).unwrap().contents(), "f");
}

#[test]
fn insert_and_delete_lines_are_scoped_to_the_scroll_region() {
    let mut parser =
        vt100::Parser::new(NonZeroU16::new(4).unwrap(), NonZeroU16::new(8).unwrap(), 8);
    parser.process(b"top\r\nsecond\r\nthird\r\nbottom\x1b[2;3r\x1b[2;1H\x1b[Lnew");
    assert!(parser.screen().contents().starts_with("top"));
    assert!(parser.screen().contents().contains("new"));
    assert!(parser.screen().contents().contains("second"));
    assert!(parser.screen().contents().contains("bottom"));

    parser.process(b"\x1b[2;1H\x1b[M");
    assert!(parser.screen().contents().starts_with("top"));
    assert!(parser.screen().contents().contains("second"));
    assert!(parser.screen().contents().contains("bottom"));
}

#[test]
fn application_cursor_and_mouse_modes_are_exposed_to_input_handling() {
    let mut parser = parser();
    parser.process(b"\x1b[?1h\x1b[?1002h\x1b[?1006h");

    assert!(parser.screen().application_cursor());
    assert_eq!(
        parser.screen().mouse_protocol_mode(),
        vt100::MouseProtocolMode::ButtonMotion
    );
    assert_eq!(
        parser.screen().mouse_protocol_encoding(),
        vt100::MouseProtocolEncoding::Sgr
    );

    parser.process(b"\x1b[?1l\x1b[?1002l\x1b[?1006l");
    assert!(!parser.screen().application_cursor());
    assert_eq!(
        parser.screen().mouse_protocol_mode(),
        vt100::MouseProtocolMode::None
    );
}

#[test]
fn cursor_visibility_resets_on_show_and_alternate_screen_switches() {
    let mut parser = parser();
    parser.process(b"\x1b[?25l\x1b[?1049halt\x1b[?1049l\x1b[?25h");

    assert!(!parser.screen().alternate_screen());
    assert!(!parser.screen().hide_cursor());
    let first_cell = parser.screen().cell(0, 0).unwrap().contents();
    assert!(first_cell.is_empty() || first_cell == " ");
}

#[test]
fn every_single_byte_chunk_boundary_matches_whole_stream_parsing() {
    let input = b"\x1b[2;4Halpha\x1b[?2004h\x1b[38;2;12;34;56mX\x1b[0m\x1b[?2004l";
    let mut whole = parser();
    whole.process(input);

    for split in 0..=input.len() {
        let mut chunked = parser();
        chunked.process(&input[..split]);
        chunked.process(&input[split..]);
        assert_eq!(chunked.screen().contents(), whole.screen().contents());
        assert_eq!(
            chunked.screen().cell(1, 3).unwrap().fgcolor(),
            whole.screen().cell(1, 3).unwrap().fgcolor()
        );
        assert_eq!(
            chunked.screen().bracketed_paste(),
            whole.screen().bracketed_paste()
        );
    }
}
