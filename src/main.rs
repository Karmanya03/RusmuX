use anyhow::{Context, Result, bail};
use clap::Parser as ClapParser;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{Read, Write},
    num::NonZeroU16,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use swash::zeno::Format;
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source},
    shape::{ShapeContext, cluster::Glyph as ShapedGlyph},
};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};
use winit::{
    dpi::{LogicalSize, PhysicalSize},
    event::{ElementState, Event, Ime, KeyEvent, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{Icon, Window},
};

mod accessibility;
mod actions;
mod banner;
mod graphics;
mod history;
mod process_controls;
mod renderer;
mod settings;
mod shell;
mod storage;
mod terminal_modes;
mod terminal_queries;
mod workspace;

const TAB_BAR_HEIGHT: u32 = 32;
const TAB_WIDTH: u32 = 160;
const TAB_CONTROLS_WIDTH: u32 = 104;
const MENU_BAR_WIDTH: u32 = 300;
const MAX_TAB_NAME_CHARS: usize = 16;
const MAX_TERMINAL_TABS: usize = 32;
const SPLIT_GUTTER: u32 = 2;
const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FONT_CHAIN_BYTES: usize = 96 * 1024 * 1024;
const MAX_FONT_CHAIN_FACES: usize = 6;
const MAX_FRAMEBUFFER_BYTES: usize = 256 * 1024 * 1024;
const MAX_ACCESSIBLE_TEXT_BYTES: usize = 64 * 1024;
const MAX_SEARCH_MATCHES: usize = 1_000;
const MAX_COMMAND_BLOCKS: usize = 512;
const MAX_COMMAND_CHARS: usize = 256;
const PTY_READ_BYTES: usize = 16 * 1024;
const PTY_QUEUE_CHUNKS: usize = 64;

#[derive(ClapParser, Debug, Default)]
#[command(version, about = "A graphical terminal emulator")]
struct Args {
    /// Shell or program to run (defaults to the detected shell: PowerShell on Windows, $SHELL or the login shell on Unix)
    #[arg(long)]
    shell: Option<String>,
    /// Arguments passed to the shell/program
    #[arg(trailing_var_arg = true)]
    command_args: Vec<String>,
}

fn visible_hyperlink_ranges(
    spans: &VecDeque<HyperlinkSpan>,
    visible_start: u64,
    rows: u16,
    cols: u16,
) -> Vec<Vec<(u16, u16)>> {
    let mut ranges = vec![Vec::new(); usize::from(rows)];
    let visible_end = visible_start.saturating_add(u64::from(rows.saturating_sub(1)));
    for span in spans {
        let first = span.start_row.max(visible_start);
        let last = span.end_row.min(visible_end);
        if first > last {
            continue;
        }
        for line in first..=last {
            let row = (line - visible_start) as usize;
            let start_col = if line == span.start_row {
                span.start_col
            } else {
                0
            };
            let end_col = if line == span.end_row {
                span.end_col
            } else {
                cols
            };
            let start_col = start_col.min(cols);
            let end_col = end_col.min(cols);
            if start_col < end_col {
                ranges[row].push((start_col, end_col));
            }
        }
    }
    for row in &mut ranges {
        row.sort_unstable();
        let mut merged: Vec<(u16, u16)> = Vec::with_capacity(row.len());
        for &(start, end) in row.iter() {
            if let Some(last) = merged.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
            } else {
                merged.push((start, end));
            }
        }
        *row = merged;
    }
    ranges
}

#[derive(Clone, Copy)]
struct CellMetric {
    width: u32,
    height: u32,
    baseline: u32,
}

struct FontFace {
    bytes: Vec<u8>,
    offset: u32,
    key: swash::CacheKey,
}

impl FontFace {
    fn as_ref(&self) -> FontRef<'_> {
        FontRef {
            data: &self.bytes,
            offset: self.offset,
            key: self.key,
        }
    }
}

fn trim_terminal_working_set(
    terminal: &Terminal,
    is_active: bool,
    candidates: &mut usize,
    trimmed: &mut usize,
    failed: &mut usize,
) {
    let is_alive = *terminal.alive.lock().unwrap_or_else(|e| e.into_inner());
    if !should_trim_working_set(is_active, is_alive, terminal.process_id.is_some()) {
        return;
    }
    *candidates += 1;
    let process_id = terminal.process_id.expect("process ID was checked above");
    match process_controls::trim_working_set(process_id) {
        Ok(()) => *trimmed += 1,
        Err(err) => {
            *failed += 1;
            eprintln!("rusmux: could not trim child process {process_id} working set: {err:#}");
        }
    }
}

fn sample_terminal_working_set(
    terminal: &Terminal,
    previous_samples: &HashMap<u32, Option<u64>>,
    samples: &mut HashMap<u32, Option<u64>>,
) {
    let is_alive = *terminal.alive.lock().unwrap_or_else(|e| e.into_inner());
    if !is_alive {
        return;
    }
    let Some(process_id) = terminal.process_id else {
        return;
    };
    match process_controls::working_set_bytes(process_id) {
        Ok(bytes) => {
            samples.insert(process_id, Some(bytes));
        }
        Err(err) => {
            if !previous_samples
                .get(&process_id)
                .is_some_and(Option::is_none)
            {
                eprintln!("rusmux: could not sample child process {process_id} memory: {err:#}");
            }
            samples.insert(process_id, None);
        }
    }
}

fn resource_row(
    samples: &HashMap<u32, Option<u64>>,
    label: &str,
    terminal: &Terminal,
) -> (String, Option<u64>) {
    let is_alive = *terminal.alive.lock().unwrap_or_else(|e| e.into_inner());
    if !is_alive {
        return (format!("{label}: exited"), None);
    }
    let Some(process_id) = terminal.process_id else {
        return (format!("{label}: unavailable"), None);
    };
    let Some(Some(bytes)) = samples.get(&process_id) else {
        let state = if terminal.output_paused {
            "output paused; memory unavailable"
        } else {
            "memory unavailable"
        };
        return (format!("{label}: {state}"), None);
    };
    (
        format!(
            "{label}: {:.1} MiB working set{}",
            *bytes as f64 / 1_048_576.0,
            if terminal.output_paused {
                " [output paused]"
            } else {
                ""
            }
        ),
        Some(*bytes),
    )
}

fn toggle_terminal_output_pause(
    terminal: &mut Terminal,
    output_rx: &Receiver<Vec<u8>>,
    title: &mut String,
    foreground: u32,
    background: u32,
) -> bool {
    terminal.output_paused = !terminal.output_paused;
    if !terminal.output_paused && drain_pane_output(terminal, output_rx, foreground, background) {
        let updated_title = terminal_title(terminal);
        if !updated_title.is_empty() {
            *title = updated_title;
        }
    }
    terminal.output_paused
}

fn resume_terminal_output(
    terminal: &mut Terminal,
    output_rx: &Receiver<Vec<u8>>,
    title: &mut String,
    foreground: u32,
    background: u32,
) -> bool {
    if !terminal.output_paused {
        return false;
    }
    terminal.output_paused = false;
    if drain_pane_output(terminal, output_rx, foreground, background) {
        let updated_title = terminal_title(terminal);
        if !updated_title.is_empty() {
            *title = updated_title;
        }
    }
    true
}

fn toggle_resource_terminal_pause(
    terminal: &mut Terminal,
    output_rx: &Receiver<Vec<u8>>,
    title: &mut String,
    is_active: bool,
    foreground: u32,
    background: u32,
) -> String {
    let is_alive = *terminal.alive.lock().unwrap_or_else(|e| e.into_inner());
    if !can_pause_terminal(is_active, is_alive) {
        if !is_alive {
            return "Selected shell has exited".into();
        }
        return "Select a background tab or pane to pause it".into();
    }
    let paused = toggle_terminal_output_pause(terminal, output_rx, title, foreground, background);
    if paused {
        "PTY output paused; bounded backpressure and process throttling apply".into()
    } else {
        "PTY output resumed".into()
    }
}

struct CachedGlyph {
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    alpha: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum GlyphKey {
    Char(char, bool),
    Shaped {
        font_index: usize,
        glyph_id: u16,
        bold: bool,
    },
}

struct Terminal {
    parser: vt100::Parser<TerminalCallbacks>,
    links: Arc<Mutex<HyperlinkState>>,
    graphics: graphics::KittyGraphics,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    cols: u16,
    rows: u16,
    scrollback: usize,
    scroll: i32,
    alive: Arc<Mutex<bool>>,
    child_killer: Box<dyn ChildKiller + Send + Sync>,
    process_id: Option<u32>,
    output_paused: bool,
    parser_failed: bool,
    query_pending: Vec<u8>,
    modes: terminal_modes::TerminalModes,
    command_blocks: Arc<Mutex<CommandBlockState>>,
    directory: Arc<Mutex<Option<PathBuf>>>,
    history_path: PathBuf,
    history_enabled: Arc<AtomicBool>,
    session_history: Arc<Mutex<history::SessionHistory>>,
}

struct TerminalTab {
    terminal: Terminal,
    output_rx: Receiver<Vec<u8>>,
    title: String,
    custom_title: Option<String>,
    split_ratio: f32,
    right: Option<TerminalPane>,
}

struct TerminalPane {
    terminal: Terminal,
    output_rx: Receiver<Vec<u8>>,
    title: String,
}

struct App {
    window: Arc<Window>,
    renderer: renderer::Renderer,
    framebuffer: Vec<u32>,
    tabs: Vec<TerminalTab>,
    active_tab: usize,
    active_right_pane: bool,
    default_shell: Option<String>,
    default_tab_title: String,
    mouse_down: Option<u8>,
    banner: banner::SessionBanner,
    banner_visible: bool,
    proxy: EventLoopProxy<()>,
    font: Vec<FontFace>,
    scale_context: ScaleContext,
    shape_context: ShapeContext,
    glyph_cache: HashMap<GlyphKey, CachedGlyph>,
    metric: CellMetric,
    modifiers: ModifiersState,
    selection_start: Option<(u16, u16)>,
    selection_end: Option<(u16, u16)>,
    mouse_cell: (u16, u16),
    selecting: bool,
    clipboard: Option<arboard::Clipboard>,
    cursor_position: (f64, f64),
    should_exit: bool,
    dragging_split: bool,
    dragging_tab: Option<usize>,
    open_menu: Option<usize>,
    help_panel: Option<usize>,
    settings: settings::Settings,
    system_high_contrast: bool,
    settings_path: PathBuf,
    workspace_path: PathBuf,
    workspace_restore_enabled: bool,
    history_path: PathBuf,
    history_enabled: Arc<AtomicBool>,
    session_history: Arc<Mutex<history::SessionHistory>>,
    settings_open: bool,
    settings_selection: usize,
    working_set_status: Option<String>,
    started_at: Instant,
    first_frame_elapsed: Option<Duration>,
    render_profile_enabled: bool,
    render_profile_frames: u64,
    render_profile_samples: VecDeque<(Duration, Duration)>,
    resource_panel_open: bool,
    command_blocks_open: bool,
    resource_selection: usize,
    resource_sampled_at: Option<Instant>,
    working_set_samples: HashMap<u32, Option<u64>>,
    resource_action_status: Option<String>,
    palette_open: bool,
    palette_selection: usize,
    rename_input: Option<String>,
    pending_paste: Option<String>,
    search_query: Option<String>,
    search_matches: Vec<usize>,
    search_selection: usize,
    search_match_row: Option<usize>,
    search_performed: bool,
    history_search_query: Option<String>,
    history_matches: Vec<history::HistoryEntry>,
    history_selection: usize,
    accessibility_adapter: Option<accesskit_winit::Adapter>,
    accessibility_tree: Arc<Mutex<accesskit::TreeUpdate>>,
    accessibility_tab_action: Arc<Mutex<Option<usize>>>,
}

struct TerminalCallbacks {
    title: Mutex<String>,
    links: Arc<Mutex<HyperlinkState>>,
    command_blocks: Arc<Mutex<CommandBlockState>>,
    directory: Arc<Mutex<Option<PathBuf>>>,
    history_path: Option<PathBuf>,
    history_enabled: Arc<AtomicBool>,
    session_history: Arc<Mutex<history::SessionHistory>>,
}

#[derive(Clone)]
struct HistoryCapture {
    path: PathBuf,
    enabled: Arc<AtomicBool>,
    entries: Arc<Mutex<history::SessionHistory>>,
}

#[derive(Clone)]
struct CommandBlock {
    command: String,
    output: String,
    start_row: u64,
    end_row: u64,
    exit_code: Option<i32>,
    duration_ms: u64,
}

#[derive(Clone, Copy)]
struct CommandPosition {
    row: u64,
    col: u16,
}

struct ActiveCommand {
    command: String,
    start_row: u64,
    start_col: u16,
    started_at: Instant,
}

#[derive(Default)]
struct CommandBlockState {
    line_offset: u64,
    command_start: Option<CommandPosition>,
    active: Option<ActiveCommand>,
    blocks: VecDeque<CommandBlock>,
}

#[derive(Clone)]
struct HyperlinkSpan {
    start_row: u64,
    start_col: u16,
    end_row: u64,
    end_col: u16,
    uri: String,
}

#[derive(Clone)]
struct ActiveHyperlink {
    start_row: u64,
    start_col: u16,
    uri: String,
}

#[derive(Clone, Default)]
struct HyperlinkState {
    line_offset: u64,
    active: Option<ActiveHyperlink>,
    spans: VecDeque<HyperlinkSpan>,
}

impl Default for TerminalCallbacks {
    fn default() -> Self {
        Self {
            title: Mutex::new(String::new()),
            links: Arc::new(Mutex::new(HyperlinkState::default())),
            command_blocks: Arc::new(Mutex::new(CommandBlockState::default())),
            directory: Arc::new(Mutex::new(None)),
            history_path: None,
            history_enabled: Arc::new(AtomicBool::new(false)),
            session_history: Arc::new(Mutex::new(history::SessionHistory::default())),
        }
    }
}

impl vt100::Callbacks for TerminalCallbacks {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        let decoded = String::from_utf8_lossy(title);
        *self.title.lock().unwrap_or_else(|e| e.into_inner()) = sanitize_window_title(&decoded);
    }

    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        if params.first().copied() == Some(b"7") {
            if let Some(path) = params.get(1).and_then(|value| parse_osc7_path(value)) {
                *self.directory.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
            }
            return;
        }
        if params.first().copied() == Some(b"133") {
            record_command_block(
                screen,
                params,
                &self.command_blocks,
                self.history_path.as_deref(),
                &self.history_enabled,
                &self.session_history,
            );
            return;
        }
        if params.first().copied() != Some(b"8") || params.len() < 3 {
            return;
        }
        let (row, col) = screen.cursor_position();
        let mut state = self.links.lock().unwrap_or_else(|e| e.into_inner());
        let row = state.line_offset.saturating_add(u64::from(row));
        if let Some(active) = state.active.take()
            && (row, col) > (active.start_row, active.start_col)
        {
            if state.spans.len() >= 4096 {
                state.spans.pop_front();
            }
            state.spans.push_back(HyperlinkSpan {
                start_row: active.start_row,
                start_col: active.start_col,
                end_row: row,
                end_col: col,
                uri: active.uri,
            });
        }

        let uri = params[2..].join(&b';');
        if let Some(uri) = validate_hyperlink_uri(&uri) {
            state.active = Some(ActiveHyperlink {
                start_row: row,
                start_col: col,
                uri,
            });
        }
    }

    fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate_screen: bool) {
        if !alternate_screen {
            let mut state = self.links.lock().unwrap_or_else(|e| e.into_inner());
            state.line_offset = state.line_offset.saturating_add(1);
            let mut blocks = self
                .command_blocks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            blocks.line_offset = blocks.line_offset.saturating_add(1);
        }
    }
}

fn record_command_block(
    screen: &mut vt100::Screen,
    params: &[&[u8]],
    shared_state: &Arc<Mutex<CommandBlockState>>,
    history_path: Option<&Path>,
    history_enabled: &AtomicBool,
    session_history: &Arc<Mutex<history::SessionHistory>>,
) {
    let Some(marker) = params.get(1).copied() else {
        return;
    };
    let (row, col) = screen.cursor_position();
    let finished = {
        let mut state = shared_state.lock().unwrap_or_else(|e| e.into_inner());
        let position = CommandPosition {
            row: state.line_offset.saturating_add(u64::from(row)),
            col,
        };
        match marker {
            b"A" => {
                state.command_start = None;
                None
            }
            b"B" => {
                state.command_start = Some(position);
                None
            }
            b"C" => {
                let Some(start) = state.command_start.take() else {
                    return;
                };
                let command = command_text(screen, start, position, state.line_offset);
                if command.is_empty() {
                    return;
                }
                state.active = Some(ActiveCommand {
                    command,
                    start_row: position.row,
                    start_col: position.col,
                    started_at: Instant::now(),
                });
                None
            }
            b"D" => {
                let Some(active) = state.active.take() else {
                    return;
                };
                let block = CommandBlock {
                    command: active.command,
                    output: command_output(
                        screen,
                        active.start_row,
                        active.start_col,
                        position.row,
                        state.line_offset,
                    ),
                    start_row: active.start_row,
                    end_row: position.row,
                    exit_code: params
                        .get(2)
                        .and_then(|value| std::str::from_utf8(value).ok())
                        .and_then(|value| value.parse().ok()),
                    duration_ms: active
                        .started_at
                        .elapsed()
                        .as_millis()
                        .min(u128::from(u64::MAX)) as u64,
                };
                if state.blocks.len() >= MAX_COMMAND_BLOCKS {
                    state.blocks.pop_front();
                }
                state.blocks.push_back(block.clone());
                Some(block)
            }
            _ => None,
        }
    };
    if let Some(block) = finished
        && history_enabled.load(Ordering::Relaxed)
        && let Some(path) = history_path
    {
        let entry = history::SessionHistory::entry(
            block.command,
            block.output,
            block.exit_code,
            block.duration_ms,
        );
        if let Err(err) = session_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .append(entry, path)
        {
            eprintln!("rusmux: could not save local session history: {err:#}");
        }
    }
}

fn command_text(
    screen: &vt100::Screen,
    start: CommandPosition,
    end: CommandPosition,
    line_offset: u64,
) -> String {
    let (rows, cols) = screen.size();
    let first_row = start.row.max(line_offset);
    let last_row = end
        .row
        .min(line_offset.saturating_add(u64::from(rows.get() - 1)));
    if first_row > last_row {
        return String::new();
    }
    let mut command = String::new();
    for absolute_row in first_row..=last_row {
        let row = (absolute_row - line_offset) as u16;
        let first_col = if absolute_row == start.row {
            start.col
        } else {
            0
        };
        let last_col = if absolute_row == end.row {
            end.col.min(cols.get())
        } else {
            cols.get()
        };
        for col in first_col..last_col {
            if let Some(cell) = screen.cell(row, col)
                && !cell.is_wide_continuation()
            {
                for ch in cell.contents().chars().filter(|ch| {
                    !ch.is_control()
                        && !matches!(
                            *ch as u32,
                            0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
                        )
                }) {
                    if command.chars().count() >= MAX_COMMAND_CHARS {
                        return command.trim().to_owned();
                    }
                    command.push(ch);
                }
            }
        }
        if absolute_row != last_row {
            command.push(' ');
        }
    }
    command.trim().to_owned()
}

fn command_output(
    screen: &mut vt100::Screen,
    start_row: u64,
    start_col: u16,
    end_row: u64,
    line_offset: u64,
) -> String {
    const MAX_OUTPUT_BYTES: usize = 512;
    const MAX_OUTPUT_ROWS: u64 = 12;

    let (rows, cols) = screen.size();
    let old_scrollback = screen.scrollback();
    let oldest_row = line_offset.saturating_sub(screen.scrollback_len() as u64);
    let first_row = start_row
        .max(oldest_row)
        .max(end_row.saturating_sub(MAX_OUTPUT_ROWS - 1));
    let last_row = end_row.min(line_offset.saturating_add(u64::from(rows.get() - 1)));
    if first_row > last_row {
        return String::new();
    }

    let scrollback_len = screen.scrollback_len() as u64;
    let mut output = String::new();
    for absolute_row in first_row..=last_row {
        let (scrollback, row) = if absolute_row < line_offset {
            ((line_offset - absolute_row).min(scrollback_len) as usize, 0)
        } else {
            (0, (absolute_row - line_offset) as u16)
        };
        screen.set_scrollback(scrollback);
        let first_col = if absolute_row == start_row {
            start_col
        } else {
            0
        };
        let mut line = String::new();
        for col in first_col..cols.get() {
            if let Some(cell) = screen.cell(row, col)
                && !cell.is_wide_continuation()
            {
                for ch in cell.contents().chars().filter(|ch| !ch.is_control()) {
                    let newline_bytes = usize::from(!output.is_empty());
                    if output.len() + newline_bytes + line.len() + ch.len_utf8() > MAX_OUTPUT_BYTES
                    {
                        break;
                    }
                    line.push(ch);
                }
            }
        }
        let line = line.trim_end();
        if !line.is_empty() {
            if !output.is_empty() && output.len() < MAX_OUTPUT_BYTES {
                output.push('\n');
            }
            output.push_str(line);
        }
        if output.len() >= MAX_OUTPUT_BYTES {
            break;
        }
    }
    screen.set_scrollback(old_scrollback);
    output
}

fn validate_hyperlink_uri(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.len() > 2048 {
        return None;
    }
    let uri = std::str::from_utf8(bytes).ok()?;
    if uri.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return None;
    }
    let (scheme, rest) = uri.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.strip_prefix("//")?.split(['/', '?', '#']).next()?;
    if authority.is_empty() {
        return None;
    }
    Some(uri.to_owned())
}

