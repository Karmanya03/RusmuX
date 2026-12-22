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