fn parse_osc7_path(bytes: &[u8]) -> Option<PathBuf> {
    if bytes.is_empty() || bytes.len() > 8192 {
        return None;
    }
    let uri = std::str::from_utf8(bytes).ok()?;
    let authority_and_path = uri.strip_prefix("file://")?;
    let (authority, path) = authority_and_path.split_once('/')?;
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let mut decoded = Vec::with_capacity(path.len() + 1);
    decoded.push(b'/');
    let mut chars = path.bytes();
    while let Some(byte) = chars.next() {
        if byte == b'%' {
            let high = hex_value(chars.next()?)?;
            let low = hex_value(chars.next()?)?;
            decoded.push((high << 4) | low);
        } else {
            decoded.push(byte);
        }
    }
    let path_text = std::str::from_utf8(&decoded).ok()?;
    #[cfg(windows)]
    let path = {
        let mut path = PathBuf::from(path_text);
        if path.as_os_str().len() >= 3 {
            let text = path.to_string_lossy();
            let bytes = text.as_bytes();
            if bytes[0] == b'/' && bytes[2] == b':' {
                path = PathBuf::from(&text[1..]);
            }
        }
        path
    };
    #[cfg(not(windows))]
    let path = PathBuf::from(path_text);
    (path.is_absolute() && path.as_os_str().len() <= 4096 && path.is_dir()).then_some(path)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn hyperlink_contains(span: &HyperlinkSpan, row: u64, col: u16) -> bool {
    if row < span.start_row || row > span.end_row {
        return false;
    }
    match (row == span.start_row, row == span.end_row) {
        (true, true) => col >= span.start_col && col < span.end_col,
        (true, false) => col >= span.start_col,
        (false, true) => col < span.end_col,
        (false, false) => true,
    }
}

fn hyperlink_at(terminal: &Terminal, row: u16, col: u16) -> Option<String> {
    let state = terminal.links.lock().unwrap_or_else(|e| e.into_inner());
    let line = state
        .line_offset
        .saturating_sub(terminal.scroll as u64)
        .saturating_add(u64::from(row));
    state
        .spans
        .iter()
        .rev()
        .find(|span| hyperlink_contains(span, line, col))
        .map(|span| span.uri.clone())
}

fn open_hyperlink(uri: &str) -> Result<()> {
    if validate_hyperlink_uri(uri.as_bytes()).is_none() {
        bail!("refusing to open a link that is not a bounded HTTP(S) URL");
    }
    #[cfg(windows)]
    let mut command = {
        let mut command = Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = Command::new("xdg-open");

    command
        .arg(uri)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("starting the system URL handler")?;
    Ok(())
}

fn sanitize_window_title(input: &str) -> String {
    input
        .chars()
        .filter(|ch| {
            !ch.is_control()
                && !matches!(
                    *ch as u32,
                    0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
                )
        })
        .take(128)
        .collect()
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_admin_prefix(input: &str) -> &str {
    for prefix in ["administrator: ", "administrator - ", "admin: "] {
        if let Some(head) = input.get(..prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            return input[prefix.len()..].trim_start();
        }
    }
    input
}

fn map_shell_name(name: &str) -> String {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    match stem {
        "pwsh" | "powershell" | "powershell-preview" | "windows powershell" => "PowerShell".into(),
        "cmd" | "command prompt" => "cmd".into(),
        "bash" => "bash".into(),
        "zsh" => "zsh".into(),
        "fish" => "fish".into(),
        "sh" | "dash" | "ash" => "sh".into(),
        "wsl" => "WSL".into(),
        _ => trimmed.to_owned(),
    }
}

/// Make a tab title short and readable. Shell paths and common shell names
/// become friendly names such as `PowerShell` or `zsh`.
fn concise_tab_title(input: &str) -> String {
    let cleaned = sanitize_window_title(input);
    let collapsed = collapse_whitespace(&cleaned);
    let without_prefix = strip_admin_prefix(&collapsed);
    if without_prefix.is_empty() {
        return String::new();
    }
    let mapped = if !without_prefix.chars().any(char::is_whitespace)
        && (without_prefix.contains('\\') || without_prefix.contains('/'))
    {
        let file = without_prefix
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(without_prefix);
        map_shell_name(file)
    } else {
        map_shell_name(without_prefix)
    };
    mapped.chars().take(MAX_TAB_NAME_CHARS).collect()
}

fn normalize_tab_name(input: &str) -> Option<String> {
    let title: String = collapse_whitespace(&sanitize_window_title(input))
        .chars()
        .take(MAX_TAB_NAME_CHARS)
        .collect();
    (!title.is_empty()).then_some(title)
}

/// Give duplicate tab names a numeric suffix so each tab is unique within the
/// window. The suffix counts toward the shared tab-name length limit.
fn unique_tab_names(bases: &[String]) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    bases
        .iter()
        .map(|base| {
            let base = if base.is_empty() { "terminal" } else { base };
            let entry = counts.entry(base.to_ascii_lowercase()).or_insert(0);
            *entry += 1;
            let count = *entry;
            if count == 1 {
                base.chars().take(MAX_TAB_NAME_CHARS).collect()
            } else {
                let suffix = format!(" {count}");
                let limit = MAX_TAB_NAME_CHARS.saturating_sub(suffix.chars().count());
                let stem: String = base.chars().take(limit).collect();
                format!("{stem}{suffix}")
            }
        })
        .collect()
}

fn append_sanitized_text(target: &mut String, text: &str, max_chars: usize) {
    for ch in text.chars() {
        if target.chars().count() >= max_chars {
            break;
        }
        let character = sanitize_window_title(&ch.to_string());
        if character.chars().count() == 1 {
            target.push_str(&character);
        }
    }
}

fn paste_line_count(text: &str) -> usize {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    normalized
        .lines()
        .count()
        .max(if is_multiline_paste(text) { 2 } else { 1 })
}

fn history_age(timestamp: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let elapsed = now.saturating_sub(timestamp);
    if elapsed < 60 {
        "now".into()
    } else if elapsed < 3_600 {
        format!("{}m", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("{}h", elapsed / 3_600)
    } else if elapsed < 31_536_000 {
        format!("{}d", elapsed / 86_400)
    } else {
        format!("{}y", elapsed / 31_536_000)
    }
}

fn is_multiline_paste(text: &str) -> bool {
    text.contains('\r') || text.contains('\n')
}

/// Strip terminal control characters from pasted text before it reaches the
/// PTY. Newlines, carriage returns, and tabs stay because they are normal
/// command input; ESC, BEL, C1 controls and bidi overrides are removed.
fn sanitize_paste_text(text: &str) -> String {
    text.chars()
        .filter(|ch| {
            (!ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
                && !matches!(
                    *ch as u32,
                    0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
                )
        })
        .collect()
}

fn cursor_style_kind(
    style: vt100::CursorStyle,
    configured: settings::CursorShape,
) -> settings::CursorShape {
    match style {
        vt100::CursorStyle::BlinkBlock | vt100::CursorStyle::SteadyBlock => {
            settings::CursorShape::Block
        }
        vt100::CursorStyle::BlinkVerticalBar | vt100::CursorStyle::SteadyVerticalBar => {
            settings::CursorShape::Bar
        }
        vt100::CursorStyle::BlinkUnderline | vt100::CursorStyle::SteadyUnderline => {
            settings::CursorShape::Underline
        }
        vt100::CursorStyle::Default => configured,
    }
}

fn mouse_modifier_bits(modifiers: ModifiersState) -> u8 {
    let mut bits = 0;
    if modifiers.shift_key() {
        bits |= 4;
    }
    if modifiers.alt_key() {
        bits |= 8;
    }
    if modifiers.control_key() {
        bits |= 16;
    }
    bits
}

/// Encode a mouse report for the active xterm mouse encoding.
fn encode_mouse_event(
    encoding: MouseProtocolEncoding,
    code: u8,
    col: u16,
    row: u16,
    release: bool,
) -> Option<Vec<u8>> {
    match encoding {
        MouseProtocolEncoding::Sgr => {
            let terminator = if release { 'm' } else { 'M' };
            Some(
                format!(
                    "\x1b[<{};{};{}{terminator}",
                    code,
                    u32::from(col) + 1,
                    u32::from(row) + 1
                )
                .into_bytes(),
            )
        }
        MouseProtocolEncoding::Default => {
            let report_code = if release { 3 } else { code };
            let button = 32u32 + u32::from(report_code);
            let x = 33 + u32::from(col);
            let y = 33 + u32::from(row);
            if button > 255 || x > 255 || y > 255 {
                return None;
            }
            Some(vec![0x1b, b'[', b'M', button as u8, x as u8, y as u8])
        }
        MouseProtocolEncoding::Utf8 => {
            let report_code = if release { 3 } else { code };
            let button = char::from_u32(32 + u32::from(report_code))?;
            let x = char::from_u32(33 + u32::from(col))?;
            let y = char::from_u32(33 + u32::from(row))?;
            let mut out = b"\x1b[M".to_vec();
            let mut buffer = [0u8; 4];
            out.extend_from_slice(button.encode_utf8(&mut buffer).as_bytes());
            out.extend_from_slice(x.encode_utf8(&mut buffer).as_bytes());
            out.extend_from_slice(y.encode_utf8(&mut buffer).as_bytes());
            Some(out)
        }
    }
}

fn cursor_key_bytes(named: &NamedKey, application_cursor: bool) -> Option<&'static [u8]> {
    Some(match named {
        NamedKey::ArrowUp if application_cursor => b"\x1bOA",
        NamedKey::ArrowUp => b"\x1b[A",
        NamedKey::ArrowDown if application_cursor => b"\x1bOB",
        NamedKey::ArrowDown => b"\x1b[B",
        NamedKey::ArrowRight if application_cursor => b"\x1bOC",
        NamedKey::ArrowRight => b"\x1b[C",
        NamedKey::ArrowLeft if application_cursor => b"\x1bOD",
        NamedKey::ArrowLeft => b"\x1b[D",
        NamedKey::Home if application_cursor => b"\x1bOH",
        NamedKey::Home => b"\x1b[H",
        NamedKey::End if application_cursor => b"\x1bOF",
        NamedKey::End => b"\x1b[F",
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingId {
    FontSize,
    Scrollback,
    Theme,
    Background,
    Foreground,
    Accent,
    WindowPadding,
    CursorShape,
    ShowScrollbar,
    WindowDecorations,
    RememberWindowSize,
    CopyOnSelect,
    StartupBanner,
    HighContrast,
    LocalHistory,
    EfficiencyMode,
    TrimWorkingSets,
}

impl SettingId {
    fn section(self) -> &'static str {
        match self {
            Self::Theme
            | Self::FontSize
            | Self::WindowPadding
            | Self::CursorShape
            | Self::ShowScrollbar
            | Self::Background
            | Self::Foreground
            | Self::Accent => "Appearance",
            Self::WindowDecorations | Self::RememberWindowSize | Self::CopyOnSelect => "Window",
            Self::Scrollback | Self::StartupBanner | Self::HighContrast | Self::LocalHistory => {
                "Terminal"
            }
            Self::EfficiencyMode | Self::TrimWorkingSets => "Performance",
        }
    }
}

fn should_throttle_child(efficiency_mode: bool, output_paused: bool, is_active: bool) -> bool {
    (efficiency_mode || output_paused) && !is_active
}

fn should_trim_working_set(is_active: bool, is_alive: bool, has_process_id: bool) -> bool {
    !is_active && is_alive && has_process_id
}

fn can_pause_terminal(is_active: bool, is_alive: bool) -> bool {
    !is_active && is_alive
}

fn apply_process_efficiency(process_id: Option<u32>, enabled: bool, alive: bool) {
    if !alive {
        return;
    }
    if !enabled && process_id.is_none() {
        return;
    }
    let Some(process_id) = process_id else {
        eprintln!("rusmux: cannot update efficiency mode: child process ID is unavailable");
        return;
    };
    if let Err(err) = process_controls::set_efficiency_mode(process_id, enabled) {
        eprintln!("rusmux: could not update efficiency mode: {err:#}");
    }
}

fn effective_high_contrast(user_preference: bool, system_preference: bool) -> bool {
    user_preference || system_preference
}

#[cfg(windows)]
fn system_high_contrast_enabled() -> bool {
    use windows_sys::Win32::UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW},
    };

    let mut preferences = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let succeeded = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            preferences.cbSize,
            &mut preferences as *mut HIGHCONTRASTW as *mut std::ffi::c_void,
            0,
        )
    };
    if succeeded == 0 {
        eprintln!(
            "rusmux: could not read Windows high-contrast setting: {}",
            std::io::Error::last_os_error()
        );
        return false;
    }
    preferences.dwFlags & HCF_HIGHCONTRASTON != 0
}

#[cfg(not(windows))]
fn system_high_contrast_enabled() -> bool {
    false
}

// Winit's closure API keeps startup and shutdown handling compact; the newer
// ApplicationHandler migration can be done independently of terminal security.
#[allow(deprecated)]
fn main() -> Result<()> {
    let started_at = Instant::now();
    let args = Args::parse();
    let event_loop = EventLoop::<()>::with_user_event().build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();

    let icon = application_icon()?;
    let settings_path = settings::config_path()?;
    let settings = settings::Settings::load(&settings_path).unwrap_or_else(|err| {
        eprintln!("rusmux: preferences ignored: {err:#}");
        settings::Settings::default()
    });
    let window_size = if settings.remember_window_size {
        LogicalSize::new(
            f64::from(settings.window_width),
            f64::from(settings.window_height),
        )
    } else {
        LogicalSize::new(1024.0, 700.0)
    };
    let window = Arc::new(
        event_loop.create_window(
            Window::default_attributes()
                .with_title("Rusmux")
                .with_window_icon(Some(icon))
                .with_inner_size(window_size)
                .with_decorations(settings.window_decorations)
                .with_visible(false),
        )?,
    );
    let renderer = renderer::Renderer::new(window.clone(), window.inner_size())?;
    let system_high_contrast = system_high_contrast_enabled();
    let history_path = settings_path.with_file_name("history.log");
    let session_history = Arc::new(Mutex::new(
        history::SessionHistory::load(&history_path).unwrap_or_else(|err| {
            eprintln!("rusmux: local history ignored: {err:#}");
            history::SessionHistory::default()
        }),
    ));
    let history_enabled = Arc::new(AtomicBool::new(settings.local_history_enabled));
    let workspace_path = settings_path.with_file_name("workspace.toml");
    let workspace_restore_enabled = args.command_args.is_empty();
    let saved_workspace = if workspace_restore_enabled {
        match workspace::Workspace::load(&workspace_path) {
            Ok(workspace) => workspace,
            Err(err) => {
                eprintln!("rusmux: workspace ignored: {err:#}");
                None
            }
        }
    } else {
        None
    };
    let font = load_font()?;
    let metric = measure_cell(&font[0], f32::from(settings.font_size));
    let size = window.inner_size();
    let padding = u32::from(settings.window_padding);
    let (cols, rows) = grid_size(size, metric, padding);
    let layouts = saved_workspace
        .as_ref()
        .map(|workspace| workspace.tabs.as_slice())
        .unwrap_or(&[]);
    let shell_program = args
        .shell
        .clone()
        .unwrap_or_else(|| shell::detect().program);
    let initial_title = shell::short_name(&shell_program);
    let session_banner = banner::SessionBanner::new(initial_title.clone());
    let banner_visible = settings.startup_banner;
    let mut tabs = Vec::new();
    let tab_count = layouts.len().max(1);
    for index in 0..tab_count {
        let command = Args {
            shell: args.shell.clone(),
            command_args: if index == 0 {
                args.command_args.clone()
            } else {
                Vec::new()
            },
        };
        let layout = layouts.get(index);
        let (terminal, output_rx) = match spawn_shell(
            &command,
            proxy.clone(),
            cols,
            rows,
            settings.scrollback,
            layout.and_then(|layout| layout.left_directory.as_deref()),
            HistoryCapture {
                path: history_path.clone(),
                enabled: history_enabled.clone(),
                entries: session_history.clone(),
            },
        ) {
            Ok(pair) => pair,
            Err(err) if index == 0 => return Err(err),
            Err(err) => {
                eprintln!("rusmux: could not restore remaining workspace tabs: {err:#}");
                break;
            }
        };
        tabs.push(TerminalTab {
            terminal,
            output_rx,
            title: initial_title.clone(),
            custom_title: layout.and_then(|layout| layout.custom_title.clone()),
            split_ratio: layout.map_or(0.5, |layout| layout.split_ratio),
            right: None,
        });
        if layout.is_some_and(|layout| layout.split) {
            let pane_width =
                split_right_width(size.width, layout.map_or(0.5, |layout| layout.split_ratio));
            let (pane_cols, pane_rows) =
                grid_size(PhysicalSize::new(pane_width, size.height), metric, padding);
            match spawn_shell(
                &Args {
                    shell: args.shell.clone(),
                    command_args: Vec::new(),
                },
                proxy.clone(),
                pane_cols,
                pane_rows,
                settings.scrollback,
                layout.and_then(|layout| layout.right_directory.as_deref()),
                HistoryCapture {
                    path: history_path.clone(),
                    enabled: history_enabled.clone(),
                    entries: session_history.clone(),
                },
            ) {
                Ok((terminal, output_rx)) => {
                    tabs[index].right = Some(TerminalPane {
                        terminal,
                        output_rx,
                        title: initial_title.clone(),
                    });
                }
                Err(err) => eprintln!("rusmux: could not restore split pane: {err:#}"),
            }
        }
    }
    for tab in &mut tabs {
        if let Some(right) = &mut tab.right {
            let left_size =
                PhysicalSize::new(split_left_width(size.width, tab.split_ratio), size.height);
            let right_size =
                PhysicalSize::new(split_right_width(size.width, tab.split_ratio), size.height);
            let (left_cols, left_rows) = grid_size(left_size, metric, padding);
            let (right_cols, right_rows) = grid_size(right_size, metric, padding);
            resize_terminal(&mut tab.terminal, left_cols, left_rows, left_size);
            resize_terminal(&mut right.terminal, right_cols, right_rows, right_size);
        }
    }
    if tabs.is_empty() {
        bail!("could not start a terminal for the restored workspace");
    }
    let active_tab = saved_workspace
        .as_ref()
        .map_or(0, |workspace| workspace.active_tab.min(tabs.len() - 1));
    let active_right_pane = saved_workspace
        .as_ref()
        .is_some_and(|workspace| workspace.active_right_pane && tabs[active_tab].right.is_some());
    let clipboard = arboard::Clipboard::new().ok();
    let mut app = App {
        window,
        renderer,
        framebuffer: Vec::new(),
        tabs,
        active_tab,
        active_right_pane,
        default_shell: args.shell.clone(),
        default_tab_title: initial_title,
        mouse_down: None,
        banner: session_banner,
        banner_visible,
        proxy,
        font,
        scale_context: ScaleContext::new(),
        shape_context: ShapeContext::new(),
        glyph_cache: HashMap::new(),
        metric,
        modifiers: ModifiersState::empty(),
        selection_start: None,
        selection_end: None,
        mouse_cell: (0, 0),
        selecting: false,
        clipboard,
        cursor_position: (0.0, 0.0),
        should_exit: false,
        dragging_split: false,
        dragging_tab: None,
        open_menu: None,
        help_panel: None,
        settings,
        system_high_contrast,
        settings_path,
        workspace_path,
        workspace_restore_enabled,
        history_path,
        history_enabled,
        session_history,
        settings_open: false,
        settings_selection: 0,
        working_set_status: None,
        started_at,
        first_frame_elapsed: None,
        render_profile_enabled: std::env::var("RUSMUX_PROFILE_RENDER")
            .is_ok_and(|value| value == "1"),
        render_profile_frames: 0,
        render_profile_samples: VecDeque::with_capacity(120),
        resource_panel_open: false,
        command_blocks_open: false,
        resource_selection: 0,
        resource_sampled_at: None,
        working_set_samples: HashMap::new(),
        resource_action_status: None,
        palette_open: false,
        palette_selection: 0,
        rename_input: None,
        pending_paste: None,
        search_query: None,
        search_matches: Vec::new(),
        search_selection: 0,
        search_match_row: None,
        search_performed: false,
        history_search_query: None,
        history_matches: Vec::new(),
        history_selection: 0,
        accessibility_adapter: None,
        accessibility_tree: Arc::new(Mutex::new(accessibility::build_tree(&[], 0, false))),
        accessibility_tab_action: Arc::new(Mutex::new(None)),
    };
    app.update_window_title();
    app.refresh_accessibility_tree();

    event_loop.run(move |event, target| {
        if app.accessibility_adapter.is_none() && matches!(event, Event::NewEvents(_)) {
            app.accessibility_adapter = Some(accesskit_winit::Adapter::with_direct_handlers(
                target,
                &app.window,
                accessibility::TreeActivationHandler(app.accessibility_tree.clone()),
                accessibility::TabActionHandler {
                    proxy: app.proxy.clone(),
                    pending_tab: app.accessibility_tab_action.clone(),
                },
                accessibility::TabActionHandler {
                    proxy: app.proxy.clone(),
                    pending_tab: app.accessibility_tab_action.clone(),
                },
            ));
            app.window.set_visible(true);
            app.window.request_redraw();
        }
        if app.resource_panel_open
            && let Some(sampled_at) = app.resource_sampled_at
        {
            target.set_control_flow(ControlFlow::WaitUntil(sampled_at + Duration::from_secs(1)));
        } else {
            target.set_control_flow(ControlFlow::Wait);
        }
        match event {
            Event::UserEvent(()) => {
                let mut active_changed = false;
                let mut any_changed = false;
                let requested_tab = app
                    .accessibility_tab_action
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take();
                if let Some(index) = requested_tab.filter(|index| *index < app.tabs.len()) {
                    app.active_tab = index;
                    app.active_right_pane = false;
                    active_changed = true;
                    any_changed = true;
                }
                let (background, foreground, _) = app.settings.colors();
                for (index, tab) in app.tabs.iter_mut().enumerate() {
                    let main_changed = !tab.terminal.output_paused
                        && drain_pane_output(
                            &mut tab.terminal,
                            &tab.output_rx,
                            foreground,
                            background,
                        );
                    if main_changed {
                        let title = terminal_title(&tab.terminal);
                        if !title.is_empty() {
                            tab.title = title;
                        }
                    }
                    let right_changed = tab.right.as_mut().is_some_and(|pane| {
                        let changed = !pane.terminal.output_paused
                            && drain_pane_output(
                                &mut pane.terminal,
                                &pane.output_rx,
                                foreground,
                                background,
                            );
                        if changed {
                            let title = terminal_title(&pane.terminal);
                            if !title.is_empty() {
                                pane.title = title;
                            }
                        }
                        changed
                    });
                    any_changed |= main_changed || right_changed;
                    active_changed |= index == app.active_tab
                        && if app.active_right_pane {
                            right_changed
                        } else {
                            main_changed
                        };
                }
                if active_changed {
                    app.update_window_title();
                }
                if any_changed && !app.active_terminal().modes.synchronized_updates() {
                    app.window.request_redraw();
                }
            }
            Event::WindowEvent { window_id, event } if window_id == app.window.id() => {
                if let Some(adapter) = &mut app.accessibility_adapter {
                    adapter.process_event(&app.window, &event);
                }
                match event {
                    WindowEvent::CloseRequested => {
                        let size = app.window.inner_size();
                        app.remember_window_size(size);
                        app.save_settings();
                        app.save_workspace();
                        for tab in &mut app.tabs {
                            *tab.terminal.alive.lock().unwrap_or_else(|e| e.into_inner()) = false;
                            let _ = tab.terminal.child_killer.kill();
                            if let Some(right) = tab.right.as_mut() {
                                *right
                                    .terminal
                                    .alive
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = false;
                                let _ = right.terminal.child_killer.kill();
                            }
                        }
                        target.exit();
                    }
                    WindowEvent::Resized(size) => {
                        app.resize(size);
                        app.remember_window_size(size);
                    }
                    WindowEvent::ThemeChanged(_) => {
                        let high_contrast = system_high_contrast_enabled();
                        if app.system_high_contrast != high_contrast {
                            app.system_high_contrast = high_contrast;
                            app.window.request_redraw();
                        }
                    }
                    WindowEvent::RedrawRequested => {
                        if let Err(err) = app.draw() {
                            eprintln!("rusmux: render error: {err:#}");
                            target.exit();
                        } else {
                            app.refresh_accessibility_tree();
                        }
                    }
                    WindowEvent::ModifiersChanged(mods) => app.modifiers = mods.state(),
                    WindowEvent::Ime(Ime::Commit(text)) => app.commit_ime_text(&text),
                    WindowEvent::KeyboardInput { event, .. } => {
                        app.key_input(event);
                        if app.should_exit {
                            target.exit();
                        }
                    }
                    WindowEvent::MouseWheel { delta, .. } => {
                        if app.command_blocks_open || app.history_search_query.is_some() {
                            return;
                        }
                        let amount = match delta {
                            winit::event::MouseScrollDelta::LineDelta(_, y) => y as i32 * 3,
                            winit::event::MouseScrollDelta::PixelDelta(p) => (p.y / 20.0) as i32,
                        };
                        if amount != 0 {
                            app.mouse_cell =
                                app.pixel_to_cell(app.cursor_position.0, app.cursor_position.1);
                            let notches = (amount.unsigned_abs() as usize / 3).max(1);
                            if app.report_mouse_wheel(amount > 0, notches) {
                                return;
                            }
                        }
                        let terminal = app.active_terminal_mut();
                        terminal.scroll = (terminal.scroll + amount)
                            .clamp(0, terminal.parser.screen().scrollback_len() as i32);
                        terminal
                            .parser
                            .screen_mut()
                            .set_scrollback(terminal.scroll as usize);
                        app.window.request_redraw();
                    }
                    WindowEvent::CursorMoved { position, .. } => {
                        app.cursor_position = (position.x, position.y);
                        if let Some(source) = app.dragging_tab
                            && position.y < f64::from(TAB_BAR_HEIGHT)
                        {
                            let width = app.window.inner_size().width;
                            let visible_start = app.first_visible_tab(width);
                            let capacity = (width
                                .saturating_sub(MENU_BAR_WIDTH + TAB_CONTROLS_WIDTH)
                                / TAB_WIDTH)
                                .max(1) as usize;
                            let destination = (visible_start
                                + ((position.x.max(0.0) as u32).saturating_sub(MENU_BAR_WIDTH)
                                    / TAB_WIDTH) as usize)
                                .min(app.tabs.len().saturating_sub(1))
                                .min(visible_start + capacity - 1);
                            if source != destination {
                                let tab = app.tabs.remove(source);
                                app.tabs.insert(destination, tab);
                                app.active_tab = destination;
                                app.dragging_tab = Some(destination);
                                app.update_window_title();
                                app.save_workspace();
                                app.window.request_redraw();
                            }
                            return;
                        }
                        if app.dragging_split {
                            let width = app.window.inner_size().width;
                            let available = width.saturating_sub(SPLIT_GUTTER).max(1);
                            let ratio = (position.x.max(0.0) as f32 / available as f32)
                                .clamp(workspace::MIN_SPLIT_RATIO, workspace::MAX_SPLIT_RATIO);
                            app.tabs[app.active_tab].split_ratio = ratio;
                            app.resize(app.window.inner_size());
                            app.window.request_redraw();
                            return;
                        }
                        if !app.command_blocks_open
                            && app.history_search_query.is_none()
                            && app.tabs[app.active_tab].right.is_some()
                        {
                            let pane_width = split_left_width(
                                app.window.inner_size().width,
                                app.tabs[app.active_tab].split_ratio,
                            );
                            let was_right_active = app.active_right_pane;
                            app.active_right_pane =
                                position.x >= f64::from(pane_width.saturating_add(SPLIT_GUTTER));
                            if app.active_right_pane != was_right_active {
                                app.resume_focused_output();
                                app.apply_efficiency_policy();
                                app.update_window_title();
                                app.save_workspace();
                            }
                        }
                        let previous_cell = app.mouse_cell;
                        app.mouse_cell = app.pixel_to_cell(position.x, position.y);
                        if app.selecting {
                            app.selection_end = Some(app.mouse_cell);
                            app.window.request_redraw();
                        } else if app.mouse_cell != previous_cell {
                            app.report_mouse_motion();
                        }
                    }
                    WindowEvent::MouseInput { state, button, .. } => {
                        if state == ElementState::Released
                            && button == winit::event::MouseButton::Left
                            && app.dragging_split
                        {
                            app.dragging_split = false;
                            app.save_workspace();
                            app.save_settings();
                        }
                        if state == ElementState::Released
                            && button == winit::event::MouseButton::Left
                            && app.dragging_tab.take().is_some()
                        {
                            app.window.request_redraw();
                            return;
                        }
                        if app.modal_overlay_open() {
                            return;
                        }
                        if state == ElementState::Pressed && app.banner_visible {
                            app.banner_visible = false;
                            app.window.request_redraw();
                        }
                        let Some(code) = (match button {
                            winit::event::MouseButton::Left => Some(0u8),
                            winit::event::MouseButton::Middle => Some(1),
                            winit::event::MouseButton::Right => Some(2),
                            _ => None,
                        }) else {
                            return;
                        };
                        let is_left = code == 0;
                        app.mouse_cell =
                            app.pixel_to_cell(app.cursor_position.0, app.cursor_position.1);
                        if is_left && state == ElementState::Pressed {
                            if app.cursor_position.1 < f64::from(TAB_BAR_HEIGHT)
                                || app.open_menu.is_some()
                            {
                                let x = app.cursor_position.0.max(0.0) as u32;
                                if app.cursor_position.1 < f64::from(TAB_BAR_HEIGHT)
                                    && x < MENU_BAR_WIDTH
                                {
                                    let menu = (x / 60).min(4) as usize;
                                    app.open_menu = if app.open_menu == Some(menu) {
                                        None
                                    } else {
                                        Some(menu)
                                    };
                                    app.window.request_redraw();
                                    return;
                                }
                                if let Some(menu) = app.open_menu
                                    && app.cursor_position.1 >= f64::from(TAB_BAR_HEIGHT)
                                {
                                    let labels: [&[&str]; 5] = [
                                        &["New Tab", "Close Tab", "New Window", "Quit"],
                                        &["Split Pane", "Command Palette", "Session History"],
                                        &["Copy", "Paste", "Find in Scrollback"],
                                        &["Settings", "Resource Monitor", "Toggle Banner"],
                                        &["Keyboard Shortcuts", "Command Blocks", "About Rusmux"],
                                    ];
                                    let row = ((app.cursor_position.1.max(0.0) as u32)
                                        .saturating_sub(TAB_BAR_HEIGHT)
                                        / 28)
                                        as usize;
                                    if let Some(label) = labels[menu].get(row) {
                                        match (menu, *label) {
                                            (0, "New Tab") => {
                                                let _ = app.open_tab(None, Vec::new(), None);
                                            }
                                            (0, "Close Tab") => app.close_active_tab(),
                                            (0, "New Window") => {
                                                let _ = app.open_window();
                                            }
                                            (0, "Quit") => app.should_exit = true,
                                            (1, "Split Pane") => {
                                                let _ = app.split_active_tab();
                                            }
                                            (1, "Command Palette") => {
                                                app.palette_open = true;
                                                app.palette_selection = 0;
                                            }
                                            (1, "Session History") => app.open_history_search(),
                                            (2, "Copy") => {
                                                app.copy_selection_to_clipboard();
                                            }
                                            (2, "Paste") => {
                                                if let Some(text) = app
                                                    .clipboard
                                                    .as_mut()
                                                    .and_then(|clip| clip.get_text().ok())
                                                {
                                                    if is_multiline_paste(&text) {
                                                        app.pending_paste = Some(text);
                                                    } else {
                                                        app.send_paste(&text);
                                                    }
                                                }
                                            }
                                            (2, "Find in Scrollback") => {
                                                app.search_query = Some(String::new());
                                                app.search_matches.clear();
                                                app.search_selection = 0;
                                                app.search_match_row = None;
                                                app.search_performed = false;
                                            }
                                            (3, "Settings") => app.settings_open = true,
                                            (3, "Resource Monitor") => {
                                                app.resource_panel_open = true;
                                                app.resource_selection = 0;
                                                app.resource_sampled_at = None;
                                            }
                                            (3, "Toggle Banner") => {
                                                app.banner_visible = !app.banner_visible
                                            }
                                            (4, "Keyboard Shortcuts") => app.help_panel = Some(0),
                                            (4, "Command Blocks") => app.command_blocks_open = true,
                                            (4, "About Rusmux") => app.help_panel = Some(1),
                                            _ => {}
                                        }
                                    }
                                    app.open_menu = None;
                                    app.window.request_redraw();
                                    return;
                                }
                                if app.cursor_position.1 >= f64::from(TAB_BAR_HEIGHT) {
                                    app.open_menu = None;
                                    app.window.request_redraw();
                                    return;
                                }
                            }
                            if app.tabs[app.active_tab].right.is_some()
                                && app.cursor_position.1 >= f64::from(TAB_BAR_HEIGHT)
                            {
                                let split_x = split_left_width(
                                    app.window.inner_size().width,
                                    app.tabs[app.active_tab].split_ratio,
                                );
                                let x = app.cursor_position.0.max(0.0) as u32;
                                if x >= split_x.saturating_sub(6)
                                    && x <= split_x.saturating_add(SPLIT_GUTTER + 6)
                                {
                                    app.dragging_split = true;
                                    return;
                                }
                            }
                            if app.cursor_position.1 < f64::from(TAB_BAR_HEIGHT) {
                                let width = app.window.inner_size().width;
                                let tab_controls_x = width.saturating_sub(TAB_CONTROLS_WIDTH);
                                let visible_start = app.first_visible_tab(width);
                                let capacity = (width
                                    .saturating_sub(MENU_BAR_WIDTH + TAB_CONTROLS_WIDTH)
                                    / TAB_WIDTH)
                                    .max(1) as usize;
                                let visible =
                                    app.tabs.len().saturating_sub(visible_start).min(capacity);
                                let tab_area =
                                    MENU_BAR_WIDTH + (visible as u32).saturating_mul(TAB_WIDTH);
                                let x = app.cursor_position.0.max(0.0) as u32;
                                if x >= width.saturating_sub(36) {
                                    if let Err(err) = app.open_tab(None, Vec::new(), None) {
                                        eprintln!("rusmux: could not open tab: {err:#}");
                                    }
                                } else if x >= MENU_BAR_WIDTH && x < tab_controls_x && x < tab_area
                                {
                                    let relative_x = x - MENU_BAR_WIDTH;
                                    let index = (visible_start + (relative_x / TAB_WIDTH) as usize)
                                        .min(app.tabs.len() - 1);
                                    let within = relative_x % TAB_WIDTH;
                                    if within >= TAB_WIDTH - 30 {
                                        app.activate_tab(index);
                                        app.close_active_tab();
                                    } else {
                                        app.activate_tab(index);
                                        app.dragging_tab = Some(index);
                                    }
                                } else if !app.settings.window_decorations {
                                    let _ = app.window.drag_window();
                                }
                                app.window.request_redraw();
                                return;
                            }
                            if (app.modifiers.control_key() || app.modifiers.super_key())
                                && let Some(uri) = hyperlink_at(
                                    app.active_terminal(),
                                    app.mouse_cell.0,
                                    app.mouse_cell.1,
                                )
                            {
                                if let Err(err) = open_hyperlink(&uri) {
                                    eprintln!("rusmux: could not open hyperlink: {err:#}");
                                }
                                return;
                            }
                        }
                        if app.pointer_in_active_terminal() && !app.modifiers.shift_key() {
                            let (mode, _) = app.mouse_protocol();
                            if mode != MouseProtocolMode::None {
                                let bits = mouse_modifier_bits(app.modifiers);
                                match state {
                                    ElementState::Pressed => {
                                        if app.mouse_down.is_none() {
                                            app.mouse_down = Some(code);
                                            let _ = app.send_mouse_report(code + bits, false);
                                        }
                                        return;
                                    }
                                    ElementState::Released => {
                                        let was_down = app.mouse_down == Some(code);
                                        if was_down {
                                            app.mouse_down = None;
                                        }
                                        if was_down && mode != MouseProtocolMode::Press {
                                            let _ = app.send_mouse_report(code + bits, true);
                                        }
                                        return;
                                    }
                                }
                            }
                        }
                        if is_left {
                            match state {
                                ElementState::Pressed => {
                                    app.selecting = true;
                                    app.selection_start = Some(app.mouse_cell);
                                    app.selection_end = Some(app.mouse_cell);
                                }
                                ElementState::Released => {
                                    app.selecting = false;
                                    if app.settings.copy_on_select
                                        && app
                                            .selection_start
                                            .is_some_and(|start| start != app.mouse_cell)
                                    {
                                        app.copy_selection_to_clipboard();
                                    }
                                }
                            }
                        }
                        app.window.request_redraw();
                    }
                    WindowEvent::Focused(focused) => {
                        app.modifiers = ModifiersState::empty();
                        app.mouse_down = None;
                        app.send_focus_event(focused);
                    }
                    _ => {}
                }
            }
            Event::AboutToWait
                if app.resource_panel_open
                    && app
                        .resource_sampled_at
                        .is_some_and(|sampled| sampled.elapsed() >= Duration::from_secs(1)) =>
            {
                app.window.request_redraw();
            }
            _ => {}
        }
    })?;
    Ok(())
}

fn application_icon() -> Result<Icon> {
    const LOGO: &[u8] = include_bytes!("../assets/RusmuX-Logo.png");
    let image = image::load_from_memory(LOGO)
        .context("decoding embedded Rusmux logo")?
        .resize_exact(64, 64, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    Icon::from_rgba(image.into_raw(), 64, 64)
        .map_err(|e| anyhow::anyhow!("creating Rusmux window icon: {e}"))
}

fn default_shell_program() -> Option<String> {
    Some(shell::detect().program)
}

fn spawn_shell(
    args: &Args,
    proxy: EventLoopProxy<()>,
    cols: u16,
    rows: u16,
    scrollback: usize,
    working_directory: Option<&Path>,
    history_capture: HistoryCapture,
) -> Result<(Terminal, Receiver<Vec<u8>>)> {
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .context("opening pseudoterminal")?;
    let shell = args.shell.clone().or_else(default_shell_program);
    let mut command = shell
        .as_deref()
        .map(CommandBuilder::new)
        .unwrap_or_else(CommandBuilder::new_default_prog);
    if let Some(directory) = working_directory.filter(|path| path.is_dir()) {
        command.cwd(directory);
    }
    for arg in &args.command_args {
        command.arg(arg);
    }
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    command.env("TERM_PROGRAM", "Rusmux");
    command.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
    let child = pair
        .slave
        .spawn_command(command)
        .context("starting shell")?;
    let process_id = child.process_id();
    let child_killer = child.clone_killer();
    drop(pair.slave);
    let reader = pair
        .master
        .try_clone_reader()
        .context("opening pseudoterminal reader")?;
    let writer = pair
        .master
        .take_writer()
        .context("opening pseudoterminal writer")?;
    let alive = Arc::new(Mutex::new(true));
    let alive_reader = alive.clone();
    let (output_tx, output_rx) = mpsc::sync_channel(PTY_QUEUE_CHUNKS);
    thread::Builder::new()
        .name("rusmux-pty-reader".into())
        .spawn(move || {
            read_pty(reader, output_tx, proxy, alive_reader);
        })
        .context("starting pseudoterminal reader")?;
    let wait_alive = alive.clone();
    thread::Builder::new()
        .name("rusmux-child-watcher".into())
        .spawn(move || {
            let mut child = child;
            let _ = child.wait();
            *wait_alive.lock().unwrap_or_else(|e| e.into_inner()) = false;
        })
        .context("starting shell watcher")?;
    let callbacks = TerminalCallbacks {
        history_path: Some(history_capture.path.clone()),
        history_enabled: history_capture.enabled.clone(),
        session_history: history_capture.entries.clone(),
        ..TerminalCallbacks::default()
    };
    let links = callbacks.links.clone();
    let command_blocks = callbacks.command_blocks.clone();
    let directory = callbacks.directory.clone();
    let parser = vt100::Parser::new_with_callbacks(
        NonZeroU16::new(rows).context("zero terminal rows")?,
        NonZeroU16::new(cols).context("zero terminal columns")?,
        scrollback,
        callbacks,
    );
    Ok((
        Terminal {
            parser,
            links,
            command_blocks,
            directory,
            graphics: graphics::KittyGraphics::default(),
            writer,
            master: pair.master,
            cols,
            rows,
            scrollback,
            scroll: 0,
            alive,
            child_killer,
            process_id,
            output_paused: false,
            parser_failed: false,
            query_pending: Vec::new(),
            modes: terminal_modes::TerminalModes::default(),
            history_path: history_capture.path,
            history_enabled: history_capture.enabled,
            session_history: history_capture.entries,
        },
        output_rx,
    ))
}

fn read_pty(
    mut reader: Box<dyn Read + Send>,
    output_tx: SyncSender<Vec<u8>>,
    proxy: EventLoopProxy<()>,
    alive: Arc<Mutex<bool>>,
) {
    let mut buf = [0u8; PTY_READ_BYTES];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let bytes = buf[..n].to_vec();
                if output_tx.send(bytes).is_err() || proxy.send_event(()).is_err() {
                    break;
                }
            }
        }
        if !*alive.lock().unwrap_or_else(|e| e.into_inner()) {
            break;
        }
    }
}

fn terminal_query_responses(
    terminal: &mut Terminal,
    chunk: &[u8],
    foreground: u32,
    background: u32,
) -> Vec<u8> {
    let (cursor_row, cursor_col) = terminal.parser.screen().cursor_position();
    let pty_size = terminal.master.get_size().ok();
    let (pixel_width, pixel_height) = pty_size
        .map(|size| (size.pixel_width, size.pixel_height))
        .unwrap_or_default();
    let screen = terminal.parser.screen();
    let mouse_mode = screen.mouse_protocol_mode();
    let mouse_encoding = screen.mouse_protocol_encoding();
    let private_modes = [
        (1, screen.application_cursor()),
        (25, !screen.hide_cursor()),
        (47, screen.alternate_screen()),
        (1047, screen.alternate_screen()),
        (1049, screen.alternate_screen()),
        (1000, mouse_mode == vt100::MouseProtocolMode::PressRelease),
        (
            1002,
            matches!(
                mouse_mode,
                vt100::MouseProtocolMode::ButtonMotion | vt100::MouseProtocolMode::AnyMotion
            ),
        ),
        (1003, mouse_mode == vt100::MouseProtocolMode::AnyMotion),
        (1006, mouse_encoding == MouseProtocolEncoding::Sgr),
        (1004, terminal.modes.focus_reporting()),
        (2026, terminal.modes.synchronized_updates()),
        (2004, screen.bracketed_paste()),
    ];
    terminal_queries::responses(
        &mut terminal.query_pending,
        chunk,
        cursor_row,
        cursor_col,
        terminal.rows,
        terminal.cols,
        pixel_width,
        pixel_height,
        &private_modes,
        foreground,
        background,
    )
}

fn drain_pane_output(
    terminal: &mut Terminal,
    output_rx: &Receiver<Vec<u8>>,
    foreground: u32,
    background: u32,
) -> bool {
    let mut changed = false;
    for _ in 0..PTY_QUEUE_CHUNKS {
        match output_rx.try_recv() {
            Ok(bytes) => {
                if terminal.parser_failed {
                    continue;
                }
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    terminal.modes.process(&bytes);
                    terminal.parser.process(&bytes);
                    let (row, col) = terminal.parser.screen().cursor_position();
                    let replies = terminal.graphics.feed(&bytes, col, row);
                    if !replies.is_empty()
                        && let Err(err) = terminal
                            .writer
                            .write_all(&replies)
                            .and_then(|_| terminal.writer.flush())
                    {
                        eprintln!("rusmux: Kitty graphics protocol reply failed: {err}");
                    }
                }));
                if result.is_err() {
                    terminal.parser_failed = true;
                    terminal.parser = vt100::Parser::new_with_callbacks(
                        NonZeroU16::new(terminal.rows).unwrap_or(NonZeroU16::MIN),
                        NonZeroU16::new(terminal.cols).unwrap_or(NonZeroU16::MIN),
                        terminal.scrollback,
                        TerminalCallbacks {
                            title: Mutex::new(String::new()),
                            links: terminal.links.clone(),
                            command_blocks: terminal.command_blocks.clone(),
                            directory: terminal.directory.clone(),
                            history_path: Some(terminal.history_path.clone()),
                            history_enabled: terminal.history_enabled.clone(),
                            session_history: terminal.session_history.clone(),
                        },
                    );
                    terminal.graphics = graphics::KittyGraphics::default();
                    terminal.scroll = 0;
                    {
                        let mut links = terminal.links.lock().unwrap_or_else(|e| e.into_inner());
                        links.line_offset = 0;
                        links.active = None;
                        links.spans.clear();
                    }
                    *terminal.alive.lock().unwrap_or_else(|e| e.into_inner()) = false;
                    let _ = terminal.child_killer.kill();
                    eprintln!("rusmux: terminal parser failed; its shell was terminated");
                } else {
                    let responses =
                        terminal_query_responses(terminal, &bytes, foreground, background);
                    if !responses.is_empty()
                        && let Err(err) = terminal
                            .writer
                            .write_all(&responses)
                            .and_then(|_| terminal.writer.flush())
                    {
                        eprintln!("rusmux: PTY query response failed: {err}");
                    }
                }
                changed = true;
            }
            Err(_) => break,
        }
    }
    changed
}

fn terminal_title(terminal: &Terminal) -> String {
    if terminal.parser_failed {
        return "Shell failed".into();
    }
    let raw = terminal
        .parser
        .callbacks()
        .title
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    concise_tab_title(&raw)
}

fn terminal_accessible_text(terminal: &mut Terminal) -> String {
    let cols = terminal.cols;
    let scroll = terminal.scroll.max(0) as usize;
    let screen = terminal.parser.screen_mut();
    let previous_scroll = screen.scrollback();
    screen.set_scrollback(scroll);
    let mut text = String::new();
    for (index, row) in screen.rows(0, cols).enumerate() {
        if index > 0 {
            if text.len() == MAX_ACCESSIBLE_TEXT_BYTES {
                break;
            }
            text.push('\n');
        }
        let row = row.trim_end();
        let remaining = MAX_ACCESSIBLE_TEXT_BYTES.saturating_sub(text.len());
        let mut end = row.len().min(remaining);
        while !row.is_char_boundary(end) {
            end -= 1;
        }
        text.push_str(&row[..end]);
        if end < row.len() {
            break;
        }
    }
    screen.set_scrollback(previous_scroll);
    text
}

fn resize_terminal(terminal: &mut Terminal, cols: u16, rows: u16, pixels: PhysicalSize<u32>) {
    let (Some(cols), Some(rows)) = (NonZeroU16::new(cols), NonZeroU16::new(rows)) else {
        return;
    };
    let pty_size = PtySize {
        rows: rows.get(),
        cols: cols.get(),
        pixel_width: pixels.width.min(u16::MAX as u32) as u16,
        pixel_height: pixels.height.min(u16::MAX as u32) as u16,
    };
    if let Err(err) = terminal.master.resize(pty_size) {
        eprintln!("rusmux: resize failed: {err}");
        return;
    }
    terminal.parser.set_size(rows, cols);
    terminal.cols = cols.get();
    terminal.rows = rows.get();
}

impl App {
    fn padding(&self) -> u32 {
        u32::from(self.settings.window_padding)
    }

    fn active_terminal(&self) -> &Terminal {
        let tab = &self.tabs[self.active_tab];
        if self.active_right_pane
            && let Some(right) = &tab.right
        {
            &right.terminal
        } else {
            &tab.terminal
        }
    }

    fn active_terminal_mut(&mut self) -> &mut Terminal {
        let tab = &mut self.tabs[self.active_tab];
        if self.active_right_pane
            && let Some(right) = &mut tab.right
        {
            &mut right.terminal
        } else {
            &mut tab.terminal
        }
    }

    fn send_focus_event(&mut self, focused: bool) {
        let terminal = self.active_terminal_mut();
        if !terminal.modes.focus_reporting()
            || !*terminal.alive.lock().unwrap_or_else(|e| e.into_inner())
        {
            return;
        }
        let sequence = if focused {
            b"\x1b[I".as_slice()
        } else {
            b"\x1b[O".as_slice()
        };
        if let Err(err) = terminal.writer.write_all(sequence) {
            eprintln!("rusmux: could not send terminal focus report: {err}");
        }
    }

    fn tab_base_title(&self, index: usize) -> String {
        let tab = &self.tabs[index];
        let raw = tab.custom_title.as_deref().unwrap_or(&tab.title);
        concise_tab_title(raw)
    }

    fn tab_display_names(&self) -> Vec<String> {
        let bases: Vec<String> = (0..self.tabs.len())
            .map(|index| self.tab_base_title(index))
            .collect();
        unique_tab_names(&bases)
    }

    fn update_window_title(&self) {
        let names = self.tab_display_names();
        let title = names
            .get(self.active_tab)
            .map(String::as_str)
            .unwrap_or("terminal");
        self.window.set_title(&format!("{title} — RusmuX"));
    }

    fn commit_ime_text(&mut self, text: &str) {
        if self.pending_paste.is_some()
            || self.settings_open
            || self.resource_panel_open
            || self.command_blocks_open
            || self.history_search_query.is_some()
            || self.palette_open
        {
            return;
        }
        if let Some(input) = &mut self.rename_input {
            append_sanitized_text(input, text, 64);
        } else if let Some(query) = &mut self.search_query {
            append_sanitized_text(query, text, 128);
            self.search_matches.clear();
            self.search_selection = 0;
            self.search_match_row = None;
            self.search_performed = false;
        } else if let Some(query) = &mut self.history_search_query {
            append_sanitized_text(query, text, 128);
            self.refresh_history_matches();
        } else {
            self.write_input(text.as_bytes());
            return;
        }
        self.window.request_redraw();
    }

    fn activate_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active_tab = index;
            self.active_right_pane = false;
            self.selection_start = None;
            self.selection_end = None;
            self.selecting = false;
            self.resume_focused_output();
            self.apply_efficiency_policy();
            self.update_window_title();
            self.save_workspace();
            self.window.request_redraw();
        }
    }

    fn first_visible_tab(&self, width: u32) -> usize {
        let capacity =
            (width.saturating_sub(MENU_BAR_WIDTH + TAB_CONTROLS_WIDTH) / TAB_WIDTH).max(1) as usize;
        self.active_tab.saturating_add(1).saturating_sub(capacity)
    }

    fn open_tab(
        &mut self,
        program: Option<String>,
        args: Vec<String>,
        title: Option<String>,
    ) -> Result<()> {
        if self.tabs.len() >= MAX_TERMINAL_TABS {
            bail!("this window already has the maximum of {MAX_TERMINAL_TABS} tabs");
        }
        let size = self.window.inner_size();
        let (cols, rows) = grid_size(size, self.metric, self.padding());
        let program = program.map(resolve_program);
        let explicit_title = title.and_then(|title| normalize_tab_name(&title));
        let tab_title = explicit_title
            .clone()
            .or_else(|| program.as_deref().map(shell::short_name))
            .unwrap_or_else(|| self.default_tab_title.clone());
        let command = Args {
            shell: program.or_else(|| self.default_shell.clone()),
            command_args: args,
        };
        let (terminal, output_rx) = spawn_shell(
            &command,
            self.proxy.clone(),
            cols,
            rows,
            self.settings.scrollback,
            None,
            HistoryCapture {
                path: self.history_path.clone(),
                enabled: self.history_enabled.clone(),
                entries: self.session_history.clone(),
            },
        )?;
        self.tabs.push(TerminalTab {
            terminal,
            output_rx,
            title: tab_title,
            custom_title: explicit_title,
            split_ratio: 0.5,
            right: None,
        });
        self.activate_tab(self.tabs.len() - 1);
        Ok(())
    }

    fn close_active_tab(&mut self) {
        if self.tabs[self.active_tab].right.is_some() {
            let tab = &mut self.tabs[self.active_tab];
            let mut pane = tab.right.take().expect("split pane was checked above");
            if !self.active_right_pane {
                std::mem::swap(&mut tab.terminal, &mut pane.terminal);
                std::mem::swap(&mut tab.output_rx, &mut pane.output_rx);
                std::mem::swap(&mut tab.title, &mut pane.title);
            }
            *pane
                .terminal
                .alive
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = false;
            let _ = pane.terminal.child_killer.kill();
            self.active_right_pane = false;
            self.apply_efficiency_policy();
            let size = self.window.inner_size();
            self.resize(size);
            self.save_workspace();
            self.window.request_redraw();
            return;
        }
        if self.tabs.len() == 1 {
            let tab = &mut self.tabs[self.active_tab];
            *tab.terminal.alive.lock().unwrap_or_else(|e| e.into_inner()) = false;
            let _ = tab.terminal.child_killer.kill();
            if let Some(right) = tab.right.as_mut() {
                *right
                    .terminal
                    .alive
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = false;
                let _ = right.terminal.child_killer.kill();
            }
            self.save_workspace();
            self.should_exit = true;
            return;
        }
        let mut tab = self.tabs.remove(self.active_tab);
        *tab.terminal.alive.lock().unwrap_or_else(|e| e.into_inner()) = false;
        let _ = tab.terminal.child_killer.kill();
        if let Some(mut right) = tab.right.take() {
            *right
                .terminal
                .alive
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = false;
            let _ = right.terminal.child_killer.kill();
        }
        self.active_tab = self.active_tab.min(self.tabs.len() - 1);
        self.activate_tab(self.active_tab);
    }

    fn open_window(&self) -> Result<()> {
        Command::new(std::env::current_exe().context("finding Rusmux executable")?)
            .spawn()
            .context("starting a new Rusmux window")?;
        Ok(())
    }

    fn split_active_tab(&mut self) -> Result<()> {
        let tab = &self.tabs[self.active_tab];
        if tab.right.is_some() {
            bail!("this first split layout supports two panes per tab");
        }
        let size = self.window.inner_size();
        let pane_width = split_right_width(size.width, tab.split_ratio);
        let (cols, rows) = grid_size(
            PhysicalSize::new(pane_width, size.height),
            self.metric,
            self.padding(),
        );
        let command = Args {
            shell: self.default_shell.clone(),
            command_args: Vec::new(),
        };
        let (terminal, output_rx) = spawn_shell(
            &command,
            self.proxy.clone(),
            cols,
            rows,
            self.settings.scrollback,
            None,
            HistoryCapture {
                path: self.history_path.clone(),
                enabled: self.history_enabled.clone(),
                entries: self.session_history.clone(),
            },
        )?;
        let tab = &mut self.tabs[self.active_tab];
        tab.right = Some(TerminalPane {
            terminal,
            output_rx,
            title: self.default_tab_title.clone(),
        });
        self.active_right_pane = true;
        self.selection_start = None;
        self.selection_end = None;
        self.resize(size);
        self.save_workspace();
        self.selecting = false;
        self.apply_efficiency_policy();
        self.resize(size);
        self.save_workspace();
        self.window.request_redraw();
        Ok(())
    }

    fn focus_other_pane(&mut self) {
        if self.tabs[self.active_tab].right.is_some() {
            self.active_right_pane = !self.active_right_pane;
            self.selection_start = None;
            self.selection_end = None;
            self.selecting = false;
            self.resume_focused_output();
            self.apply_efficiency_policy();
            self.update_window_title();
            self.save_workspace();
            self.window.request_redraw();
        }
    }

    fn resume_focused_output(&mut self) {
        let (background, foreground, _) = self.settings.colors();
        let changed = {
            let tab = &mut self.tabs[self.active_tab];
            if self.active_right_pane {
                if let Some(right) = &mut tab.right {
                    resume_terminal_output(
                        &mut right.terminal,
                        &right.output_rx,
                        &mut right.title,
                        foreground,
                        background,
                    )
                } else {
                    false
                }
            } else {
                resume_terminal_output(
                    &mut tab.terminal,
                    &tab.output_rx,
                    &mut tab.title,
                    foreground,
                    background,
                )
            }
        };
        if changed {
            self.window.request_redraw();
        }
    }

    fn save_settings(&self) {
        if let Err(err) = self.settings.save(&self.settings_path) {
            eprintln!("rusmux: could not save preferences: {err:#}");
        }
    }

    fn save_workspace(&self) {
        if !self.workspace_restore_enabled {
            return;
        }
        let workspace = workspace::Workspace {
            tabs: self
                .tabs
                .iter()
                .map(|tab| workspace::WorkspaceTab {
                    custom_title: tab.custom_title.clone(),
                    split: tab.right.is_some(),
                    split_ratio: tab.split_ratio,
                    left_directory: terminal_directory(&tab.terminal),
                    right_directory: tab
                        .right
                        .as_ref()
                        .and_then(|pane| terminal_directory(&pane.terminal)),
                })
                .collect(),
            active_tab: self.active_tab,
            active_right_pane: self.active_right_pane,
        };
        if let Err(err) = workspace.save(&self.workspace_path) {
            eprintln!("rusmux: could not save workspace: {err:#}");
        }
    }

    fn apply_efficiency_policy(&self) {
        if !cfg!(windows) {
            return;
        }
        for (tab_index, tab) in self.tabs.iter().enumerate() {
            apply_process_efficiency(
                tab.terminal.process_id,
                should_throttle_child(
                    self.settings.efficiency_mode,
                    tab.terminal.output_paused,
                    tab_index != self.active_tab || self.active_right_pane,
                ),
                *tab.terminal.alive.lock().unwrap_or_else(|e| e.into_inner()),
            );
            if let Some(right) = &tab.right {
                apply_process_efficiency(
                    right.terminal.process_id,
                    should_throttle_child(
                        self.settings.efficiency_mode,
                        right.terminal.output_paused,
                        tab_index != self.active_tab || !self.active_right_pane,
                    ),
                    *right
                        .terminal
                        .alive
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()),
                );
            }
        }
    }

    fn trim_inactive_working_sets(&mut self) {
        let mut candidates = 0;
        let mut trimmed = 0;
        let mut failed = 0;
        for (tab_index, tab) in self.tabs.iter().enumerate() {
            let is_active = tab_index == self.active_tab && !self.active_right_pane;
            trim_terminal_working_set(
                &tab.terminal,
                is_active,
                &mut candidates,
                &mut trimmed,
                &mut failed,
            );
            if let Some(right) = &tab.right {
                let is_active = tab_index == self.active_tab && self.active_right_pane;
                trim_terminal_working_set(
                    &right.terminal,
                    is_active,
                    &mut candidates,
                    &mut trimmed,
                    &mut failed,
                );
            }
        }
        self.working_set_status = Some(if candidates == 0 {
            "no live inactive shells".into()
        } else {
            format!("trim requested for {trimmed}; {failed} failed")
        });
        self.window.request_redraw();
    }

    fn handle_search_key(&mut self, event: &KeyEvent) {
        match event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.search_query = None;
                self.search_match_row = None;
                self.search_performed = false;
            }
            Key::Named(NamedKey::Enter) => self.search_next_match(),
            Key::Named(NamedKey::Backspace) => {
                if let Some(query) = &mut self.search_query {
                    query.pop();
                    self.search_matches.clear();
                    self.search_selection = 0;
                    self.search_match_row = None;
                    self.search_performed = false;
                }
            }
            Key::Character(ref text)
                if !self.modifiers.control_key() && !self.modifiers.super_key() =>
            {
                if let Some(query) = &mut self.search_query {
                    append_sanitized_text(query, text, 128);
                    self.search_matches.clear();
                    self.search_selection = 0;
                    self.search_match_row = None;
                    self.search_performed = false;
                }
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    fn open_history_search(&mut self) {
        self.history_search_query = Some(String::new());
        self.refresh_history_matches();
    }

    fn refresh_history_matches(&mut self) {
        let query = self.history_search_query.as_deref().unwrap_or_default();
        self.history_matches = self
            .session_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .search(query);
        self.history_selection = 0;
    }

    fn refresh_accessibility_tree(&mut self) {
        let tab_names = self.tab_display_names();
        let tabs = self
            .tabs
            .iter_mut()
            .enumerate()
            .map(|(index, tab)| {
                let tab_name = &tab_names[index];
                let mut panes = vec![accessibility::AccessiblePane {
                    name: format!("{tab_name} terminal"),
                    text: terminal_accessible_text(&mut tab.terminal),
                }];
                if let Some(right) = &mut tab.right {
                    panes.push(accessibility::AccessiblePane {
                        name: format!("{tab_name} split terminal"),
                        text: terminal_accessible_text(&mut right.terminal),
                    });
                }
                accessibility::AccessibleTab {
                    name: tab_name.clone(),
                    panes,
                }
            })
            .collect::<Vec<_>>();
        let tree = accessibility::build_tree(&tabs, self.active_tab, self.active_right_pane);
        *self
            .accessibility_tree
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = tree.clone();
        if let Some(adapter) = &mut self.accessibility_adapter {
            adapter.update_if_active(|| tree);
        }
    }

    fn handle_history_search_key(&mut self, event: &KeyEvent) {
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.history_search_query = None,
            Key::Named(NamedKey::ArrowUp) => {
                self.history_selection = self.history_selection.saturating_sub(1)
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.history_selection =
                    (self.history_selection + 1).min(self.history_matches.len().saturating_sub(1))
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(query) = &mut self.history_search_query {
                    query.pop();
                    self.refresh_history_matches();
                }
            }
            Key::Named(NamedKey::Delete)
                if self.modifiers.control_key() && self.modifiers.shift_key() =>
            {
                let result = self
                    .session_history
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear(&self.history_path);
                if let Err(err) = result {
                    eprintln!("rusmux: could not clear local session history: {err:#}");
                }
                self.refresh_history_matches();
            }
            Key::Character(ref text)
                if !self.modifiers.control_key() && !self.modifiers.super_key() =>
            {
                if let Some(query) = &mut self.history_search_query {
                    append_sanitized_text(query, text, 128);
                    self.refresh_history_matches();
                }
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    fn search_next_match(&mut self) {
        let query = self.search_query.clone().unwrap_or_default();
        if query.is_empty() {
            self.search_matches.clear();
            self.search_match_row = None;
            self.search_performed = true;
            return;
        }
        self.search_matches = find_terminal_matches(self.active_terminal_mut(), &query);
        self.search_performed = true;
        if self.search_matches.is_empty() {
            self.search_selection = 0;
            self.search_match_row = None;
            return;
        }
        self.search_selection %= self.search_matches.len();
        let target_row = self.search_matches[self.search_selection];
        self.search_selection = (self.search_selection + 1) % self.search_matches.len();
        self.search_match_row = Some(target_row);

        let terminal = self.active_terminal_mut();
        let screen = terminal.parser.screen_mut();
        let scrollback_len = screen.scrollback_len();
        let view_rows = usize::from(screen.size().0.get());
        let desired_top = target_row.saturating_sub(view_rows / 3);
        terminal.scroll = scrollback_len.saturating_sub(desired_top) as i32;
        screen.set_scrollback(terminal.scroll as usize);
    }

    fn handle_paste_confirmation_key(&mut self, event: &KeyEvent) {
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.pending_paste = None,
            Key::Named(NamedKey::Enter) => {
                if let Some(text) = self.pending_paste.take() {
                    self.send_paste(&text);
                }
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    fn refresh_resource_samples(&mut self) {
        let now = Instant::now();
        if self
            .resource_sampled_at
            .is_some_and(|sampled| now.duration_since(sampled) < Duration::from_secs(1))
        {
            return;
        }

        let mut samples = HashMap::new();
        for tab in &self.tabs {
            sample_terminal_working_set(&tab.terminal, &self.working_set_samples, &mut samples);
            if let Some(right) = &tab.right {
                sample_terminal_working_set(
                    &right.terminal,
                    &self.working_set_samples,
                    &mut samples,
                );
            }
        }
        self.working_set_samples = samples;
        self.resource_sampled_at = Some(now);
    }

    fn resource_lines(&self) -> (Vec<String>, u64) {
        let mut lines = Vec::new();
        let mut total_bytes = 0;
        for tab in &self.tabs {
            let tab_title = tab.custom_title.as_deref().unwrap_or(&tab.title);
            let left_label = if tab.right.is_some() {
                format!("{tab_title} / left")
            } else {
                tab_title.to_owned()
            };
            let (line, bytes) = resource_row(&self.working_set_samples, &left_label, &tab.terminal);
            lines.push(line);
            total_bytes += bytes.unwrap_or(0);
            if let Some(right) = &tab.right {
                let (line, bytes) = resource_row(
                    &self.working_set_samples,
                    &format!("{tab_title} / right"),
                    &right.terminal,
                );
                lines.push(line);
                total_bytes += bytes.unwrap_or(0);
            }
        }
        (lines, total_bytes)
    }

    fn settings_entries(&self) -> Vec<(SettingId, &'static str, String)> {
        let on_off = |value: bool| {
            if value {
                "< On >".to_owned()
            } else {
                "< Off >".to_owned()
            }
        };
        let mut entries = vec![
            (
                SettingId::Theme,
                "Theme",
                format!("< {} >", self.settings.theme_name()),
            ),
            (
                SettingId::FontSize,
                "Font size",
                format!("< {} pt >", self.settings.font_size),
            ),
            (
                SettingId::WindowPadding,
                "Window padding",
                format!("< {} px >", self.settings.window_padding),
            ),
            (
                SettingId::CursorShape,
                "Cursor shape",
                format!("< {} >", self.settings.cursor_shape.label()),
            ),
            (
                SettingId::ShowScrollbar,
                "Scrollbar",
                format!(
                    "< {} >",
                    if self.settings.show_scrollbar {
                        "Shown"
                    } else {
                        "Hidden"
                    }
                ),
            ),
            (
                SettingId::Background,
                "Background",
                format!("< {} >", self.settings.background),
            ),
            (
                SettingId::Foreground,
                "Foreground",
                format!("< {} >", self.settings.foreground),
            ),
            (
                SettingId::Accent,
                "Accent",
                format!("< {} >", self.settings.accent),
            ),
            (
                SettingId::WindowDecorations,
                "Window decorations",
                on_off(self.settings.window_decorations),
            ),
            (
                SettingId::RememberWindowSize,
                "Remember window size",
                format!(
                    "< {} > ({} x {})",
                    if self.settings.remember_window_size {
                        "On"
                    } else {
                        "Off"
                    },
                    self.settings.window_width,
                    self.settings.window_height
                ),
            ),
            (
                SettingId::CopyOnSelect,
                "Copy on select",
                on_off(self.settings.copy_on_select),
            ),
            (
                SettingId::Scrollback,
                "Scrollback",
                format!("< {} lines >", self.settings.scrollback),
            ),
            (
                SettingId::StartupBanner,
                "Startup banner",
                on_off(self.settings.startup_banner),
            ),
            (
                SettingId::HighContrast,
                "High contrast",
                format!(
                    "< {} >",
                    if self.system_high_contrast {
                        "On (system)"
                    } else if self.settings.high_contrast {
                        "On (manual)"
                    } else {
                        "Off"
                    }
                ),
            ),
            (
                SettingId::LocalHistory,
                "Local history",
                on_off(self.settings.local_history_enabled),
            ),
        ];
        if cfg!(windows) {
            entries.push((
                SettingId::EfficiencyMode,
                "Efficiency mode",
                on_off(self.settings.efficiency_mode),
            ));
            entries.push((
                SettingId::TrimWorkingSets,
                "Trim inactive shells",
                self.working_set_status
                    .clone()
                    .unwrap_or_else(|| "< Enter to trim >".into()),
            ));
        }
        entries
    }

    fn remember_window_size(&mut self, size: PhysicalSize<u32>) {
        if !self.settings.remember_window_size || size.width == 0 || size.height == 0 {
            return;
        }
        let scale = self.window.scale_factor().max(1.0);
        let logical = size.to_logical::<f64>(scale);
        self.settings.window_width = logical.width.round().clamp(480.0, 7680.0) as u32;
        self.settings.window_height = logical.height.round().clamp(320.0, 4320.0) as u32;
    }

    fn copy_selection_to_clipboard(&mut self) -> bool {
        let (Some(start), Some(end)) = (self.selection_start, self.selection_end) else {
            return false;
        };
        let (a, b) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let text = self
            .active_terminal()
            .parser
            .screen()
            .contents_between(a.0, a.1, b.0, b.1);
        self.clipboard
            .as_mut()
            .is_some_and(|clip| clip.set_text(text).is_ok())
    }

    fn adjust_setting(&mut self, direction: i8) {
        let Some(setting) = self
            .settings_entries()
            .get(self.settings_selection)
            .map(|entry| entry.0)
        else {
            return;
        };
        match setting {
            SettingId::FontSize => {
                self.settings.font_size = self
                    .settings
                    .font_size
                    .saturating_add_signed(direction)
                    .clamp(10, 32);
                self.metric = measure_cell(&self.font[0], f32::from(self.settings.font_size));
                self.glyph_cache.clear();
                let size = self.window.inner_size();
                self.resize(size);
            }
            SettingId::Scrollback => {
                self.settings.scrollback = self
                    .settings
                    .scrollback
                    .saturating_add_signed(isize::from(direction) * 1000)
                    .clamp(1000, 100_000);
            }
            SettingId::Theme => {
                let count = settings::THEMES.len();
                let current = self.settings.theme_index().unwrap_or(0) as i32;
                let next = (current + i32::from(direction)).rem_euclid(count as i32) as usize;
                self.settings.apply_theme(next);
            }
            SettingId::Background | SettingId::Foreground | SettingId::Accent => {
                const COLORS: [&str; 8] = [
                    "#101118", "#D9DCE5", "#89B4FA", "#07110B", "#B7FFB0", "#39FF88", "#0D0B1F",
                    "#FF2E97",
                ];
                let color = match setting {
                    SettingId::Background => &mut self.settings.background,
                    SettingId::Foreground => &mut self.settings.foreground,
                    _ => &mut self.settings.accent,
                };
                let current = COLORS.iter().position(|value| value == color).unwrap_or(0);
                let next = (current as i32 + i32::from(direction)).rem_euclid(COLORS.len() as i32)
                    as usize;
                *color = COLORS[next].into();
            }
            SettingId::WindowPadding => {
                self.settings.window_padding = self
                    .settings
                    .window_padding
                    .saturating_add_signed(direction)
                    .clamp(0, 24);
                let size = self.window.inner_size();
                self.resize(size);
            }
            SettingId::CursorShape => {
                self.settings.cursor_shape = self.settings.cursor_shape.shifted(direction);
            }
            SettingId::ShowScrollbar => {
                self.settings.show_scrollbar = !self.settings.show_scrollbar;
            }
            SettingId::WindowDecorations => {
                self.settings.window_decorations = !self.settings.window_decorations;
                self.window
                    .set_decorations(self.settings.window_decorations);
            }
            SettingId::RememberWindowSize => {
                self.settings.remember_window_size = !self.settings.remember_window_size;
                if self.settings.remember_window_size {
                    let size = self.window.inner_size();
                    self.remember_window_size(size);
                }
            }
            SettingId::CopyOnSelect => {
                self.settings.copy_on_select = !self.settings.copy_on_select;
            }
            SettingId::StartupBanner => {
                self.settings.startup_banner = !self.settings.startup_banner;
            }
            SettingId::HighContrast => {
                self.settings.high_contrast = !self.settings.high_contrast;
            }
            SettingId::LocalHistory => {
                self.settings.local_history_enabled = !self.settings.local_history_enabled;
                self.history_enabled
                    .store(self.settings.local_history_enabled, Ordering::Relaxed);
            }
            SettingId::EfficiencyMode => {
                self.settings.efficiency_mode = !self.settings.efficiency_mode;
                self.apply_efficiency_policy();
            }
            SettingId::TrimWorkingSets => {
                self.trim_inactive_working_sets();
                return;
            }
        }
        self.save_settings();
        self.window.request_redraw();
    }

    fn handle_settings_key(&mut self, event: &KeyEvent) -> bool {
        if event.state != ElementState::Pressed {
            return true;
        }
        let entries = self.settings_entries();
        if entries.is_empty() {
            return true;
        }
        self.settings_selection = self.settings_selection.min(entries.len() - 1);
        let selected = entries[self.settings_selection].0;
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.settings_open = false,
            Key::Named(NamedKey::ArrowUp) => {
                self.settings_selection = self.settings_selection.saturating_sub(1)
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.settings_selection = (self.settings_selection + 1).min(entries.len() - 1)
            }
            Key::Named(NamedKey::ArrowLeft) if selected != SettingId::TrimWorkingSets => {
                self.adjust_setting(-1)
            }
            Key::Named(NamedKey::ArrowRight) if selected != SettingId::TrimWorkingSets => {
                self.adjust_setting(1)
            }
            Key::Named(NamedKey::Enter) => self.adjust_setting(1),
            _ => return true,
        }
        self.window.request_redraw();
        true
    }

    fn handle_resource_key(&mut self, event: &KeyEvent) -> bool {
        if event.state != ElementState::Pressed {
            return true;
        }
        let last = self.resource_entry_count().saturating_sub(1);
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.resource_panel_open = false,
            Key::Named(NamedKey::ArrowUp) => {
                self.resource_selection = self.resource_selection.saturating_sub(1)
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.resource_selection = (self.resource_selection + 1).min(last)
            }
            Key::Named(NamedKey::PageUp) => {
                self.resource_selection = self.resource_selection.saturating_sub(8)
            }
            Key::Named(NamedKey::PageDown) => {
                self.resource_selection = (self.resource_selection + 8).min(last)
            }
            Key::Named(NamedKey::Home) => self.resource_selection = 0,
            Key::Named(NamedKey::End) => self.resource_selection = last,
            Key::Character(ref key) if key.eq_ignore_ascii_case("p") => {
                self.toggle_resource_pause()
            }
            _ => return true,
        }
        self.window.request_redraw();
        true
    }

    fn resource_entry_count(&self) -> usize {
        self.tabs
            .iter()
            .map(|tab| if tab.right.is_some() { 2 } else { 1 })
            .sum()
    }

    fn toggle_resource_pause(&mut self) {
        let target = self.resource_selection;
        let (background, foreground, _) = self.settings.colors();
        let mut row = 0;
        let mut status = None;
        for (tab_index, tab) in self.tabs.iter_mut().enumerate() {
            let left_is_active = tab_index == self.active_tab && !self.active_right_pane;
            if row == target {
                status = Some(toggle_resource_terminal_pause(
                    &mut tab.terminal,
                    &tab.output_rx,
                    &mut tab.title,
                    left_is_active,
                    foreground,
                    background,
                ));
                break;
            }
            row += 1;
            if let Some(right) = &mut tab.right {
                let right_is_active = tab_index == self.active_tab && self.active_right_pane;
                if row == target {
                    status = Some(toggle_resource_terminal_pause(
                        &mut right.terminal,
                        &right.output_rx,
                        &mut right.title,
                        right_is_active,
                        foreground,
                        background,
                    ));
                    break;
                }
                row += 1;
            }
        }
        self.resource_action_status = status;
        self.resource_sampled_at = None;
        self.apply_efficiency_policy();
        self.window.request_redraw();
    }

    fn action_shell(&self) -> shell::ShellProfile {
        self.default_shell
            .as_ref()
            .map(|program| shell::ShellProfile::new(program.clone()))
            .unwrap_or_else(shell::detect)
    }

    fn modal_overlay_open(&self) -> bool {
        self.settings_open
            || self.help_panel.is_some()
            || self.palette_open
            || self.command_blocks_open
            || self.resource_panel_open
            || self.history_search_query.is_some()
            || self.search_query.is_some()
            || self.pending_paste.is_some()
            || self.rename_input.is_some()
    }

    fn pointer_in_active_terminal(&self) -> bool {
        let (x, y) = self.cursor_position;
        if y < f64::from(TAB_BAR_HEIGHT) {
            return false;
        }
        let width = self.window.inner_size().width;
        let tab = &self.tabs[self.active_tab];
        let (left, right) = if tab.right.is_some() {
            let split = split_left_width(width, tab.split_ratio);
            if self.active_right_pane {
                (split.saturating_add(SPLIT_GUTTER), width)
            } else {
                (0, split)
            }
        } else {
            (0, width)
        };
        x >= f64::from(left) && x < f64::from(right)
    }

    fn mouse_protocol(&self) -> (MouseProtocolMode, MouseProtocolEncoding) {
        let screen = self.active_terminal().parser.screen();
        (
            screen.mouse_protocol_mode(),
            screen.mouse_protocol_encoding(),
        )
    }

    fn send_mouse_report(&mut self, code: u8, release: bool) -> bool {
        let (mode, encoding) = self.mouse_protocol();
        if mode == MouseProtocolMode::None {
            return false;
        }
        let (col, row) = self.mouse_cell;
        let Some(bytes) = encode_mouse_event(encoding, code, col, row, release) else {
            return false;
        };
        self.write_input(&bytes);
        true
    }

    fn report_mouse_motion(&mut self) {
        if self.dragging_split || self.selecting || self.modifiers.shift_key() {
            return;
        }
        if self.modal_overlay_open() || !self.pointer_in_active_terminal() {
            return;
        }
        let (mode, _) = self.mouse_protocol();
        let code = match (mode, self.mouse_down) {
            (MouseProtocolMode::AnyMotion, button) => button.unwrap_or(3),
            (MouseProtocolMode::ButtonMotion, Some(button)) => button,
            _ => return,
        };
        let bits = mouse_modifier_bits(self.modifiers);
        let _ = self.send_mouse_report(code + 32 + bits, false);
    }

    fn report_mouse_wheel(&mut self, up: bool, notches: usize) -> bool {
        if self.modifiers.shift_key()
            || self.modal_overlay_open()
            || !self.pointer_in_active_terminal()
        {
            return false;
        }
        let (mode, _) = self.mouse_protocol();
        if mode == MouseProtocolMode::None {
            return false;
        }
        let base = if up { 64u8 } else { 65u8 } + mouse_modifier_bits(self.modifiers);
        let mut sent = false;
        for _ in 0..notches.clamp(1, 10) {
            sent |= self.send_mouse_report(base, false);
        }
        sent
    }

    fn handle_palette_key(&mut self, event: &KeyEvent) -> bool {
        if event.state != ElementState::Pressed {
            return true;
        }
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.palette_open = false,
            Key::Named(NamedKey::ArrowUp) => {
                self.palette_selection = self.palette_selection.saturating_sub(1)
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.palette_selection =
                    (self.palette_selection + 1).min(actions::QUICK_ACTIONS.len() - 1)
            }
            Key::Named(NamedKey::Enter) => {
                let action = &actions::QUICK_ACTIONS[self.palette_selection];
                let runner = self.action_shell();
                let args = runner.command_args(action.command_for(runner.kind));
                let result =
                    self.open_tab(Some(runner.program), args, Some(action.title.to_owned()));
                if let Err(err) = result {
                    eprintln!("rusmux: could not start task: {err:#}");
                }
                self.palette_open = false;
            }
            _ => return true,
        }
        self.window.request_redraw();
        true
    }

    fn handle_tab_rename_key(&mut self, event: &KeyEvent) {
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.rename_input = None,
            Key::Named(NamedKey::Enter) => {
                let input = self.rename_input.take().unwrap_or_default();
                self.tabs[self.active_tab].custom_title = normalize_tab_name(&input);
                self.update_window_title();
                self.save_workspace();
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(input) = &mut self.rename_input {
                    input.pop();
                }
            }
            Key::Character(ref text)
                if !self.modifiers.control_key() && !self.modifiers.super_key() =>
            {
                if let Some(input) = &mut self.rename_input {
                    append_sanitized_text(input, text, MAX_TAB_NAME_CHARS);
                }
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    fn pixel_to_cell(&self, x: f64, y: f64) -> (u16, u16) {
        let pane_x = if self.active_right_pane {
            split_left_width(
                self.window.inner_size().width,
                self.tabs[self.active_tab].split_ratio,
            ) + SPLIT_GUTTER
        } else {
            0
        };
        let padding = self.padding();
        let col = ((x.max(0.0) as u32).saturating_sub(pane_x + padding) / self.metric.width.max(1))
            .min(u32::from(self.active_terminal().cols - 1));
        let row = ((y.max(0.0) as u32).saturating_sub(padding + TAB_BAR_HEIGHT)
            / self.metric.height.max(1))
        .min(u32::from(self.active_terminal().rows - 1));
        (row as u16, col as u16)
    }

    fn write_input(&mut self, bytes: &[u8]) {
        if let Err(err) = self
            .active_terminal_mut()
            .writer
            .write_all(bytes)
            .and_then(|_| self.active_terminal_mut().writer.flush())
        {
            eprintln!("rusmux: PTY write failed: {err}");
        }
        let terminal = self.active_terminal_mut();
        terminal.scroll = 0;
        terminal.parser.screen_mut().set_scrollback(0);
    }

    fn send_paste(&mut self, text: &str) {
        let bracketed = self.active_terminal().parser.screen().bracketed_paste();
        let text = sanitize_paste_text(text);
        if bracketed {
            self.write_input(b"\x1b[200~");
        }
        self.write_input(text.as_bytes());
        if bracketed {
            self.write_input(b"\x1b[201~");
        }
    }

    fn key_input(&mut self, event: KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        if self.banner_visible {
            self.banner_visible = false;
            self.window.request_redraw();
        }
        let ctrl = self.modifiers.control_key();
        let super_key = self.modifiers.super_key();
        let command_mod = ctrl || super_key;
        let shift = self.modifiers.shift_key();
        if self.history_search_query.is_some() {
            self.handle_history_search_key(&event);
            return;
        }
        if self.search_query.is_some() {
            self.handle_search_key(&event);
            return;
        }
        if self.pending_paste.is_some() {
            self.handle_paste_confirmation_key(&event);
            return;
        }
        if self.rename_input.is_some() {
            self.handle_tab_rename_key(&event);
            return;
        }
        if self.settings_open {
            self.handle_settings_key(&event);
            return;
        }
        if self.resource_panel_open {
            self.handle_resource_key(&event);
            return;
        }
        if self.command_blocks_open {
            if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                self.command_blocks_open = false;
                self.window.request_redraw();
            }
            return;
        }
        if self.help_panel.is_some() {
            if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                self.help_panel = None;
                self.window.request_redraw();
            }
            return;
        }
        if self.palette_open {
            self.handle_palette_key(&event);
            return;
        }
        if !command_mod && !shift && matches!(event.logical_key, Key::Named(NamedKey::F2)) {
            self.rename_input = Some(self.tab_base_title(self.active_tab));
            self.window.request_redraw();
            return;
        }
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("f"))
        {
            self.search_query = Some(String::new());
            self.search_matches.clear();
            self.search_selection = 0;
            self.search_match_row = None;
            self.search_performed = false;
            self.window.request_redraw();
            return;
        }
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("b"))
        {
            self.command_blocks_open = true;
            self.window.request_redraw();
            return;
        }
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("h"))
        {
            self.open_history_search();
            self.window.request_redraw();
            return;
        }
        if command_mod && matches!(event.logical_key, Key::Character(ref c) if c == ",") {
            self.settings_open = true;
            self.window.request_redraw();
            return;
        }
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("p"))
        {
            self.palette_open = true;
            self.palette_selection = 0;
            self.window.request_redraw();
            return;
        }
        if cfg!(windows)
            && command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("r"))
        {
            self.resource_panel_open = true;
            self.resource_selection = 0;
            self.resource_sampled_at = None;
            self.window.request_redraw();
            return;
        }
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("t"))
        {
            if let Err(err) = self.open_tab(None, Vec::new(), None) {
                eprintln!("rusmux: could not open tab: {err:#}");
            }
            return;
        }
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("d"))
        {
            if let Err(err) = self.split_active_tab() {
                eprintln!("rusmux: could not split tab: {err:#}");
            }
            return;
        }
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("w"))
        {
            self.close_active_tab();
            return;
        }
        // Match kitty's familiar close-tab binding while retaining Ctrl/Cmd+Shift+W.
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("q"))
        {
            self.close_active_tab();
            return;
        }
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("n"))
        {
            if let Err(err) = self.open_window() {
                eprintln!("rusmux: could not open window: {err:#}");
            }
            return;
        }
        if command_mod && matches!(event.logical_key, Key::Named(NamedKey::Tab)) {
            let delta = if shift { self.tabs.len() - 1 } else { 1 };
            self.activate_tab((self.active_tab + delta) % self.tabs.len());
            return;
        }
        if self.modifiers.alt_key()
            && matches!(
                event.logical_key,
                Key::Named(NamedKey::ArrowLeft | NamedKey::ArrowRight)
            )
        {
            self.focus_other_pane();
            return;
        }
        if (ctrl || super_key)
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("c"))
            && self.selection_start.is_some()
            && self.selection_end.is_some()
        {
            self.copy_selection_to_clipboard();
            return;
        }
        if (ctrl || super_key)
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("v"))
            && let Some(text) = self
                .clipboard
                .as_mut()
                .and_then(|clip| clip.get_text().ok())
        {
            if is_multiline_paste(&text) {
                self.pending_paste = Some(text);
                self.window.request_redraw();
            } else {
                self.send_paste(&text);
            }
            return;
        }
        if ctrl
            && !super_key
            && let Key::Character(ch) = &event.logical_key
        {
            let mut chars = ch.chars();
            if let Some(c) = chars.next()
                && c.is_ascii()
                && c.is_ascii_alphabetic()
            {
                self.write_input(&[(c.to_ascii_lowercase() as u8) - b'a' + 1]);
                return;
            }
        }
        if let Key::Named(named) = &event.logical_key
            && let Some(sequence) = cursor_key_bytes(
                named,
                self.active_terminal().parser.screen().application_cursor(),
            )
        {
            self.write_input(sequence);
            return;
        }
        let bytes: &[u8] = match event.logical_key {
            Key::Named(NamedKey::Enter) => b"\r",
            Key::Named(NamedKey::Backspace) => b"\x7f",
            Key::Named(NamedKey::Tab) => b"\t",
            Key::Named(NamedKey::Escape) => b"\x1b",
            Key::Named(NamedKey::Delete) => b"\x1b[3~",
            Key::Named(NamedKey::Insert) => b"\x1b[2~",
            Key::Named(NamedKey::PageUp) => b"\x1b[5~",
            Key::Named(NamedKey::PageDown) => b"\x1b[6~",
            Key::Named(NamedKey::F1) => b"\x1bOP",
            Key::Named(NamedKey::F2) => b"\x1bOQ",
            Key::Named(NamedKey::F3) => b"\x1bOR",
            Key::Named(NamedKey::F4) => b"\x1bOS",
            Key::Character(ref text) if !ctrl && !super_key => {
                self.write_input(text.as_bytes());
                return;
            }
            _ => return,
        };
        self.write_input(bytes);
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        let padding = self.padding();
        for tab in &mut self.tabs {
            if let Some(right) = tab.right.as_mut() {
                let left_size =
                    PhysicalSize::new(split_left_width(size.width, tab.split_ratio), size.height);
                let right_size =
                    PhysicalSize::new(split_right_width(size.width, tab.split_ratio), size.height);
                let (left_cols, left_rows) = grid_size(left_size, self.metric, padding);
                let (right_cols, right_rows) = grid_size(right_size, self.metric, padding);
                resize_terminal(&mut tab.terminal, left_cols, left_rows, left_size);
                resize_terminal(&mut right.terminal, right_cols, right_rows, right_size);
            } else {
                let (cols, rows) = grid_size(size, self.metric, padding);
                resize_terminal(&mut tab.terminal, cols, rows, size);
            }
        }
        self.window.request_redraw();
    }

    fn draw(&mut self) -> Result<()> {
        let frame_started = Instant::now();
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let (resource_lines, resource_total) = if self.resource_panel_open {
            self.refresh_resource_samples();
            self.resource_lines()
        } else {
            (Vec::new(), 0)
        };
        let recent_blocks = if self.command_blocks_open {
            let state = self
                .active_terminal()
                .command_blocks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state
                .blocks
                .iter()
                .rev()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let history_matches = if self.history_search_query.is_some() {
            self.history_matches.clone()
        } else {
            Vec::new()
        };
        let palette_shell = if self.palette_open {
            Some(self.action_shell())
        } else {
            None
        };
        let settings_entries = if self.settings_open {
            self.settings_entries()
        } else {
            Vec::new()
        };
        let padding = self.padding();
        let show_scrollbar = self.settings.show_scrollbar;
        let cursor_shape = self.settings.cursor_shape;
        let banner_visible = self.banner_visible && !self.modal_overlay_open();
        let tab_names = self.tab_display_names();
        let tab_label_chars =
            ((TAB_WIDTH.saturating_sub(24)) / self.metric.width.max(1)).max(1) as usize;
        let pixel_count = (size.width as usize)
            .checked_mul(size.height as usize)
            .context("window framebuffer dimensions overflow")?;
        let frame_bytes = pixel_count
            .checked_mul(std::mem::size_of::<u32>())
            .context("window framebuffer byte size overflow")?;
        if frame_bytes > MAX_FRAMEBUFFER_BYTES {
            bail!("window framebuffer exceeds the 256 MiB safety limit");
        }
        let visible_start = self.first_visible_tab(size.width);
        let visible_count = (size
            .width
            .saturating_sub(MENU_BAR_WIDTH + TAB_CONTROLS_WIDTH)
            / TAB_WIDTH)
            .max(1) as usize;
        self.framebuffer.resize(pixel_count, 0);
        let buffer = &mut self.framebuffer;
        let (background, foreground, accent) = self.settings.colors();
        buffer.fill(background);
        fill_rect(
            buffer,
            size.width,
            size.height,
            0,
            0,
            size.width,
            TAB_BAR_HEIGHT,
            0x0018_1A24,
        );
        for (index, name) in tab_names
            .iter()
            .enumerate()
            .skip(visible_start)
            .take(visible_count)
        {
            let x = MENU_BAR_WIDTH + (index - visible_start) as u32 * TAB_WIDTH;
            let tab_bg = if index == self.active_tab {
                0x0024_2734
            } else {
                0x0018_1A24
            };
            fill_rect(
                buffer,
                size.width,
                size.height,
                x,
                0,
                TAB_WIDTH.saturating_sub(2),
                TAB_BAR_HEIGHT,
                tab_bg,
            );
            let label: String = name.chars().take(tab_label_chars).collect();
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                x + 12,
                7,
                &label,
                self.metric,
                f32::from(self.settings.font_size),
                if index == self.active_tab {
                    foreground
                } else {
                    0x008F_93A2
                },
            );
            if index == self.active_tab {
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    x,
                    TAB_BAR_HEIGHT - 2,
                    TAB_WIDTH.saturating_sub(2),
                    2,
                    accent,
                );
            }
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                x + TAB_WIDTH - 25,
                7,
                "×",
                self.metric,
                f32::from(self.settings.font_size),
                if index == self.active_tab {
                    foreground
                } else {
                    0x008F_93A2
                },
            );
        }
        let menu_titles = ["Session", "Actions", "Edit", "View", "Help"];
        for (index, title) in menu_titles.iter().enumerate() {
            let x = index as u32 * 60;
            if self.open_menu == Some(index) {
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    x,
                    0,
                    60,
                    TAB_BAR_HEIGHT,
                    0x0024_2734,
                );
            }
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                x + 5,
                9,
                title,
                self.metric,
                f32::from(self.settings.font_size).min(13.0),
                foreground,
            );
        }
        fill_rect(
            buffer,
            size.width,
            size.height,
            size.width.saturating_sub(80),
            5,
            42,
            TAB_BAR_HEIGHT.saturating_sub(10),
            0x0024_2734,
        );
        draw_text(
            &self.font,
            &mut self.scale_context,
            &mut self.glyph_cache,
            buffer,
            size.width,
            size.height,
            size.width.saturating_sub(72),
            7,
            self.renderer.status_label(),
            self.metric,
            f32::from(self.settings.font_size),
            0x008F_93A2,
        );
        draw_text(
            &self.font,
            &mut self.scale_context,
            &mut self.glyph_cache,
            buffer,
            size.width,
            size.height,
            size.width.saturating_sub(26),
            7,
            "+",
            self.metric,
            f32::from(self.settings.font_size),
            foreground,
        );
        let tab = &self.tabs[self.active_tab];
        let (left_origin, pane_width) = if tab.right.is_some() {
            (0, split_left_width(size.width, tab.split_ratio))
        } else {
            (0, size.width)
        };
        draw_terminal_pane(
            buffer,
            size,
            &self.font,
            &mut self.scale_context,
            &mut self.shape_context,
            &mut self.glyph_cache,
            &tab.terminal,
            tab.terminal.graphics.placements(),
            left_origin,
            pane_width,
            self.metric,
            foreground,
            background,
            accent,
            effective_high_contrast(self.settings.high_contrast, self.system_high_contrast),
            if self.active_right_pane {
                None
            } else {
                self.selection_start.zip(self.selection_end)
            },
            if self.active_right_pane {
                None
            } else {
                self.search_match_row
            },
            f32::from(self.settings.font_size),
            padding,
            cursor_shape,
        );
        if show_scrollbar {
            draw_scrollbar(
                buffer,
                size,
                &tab.terminal,
                left_origin,
                pane_width,
                accent,
                padding,
            );
        }
        if let Some(right) = &tab.right {
            let right_origin = pane_width + SPLIT_GUTTER;
            fill_rect(
                buffer,
                size.width,
                size.height,
                pane_width,
                TAB_BAR_HEIGHT,
                SPLIT_GUTTER,
                size.height.saturating_sub(TAB_BAR_HEIGHT),
                accent,
            );
            draw_terminal_pane(
                buffer,
                size,
                &self.font,
                &mut self.scale_context,
                &mut self.shape_context,
                &mut self.glyph_cache,
                &right.terminal,
                right.terminal.graphics.placements(),
                right_origin,
                split_right_width(size.width, tab.split_ratio),
                self.metric,
                foreground,
                background,
                accent,
                effective_high_contrast(self.settings.high_contrast, self.system_high_contrast),
                if self.active_right_pane {
                    self.selection_start.zip(self.selection_end)
                } else {
                    None
                },
                if self.active_right_pane {
                    self.search_match_row
                } else {
                    None
                },
                f32::from(self.settings.font_size),
                padding,
                cursor_shape,
            );
            if show_scrollbar {
                draw_scrollbar(
                    buffer,
                    size,
                    &right.terminal,
                    right_origin,
                    split_right_width(size.width, tab.split_ratio),
                    accent,
                    padding,
                );
            }
        }
        if banner_visible {
            draw_banner(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size,
                &self.banner,
                self.settings.local_history_enabled,
                padding,
                self.metric,
                f32::from(self.settings.font_size),
            );
        }
        if let Some(menu) = self.open_menu {
            let labels: [&[&str]; 5] = [
                &["New Tab", "Close Tab", "New Window", "Quit"],
                &["Split Pane", "Command Palette", "Session History"],
                &["Copy", "Paste", "Find in Scrollback"],
                &["Settings", "Resource Monitor", "Toggle Banner"],
                &["Keyboard Shortcuts", "Command Blocks", "About Rusmux"],
            ];
            let x = menu as u32 * 60;
            let width = 190;
            let height = labels[menu].len() as u32 * 28;
            fill_rect(
                buffer,
                size.width,
                size.height,
                x,
                TAB_BAR_HEIGHT,
                width,
                height,
                0x0010_1622,
            );
            fill_rect(
                buffer,
                size.width,
                size.height,
                x,
                TAB_BAR_HEIGHT,
                width,
                1,
                accent,
            );
            for (row, label) in labels[menu].iter().enumerate() {
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    x + 12,
                    TAB_BAR_HEIGHT + row as u32 * 28 + 7,
                    label,
                    self.metric,
                    f32::from(self.settings.font_size),
                    foreground,
                );
            }
        }
        if let Some(panel) = self.help_panel {
            let (title, lines): (&str, &[&str]) = if panel == 0 {
                (
                    "Keyboard Shortcuts",
                    &[
                        "Ctrl/Cmd+Shift+T  New tab",
                        "Ctrl/Cmd+Shift+Q  Close tab",
                        "Ctrl/Cmd+Shift+D  Split pane",
                        "Ctrl/Cmd+Tab      Next tab",
                        "F2                Rename tab",
                        "Ctrl/Cmd+Shift+F  Search scrollback",
                        "Ctrl/Cmd+Shift+P  Command palette",
                        "Escape            Close this panel",
                    ],
                )
            } else {
                (
                    "About Rusmux",
                    &[
                        "Rusmux terminal emulator",
                        "Built with Rust",
                        "Keyboard driven, tabbed terminal",
                        "Escape closes this panel",
                    ],
                )
            };
            let x = 32;
            let y = TAB_BAR_HEIGHT + 24;
            let panel_width = size.width.saturating_sub(64).min(520);
            let panel_height = 54 + lines.len() as u32 * 25;
            fill_rect(
                buffer,
                size.width,
                size.height,
                x,
                y,
                panel_width,
                panel_height,
                0x0010_1622,
            );
            fill_rect(
                buffer,
                size.width,
                size.height,
                x,
                y,
                panel_width,
                2,
                accent,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                x + 16,
                y + 13,
                title,
                self.metric,
                f32::from(self.settings.font_size) + 2.0,
                foreground,
            );
            for (row, line) in lines.iter().enumerate() {
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    x + 16,
                    y + 42 + row as u32 * 25,
                    line,
                    self.metric,
                    f32::from(self.settings.font_size),
                    foreground,
                );
            }
        }
        if self.settings_open {
            const PANEL_BG: u32 = 0x0010_1622;
            const PANEL_BORDER: u32 = 0x001F_3A4A;
            const PANEL_ACCENT: u32 = 0x0038_E8C8;
            const PANEL_TEXT: u32 = 0x00E2_E7F0;
            const PANEL_LABEL: u32 = 0x00C3_CAD6;
            const PANEL_MUTED: u32 = 0x0091_9AB0;
            const PANEL_SELECTED: u32 = 0x001D_3345;
            let panel_x = 28;
            let panel_y = TAB_BAR_HEIGHT + 12;
            let panel_w = size.width.saturating_sub(panel_x * 2);
            let panel_h = size.height.saturating_sub(panel_y + 12).max(160);
            let font_size = f32::from(self.settings.font_size);
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y,
                panel_w,
                panel_h,
                PANEL_BG,
            );
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y,
                panel_w,
                panel_h.min(2),
                PANEL_ACCENT,
            );
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y,
                2,
                panel_h,
                PANEL_ACCENT,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 24,
                panel_y + 12,
                "Preferences // RusmuX",
                self.metric,
                font_size,
                PANEL_ACCENT,
            );
            let title_chars = "Preferences // RusmuX".chars().count() as u32;
            let subtitle = "Kitty-style window and terminal options";
            let subtitle_x = panel_x + 24 + title_chars * self.metric.width + 26;
            let subtitle_room = panel_x + panel_w.saturating_sub(96);
            if subtitle_room > subtitle_x + self.metric.width * 8 {
                let subtitle_chars =
                    ((subtitle_room - subtitle_x) / self.metric.width.max(1)) as usize;
                let subtitle: String = subtitle.chars().take(subtitle_chars).collect();
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    subtitle_x,
                    panel_y + 12,
                    &subtitle,
                    self.metric,
                    font_size,
                    PANEL_MUTED,
                );
            }
            if panel_w > 140 {
                let swatches = [background, foreground, accent];
                let swatch_x = panel_x + panel_w - 82;
                for (index, color) in swatches.into_iter().enumerate() {
                    let x = swatch_x + index as u32 * 20;
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        x,
                        panel_y + 13,
                        16,
                        16,
                        PANEL_BORDER,
                    );
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        x + 1,
                        panel_y + 14,
                        14,
                        14,
                        color,
                    );
                }
            }
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x + 20,
                panel_y + 40,
                panel_w.saturating_sub(40),
                1,
                PANEL_BORDER,
            );
            let header_h = 48;
            let footer_h = 36;
            let list_top = panel_y + header_h;
            let row_height = (self.metric.height + 4).max(24);
            let list_height = panel_h.saturating_sub(header_h + footer_h);
            let visible_rows = (list_height / row_height).max(1) as usize;
            let selected_index = self
                .settings_selection
                .min(settings_entries.len().saturating_sub(1));
            let mut lines: Vec<(bool, usize, &str, &str)> = Vec::new();
            let mut last_section = "";
            for (index, (id, label, value)) in settings_entries.iter().enumerate() {
                let section = id.section();
                if section != last_section {
                    lines.push((true, 0, section, ""));
                    last_section = section;
                }
                lines.push((false, index, label, value.as_str()));
            }
            let selected_line = lines
                .iter()
                .position(|&(is_header, index, _, _)| !is_header && index == selected_index)
                .unwrap_or(0);
            let max_first = lines.len().saturating_sub(visible_rows);
            let first_line = if selected_line >= visible_rows {
                (selected_line + 1 - visible_rows).min(max_first)
            } else {
                0
            };
            let value_offset = (panel_w * 52 / 100)
                .max(240)
                .min(panel_w.saturating_sub(120));
            let max_value_chars =
                ((panel_w.saturating_sub(value_offset + 26)) / self.metric.width.max(1)) as usize;
            for (row, &(is_header, index, label, value)) in
                lines.iter().enumerate().skip(first_line).take(visible_rows)
            {
                let y = list_top + (row - first_line) as u32 * row_height;
                if is_header {
                    let heading = format!("// {label}");
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        panel_x + 16,
                        y - 2,
                        panel_w.saturating_sub(32),
                        row_height - 2,
                        0x0014_202E,
                    );
                    draw_text(
                        &self.font,
                        &mut self.scale_context,
                        &mut self.glyph_cache,
                        buffer,
                        size.width,
                        size.height,
                        panel_x + 24,
                        y + 2,
                        &heading,
                        self.metric,
                        font_size,
                        PANEL_ACCENT,
                    );
                    continue;
                }
                if index == selected_index {
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        panel_x + 12,
                        y - 2,
                        panel_w.saturating_sub(24),
                        row_height - 2,
                        PANEL_SELECTED,
                    );
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        panel_x + 12,
                        y - 2,
                        3,
                        row_height - 2,
                        PANEL_ACCENT,
                    );
                }
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    panel_x + 24,
                    y,
                    label,
                    self.metric,
                    font_size,
                    if index == selected_index {
                        PANEL_TEXT
                    } else {
                        PANEL_LABEL
                    },
                );
                let value: String = value.chars().take(max_value_chars).collect();
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    panel_x + value_offset,
                    y,
                    &value,
                    self.metric,
                    font_size,
                    if index == selected_index {
                        PANEL_ACCENT
                    } else {
                        PANEL_MUTED
                    },
                );
            }
            if lines.len() > visible_rows {
                let track_x = panel_x + panel_w.saturating_sub(8);
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    track_x,
                    list_top,
                    3,
                    list_height,
                    0x001B_2A3A,
                );
                let thumb_h = ((visible_rows as u32 * list_height) / lines.len() as u32).max(18);
                let scroll_range = list_height.saturating_sub(thumb_h);
                let denominator = lines.len().saturating_sub(visible_rows).max(1) as u32;
                let thumb_y = list_top + scroll_range * first_line as u32 / denominator;
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    track_x,
                    thumb_y,
                    3,
                    thumb_h,
                    PANEL_ACCENT,
                );
            }
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x + 20,
                panel_y + panel_h.saturating_sub(footer_h),
                panel_w.saturating_sub(40),
                1,
                PANEL_BORDER,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 24,
                panel_y + panel_h.saturating_sub(footer_h) + 10,
                "Up/Down select   Left/Right change   Enter action   Esc close",
                self.metric,
                font_size,
                PANEL_ACCENT,
            );
        } else if self.palette_open {
            let panel_x = size.width / 10;
            let panel_y = size.height / 8;
            let panel_w = size.width.saturating_sub(panel_x * 2);
            let runner = palette_shell
                .as_ref()
                .expect("palette shell is detected while the palette is open");
            let panel_h = 110 + actions::QUICK_ACTIONS.len() as u32 * 44;
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y,
                panel_w,
                panel_h,
                0x0024_2734,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 18,
                panel_y + 14,
                "Quick actions - local developer and security checks",
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
            let max_chars = (panel_w.saturating_sub(36) / self.metric.width.max(1)) as usize;
            let runner_line = format!("{} · {}", shell::platform_label(), runner.display_name());
            let runner_line: String = runner_line.chars().take(max_chars).collect();
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 18,
                panel_y + 33,
                &runner_line,
                self.metric,
                f32::from(self.settings.font_size),
                0x00A6_A9B6,
            );
            for (index, action) in actions::QUICK_ACTIONS.iter().enumerate() {
                let y = panel_y + 68 + index as u32 * 44;
                if index == self.palette_selection {
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        panel_x + 8,
                        y - 4,
                        panel_w.saturating_sub(16),
                        40,
                        0x0032_3544,
                    );
                }
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    panel_x + 18,
                    y,
                    action.title,
                    self.metric,
                    f32::from(self.settings.font_size),
                    foreground,
                );
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    panel_x + 18,
                    y + 17,
                    action.command_for(runner.kind),
                    self.metric,
                    f32::from(self.settings.font_size),
                    0x00A6_A9B6,
                );
            }
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 18,
                panel_y + panel_h - 24,
                "Up/Down select  Enter run in a new tab  Esc close",
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
        } else if self.resource_panel_open {
            let panel_x = size.width / 8;
            let panel_y = size.height / 10;
            let panel_w = size.width.saturating_sub(panel_x * 2);
            let panel_h = size.height.saturating_sub(panel_y * 2);
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y,
                panel_w,
                panel_h,
                0x0024_2734,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 18,
                panel_y + 14,
                "Resource budget — direct shell process working sets",
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
            let startup_elapsed = self
                .first_frame_elapsed
                .unwrap_or_else(|| self.started_at.elapsed());
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 18,
                panel_y + 38,
                &format!(
                    "Startup to first frame: {:.0} ms",
                    startup_elapsed.as_secs_f64() * 1000.0
                ),
                self.metric,
                f32::from(self.settings.font_size),
                foreground,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 18,
                panel_y + 60,
                &format!(
                    "Sum of sampled working sets (shared pages may count twice): {:.1} MiB",
                    resource_total as f64 / 1_048_576.0
                ),
                self.metric,
                f32::from(self.settings.font_size),
                foreground,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 18,
                panel_y + 82,
                self.resource_action_status.as_deref().unwrap_or(
                    "Select a background tab or pane and press P to pause/resume output",
                ),
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
            let footer_y = panel_y + panel_h.saturating_sub(28);
            let visible_rows = (panel_h.saturating_sub(140) / 22).max(1) as usize;
            let first_row = self
                .resource_selection
                .saturating_sub(visible_rows.saturating_sub(1));
            for (row, (index, line)) in resource_lines
                .iter()
                .enumerate()
                .skip(first_row)
                .take(visible_rows)
                .enumerate()
            {
                let y = panel_y + 110 + row as u32 * 22;
                if index == self.resource_selection {
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        panel_x + 8,
                        y - 3,
                        panel_w.saturating_sub(16),
                        20,
                        0x0032_3544,
                    );
                }
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    panel_x + 18,
                    y,
                    line,
                    self.metric,
                    f32::from(self.settings.font_size),
                    foreground,
                );
            }
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 18,
                footer_y,
                "Up/Down or PageUp/PageDown navigate  P pause/resume  Esc close  1s refresh",
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
        }
        if let Some(input) = &self.rename_input {
            let panel_width = size.width.saturating_sub(32).min(420);
            let panel_x = size.width.saturating_sub(panel_width) / 2;
            let panel_y = size.height / 2;
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y.saturating_sub(48),
                panel_width,
                96,
                0x0024_2734,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y.saturating_sub(32),
                &format!("Rename tab: {input}"),
                self.metric,
                f32::from(self.settings.font_size),
                foreground,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y + 8,
                "Enter save  Esc cancel",
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
        }
        if let Some(text) = &self.pending_paste {
            let panel_width = size.width.saturating_sub(32).min(520);
            let panel_x = size.width.saturating_sub(panel_width) / 2;
            let panel_y = size.height / 2;
            let preview = sanitize_window_title(text.lines().next().unwrap_or_default());
            let preview: String = preview.chars().take(48).collect();
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y.saturating_sub(48),
                panel_width,
                96,
                0x0024_2734,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y.saturating_sub(32),
                &format!("Paste {} lines into the shell?", paste_line_count(text)),
                self.metric,
                f32::from(self.settings.font_size),
                foreground,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y.saturating_sub(8),
                &format!("Preview: {preview}"),
                self.metric,
                f32::from(self.settings.font_size),
                foreground,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y + 16,
                "Enter paste  Esc cancel",
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
        }
        if let Some(query) = &self.search_query {
            let panel_width = size.width.saturating_sub(32).min(520);
            let panel_x = size.width.saturating_sub(panel_width) / 2;
            let panel_y = size.height / 2;
            let status = if query.is_empty() {
                "Type a search and press Enter"
            } else if !self.search_performed {
                "Enter search  Esc close"
            } else if self.search_matches.is_empty() {
                "No matches"
            } else {
                "Enter next match  Esc close"
            };
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y.saturating_sub(40),
                panel_width,
                80,
                0x0024_2734,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y.saturating_sub(24),
                &format!("Find: {query}"),
                self.metric,
                f32::from(self.settings.font_size),
                foreground,
            );
            let status = if !self.search_matches.is_empty() {
                let count = if self.search_matches.len() == MAX_SEARCH_MATCHES {
                    format!("{MAX_SEARCH_MATCHES}+ matches")
                } else {
                    format!("{} matches", self.search_matches.len())
                };
                format!("{count} · {status}")
            } else {
                status.to_owned()
            };
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y + 8,
                &status,
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
        }
        if self.command_blocks_open {
            let panel_width = size.width.saturating_sub(32).min(760);
            let panel_x = size.width.saturating_sub(panel_width) / 2;
            let panel_y = size.height / 2;
            let panel_height = 96 + recent_blocks.len() as u32 * 24;
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y.saturating_sub(panel_height / 2),
                panel_width,
                panel_height,
                0x0024_2734,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y.saturating_sub(panel_height / 2).saturating_add(12),
                "Recent command blocks",
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y.saturating_sub(panel_height / 2).saturating_add(34),
                if recent_blocks.is_empty() {
                    "No blocks yet; shell integration must emit OSC 133"
                } else {
                    "Exit status · duration · command"
                },
                self.metric,
                f32::from(self.settings.font_size),
                foreground,
            );
            let max_chars = (panel_width.saturating_sub(32) / self.metric.width.max(1)) as usize;
            for (index, block) in recent_blocks.iter().enumerate() {
                let status = block
                    .exit_code
                    .map_or_else(|| "?".to_owned(), |code| code.to_string());
                let line = format!(
                    "{status:>3}  {:>6} ms  {}",
                    block.duration_ms, block.command
                );
                let line: String = line.chars().take(max_chars).collect();
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    panel_x + 16,
                    panel_y.saturating_sub(panel_height / 2) + 60 + index as u32 * 24,
                    &line,
                    self.metric,
                    f32::from(self.settings.font_size),
                    match block.exit_code {
                        Some(0) => 0x004A_C97A,
                        Some(_) => 0x00F3_8B8B,
                        None => 0x008F_93A2,
                    },
                );
            }
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_y.saturating_sub(panel_height / 2) + panel_height - 24,
                "OSC 133 shell markers required · Esc closes",
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
        }
        if let Some(query) = &self.history_search_query {
            let panel_width = size.width.saturating_sub(32).min(860);
            let panel_x = size.width.saturating_sub(panel_width) / 2;
            let panel_y = size.height / 2;
            let panel_height = 338;
            let panel_top = panel_y.saturating_sub(panel_height / 2);
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_top,
                panel_width,
                panel_height,
                0x0024_2734,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_top + 12,
                &format!("Session search: {query}"),
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
            let status = if self.settings.local_history_enabled {
                "Local history capture is on"
            } else {
                "Capture is off; enable it in preferences to save future commands"
            };
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_top + 34,
                status,
                self.metric,
                f32::from(self.settings.font_size),
                foreground,
            );
            let first = self.history_selection.saturating_sub(5);
            let max_chars = (panel_width.saturating_sub(32) / self.metric.width.max(1)) as usize;
            for (index, entry) in history_matches.iter().enumerate().skip(first).take(6) {
                let row_y = panel_top + 62 + (index - first) as u32 * 40;
                if index == self.history_selection {
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        panel_x + 8,
                        row_y - 4,
                        panel_width.saturating_sub(16),
                        36,
                        0x0032_3544,
                    );
                }
                let status = entry
                    .exit_code
                    .map_or_else(|| "?".to_owned(), |code| code.to_string());
                let line = format!(
                    "{}  exit {status}  {} ms  {}",
                    history_age(entry.timestamp),
                    entry.duration_ms,
                    entry.command
                );
                let line: String = line.chars().take(max_chars).collect();
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    panel_x + 16,
                    row_y,
                    &line,
                    self.metric,
                    f32::from(self.settings.font_size),
                    foreground,
                );
                if let Some(output) = entry.output.lines().next().filter(|line| !line.is_empty()) {
                    let output: String = output.chars().take(max_chars).collect();
                    draw_text(
                        &self.font,
                        &mut self.scale_context,
                        &mut self.glyph_cache,
                        buffer,
                        size.width,
                        size.height,
                        panel_x + 28,
                        row_y + 17,
                        &output,
                        self.metric,
                        f32::from(self.settings.font_size),
                        0x00A6_A9B6,
                    );
                }
            }
            let footer = format!(
                "{} saved matches · Ctrl+Shift+Delete clears history · Esc closes",
                history_matches.len()
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 16,
                panel_top + panel_height - 24,
                &footer,
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
        }
        let composition_time = frame_started.elapsed();
        self.renderer.present(buffer, size.width, size.height)?;
        if self.render_profile_enabled {
            self.render_profile_frames += 1;
            self.render_profile_samples
                .push_back((composition_time, frame_started.elapsed()));
            if self.render_profile_samples.len() > 120 {
                self.render_profile_samples.pop_front();
            }
            if self.render_profile_frames.is_multiple_of(120) {
                let mut composition: Vec<Duration> = self
                    .render_profile_samples
                    .iter()
                    .map(|(composition, _)| *composition)
                    .collect();
                let mut total: Vec<Duration> = self
                    .render_profile_samples
                    .iter()
                    .map(|(_, total)| *total)
                    .collect();
                composition.sort_unstable();
                total.sort_unstable();
                eprintln!(
                    "rusmux: render profile last {} frames: compose p50={:.2}ms p95={:.2}ms; compose+present p50={:.2}ms p95={:.2}ms",
                    composition.len(),
                    percentile_ms(&composition, 50),
                    percentile_ms(&composition, 95),
                    percentile_ms(&total, 50),
                    percentile_ms(&total, 95),
                );
            }
        }
        if self.first_frame_elapsed.is_none() {
            self.first_frame_elapsed = Some(self.started_at.elapsed());
        }
        Ok(())
    }
}

fn terminal_directory(terminal: &Terminal) -> Option<PathBuf> {
    terminal
        .directory
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn percentile_ms(sorted_samples: &[Duration], percentile: usize) -> f64 {
    if sorted_samples.is_empty() {
        return 0.0;
    }
    let index = ((sorted_samples.len() * percentile).div_ceil(100))
        .saturating_sub(1)
        .min(sorted_samples.len() - 1);
    sorted_samples[index].as_secs_f64() * 1_000.0
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let current_chars = current.chars().count();
        let word_chars = word.chars().count();
        if current_chars > 0 && current_chars + 1 + word_chars > width {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

#[allow(clippy::too_many_arguments)]
fn draw_banner(
    font: &[FontFace],
    scale_context: &mut ScaleContext,
    glyph_cache: &mut HashMap<GlyphKey, CachedGlyph>,
    buffer: &mut [u32],
    size: PhysicalSize<u32>,
    session: &banner::SessionBanner,
    local_history: bool,
    padding: u32,
    metric: CellMetric,
    font_size: f32,
) {
    const BANNER_BG: u32 = 0x0008_0F16;
    const BANNER_BORDER: u32 = 0x0018_4650;
    const BANNER_CYAN: u32 = 0x0046_F2D0;
    const BANNER_GREEN: u32 = 0x007A_FFA8;
    const BANNER_TEXT: u32 = 0x00E0_F2EC;
    const BANNER_MUTED: u32 = 0x0080_A8A4;
    const BANNER_AMBER: u32 = 0x00FF_D166;

    let content_top = TAB_BAR_HEIGHT + padding;
    let avail_w = size.width.saturating_sub(padding.saturating_mul(2));
    let avail_h = size
        .height
        .saturating_sub(content_top.saturating_add(padding));
    let desired_h = metric.height.saturating_add(3).saturating_mul(17) + 24;
    let panel_w = avail_w.saturating_sub(16).min(980);
    let panel_h = avail_h.saturating_sub(12).min(desired_h);
    if panel_w < 320 || panel_h < 150 {
        return;
    }
    let panel_x = padding + avail_w.saturating_sub(panel_w) / 2;
    let panel_y = content_top + 6;
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel_x,
        panel_y,
        panel_w,
        panel_h,
        BANNER_BG,
    );
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel_x,
        panel_y,
        panel_w,
        1,
        BANNER_BORDER,
    );
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel_x,
        panel_y + panel_h.saturating_sub(1),
        panel_w,
        1,
        BANNER_BORDER,
    );
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel_x,
        panel_y,
        1,
        panel_h,
        BANNER_BORDER,
    );
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel_x + panel_w.saturating_sub(1),
        panel_y,
        1,
        panel_h,
        BANNER_BORDER,
    );
    let corner = 56.min(panel_w / 4);
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel_x,
        panel_y,
        corner,
        2,
        BANNER_CYAN,
    );
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel_x + panel_w.saturating_sub(corner),
        panel_y + panel_h.saturating_sub(2),
        corner,
        2,
        BANNER_CYAN,
    );
    let title = format!("{} - v{}", banner::BANNER_TITLE, env!("CARGO_PKG_VERSION"));
    draw_text(
        font,
        scale_context,
        glyph_cache,
        buffer,
        size.width,
        size.height,
        panel_x + 22,
        panel_y + 12,
        &title,
        metric,
        font_size,
        BANNER_CYAN,
    );
    let panel_chars = (panel_w.saturating_sub(44) / metric.width.max(1)) as usize;
    let status = "LOCAL SESSION";
    let title_chars = title.chars().count();
    let status_chars = status.chars().count();
    if panel_chars > title_chars + status_chars + 4 {
        let status_x = panel_x + panel_w - 22 - (status_chars as u32) * metric.width;
        draw_text(
            font,
            scale_context,
            glyph_cache,
            buffer,
            size.width,
            size.height,
            status_x,
            panel_y + 12,
            status,
            metric,
            font_size,
            BANNER_GREEN,
        );
    }
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel_x + 20,
        panel_y + 36,
        panel_w.saturating_sub(40),
        1,
        BANNER_BORDER,
    );
    let content_y = panel_y + 48;
    let footer_y = panel_y + panel_h.saturating_sub(28);
    let content_bottom = footer_y.saturating_sub(8);
    let max_info_rows = (content_bottom.saturating_sub(content_y) / metric.height.max(1)) as usize;
    let side_by_side = panel_w >= 720;
    let art_cols = session
        .art
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0) as u32;
    let (art_x, info_x, info_w) = if side_by_side {
        let art_x = panel_x + 24;
        let info_x = art_x + art_cols * metric.width + 26;
        (
            Some(art_x),
            info_x,
            (panel_x + panel_w.saturating_sub(20)).saturating_sub(info_x),
        )
    } else {
        (None, panel_x + 24, panel_w.saturating_sub(48))
    };
    if let Some(art_x) = art_x {
        let art_rows = max_info_rows.min(session.art.len());
        for (index, line) in session.art.iter().take(art_rows).enumerate() {
            let color = if index + 2 >= session.art.len() {
                BANNER_MUTED
            } else if index % 2 == 0 {
                BANNER_CYAN
            } else {
                BANNER_GREEN
            };
            draw_text(
                font,
                scale_context,
                glyph_cache,
                buffer,
                size.width,
                size.height,
                art_x,
                content_y + index as u32 * metric.height,
                line,
                metric,
                font_size,
                color,
            );
        }
    }
    let info_chars = (info_w / metric.width.max(1)).max(12) as usize;
    let mut info: Vec<(String, u32)> = Vec::new();
    let field = |label: &str, value: &str| format!("{label:<9}: {value}");
    info.push((field("operator", &session.username), BANNER_TEXT));
    info.push((field("machine", &session.machine), BANNER_TEXT));
    info.push((field("platform", &session.platform), BANNER_TEXT));
    info.push((field("shell", &session.shell), BANNER_TEXT));
    info.push((String::new(), BANNER_MUTED));
    for (index, line) in wrap_text(session.wish, info_chars.saturating_sub(3))
        .into_iter()
        .enumerate()
    {
        let prefix = if index == 0 { ">> " } else { "   " };
        info.push((format!("{prefix}{line}"), BANNER_GREEN));
    }
    info.push((String::new(), BANNER_MUTED));
    info.push(("channel  : local PTY - no cloud relay".into(), BANNER_MUTED));
    info.push(("telemetry: none built in".into(), BANNER_MUTED));
    info.push((
        format!(
            "history  : {} (local, opt-in)",
            if local_history { "ON" } else { "OFF" }
        ),
        BANNER_MUTED,
    ));
    for (index, line) in wrap_text(session.tip, info_chars.saturating_sub(11))
        .into_iter()
        .enumerate()
    {
        let prefix = if index == 0 {
            "tip      : "
        } else {
            "           "
        };
        info.push((format!("{prefix}{line}"), BANNER_AMBER));
    }
    for (row, (line, color)) in info.iter().take(max_info_rows).enumerate() {
        let line: String = line.chars().take(info_chars).collect();
        draw_text(
            font,
            scale_context,
            glyph_cache,
            buffer,
            size.width,
            size.height,
            info_x,
            content_y + row as u32 * metric.height,
            &line,
            metric,
            font_size,
            *color,
        );
    }
    let footer = "> press any key to start session  //  banner uses local identity only";
    let footer_chars = (panel_w.saturating_sub(44) / metric.width.max(1)) as usize;
    let footer: String = footer.chars().take(footer_chars).collect();
    draw_text(
        font,
        scale_context,
        glyph_cache,
        buffer,
        size.width,
        size.height,
        panel_x + 22,
        footer_y,
        &footer,
        metric,
        font_size,
        BANNER_CYAN,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_terminal_pane(
    buffer: &mut [u32],
    size: PhysicalSize<u32>,
    font: &[FontFace],
    scale_context: &mut ScaleContext,
    shape_context: &mut ShapeContext,
    glyph_cache: &mut HashMap<GlyphKey, CachedGlyph>,
    terminal: &Terminal,
    images: &[graphics::ImagePlacement],
    pane_origin_x: u32,
    pane_width: u32,
    metric: CellMetric,
    foreground: u32,
    background: u32,
    accent: u32,
    high_contrast: bool,
    selection: Option<((u16, u16), (u16, u16))>,
    search_match: Option<usize>,
    font_size: f32,
    padding: u32,
    default_cursor: settings::CursorShape,
) {
    let screen = terminal.parser.screen();
    let link_state = terminal.links.lock().unwrap_or_else(|e| e.into_inner());
    let command_state = terminal
        .command_blocks
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let search_visible_start = screen
        .scrollback_len()
        .saturating_sub(terminal.scroll as usize);
    let link_visible_start = link_state
        .line_offset
        .saturating_sub(terminal.scroll as u64);
    let link_ranges = visible_hyperlink_ranges(
        &link_state.spans,
        link_visible_start,
        terminal.rows,
        terminal.cols,
    );
    let highlighted_row = search_match
        .and_then(|line| line.checked_sub(search_visible_start))
        .filter(|row| *row < usize::from(terminal.rows))
        .map(|row| row as u16);
    for row in 0..terminal.rows {
        let y = padding + TAB_BAR_HEIGHT + u32::from(row) * metric.height;
        let style_for = |cell: &vt100::Cell, col: u16| -> (u32, u32, bool, bool) {
            let (mut fg, mut bg) = if high_contrast {
                (0x00FF_FFFF, 0x0000_0000)
            } else {
                cell_colors_with_defaults(cell.fgcolor(), cell.bgcolor(), foreground, background)
            };
            if cell.inverse() {
                std::mem::swap(&mut fg, &mut bg);
            }
            let is_link = link_ranges[usize::from(row)]
                .iter()
                .any(|(start, end)| col >= *start && col < *end);
            if is_link {
                fg = if high_contrast { 0x00FF_FF00 } else { accent };
            }
            if let Some((start, end)) = selection {
                let (a, b) = if start <= end {
                    (start, end)
                } else {
                    (end, start)
                };
                if (row, col) >= a && (row, col) <= b {
                    if high_contrast {
                        fg = 0x0000_0000;
                        bg = 0x0000_FFFF;
                    } else {
                        std::mem::swap(&mut fg, &mut bg);
                    }
                }
            }
            if highlighted_row == Some(row) {
                bg = if high_contrast {
                    0x0000_0080
                } else {
                    0x0045_4A5C
                };
                if high_contrast {
                    fg = 0x00FF_FFFF;
                }
            }
            (fg, bg, is_link, cell.underline())
        };
        let mut col = 0u16;
        while col < terminal.cols {
            let Some(cell) = screen.cell(row, col) else {
                col += 1;
                continue;
            };
            if cell.is_wide_continuation() {
                col += 1;
                continue;
            }
            let x = pane_origin_x + padding + u32::from(col) * metric.width;
            if x >= pane_origin_x.saturating_add(pane_width) {
                col += 1;
                continue;
            }
            let (fg, bg, is_link, underline) = style_for(cell, col);
            fill_rect(
                buffer,
                size.width,
                size.height,
                x,
                y,
                metric.width,
                metric.height,
                bg,
            );
            let bold = cell.bold();
            let mut shaped = false;
            if let Some(first) = single_printable_char(cell)
                && font[0].as_ref().charmap().map(first) != 0
            {
                let mut run = String::new();
                run.push(first);
                let mut next = col + 1;
                let mut run_cols = 1u16;
                while next < terminal.cols && run_cols < 32 {
                    let Some(next_cell) = screen.cell(row, next) else {
                        break;
                    };
                    if next_cell.is_wide_continuation() || next_cell.bold() != bold {
                        break;
                    }
                    let (next_fg, next_bg, _, _) = style_for(next_cell, next);
                    if next_fg != fg || next_bg != bg {
                        break;
                    }
                    let Some(ch) = single_printable_char(next_cell) else {
                        break;
                    };
                    if font[0].as_ref().charmap().map(ch) == 0 {
                        break;
                    }
                    run.push(ch);
                    next += 1;
                    run_cols += 1;
                }
                if run_cols >= 2
                    && let Some(glyphs) = shape_text(&font[0], shape_context, &run, font_size)
                {
                    let run_width = u32::from(run_cols) * metric.width;
                    draw_shaped_run(
                        font,
                        scale_context,
                        glyph_cache,
                        buffer,
                        size.width,
                        size.height,
                        x,
                        y,
                        &glyphs,
                        run_width,
                        metric,
                        fg,
                        bold,
                        font_size,
                    );
                    for run_col in col..next {
                        if let Some(run_cell) = screen.cell(row, run_col) {
                            let (run_fg, _, run_link, run_underline) = style_for(run_cell, run_col);
                            if run_underline || run_link {
                                fill_rect(
                                    buffer,
                                    size.width,
                                    size.height,
                                    pane_origin_x + padding + u32::from(run_col) * metric.width,
                                    y + metric.baseline + 1,
                                    metric.width,
                                    1,
                                    run_fg,
                                );
                            }
                        }
                    }
                    col = next;
                    shaped = true;
                }
            }
            if !shaped {
                for ch in cell.contents().chars().filter(|ch| !ch.is_control()) {
                    draw_char(
                        font,
                        scale_context,
                        glyph_cache,
                        buffer,
                        size.width,
                        size.height,
                        ch,
                        x,
                        y,
                        metric,
                        fg,
                        bold,
                        font_size,
                    );
                }
                if underline || is_link {
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        x,
                        y + metric.baseline + 1,
                        metric.width,
                        1,
                        fg,
                    );
                }
                col += 1;
            }
        }
    }
    if !screen.alternate_screen() {
        let visible_start = command_state
            .line_offset
            .saturating_sub(terminal.scroll as u64);
        let visible_end = visible_start.saturating_add(u64::from(terminal.rows - 1));
        for block in &command_state.blocks {
            let first = block.start_row.max(visible_start);
            let last = block.end_row.min(visible_end);
            if first > last {
                continue;
            }
            let color = match block.exit_code {
                Some(0) => 0x004A_C97A,
                Some(_) => 0x00F3_8B8B,
                None => 0x008F_93A2,
            };
            for absolute_row in first..=last {
                let row = (absolute_row - visible_start) as u32;
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    pane_origin_x + padding.saturating_sub(6),
                    padding + TAB_BAR_HEIGHT + row * metric.height,
                    3,
                    metric.height,
                    color,
                );
            }
        }
    }
    if terminal.scroll == 0 {
        for image in images {
            draw_kitty_image(
                buffer,
                size,
                image,
                pane_origin_x + padding,
                padding + TAB_BAR_HEIGHT,
                pane_width.saturating_sub(padding * 2),
                metric,
            );
        }
    }
    let (cursor_row, cursor_col) = screen.cursor_position();
    if !screen.hide_cursor() && terminal.scroll == 0 {
        let x = pane_origin_x + padding + u32::from(cursor_col) * metric.width;
        let y = padding + TAB_BAR_HEIGHT + u32::from(cursor_row) * metric.height;
        match cursor_style_kind(screen.cursor_style(), default_cursor) {
            settings::CursorShape::Block => {
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    x,
                    y,
                    metric.width,
                    metric.height,
                    accent,
                );
                if let Some(cell) = screen.cell(cursor_row, cursor_col) {
                    for ch in cell.contents().chars().filter(|ch| !ch.is_control()) {
                        draw_char(
                            font,
                            scale_context,
                            glyph_cache,
                            buffer,
                            size.width,
                            size.height,
                            ch,
                            x,
                            y,
                            metric,
                            background,
                            cell.bold(),
                            font_size,
                        );
                    }
                }
            }
            settings::CursorShape::Bar => {
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    x,
                    y,
                    2,
                    metric.height,
                    accent,
                );
            }
            settings::CursorShape::Underline => {
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    x,
                    y + metric.height - 2,
                    metric.width,
                    2,
                    accent,
                );
            }
        }
    }
}

fn single_printable_char(cell: &vt100::Cell) -> Option<char> {
    let mut chars = cell.contents().chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if ch.is_ascii_graphic() => Some(ch),
        _ => None,
    }
}

fn shape_text(
    font: &FontFace,
    shape_context: &mut ShapeContext,
    text: &str,
    font_size: f32,
) -> Option<Vec<ShapedGlyph>> {
    let char_count = text.chars().count();
    if char_count < 2 {
        return None;
    }
    let mut glyphs = Vec::new();
    {
        let font_ref = font.as_ref();
        let mut shaper = shape_context.builder(font_ref).size(font_size).build();
        shaper.add_str(text);
        shaper.shape_with(|cluster| {
            glyphs.extend_from_slice(cluster.glyphs);
        });
    }
    (glyphs.len() < char_count).then_some(glyphs)
}

#[allow(clippy::too_many_arguments)]
fn draw_shaped_run(
    fonts: &[FontFace],
    scale_context: &mut ScaleContext,
    cache: &mut HashMap<GlyphKey, CachedGlyph>,
    buffer: &mut [u32],
    width: u32,
    height: u32,
    x_start: u32,
    y: u32,
    glyphs: &[ShapedGlyph],
    run_width: u32,
    cell: CellMetric,
    color: u32,
    bold: bool,
    font_size: f32,
) {
    let total_advance: f32 = glyphs.iter().map(|glyph| glyph.advance).sum();
    if total_advance <= 0.0 || run_width == 0 {
        return;
    }
    let scale = run_width as f32 / total_advance;
    let clip_left = x_start as i32;
    let clip_right = x_start.saturating_add(run_width) as i32;
    let mut pen = x_start as f32;
    for shaped in glyphs {
        if shaped.id != 0 {
            let key = GlyphKey::Shaped {
                font_index: 0,
                glyph_id: shaped.id,
                bold,
            };
            if cache.len() >= 4096 && !cache.contains_key(&key) {
                cache.clear();
            }
            let glyph = cache.entry(key).or_insert_with(|| {
                rasterize_glyph_id(&fonts[0], scale_context, shaped.id, bold, font_size)
            });
            let glyph_x = (pen + shaped.x * scale).round() as i32 + glyph.left;
            let glyph_y =
                y as i32 + cell.baseline as i32 - glyph.top - (shaped.y * scale).round() as i32;
            for gy in 0..glyph.height {
                for gx in 0..glyph.width {
                    let alpha = u32::from(glyph.alpha[gy * glyph.width + gx]);
                    if alpha == 0 {
                        continue;
                    }
                    let px = glyph_x + gx as i32;
                    let py = glyph_y + gy as i32;
                    if px < clip_left
                        || px >= clip_right
                        || px < 0
                        || py < 0
                        || px >= width as i32
                        || py >= height as i32
                    {
                        continue;
                    }
                    let index = (py as u32 * width + px as u32) as usize;
                    blend_pixel(buffer, index, color, alpha);
                }
            }
        }
        pen += shaped.advance * scale;
    }
}

fn draw_kitty_image(
    buffer: &mut [u32],
    size: PhysicalSize<u32>,
    placement: &graphics::ImagePlacement,
    origin_x: u32,
    origin_y: u32,
    pane_width: u32,
    metric: CellMetric,
) {
    let image = &placement.image;
    if image.width == 0 || image.height == 0 {
        return;
    }
    let source_x = placement.source_x.min(image.width);
    let source_y = placement.source_y.min(image.height);
    let source_width = placement
        .source_width
        .unwrap_or_else(|| image.width.saturating_sub(source_x))
        .min(image.width.saturating_sub(source_x));
    let source_height = placement
        .source_height
        .unwrap_or_else(|| image.height.saturating_sub(source_y))
        .min(image.height.saturating_sub(source_y));
    if source_width == 0 || source_height == 0 {
        return;
    }
    let requested_width = placement.columns.map(|cols| u32::from(cols) * metric.width);
    let requested_height = placement.rows.map(|rows| u32::from(rows) * metric.height);
    let (draw_width, draw_height) = match (requested_width, requested_height) {
        (Some(width), Some(height)) => {
            let scale = (width as f64 / f64::from(source_width))
                .min(height as f64 / f64::from(source_height));
            (
                (f64::from(source_width) * scale).round() as u32,
                (f64::from(source_height) * scale).round() as u32,
            )
        }
        (Some(width), None) => (
            width,
            (f64::from(source_height) * f64::from(width) / f64::from(source_width)).round() as u32,
        ),
        (None, Some(height)) => (
            (f64::from(source_width) * f64::from(height) / f64::from(source_height)).round() as u32,
            height,
        ),
        (None, None) => (source_width, source_height),
    };
    if draw_width == 0 || draw_height == 0 || draw_width > 16_384 || draw_height > 16_384 {
        return;
    }
    let x0 = origin_x + u32::from(placement.col) * metric.width + u32::from(placement.offset_x);
    let y0 = origin_y + u32::from(placement.row) * metric.height + u32::from(placement.offset_y);
    let clip_width = pane_width.min(size.width.saturating_sub(x0));
    let clip_height = size.height.saturating_sub(y0);
    for dy in 0..draw_height.min(clip_height) {
        let source_y =
            source_y + (u64::from(dy) * u64::from(source_height) / u64::from(draw_height)) as u32;
        for dx in 0..draw_width.min(clip_width) {
            let source_x =
                source_x + (u64::from(dx) * u64::from(source_width) / u64::from(draw_width)) as u32;
            let source = ((source_y * image.width + source_x) * 4) as usize;
            let color = (u32::from(image.rgba[source]) << 16)
                | (u32::from(image.rgba[source + 1]) << 8)
                | u32::from(image.rgba[source + 2]);
            let destination = ((y0 + dy) * size.width + x0 + dx) as usize;
            blend_pixel(
                buffer,
                destination,
                color,
                u32::from(image.rgba[source + 3]),
            );
        }
    }
}

fn scrollbar_thumb_position(
    scroll: usize,
    scrollback_len: usize,
    view_rows: u16,
    track_height: u32,
) -> Option<(u32, u32)> {
    if scrollback_len == 0 || track_height == 0 || view_rows == 0 {
        return None;
    }
    let scrollback = scrollback_len as u64;
    let view_rows = u64::from(view_rows);
    let total_lines = scrollback.saturating_add(view_rows);
    let thumb_height = (u64::from(track_height) * view_rows / total_lines)
        .max(16)
        .min(u64::from(track_height)) as u32;
    let travel = track_height - thumb_height;
    let newest_offset = scrollback.saturating_sub(scroll.min(scrollback_len) as u64);
    let top = (u64::from(travel) * newest_offset / scrollback) as u32;
    Some((top, thumb_height))
}

fn find_terminal_matches(terminal: &mut Terminal, query: &str) -> Vec<usize> {
    find_screen_matches(terminal.parser.screen_mut(), query)
}

fn find_screen_matches(screen: &mut vt100::Screen, query: &str) -> Vec<usize> {
    let query = query.to_lowercase();
    let current_scroll = screen.scrollback();
    let scrollback_len = screen.scrollback_len();
    let (row_count, col_count) = screen.size();
    let view_rows = usize::from(row_count.get());
    let total_rows = scrollback_len.saturating_add(view_rows);
    let mut matches = Vec::new();
    let mut next_line = 0;
    let mut offset = scrollback_len;

    loop {
        screen.set_scrollback(offset);
        let visible_start = scrollback_len.saturating_sub(offset);
        for (row_index, row) in screen.rows(0, col_count.get()).enumerate() {
            let line_index = visible_start.saturating_add(row_index);
            if line_index < next_line || line_index >= total_rows {
                continue;
            }
            next_line = line_index.saturating_add(1);
            if row.to_lowercase().contains(&query) {
                matches.push(line_index);
                if matches.len() >= MAX_SEARCH_MATCHES {
                    break;
                }
            }
        }
        if matches.len() >= MAX_SEARCH_MATCHES || offset == 0 {
            break;
        }
        offset = offset.saturating_sub(view_rows);
    }

    screen.set_scrollback(current_scroll);
    matches
}

fn draw_scrollbar(
    buffer: &mut [u32],
    size: PhysicalSize<u32>,
    terminal: &Terminal,
    pane_origin_x: u32,
    pane_width: u32,
    accent: u32,
    padding: u32,
) {
    let track_top = TAB_BAR_HEIGHT + padding;
    let track_bottom = size.height.saturating_sub(padding);
    let track_height = track_bottom.saturating_sub(track_top);
    let Some((thumb_top, thumb_height)) = scrollbar_thumb_position(
        terminal.scroll as usize,
        terminal.parser.screen().scrollback_len(),
        terminal.rows,
        track_height,
    ) else {
        return;
    };
    let x = pane_origin_x + pane_width.saturating_sub(4);
    fill_rect(
        buffer,
        size.width,
        size.height,
        x,
        track_top,
        4,
        track_height,
        0x0035_3A4D,
    );
    fill_rect(
        buffer,
        size.width,
        size.height,
        x,
        track_top + thumb_top,
        4,
        thumb_height,
        accent,
    );
}

fn resolve_program(program: String) -> String {
    if program == "cargo"
        && let Some(home) = std::env::var_os("HOME")
    {
        let cargo = PathBuf::from(home).join(".cargo/bin/cargo");
        if cargo.is_file() {
            return cargo.to_string_lossy().into_owned();
        }
    }
    program
}

fn grid_size(size: PhysicalSize<u32>, metric: CellMetric, padding: u32) -> (u16, u16) {
    let cols = size.width.saturating_sub(padding * 2) / metric.width.max(1);
    let rows = size
        .height
        .saturating_sub(padding + TAB_BAR_HEIGHT + padding)
        / metric.height.max(1);
    (
        cols.clamp(2, u16::MAX as u32) as u16,
        rows.clamp(2, u16::MAX as u32) as u16,
    )
}

#[allow(clippy::too_many_arguments)]
fn split_left_width(window_width: u32, ratio: f32) -> u32 {
    let available = window_width.saturating_sub(SPLIT_GUTTER);
    if available < 2 {
        return available / 2;
    }
    ((available as f32 * ratio).round() as u32).clamp(1, available - 1)
}

fn split_right_width(window_width: u32, ratio: f32) -> u32 {
    window_width
        .saturating_sub(SPLIT_GUTTER)
        .saturating_sub(split_left_width(window_width, ratio))
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    font: &[FontFace],
    scale_context: &mut ScaleContext,
    cache: &mut HashMap<GlyphKey, CachedGlyph>,
    buffer: &mut [u32],
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    text: &str,
    metric: CellMetric,
    font_size: f32,
    color: u32,
) {
    let mut px = x;
    for ch in text.chars() {
        draw_char(
            font,
            scale_context,
            cache,
            buffer,
            width,
            height,
            ch,
            px,
            y,
            metric,
            color,
            false,
            font_size,
        );
        px = px.saturating_add(metric.width);
    }
}

fn load_font() -> Result<Vec<FontFace>> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("RUSMUX_FONT").map(PathBuf::from) {
        candidates.push((
            path.clone(),
            Some(
                load_font_file(&path)
                    .with_context(|| format!("loading RUSMUX_FONT at {}", path.display()))?,
            ),
        ));
    }
    #[cfg(windows)]
    let fallback_paths = {
        let windows_dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let fonts = windows_dir.join("Fonts");
        vec![
            fonts.join("CascadiaCode.ttf"),
            fonts.join("CascadiaMono.ttf"),
            fonts.join("consola.ttf"),
            fonts.join("lucon.ttf"),
            fonts.join("segoeui.ttf"),
            fonts.join("seguisym.ttf"),
        ]
    };
    #[cfg(not(windows))]
    let fallback_paths = vec![
        PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"),
        PathBuf::from("/usr/share/fonts/truetype/liberation2/LiberationMono-Regular.ttf"),
        PathBuf::from("/System/Library/Fonts/Menlo.ttc"),
        PathBuf::from("/Library/Fonts/Menlo.ttc"),
        PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
        PathBuf::from("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf"),
        PathBuf::from("/System/Library/Fonts/Supplemental/Arial.ttf"),
    ];
    for path in fallback_paths {
        candidates.push((path, None));
    }

    let mut fonts = Vec::new();
    let mut total_bytes = 0usize;
    for (path, preloaded) in candidates {
        if fonts.len() >= MAX_FONT_CHAIN_FACES {
            break;
        }
        let font = match preloaded {
            Some(font) => font,
            None if path.exists() => match load_font_file(&path) {
                Ok(font) => font,
                Err(err) => {
                    eprintln!(
                        "rusmux: fallback font ignored at {}: {err:#}",
                        path.display()
                    );
                    continue;
                }
            },
            None => continue,
        };
        let font_bytes = font.bytes.len();
        if total_bytes.saturating_add(font_bytes) > MAX_FONT_CHAIN_BYTES {
            break;
        }
        total_bytes += font_bytes;
        fonts.push(font);
    }
    if fonts.is_empty() {
        bail!("no usable font found; set RUSMUX_FONT to a .ttf/.otf font file");
    }
    Ok(fonts)
}

fn load_font_file(path: &std::path::Path) -> Result<FontFace> {
    let file = File::open(path).with_context(|| format!("opening font {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_FONT_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("reading font {}", path.display()))?;
    if bytes.len() as u64 > MAX_FONT_BYTES {
        bail!(
            "font exceeds the {} MiB size limit",
            MAX_FONT_BYTES / (1024 * 1024)
        );
    }
    let (offset, key) = {
        let font = FontRef::from_index(&bytes, 0)
            .context("font data is not a supported TrueType/OpenType face")?;
        (font.offset, font.key)
    };
    Ok(FontFace { bytes, offset, key })
}

fn measure_cell(font: &FontFace, font_size: f32) -> CellMetric {
    let font = font.as_ref();
    let metrics = font.metrics(&[]).scale(font_size);
    let glyph_metrics = font.glyph_metrics(&[]).scale(font_size);
    let m = font.charmap().map('M');
    CellMetric {
        width: glyph_metrics.advance_width(m).ceil() as u32 + 1,
        height: (metrics.ascent - metrics.descent + metrics.leading)
            .ceil()
            .max(font_size) as u32,
        baseline: metrics.ascent.ceil() as u32,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_char(
    fonts: &[FontFace],
    scale_context: &mut ScaleContext,
    cache: &mut HashMap<GlyphKey, CachedGlyph>,
    buffer: &mut [u32],
    width: u32,
    height: u32,
    ch: char,
    x: u32,
    y: u32,
    cell: CellMetric,
    color: u32,
    bold: bool,
    font_size: f32,
) {
    let key = GlyphKey::Char(ch, bold);
    if cache.len() >= 4096 && !cache.contains_key(&key) {
        cache.clear();
    }
    let glyph = cache
        .entry(key)
        .or_insert_with(|| rasterize_glyph(fonts, scale_context, ch, bold, font_size));
    let centered = ((cell.width as i32 - glyph.width as i32) / 2).max(0);
    let ox = x as i32 + centered + glyph.left;
    let oy = y as i32 + cell.baseline as i32 - glyph.top;
    for gy in 0..glyph.height {
        for gx in 0..glyph.width {
            let alpha = u32::from(glyph.alpha[gy * glyph.width + gx]);
            if alpha == 0 {
                continue;
            }
            let px = ox + gx as i32;
            let py = oy + gy as i32;
            if px < 0 || py < 0 || px >= width as i32 || py >= height as i32 {
                continue;
            }
            let i = (py as u32 * width + px as u32) as usize;
            blend_pixel(buffer, i, color, alpha);
        }
    }
}

fn rasterize_glyph(
    fonts: &[FontFace],
    context: &mut ScaleContext,
    ch: char,
    bold: bool,
    font_size: f32,
) -> CachedGlyph {
    let font = fonts
        .iter()
        .find(|font| font.as_ref().charmap().map(ch) != 0)
        .unwrap_or(&fonts[0]);
    let glyph_id = font.as_ref().charmap().map(ch);
    rasterize_glyph_id(font, context, glyph_id, bold, font_size)
}

fn rasterize_glyph_id(
    font: &FontFace,
    context: &mut ScaleContext,
    glyph_id: u16,
    bold: bool,
    font_size: f32,
) -> CachedGlyph {
    let font_ref = font.as_ref();
    let mut scaler = context.builder(font_ref).size(font_size).hint(true).build();
    let sources = [Source::Outline];
    let mut render = Render::new(&sources);
    render
        .format(Format::Alpha)
        .embolden(if bold { 0.5 } else { 0.0 });
    let Some(image) = render.render(&mut scaler, glyph_id) else {
        return CachedGlyph {
            left: 0,
            top: 0,
            width: 0,
            height: 0,
            alpha: Vec::new(),
        };
    };
    if image.content != swash::scale::image::Content::Mask {
        return CachedGlyph {
            left: 0,
            top: 0,
            width: 0,
            height: 0,
            alpha: Vec::new(),
        };
    }
    CachedGlyph {
        left: image.placement.left,
        top: image.placement.top,
        width: image.placement.width as usize,
        height: image.placement.height as usize,
        alpha: image.data,
    }
}

fn blend_pixel(buffer: &mut [u32], index: usize, color: u32, alpha: u32) {
    let old = buffer[index];
    let inverse = 255 - alpha;
    let r = (((color >> 16) & 255) * alpha + ((old >> 16) & 255) * inverse) / 255;
    let g = (((color >> 8) & 255) * alpha + ((old >> 8) & 255) * inverse) / 255;
    let b = ((color & 255) * alpha + (old & 255) * inverse) / 255;
    buffer[index] = (r << 16) | (g << 8) | b;
}

#[allow(clippy::too_many_arguments)]
fn fill_rect(
    buffer: &mut [u32],
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    rw: u32,
    rh: u32,
    color: u32,
) {
    let x2 = x.saturating_add(rw).min(width);
    let y2 = y.saturating_add(rh).min(height);
    for py in y.min(height)..y2 {
        let start = (py * width + x.min(width)) as usize;
        let end = (py * width + x2) as usize;
        buffer[start..end].fill(color);
    }
}

fn cell_colors_with_defaults(
    fg: vt100::Color,
    bg: vt100::Color,
    default_fg: u32,
    default_bg: u32,
) -> (u32, u32) {
    let f = color_rgb(fg, default_fg);
    let b = color_rgb(bg, default_bg);
    (f, b)
}

fn color_rgb(color: vt100::Color, default: u32) -> u32 {
    match color {
        vt100::Color::Default => default,
        vt100::Color::Idx(i) => {
            const ANSI: [u32; 16] = [
                0x0010_1118,
                0x00F3_8BA8,
                0x00A6_E3A1,
                0x00F9_E2AF,
                0x0089_B4FA,
                0x00F5_C2E7,
                0x0094_E2D5,
                0x00BA_C2DE,
                0x0045_475A,
                0x00F3_8BA8,
                0x00A6_E3A1,
                0x00F9_E2AF,
                0x0089_B4FA,
                0x00F5_C2E7,
                0x0094_E2D5,
                0x00A6_ADC8,
            ];
            if (i as usize) < ANSI.len() {
                return ANSI[i as usize];
            }
            if i < 232 {
                let n = i - 16;
                let v = |x: u8| if x == 0 { 0 } else { 55 + x * 40 };
                let r = v(n / 36);
                let g = v((n / 6) % 6);
                let b = v(n % 6);
                (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
            } else {
                let v = 8 + (i - 232) * 10;
                u32::from(v) * 0x0001_0101
            }
        }
        vt100::Color::Rgb(r, g, b) => (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
    }
}

#[cfg(test)]
mod security_tests {
    use super::{
        HyperlinkSpan, MAX_TAB_NAME_CHARS, TerminalCallbacks, append_sanitized_text,
        can_pause_terminal, concise_tab_title, cursor_key_bytes, cursor_style_kind,
        effective_high_contrast, encode_mouse_event, find_screen_matches, hyperlink_contains,
        is_multiline_paste, normalize_tab_name, paste_line_count, percentile_ms,
        sanitize_paste_text, sanitize_window_title, scrollbar_thumb_position, settings,
        should_throttle_child, should_trim_working_set, unique_tab_names, validate_hyperlink_uri,
        visible_hyperlink_ranges, wrap_text,
    };
    use std::time::Duration;
    use vt100::MouseProtocolEncoding;
    use winit::keyboard::NamedKey;

    #[test]
    fn split_widths_follow_ratio_and_keep_both_panes_visible() {
        let width = 1_000;
        let left = super::split_left_width(width, 0.65);
        let right = super::split_right_width(width, 0.65);

        assert_eq!(left + right + super::SPLIT_GUTTER, width);
        assert!(left > right);
        assert!(super::split_left_width(width, 0.0) > 0);
        assert!(super::split_right_width(width, 1.0) > 0);
    }

    #[test]
    fn render_profile_percentiles_use_nearest_rank_and_handle_empty_samples() {
        assert_eq!(percentile_ms(&[], 95), 0.0);
        assert_eq!(
            percentile_ms(
                &[
                    Duration::from_millis(1),
                    Duration::from_millis(2),
                    Duration::from_millis(3),
                    Duration::from_millis(4),
                ],
                50,
            ),
            2.0
        );
        assert_eq!(
            percentile_ms(
                &[
                    Duration::from_millis(1),
                    Duration::from_millis(2),
                    Duration::from_millis(3),
                    Duration::from_millis(4),
                ],
                95,
            ),
            4.0
        );
    }

    #[test]
    fn system_high_contrast_cannot_be_overridden_by_manual_preference() {
        assert!(effective_high_contrast(false, true));
        assert!(effective_high_contrast(true, false));
        assert!(!effective_high_contrast(false, false));
    }

    #[test]
    fn window_title_removes_controls_and_direction_overrides() {
        assert_eq!(
            sanitize_window_title("safe\u{1b}[31m\u{202e}name"),
            "safe[31mname"
        );
    }

    #[test]
    fn window_title_is_length_bounded() {
        assert_eq!(sanitize_window_title(&"x".repeat(256)).len(), 128);
    }

    #[test]
    fn tab_names_are_trimmed_sanitized_and_length_bounded() {
        assert_eq!(
            normalize_tab_name("  dev\u{202e}box  "),
            Some("devbox".into())
        );
        assert_eq!(normalize_tab_name(" \u{0007} "), None);
        assert_eq!(
            normalize_tab_name(&"x".repeat(80)).unwrap().len(),
            MAX_TAB_NAME_CHARS
        );
    }

    #[test]
    fn tab_titles_are_short_and_shell_paths_are_mapped() {
        assert_eq!(
            concise_tab_title(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
            "PowerShell"
        );
        assert_eq!(
            concise_tab_title("Administrator: Windows PowerShell"),
            "PowerShell"
        );
        assert_eq!(concise_tab_title(r"C:\Windows\System32\cmd.exe"), "cmd");
        assert_eq!(concise_tab_title("/usr/bin/zsh"), "zsh");
        assert_eq!(
            concise_tab_title("Editor — project with a very long title"),
            "Editor — project"
        );
        assert_eq!(concise_tab_title("   "), "");
    }

    #[test]
    fn cursor_keys_follow_application_cursor_mode() {
        assert_eq!(
            cursor_key_bytes(&NamedKey::ArrowUp, false),
            Some(&b"\x1b[A"[..])
        );
        assert_eq!(
            cursor_key_bytes(&NamedKey::ArrowUp, true),
            Some(&b"\x1bOA"[..])
        );
        assert_eq!(
            cursor_key_bytes(&NamedKey::Home, true),
            Some(&b"\x1bOH"[..])
        );
        assert_eq!(
            cursor_key_bytes(&NamedKey::End, false),
            Some(&b"\x1b[F"[..])
        );
        assert_eq!(cursor_key_bytes(&NamedKey::Enter, false), None);
    }

    #[test]
    fn mouse_events_encode_for_sgr_legacy_and_utf8() {
        assert_eq!(
            encode_mouse_event(MouseProtocolEncoding::Sgr, 0, 9, 4, false).unwrap(),
            b"\x1b[<0;10;5M"
        );
        assert_eq!(
            encode_mouse_event(MouseProtocolEncoding::Sgr, 0, 9, 4, true).unwrap(),
            b"\x1b[<0;10;5m"
        );
        assert_eq!(
            encode_mouse_event(MouseProtocolEncoding::Default, 0, 0, 0, false).unwrap(),
            vec![0x1b, b'[', b'M', 32, 33, 33]
        );
        assert_eq!(
            encode_mouse_event(MouseProtocolEncoding::Default, 0, 0, 0, true).unwrap(),
            vec![0x1b, b'[', b'M', 35, 33, 33]
        );
        assert!(encode_mouse_event(MouseProtocolEncoding::Default, 0, 300, 0, false).is_none());
        assert_eq!(
            encode_mouse_event(MouseProtocolEncoding::Utf8, 64, 0, 0, false).unwrap(),
            b"\x1b[M`!!"
        );
    }

    #[test]
    fn duplicate_tab_titles_get_unique_short_suffixes() {
        let names = unique_tab_names(&[
            "PowerShell".into(),
            "PowerShell".into(),
            "PowerShell".into(),
            "Editor".into(),
            "powershell".into(),
        ]);
        assert_eq!(
            names,
            vec![
                "PowerShell",
                "PowerShell 2",
                "PowerShell 3",
                "Editor",
                "powershell 4"
            ]
        );
        let long = unique_tab_names(&["abcdefghijklmnop".into(), "abcdefghijklmnop".into()]);
        assert_eq!(long[0], "abcdefghijklmnop");
        assert_eq!(long[1], "abcdefghijklmn 2");
    }

    #[test]
    fn modal_text_input_filters_controls_and_respects_character_limit() {
        let mut input = String::new();
        append_sanitized_text(&mut input, "a\u{202e}bc", 2);

        assert_eq!(input, "ab");
    }

    #[test]
    fn multiline_clipboard_paste_requires_confirmation() {
        assert!(!is_multiline_paste("single command"));
        assert!(is_multiline_paste("first\r\nsecond"));
        assert_eq!(paste_line_count("first\nsecond"), 2);
        assert_eq!(paste_line_count("first\r\n"), 2);
    }

    #[test]
    fn pasted_text_drops_terminal_controls_and_bidi_overrides() {
        assert_eq!(sanitize_paste_text("echo ok\n"), "echo ok\n");
        assert_eq!(
            sanitize_paste_text("a\u{1b}[31mb\u{7}\tc\rd\u{9b}\u{202e}e"),
            "a[31mb\tc\rde"
        );
    }

    #[test]
    fn configured_cursor_shape_applies_only_when_program_leaves_default() {
        assert_eq!(
            cursor_style_kind(vt100::CursorStyle::Default, settings::CursorShape::Bar),
            settings::CursorShape::Bar
        );
        assert_eq!(
            cursor_style_kind(vt100::CursorStyle::BlinkBlock, settings::CursorShape::Bar),
            settings::CursorShape::Block
        );
        assert_eq!(
            cursor_style_kind(
                vt100::CursorStyle::SteadyUnderline,
                settings::CursorShape::Block
            ),
            settings::CursorShape::Underline
        );
    }

    #[test]
    fn banner_text_wraps_to_requested_width() {
        assert_eq!(
            wrap_text("one two three four", 7),
            vec!["one two", "three", "four"]
        );
        assert_eq!(wrap_text("   ", 10), vec![String::new()]);
    }

    #[test]
    fn scrollbar_tracks_scrollback_from_oldest_to_newest() {
        let oldest = scrollbar_thumb_position(100, 100, 24, 120).unwrap();
        let newest = scrollbar_thumb_position(0, 100, 24, 120).unwrap();
        assert_eq!(oldest.0, 0);
        assert_eq!(newest.0 + newest.1, 120);
        assert_eq!(scrollbar_thumb_position(0, 0, 24, 120), None);
    }

    #[test]
    fn scrollback_search_finds_case_insensitive_rows_and_restores_view() {
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(2).unwrap(),
            std::num::NonZeroU16::new(20).unwrap(),
            8,
        );
        parser.process(b"Alpha\r\nbeta\r\nALPHA\r\ngamma");
        let matches = find_screen_matches(parser.screen_mut(), "alpha");

        assert_eq!(matches, vec![0, 2]);
        assert!(parser.screen().scrollback_len() > 0);
        assert_eq!(parser.screen().scrollback(), 0);
    }

    #[test]
    fn osc8_links_are_bounded_and_restricted_to_http_schemes() {
        assert_eq!(
            validate_hyperlink_uri(b"https://example.test/path"),
            Some("https://example.test/path".into())
        );
        assert_eq!(validate_hyperlink_uri(b"javascript:alert(1)"), None);
        assert_eq!(validate_hyperlink_uri(b"https://example.test/\x1b"), None);
        assert_eq!(validate_hyperlink_uri(b"https://example.test/a b"), None);
        assert_eq!(validate_hyperlink_uri(&vec![b'a'; 2049]), None);
    }

    #[test]
    fn osc7_paths_require_local_absolute_existing_directories() {
        let temp = std::env::temp_dir();
        let encoded = temp.to_string_lossy().replace(' ', "%20");
        let uri = format!(
            "file://localhost/{}",
            encoded.replace('\\', "/").trim_start_matches('/')
        );
        assert_eq!(super::parse_osc7_path(uri.as_bytes()), Some(temp));
        assert_eq!(super::parse_osc7_path(b"file://remote.example/tmp"), None);
        assert_eq!(super::parse_osc7_path(b"file:///tmp/%GG"), None);
        assert_eq!(
            super::parse_osc7_path(b"file:///this/path/does/not/exist"),
            None
        );
        assert_eq!(super::parse_osc7_path(&vec![b'a'; 8193]), None);
    }

    #[test]
    fn osc7_callbacks_keep_the_last_valid_directory() {
        let encoded = std::env::temp_dir().to_string_lossy().replace(' ', "%20");
        let uri = format!(
            "file://localhost/{}",
            encoded.replace('\\', "/").trim_start_matches('/')
        );
        let callbacks = TerminalCallbacks::default();
        let mut parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(2).unwrap(),
            std::num::NonZeroU16::new(20).unwrap(),
            8,
            callbacks,
        );
        parser.process(format!("\x1b]7;{uri}\x07").as_bytes());
        let expected = std::env::temp_dir();
        assert_eq!(
            parser.callbacks().directory.lock().unwrap().as_deref(),
            Some(expected.as_path())
        );
        parser.process(b"\x1b]7;file://remote.invalid/tmp\x07");
        assert_eq!(
            parser.callbacks().directory.lock().unwrap().as_deref(),
            Some(expected.as_path())
        );
    }

    #[test]
    fn hyperlink_spans_map_only_their_visible_cells() {
        let span = HyperlinkSpan {
            start_row: 4,
            start_col: 2,
            end_row: 5,
            end_col: 3,
            uri: "https://example.test".into(),
        };
        assert!(hyperlink_contains(&span, 4, 2));
        assert!(!hyperlink_contains(&span, 5, 3));

        assert_eq!(
            visible_hyperlink_ranges(&std::collections::VecDeque::from([span]), 4, 2, 8),
            vec![vec![(2, 8)], vec![(0, 3)]]
        );
    }

    #[test]
    fn osc8_parser_records_visible_link_span() {
        let callbacks = TerminalCallbacks::default();
        let links = callbacks.links.clone();
        let mut parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(2).unwrap(),
            std::num::NonZeroU16::new(20).unwrap(),
            8,
            callbacks,
        );
        parser.process(b"\x1b]8;;https://example.test\x1b\\linked\r\nnext\x1b]8;;\x1b\\");

        let links = links.lock().unwrap();
        assert_eq!(links.spans.len(), 1);
        assert_eq!(links.spans[0].start_col, 0);
        assert_eq!(links.spans[0].end_row, 1);
        assert_eq!(links.spans[0].end_col, 4);
        assert_eq!(links.spans[0].uri, "https://example.test");
        assert!(hyperlink_contains(&links.spans[0], 1, 3));
        assert!(!hyperlink_contains(&links.spans[0], 1, 4));
    }

    #[test]
    fn osc133_parser_captures_command_exit_code_and_duration() {
        let callbacks = TerminalCallbacks::default();
        let blocks = callbacks.command_blocks.clone();
        let mut parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(4).unwrap(),
            std::num::NonZeroU16::new(40).unwrap(),
            8,
            callbacks,
        );
        parser.process(
            b"\x1b]133;A\x07\x1b]133;B\x07echo hello\x1b]133;C\x07\r\nhello\r\n\x1b]133;D;0\x07",
        );

        let blocks = blocks.lock().unwrap();
        assert_eq!(blocks.blocks.len(), 1);
        assert_eq!(blocks.blocks[0].command, "echo hello");
        assert!(blocks.blocks[0].output.contains("hello"));
        assert_eq!(blocks.blocks[0].exit_code, Some(0));
        assert!(blocks.blocks[0].end_row >= blocks.blocks[0].start_row);
    }

    #[test]
    fn osc133_command_history_drops_oldest_blocks_at_the_limit() {
        let callbacks = TerminalCallbacks::default();
        let blocks = callbacks.command_blocks.clone();
        let mut parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(8).unwrap(),
            std::num::NonZeroU16::new(2048).unwrap(),
            8,
            callbacks,
        );
        for _ in 0..super::MAX_COMMAND_BLOCKS + 2 {
            parser.process(b"\x1b]133;B\x07x\x1b]133;C\x07\x1b]133;D;0\x07");
        }

        assert_eq!(
            blocks.lock().unwrap().blocks.len(),
            super::MAX_COMMAND_BLOCKS
        );
    }

    #[test]
    fn osc133_history_persists_only_when_opted_in() {
        let path =
            std::env::temp_dir().join(format!("rusmux-history-opt-in-{}.log", std::process::id()));
        let disabled = TerminalCallbacks {
            history_path: Some(path.clone()),
            ..TerminalCallbacks::default()
        };
        let mut disabled_parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(4).unwrap(),
            std::num::NonZeroU16::new(40).unwrap(),
            8,
            disabled,
        );
        disabled_parser
            .process(b"\x1b]133;B\x07echo private\x1b]133;C\x07\r\nprivate\r\n\x1b]133;D;0\x07");
        assert!(!path.exists());

        let callbacks = TerminalCallbacks {
            history_path: Some(path.clone()),
            ..TerminalCallbacks::default()
        };
        callbacks
            .history_enabled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let mut parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(4).unwrap(),
            std::num::NonZeroU16::new(40).unwrap(),
            8,
            callbacks,
        );
        parser.process(b"\x1b]133;B\x07echo hello\x1b]133;C\x07\r\nhello\r\n\x1b]133;D;0\x07");

        let history = super::history::SessionHistory::load(&path).unwrap();
        assert_eq!(history.search("hello").len(), 1);
        assert!(history.search("hello")[0].output.contains("hello"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn efficiency_mode_only_throttles_inactive_children_when_enabled() {
        assert!(should_throttle_child(true, false, false));
        assert!(!should_throttle_child(true, false, true));
        assert!(!should_throttle_child(false, false, false));
        assert!(should_throttle_child(false, true, false));
        assert!(!should_throttle_child(false, true, true));
    }

    #[test]
    fn working_set_trim_only_targets_live_inactive_processes() {
        assert!(should_trim_working_set(false, true, true));
        assert!(!should_trim_working_set(true, true, true));
        assert!(!should_trim_working_set(false, false, true));
        assert!(!should_trim_working_set(false, true, false));
    }

    #[test]
    fn pause_only_targets_live_background_processes() {
        assert!(can_pause_terminal(false, true));
        assert!(!can_pause_terminal(true, true));
        assert!(!can_pause_terminal(false, false));
    }
}
