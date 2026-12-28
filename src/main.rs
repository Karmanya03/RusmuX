use anyhow::{Context, Result, bail};
use base64::Engine as _;
use base64::engine::general_purpose::{
    STANDARD as BASE64_STANDARD, STANDARD_NO_PAD as BASE64_STANDARD_NO_PAD,
};
use clap::Parser as ClapParser;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    fs::File,
    hash::{BuildHasherDefault, Hasher},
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
    platform::modifier_supplement::KeyEventExtModifierSupplement,
    window::{Fullscreen, Icon, Window},
};

mod accessibility;
mod actions;
mod banner;
mod command_guard;
mod fonts;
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

const MENU_BAR_HEIGHT: u32 = 30;
const TAB_ROW_HEIGHT: u32 = 34;
const TAB_BAR_HEIGHT: u32 = MENU_BAR_HEIGHT + TAB_ROW_HEIGHT;
const TAB_WIDTH: u32 = 168;
const TAB_MAX_WIDTH: u32 = 220;
const TAB_CLOSE_WIDTH: u32 = 28;
const TOP_BAR_PADDING_X: u32 = 6;
const PLUS_BUTTON_WIDTH: u32 = 32;
const STATUS_PILL_WIDTH: u32 = 132;
const MIN_WINDOW_WIDTH: u32 = 480;
const MIN_WINDOW_HEIGHT: u32 = 320;
const MAX_CLICK_CURSOR_STEPS: u16 = 512;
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
const GLYPH_CACHE_LIMIT: usize = 8192;
const SHAPE_CACHE_LIMIT: usize = 1024;
const MAX_SHAPE_COLUMNS: u16 = 32;
const MIN_OUTPUT_FRAME_INTERVAL: Duration = Duration::from_millis(8);
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(530);
const MAX_OSC52_ENCODED_BYTES: usize = 512 * 1024;
const MAX_OSC52_TEXT_BYTES: usize = 256 * 1024;

/// Small deterministic FNV-1a hasher for the per-cell glyph and shaping caches.
#[derive(Default)]
struct FnvHasher(u64);

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let mut hash = if self.0 == 0 {
            0xcbf2_9ce4_8422_2325
        } else {
            self.0
        };
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.0 = hash;
    }
}

type GlyphCache = HashMap<GlyphKey, CachedGlyph, BuildHasherDefault<FnvHasher>>;
type ShapeCache = HashMap<String, Option<Vec<ShapedGlyph>>, BuildHasherDefault<FnvHasher>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl Rect {
    fn new(x: u32, y: u32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    fn right(self) -> u32 {
        self.x.saturating_add(self.w)
    }

    fn bottom(self) -> u32 {
        self.y.saturating_add(self.h)
    }

    fn contains(self, x: u32, y: u32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    fn intersect(self, other: Self) -> Self {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        Self {
            x,
            y,
            w: right.saturating_sub(x),
            h: bottom.saturating_sub(y),
        }
    }
}

thread_local! {
    static DRAW_CLIP: Cell<Option<Rect>> = const { Cell::new(None) };
}

fn active_clip() -> Option<Rect> {
    DRAW_CLIP.with(Cell::get)
}

struct ClipGuard(Option<Rect>);

impl ClipGuard {
    fn new(rect: Rect) -> Self {
        let previous = DRAW_CLIP.with(|clip| {
            let previous = clip.get();
            clip.set(Some(previous.map_or(rect, |old| old.intersect(rect))));
            previous
        });
        Self(previous)
    }
}

impl Drop for ClipGuard {
    fn drop(&mut self) {
        DRAW_CLIP.with(|clip| clip.set(self.0));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAction {
    NewTab,
    CloseTab,
    RenameTab,
    NewWindow,
    Quit,
    SplitPane,
    FocusPane,
    Palette,
    SessionHistory,
    Copy,
    Paste,
    Find,
    ClearScrollback,
    CopyDiagnostics,
    Settings,
    ResourceMonitor,
    ToggleInputLock,
    ToggleFullscreen,
    ToggleBanner,
    Shortcuts,
    CommandBlocks,
    About,
}

struct MenuItem {
    label: &'static str,
    shortcut: &'static str,
    action: MenuAction,
}

struct MenuDef {
    title: &'static str,
    items: &'static [MenuItem],
}

const MENU_SESSION: &[MenuItem] = &[
    MenuItem {
        label: "New Tab",
        shortcut: "Ctrl+Shift+T",
        action: MenuAction::NewTab,
    },
    MenuItem {
        label: "Close Tab",
        shortcut: "Ctrl+Shift+W",
        action: MenuAction::CloseTab,
    },
    MenuItem {
        label: "Rename Tab",
        shortcut: "F2",
        action: MenuAction::RenameTab,
    },
    MenuItem {
        label: "New Window",
        shortcut: "Ctrl+Shift+N",
        action: MenuAction::NewWindow,
    },
    MenuItem {
        label: "Quit",
        shortcut: "Ctrl+Shift+Q",
        action: MenuAction::Quit,
    },
];

const MENU_ACTIONS: &[MenuItem] = &[
    MenuItem {
        label: "Split Pane",
        shortcut: "Ctrl+Shift+D",
        action: MenuAction::SplitPane,
    },
    MenuItem {
        label: "Switch Pane",
        shortcut: "Alt+Left/Right",
        action: MenuAction::FocusPane,
    },
    MenuItem {
        label: "Command Palette",
        shortcut: "Ctrl+Shift+P",
        action: MenuAction::Palette,
    },
    MenuItem {
        label: "Session History",
        shortcut: "Ctrl+Shift+H",
        action: MenuAction::SessionHistory,
    },
];

const MENU_EDIT: &[MenuItem] = &[
    MenuItem {
        label: "Copy Selection",
        shortcut: "Ctrl+Shift+C",
        action: MenuAction::Copy,
    },
    MenuItem {
        label: "Paste",
        shortcut: "Ctrl+Shift+V",
        action: MenuAction::Paste,
    },
    MenuItem {
        label: "Find in Scrollback",
        shortcut: "Ctrl+Shift+F",
        action: MenuAction::Find,
    },
    MenuItem {
        label: "Clear Scrollback",
        shortcut: "Ctrl+Shift+K",
        action: MenuAction::ClearScrollback,
    },
    MenuItem {
        label: "Copy Diagnostics",
        shortcut: "Ctrl+Shift+I",
        action: MenuAction::CopyDiagnostics,
    },
];

const MENU_VIEW: &[MenuItem] = &[
    MenuItem {
        label: "Preferences",
        shortcut: "Ctrl+,",
        action: MenuAction::Settings,
    },
    MenuItem {
        label: "Resource Monitor",
        shortcut: "Ctrl+Shift+R",
        action: MenuAction::ResourceMonitor,
    },
    MenuItem {
        label: "Lock Terminal Input",
        shortcut: "Ctrl+Shift+L",
        action: MenuAction::ToggleInputLock,
    },
    MenuItem {
        label: "Fullscreen",
        shortcut: "F11",
        action: MenuAction::ToggleFullscreen,
    },
    MenuItem {
        label: "Startup Banner",
        shortcut: "",
        action: MenuAction::ToggleBanner,
    },
];

const MENU_HELP: &[MenuItem] = &[
    MenuItem {
        label: "Keyboard Shortcuts",
        shortcut: "F1",
        action: MenuAction::Shortcuts,
    },
    MenuItem {
        label: "Command Blocks",
        shortcut: "Ctrl+Shift+B",
        action: MenuAction::CommandBlocks,
    },
    MenuItem {
        label: "About RusmuX",
        shortcut: "",
        action: MenuAction::About,
    },
];

const MENUS: [MenuDef; 5] = [
    MenuDef {
        title: "Session",
        items: MENU_SESSION,
    },
    MenuDef {
        title: "Actions",
        items: MENU_ACTIONS,
    },
    MenuDef {
        title: "Edit",
        items: MENU_EDIT,
    },
    MenuDef {
        title: "View",
        items: MENU_VIEW,
    },
    MenuDef {
        title: "Help",
        items: MENU_HELP,
    },
];

const SHORTCUT_HELP: &[(&str, &str)] = &[
    ("Ctrl+Shift+T", "New shell tab"),
    (
        "Ctrl+Shift+W  /  Ctrl+Shift+Q",
        "Close focused pane, then tab",
    ),
    ("Ctrl+Shift+Left / Right", "Previous / next tab (Kitty)"),
    ("Ctrl+Tab  /  Ctrl+Shift+Tab", "Next / previous tab"),
    (
        "Ctrl+Shift+,  /  Ctrl+Shift+.",
        "Move tab backward / forward",
    ),
    ("F2  /  Ctrl+Shift+Alt+T", "Rename the current tab"),
    ("Ctrl+Shift+D", "Split the current tab side by side"),
    ("Alt+Left  /  Alt+Right", "Focus the left / right pane"),
    (
        "Ctrl+Shift+N  /  Ctrl+Shift+Enter",
        "Open a separate window",
    ),
    ("Ctrl+Shift+C  /  Ctrl+Insert", "Copy the current selection"),
    (
        "Ctrl+Shift+V  /  Shift+Insert",
        "Paste (multi-line asks first)",
    ),
    ("Ctrl+Shift+F  /  Ctrl+Shift+/", "Find in scrollback"),
    ("Ctrl+Shift+K", "Clear the active pane's scrollback"),
    ("Ctrl+Shift+Up / Down", "Scroll output one line"),
    ("Ctrl+Shift+PageUp / PageDown", "Scroll output one page"),
    (
        "Ctrl+Shift+Home  /  Ctrl+Shift+End",
        "Scroll to oldest / newest output",
    ),
    ("Shift+PageUp / PageDown", "Scroll output one page"),
    ("Ctrl+Shift+B", "Recent command blocks"),
    ("Ctrl+Shift+H", "Local session history search"),
    ("Ctrl+Shift+P", "Searchable quick action palette"),
    ("Ctrl+Shift+L", "Lock / unlock terminal input"),
    ("Ctrl+Shift+I", "Copy a safe diagnostics snapshot"),
    ("F11  /  Ctrl+Shift+F11", "Toggle fullscreen"),
    ("Ctrl+Shift+=  /  -  /  0", "Font larger / smaller / reset"),
    ("Ctrl+Wheel", "Zoom the terminal font"),
    ("Ctrl+Shift+R", "Resource monitor (Windows)"),
    ("Ctrl+,", "Preferences"),
    ("F1", "Show this shortcut list"),
    ("Esc", "Close the open menu or panel"),
    (
        "Ctrl+Click / Command+Click",
        "Review an OSC 8 link before opening",
    ),
    (
        "Right-click",
        "Copy the selection, or paste when nothing is selected",
    ),
    (
        "Double-click / Triple-click",
        "Select a word / select a line",
    ),
    ("Click prompt row", "Move the shell cursor on the same row"),
    (
        "Click in panels",
        "Select rows, click values, wheel scrolls, click outside closes",
    ),
    ("Drag the scrollbar", "Scroll the active pane"),
    ("Wheel on the tab bar", "Previous / next tab"),
    ("Click the status pill", "Open Preferences"),
    ("Double-click empty tab row", "Open a new tab"),
    (
        "Ctrl+Shift+V / Right-click",
        "Paste (paste guard warns on risky text)",
    ),
];

const ABOUT_LINES: &[&str] = &[
    "RusmuX is a native terminal emulator written in Rust.",
    "It uses a real PTY, bounded output, and local-only preferences.",
    "No telemetry, cloud relay, or automatic shell-hook installer is built in.",
    "Shortcuts and workspace layout stay on this machine.",
    "Built with winit, vt100, swash, and WGPU or softbuffer presentation.",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlayKind {
    LinkPrompt,
    HistorySearch,
    Search,
    PendingPaste,
    Rename,
    Settings,
    Resource,
    CommandBlocks,
    Help,
    Palette,
}

#[derive(Clone)]
struct TopBarLayout {
    menu_x: [u32; 5],
    menu_w: [u32; 5],
    menu_end: u32,
    tabs_x: u32,
    tab_width: u32,
    capacity: usize,
    status: Option<Rect>,
    plus: Rect,
    metric: CellMetric,
    font_size: f32,
    row_height: u32,
}

fn chrome_font_size(settings_font: u8) -> f32 {
    f32::from(settings_font).clamp(10.0, 13.0)
}

fn top_bar_layout(width: u32, metric: CellMetric, font_size: f32) -> TopBarLayout {
    let mut menu_x = [0u32; 5];
    let mut menu_w = [0u32; 5];
    let mut x = TOP_BAR_PADDING_X;
    for (index, menu) in MENUS.iter().enumerate() {
        let item_width = (menu.title.chars().count() as u32)
            .saturating_mul(metric.width)
            .saturating_add(20)
            .max(44);
        menu_x[index] = x;
        menu_w[index] = item_width;
        x = x.saturating_add(item_width);
    }
    let menu_end = x.min(width);
    let status_width = if width >= 760 && menu_end.saturating_add(STATUS_PILL_WIDTH + 16) <= width {
        STATUS_PILL_WIDTH
    } else {
        0
    };
    let status = (status_width > 0).then(|| {
        Rect::new(
            width.saturating_sub(status_width.saturating_add(8)),
            MENU_BAR_HEIGHT.saturating_sub(22) / 2,
            status_width,
            22,
        )
    });
    let plus_x = width.saturating_sub(PLUS_BUTTON_WIDTH.saturating_add(8));
    let plus = Rect::new(
        plus_x,
        MENU_BAR_HEIGHT + TAB_ROW_HEIGHT.saturating_sub(24) / 2,
        PLUS_BUTTON_WIDTH,
        24,
    );
    let tabs_x = TOP_BAR_PADDING_X;
    let available = plus_x.saturating_sub(tabs_x.saturating_add(6)).max(48);
    let capacity = (available / TAB_WIDTH).max(1) as usize;
    let tab_width = if capacity == 1 && available < TAB_WIDTH {
        available.clamp(48, TAB_WIDTH)
    } else {
        (available / capacity as u32).min(TAB_MAX_WIDTH)
    };
    TopBarLayout {
        menu_x,
        menu_w,
        menu_end,
        tabs_x,
        tab_width,
        capacity,
        status,
        plus,
        metric,
        font_size,
        row_height: (metric.height + 10).max(24),
    }
}

fn menu_dropdown_rect(size: PhysicalSize<u32>, bar: &TopBarLayout, menu: usize) -> Rect {
    let items = MENUS[menu].items;
    let longest = items
        .iter()
        .map(|item| {
            item.label.chars().count()
                + item.shortcut.chars().count()
                + if item.shortcut.is_empty() { 0 } else { 2 }
        })
        .max()
        .unwrap_or(12) as u32;
    let width = longest
        .saturating_mul(bar.metric.width)
        .saturating_add(30)
        .max(190)
        .min(size.width.saturating_sub(16));
    let x = bar.menu_x[menu].min(size.width.saturating_sub(8).saturating_sub(width));
    let height = items.len() as u32 * bar.row_height;
    Rect::new(x, TAB_BAR_HEIGHT, width, height)
}

fn modal_rect(size: PhysicalSize<u32>, max_w: u32, max_h: u32, margin: u32) -> Rect {
    let available_w = size.width.saturating_sub(margin.saturating_mul(2));
    let available_h = size
        .height
        .saturating_sub(TAB_BAR_HEIGHT.saturating_add(margin.saturating_mul(2)));
    let w = max_w.min(available_w);
    let h = max_h.min(available_h);
    Rect::new(
        size.width.saturating_sub(w) / 2,
        TAB_BAR_HEIGHT + margin + available_h.saturating_sub(h) / 2,
        w,
        h,
    )
}

fn fit_text(text: &str, max_width: u32, metric: CellMetric) -> String {
    let max_chars = (max_width / metric.width.max(1)) as usize;
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    if max_chars <= 3 {
        return ".".repeat(max_chars);
    }
    let mut fitted: String = text.chars().take(max_chars - 3).collect();
    fitted.push_str("...");
    fitted
}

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
    center_horizontally: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum GlyphKey {
    Char(char, bool, bool, u32),
    Shaped {
        font_index: usize,
        glyph_id: u16,
        bold: bool,
        size_bits: u32,
    },
}

struct Terminal {
    parser: vt100::Parser<TerminalCallbacks>,
    links: Arc<Mutex<HyperlinkState>>,
    bell: Arc<AtomicBool>,
    bell_pending: bool,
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
    osc52: Arc<Mutex<Option<String>>>,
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
    wheel_line_remainder: f64,
    wheel_notch_remainder: f64,
    banner: banner::SessionBanner,
    banner_visible: bool,
    proxy: EventLoopProxy<()>,
    font: Vec<FontFace>,
    available_fonts: Vec<fonts::FontCandidate>,
    active_font_name: String,
    scale_context: ScaleContext,
    shape_context: ShapeContext,
    glyph_cache: GlyphCache,
    shape_cache: ShapeCache,
    metric: CellMetric,
    chrome_metric: CellMetric,
    chrome_font_size: f32,
    ui_metric: CellMetric,
    ui_font_size: f32,
    banner_metric: CellMetric,
    banner_font_size: f32,
    primary_ascii: [u16; 128],
    modifiers: ModifiersState,
    selection_start: Option<(u16, u16)>,
    selection_end: Option<(u16, u16)>,
    mouse_cell: (u16, u16),
    last_click_at: Option<Instant>,
    last_click_cell: (u16, u16),
    click_count: u8,
    last_tab_click: Option<(Instant, u32)>,
    selecting: bool,
    selection_dragged: bool,
    clipboard: Option<arboard::Clipboard>,
    cursor_position: (f64, f64),
    should_exit: bool,
    dragging_split: bool,
    dragging_tab: Option<usize>,
    dragging_scrollbar: bool,
    open_menu: Option<usize>,
    help_panel: Option<usize>,
    help_scroll: usize,
    palette_query: String,
    link_prompt: Option<String>,
    input_locked: bool,
    fullscreen: bool,
    default_font_size: u8,
    notice: Option<(String, Instant)>,
    settings: settings::Settings,
    system_high_contrast: bool,
    settings_path: PathBuf,
    workspace_path: PathBuf,
    workspace_restore_enabled: bool,
    workspace_restore_available: bool,
    bell_until: Option<Instant>,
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
    window_focused: bool,
    last_input_at: Option<Instant>,
    cursor_blink_visible: bool,
    output_redraw_due: bool,
    last_draw_at: Option<Instant>,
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
    pending_paste_risks: Vec<&'static str>,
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
    bell: Arc<AtomicBool>,
    command_blocks: Arc<Mutex<CommandBlockState>>,
    directory: Arc<Mutex<Option<PathBuf>>>,
    history_path: Option<PathBuf>,
    history_enabled: Arc<AtomicBool>,
    session_history: Arc<Mutex<history::SessionHistory>>,
    osc52: Arc<Mutex<Option<String>>>,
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
            bell: Arc::new(AtomicBool::new(false)),
            command_blocks: Arc::new(Mutex::new(CommandBlockState::default())),
            directory: Arc::new(Mutex::new(None)),
            history_path: None,
            history_enabled: Arc::new(AtomicBool::new(false)),
            session_history: Arc::new(Mutex::new(history::SessionHistory::default())),
            osc52: Arc::new(Mutex::new(None)),
        }
    }
}

impl vt100::Callbacks for TerminalCallbacks {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.bell.store(true, Ordering::Relaxed);
    }

    fn visual_bell(&mut self, _: &mut vt100::Screen) {
        self.bell.store(true, Ordering::Relaxed);
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        let decoded = String::from_utf8_lossy(title);
        *self.title.lock().unwrap_or_else(|e| e.into_inner()) = sanitize_window_title(&decoded);
    }

    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, ty: &[u8], data: &[u8]) {
        let params: [&[u8]; 3] = [b"52", ty, data];
        if let Some(text) = decode_osc52(&params) {
            *self.osc52.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
        }
    }

    // Clipboard reads from terminal output are never answered on purpose.
    fn paste_from_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8]) {}

    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        if params.first().copied() == Some(b"52") {
            if let Some(text) = decode_osc52(params) {
                *self.osc52.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
            }
            return;
        }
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

/// Decode an OSC 52 clipboard write. Only the clipboard/primary selections are
/// accepted, the payload and result are bounded, and terminal controls and bidi
/// overrides are removed before the text can reach the system clipboard.
fn decode_osc52(params: &[&[u8]]) -> Option<String> {
    let selection = params.get(1).copied().unwrap_or(b"");
    if !matches!(selection, b"" | b"c" | b"p" | b"s0") {
        return None;
    }
    let payload = params.get(2)?;
    if payload.is_empty() || payload == b"?" || payload.len() > MAX_OSC52_ENCODED_BYTES {
        return None;
    }
    let encoded: Vec<u8> = payload
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if encoded.is_empty() || encoded.len() > MAX_OSC52_ENCODED_BYTES {
        return None;
    }
    let decoded = BASE64_STANDARD
        .decode(&encoded)
        .or_else(|_| BASE64_STANDARD_NO_PAD.decode(&encoded))
        .ok()?;
    if decoded.is_empty() || decoded.len() > MAX_OSC52_TEXT_BYTES {
        return None;
    }
    let text = String::from_utf8_lossy(&decoded);
    let mut output = String::with_capacity(text.len());
    for ch in text.chars() {
        let code = ch as u32;
        let blocked_format = matches!(
            code,
            0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
        );
        if ch == '\n' || ch == '\t' || (!ch.is_control() && !blocked_format) {
            output.push(ch);
        }
    }
    (!output.is_empty()).then_some(output)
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

/// Decide whether a blinking cursor is in its visible phase. Input resets the
/// phase so the cursor stays solid while the user is typing.
fn cursor_should_show(
    blink: bool,
    focused: bool,
    now: Duration,
    last_input: Option<Duration>,
) -> bool {
    if !blink || !focused {
        return true;
    }
    let origin = last_input
        .filter(|elapsed| *elapsed <= now)
        .unwrap_or(Duration::ZERO);
    let phase = now.saturating_sub(origin).as_millis() / CURSOR_BLINK_INTERVAL.as_millis();
    phase.is_multiple_of(2)
}

/// Output-driven redraws are paced to avoid redundant frames during floods;
/// the first frame and all input-driven redraws still go out immediately.
fn output_frame_due(elapsed_since_last_draw: Option<Duration>) -> bool {
    elapsed_since_last_draw.is_none_or(|elapsed| elapsed >= MIN_OUTPUT_FRAME_INTERVAL)
}

/// Convert fractional wheel lines into whole lines while keeping the remainder,
/// so small touchpad deltas are not dropped.
fn accumulate_wheel(remainder: &mut f64, lines: f64) -> i32 {
    let total = *remainder + lines;
    let steps = total.trunc() as i32;
    *remainder = total - f64::from(steps);
    steps
}

/// Arrow-key bytes that move the shell cursor from `cursor` to `target` when
/// the user plain-clicks on the typing line. Only same-row clicks are moved.
fn click_cursor_move_bytes(
    cursor: (u16, u16),
    target: (u16, u16),
    cols: u16,
    application_cursor: bool,
) -> Option<Vec<u8>> {
    if cursor.0 != target.0 || target.1 >= cols || cursor.1 == target.1 {
        return None;
    }
    let key = if target.1 < cursor.1 {
        NamedKey::ArrowLeft
    } else {
        NamedKey::ArrowRight
    };
    let sequence = cursor_key_bytes(&key, application_cursor)?;
    let presses = usize::from(cursor.1.abs_diff(target.1).min(MAX_CLICK_CURSOR_STEPS));
    let mut bytes = Vec::with_capacity(sequence.len() * presses);
    for _ in 0..presses {
        bytes.extend_from_slice(sequence);
    }
    Some(bytes)
}

fn settings_panel_geometry(size: PhysicalSize<u32>, ui_metric: CellMetric) -> SettingsGeometry {
    let rect = Rect::new(
        16,
        TAB_BAR_HEIGHT + 8,
        size.width.saturating_sub(32),
        size.height.saturating_sub(TAB_BAR_HEIGHT + 18),
    );
    let header_h = (12 + ui_metric.height * 2 + 22).max(62);
    let footer_h = 36;
    let list_top = rect.y + header_h;
    let row_height = (ui_metric.height + 6).max(24);
    let list_height = rect.h.saturating_sub(header_h + footer_h);
    let visible_rows = (list_height / row_height).max(1) as usize;
    let value_offset = (rect.w * 52 / 100).max(240).min(rect.w.saturating_sub(120));
    SettingsGeometry {
        rect,
        list_top,
        row_height,
        visible_rows,
        value_offset,
    }
}

fn settings_layout_lines(entries: &[(SettingId, &'static str, String)]) -> Vec<(bool, usize)> {
    let mut lines = Vec::with_capacity(entries.len() + 5);
    let mut last_section = "";
    for (index, (id, _, _)) in entries.iter().enumerate() {
        let section = id.section();
        if section != last_section {
            lines.push((true, 0));
            last_section = section;
        }
        lines.push((false, index));
    }
    lines
}

fn settings_first_line(line_count: usize, selected_line: usize, visible_rows: usize) -> usize {
    let max_first = line_count.saturating_sub(visible_rows);
    if selected_line >= visible_rows {
        (selected_line + 1 - visible_rows).min(max_first)
    } else {
        0
    }
}

fn settings_click_target(
    size: PhysicalSize<u32>,
    ui_metric: CellMetric,
    entries: &[(SettingId, &'static str, String)],
    selected_index: usize,
    x: u32,
    y: u32,
) -> Option<(usize, bool)> {
    let geometry = settings_panel_geometry(size, ui_metric);
    if !geometry.rect.contains(x, y) || y < geometry.list_top {
        return None;
    }
    let row = ((y - geometry.list_top) / geometry.row_height.max(1)) as usize;
    if row >= geometry.visible_rows {
        return None;
    }
    let lines = settings_layout_lines(entries);
    let selected_line = lines
        .iter()
        .position(|&(is_header, index)| !is_header && index == selected_index)
        .unwrap_or(0);
    let first_line = settings_first_line(lines.len(), selected_line, geometry.visible_rows);
    let &(is_header, index) = lines.get(first_line + row)?;
    if is_header {
        return None;
    }
    Some((index, x >= geometry.rect.x + geometry.value_offset))
}

fn palette_geometry(
    size: PhysicalSize<u32>,
    ui_metric: CellMetric,
    match_count: usize,
    selection: usize,
) -> (Rect, u32, u32, usize, usize) {
    let row_h = (ui_metric.height * 2 + 12).max(40);
    let row_total = match_count.max(1);
    let desired_h = 96 + row_total.min(8) as u32 * row_h + 36;
    let rect = modal_rect(size, 740, desired_h, 16);
    let footer_y = rect.bottom().saturating_sub(36);
    let rows_top = rect.y + 96;
    let list_height = footer_y.saturating_sub(rows_top + 6);
    let visible_rows = (list_height / row_h).max(1) as usize;
    let selection = if match_count == 0 {
        0
    } else {
        selection.min(match_count - 1)
    };
    let first_row = selection.saturating_sub(visible_rows.saturating_sub(1));
    (rect, rows_top, row_h, visible_rows, first_row)
}

fn resource_geometry(
    size: PhysicalSize<u32>,
    ui_metric: CellMetric,
    selection: usize,
) -> (Rect, u32, u32, usize, usize) {
    let rect = modal_rect(
        size,
        880,
        size.height.saturating_sub(TAB_BAR_HEIGHT + 32),
        16,
    );
    let footer_y = rect.bottom().saturating_sub(30);
    let rows_top = rect.y + 12 + (ui_metric.height + 2) * 4 + 14;
    let row_h = (ui_metric.height + 8).max(22);
    let visible_rows = (footer_y.saturating_sub(rows_top + 8) / row_h).max(1) as usize;
    let first_row = selection.saturating_sub(visible_rows.saturating_sub(1));
    (rect, rows_top, row_h, visible_rows, first_row)
}

fn history_search_geometry(
    size: PhysicalSize<u32>,
    ui_metric: CellMetric,
    selection: usize,
) -> (Rect, u32, u32, usize, usize) {
    let rect = modal_rect(
        size,
        880,
        size.height.saturating_sub(TAB_BAR_HEIGHT + 32).min(390),
        16,
    );
    let footer_y = rect.bottom().saturating_sub(32);
    let rows_top = rect.y + 14 + (ui_metric.height + 4) * 2 + 10;
    let row_h = (ui_metric.height * 2 + 10).max(38);
    let visible_rows = (footer_y.saturating_sub(rows_top + 8) / row_h).max(1) as usize;
    let first = selection.saturating_sub(visible_rows.saturating_sub(1));
    (rect, rows_top, row_h, visible_rows, first)
}

fn help_panel_geometry(size: PhysicalSize<u32>, ui_metric: CellMetric, panel: usize) -> Rect {
    let row_h = (ui_metric.height + 10).max(26);
    let total_rows = if panel == 0 {
        SHORTCUT_HELP.len()
    } else {
        ABOUT_LINES.len()
    };
    let desired_h = 104 + total_rows.min(14) as u32 * row_h;
    modal_rect(size, 740, desired_h, 16)
}

fn command_blocks_geometry(
    size: PhysicalSize<u32>,
    ui_metric: CellMetric,
    block_count: usize,
) -> (Rect, u32, u32, usize) {
    let row_h = (ui_metric.height + 8).max(24);
    let desired_h = 96 + block_count.clamp(1, 8) as u32 * row_h + 36;
    let rect = modal_rect(size, 780, desired_h, 16);
    let footer_y = rect.bottom().saturating_sub(34);
    let rows_top = rect.y + 14 + (ui_metric.height + 4) * 2 + 10;
    let visible_rows = (footer_y.saturating_sub(rows_top + 8) / row_h).max(1) as usize;
    (rect, rows_top, row_h, visible_rows)
}

fn list_row_at(rows_top: u32, row_h: u32, visible_rows: usize, y: u32) -> Option<usize> {
    if y < rows_top || row_h == 0 {
        return None;
    }
    let row = ((y - rows_top) / row_h) as usize;
    (row < visible_rows).then_some(row)
}

struct SettingsGeometry {
    rect: Rect,
    list_top: u32,
    row_height: u32,
    visible_rows: usize,
    value_offset: u32,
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

/// Text produced by a logical key. On Linux, macOS, and Windows, winit reports
/// the spacebar as `NamedKey::Space` instead of `Key::Character(" ")`, so text
/// entry must accept both forms.
fn key_text(key: &Key) -> Option<&str> {
    match key {
        Key::Character(text) => Some(text.as_str()),
        Key::Named(NamedKey::Space) => Some(" "),
        _ => None,
    }
}

/// Terminal modifier parameter for CSI/SS3 key sequences (xterm encoding).
fn modifier_parameter(modifiers: ModifiersState) -> u8 {
    let mut value = 1u8;
    if modifiers.shift_key() {
        value += 1;
    }
    if modifiers.alt_key() {
        value += 2;
    }
    if modifiers.control_key() {
        value += 4;
    }
    value
}

fn cursor_sequence(final_byte: char, application_cursor: bool, parameter: u8) -> Vec<u8> {
    if parameter > 1 {
        format!("\x1b[1;{parameter}{final_byte}").into_bytes()
    } else if application_cursor {
        format!("\x1bO{final_byte}").into_bytes()
    } else {
        format!("\x1b[{final_byte}").into_bytes()
    }
}

fn tilde_sequence(number: u16, parameter: u8) -> Vec<u8> {
    if parameter > 1 {
        format!("\x1b[{number};{parameter}~").into_bytes()
    } else {
        format!("\x1b[{number}~").into_bytes()
    }
}

fn function_sequence(final_byte: char, parameter: u8) -> Vec<u8> {
    if parameter > 1 {
        format!("\x1b[1;{parameter}{final_byte}").into_bytes()
    } else {
        format!("\x1bO{final_byte}").into_bytes()
    }
}

fn control_byte(ch: char) -> Option<u8> {
    match ch {
        '@' => Some(0x00),
        'a'..='z' => Some((ch as u8) - b'a' + 1),
        'A'..='Z' => Some((ch as u8) - b'A' + 1),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        '?' => Some(0x7f),
        _ => None,
    }
}

/// Keyboard protocol options for one terminal key event.
#[derive(Clone, Copy, Debug, Default)]
struct KeyEncoding {
    application_cursor: bool,
    kitty_flags: u16,
    modify_other_keys: bool,
    /// 1 = press, 2 = repeat, 3 = release.
    event_type: u8,
}

impl KeyEncoding {
    #[cfg(test)]
    fn legacy(application_cursor: bool) -> Self {
        Self {
            application_cursor,
            event_type: 1,
            ..Self::default()
        }
    }
}

fn kitty_modifier_bits(modifiers: ModifiersState) -> u8 {
    let mut bits = 0u8;
    if modifiers.shift_key() {
        bits |= 1;
    }
    if modifiers.alt_key() {
        bits |= 2;
    }
    if modifiers.control_key() {
        bits |= 4;
    }
    if modifiers.super_key() {
        bits |= 8;
    }
    bits
}

#[allow(clippy::too_many_arguments)]
fn kitty_csi_u(
    code: u32,
    modifiers: ModifiersState,
    flags: u16,
    event_type: u8,
    shifted: Option<char>,
    text: Option<&str>,
) -> Vec<u8> {
    let mut key_field = code.to_string();
    if flags & 4 != 0
        && modifiers.shift_key()
        && let Some(shifted) = shifted
        && shifted as u32 != code
    {
        key_field.push(':');
        key_field.push_str(&(shifted as u32).to_string());
    }
    let modifier_value = 1 + kitty_modifier_bits(modifiers);
    let text_field = if flags & 16 != 0 {
        text.map(|value| {
            value
                .chars()
                .filter(|ch| !ch.is_control())
                .map(|ch| (ch as u32).to_string())
                .collect::<Vec<_>>()
                .join(":")
        })
        .filter(|value| !value.is_empty())
    } else {
        None
    };
    if modifier_value == 1 && event_type == 1 && text_field.is_none() {
        return format!("\x1b[{key_field}u").into_bytes();
    }
    let mut params = format!("\x1b[{key_field};{modifier_value}");
    if flags & 2 != 0 && event_type > 1 {
        params.push(':');
        params.push_str(&event_type.to_string());
    }
    if let Some(text_field) = text_field {
        params.push(';');
        params.push_str(&text_field);
    }
    params.push('u');
    params.into_bytes()
}

enum FunctionalKey {
    Cursor(char),
    Tilde(u16),
    Ss3(char),
}

fn functional_key(named: &NamedKey) -> Option<(FunctionalKey, Option<u8>)> {
    Some(match named {
        NamedKey::ArrowUp => (FunctionalKey::Cursor('A'), None),
        NamedKey::ArrowDown => (FunctionalKey::Cursor('B'), None),
        NamedKey::ArrowRight => (FunctionalKey::Cursor('C'), None),
        NamedKey::ArrowLeft => (FunctionalKey::Cursor('D'), None),
        NamedKey::Home => (FunctionalKey::Cursor('H'), None),
        NamedKey::End => (FunctionalKey::Cursor('F'), None),
        NamedKey::Delete => (FunctionalKey::Tilde(3), None),
        NamedKey::Insert => (FunctionalKey::Tilde(2), None),
        NamedKey::PageUp => (FunctionalKey::Tilde(5), None),
        NamedKey::PageDown => (FunctionalKey::Tilde(6), None),
        NamedKey::F1 => (FunctionalKey::Ss3('P'), None),
        NamedKey::F2 => (FunctionalKey::Ss3('Q'), None),
        NamedKey::F3 => (FunctionalKey::Ss3('R'), None),
        NamedKey::F4 => (FunctionalKey::Ss3('S'), None),
        NamedKey::F5 => (FunctionalKey::Tilde(15), None),
        NamedKey::F6 => (FunctionalKey::Tilde(17), None),
        NamedKey::F7 => (FunctionalKey::Tilde(18), None),
        NamedKey::F8 => (FunctionalKey::Tilde(19), None),
        NamedKey::F9 => (FunctionalKey::Tilde(20), None),
        NamedKey::F10 => (FunctionalKey::Tilde(21), None),
        NamedKey::F11 => (FunctionalKey::Tilde(23), None),
        NamedKey::F12 => (FunctionalKey::Tilde(24), None),
        NamedKey::F13 => (FunctionalKey::Ss3('P'), Some(2)),
        NamedKey::F14 => (FunctionalKey::Ss3('Q'), Some(2)),
        NamedKey::F15 => (FunctionalKey::Ss3('R'), Some(2)),
        NamedKey::F16 => (FunctionalKey::Ss3('S'), Some(2)),
        NamedKey::F17 => (FunctionalKey::Tilde(15), Some(2)),
        NamedKey::F18 => (FunctionalKey::Tilde(17), Some(2)),
        NamedKey::F19 => (FunctionalKey::Tilde(18), Some(2)),
        NamedKey::F20 => (FunctionalKey::Tilde(19), Some(2)),
        NamedKey::F21 => (FunctionalKey::Tilde(20), Some(2)),
        NamedKey::F22 => (FunctionalKey::Tilde(21), Some(2)),
        NamedKey::F23 => (FunctionalKey::Tilde(23), Some(2)),
        NamedKey::F24 => (FunctionalKey::Tilde(24), Some(2)),
        _ => return None,
    })
}

fn functional_sequence(
    named: &NamedKey,
    modifiers: ModifiersState,
    application_cursor: bool,
    flags: u16,
    event_type: u8,
) -> Option<Vec<u8>> {
    let (kind, forced_parameter) = functional_key(named)?;
    let parameter = forced_parameter.unwrap_or_else(|| modifier_parameter(modifiers));
    let event = if flags & 2 != 0 { event_type } else { 1 };
    let parameter = if event > 1 {
        format!("{parameter}:{event}")
    } else {
        parameter.to_string()
    };
    let bytes = match kind {
        FunctionalKey::Cursor(final_byte) => {
            if parameter != "1" {
                format!("\x1b[1;{parameter}{final_byte}").into_bytes()
            } else if application_cursor {
                format!("\x1bO{final_byte}").into_bytes()
            } else {
                format!("\x1b[{final_byte}").into_bytes()
            }
        }
        FunctionalKey::Ss3(final_byte) => {
            if parameter != "1" {
                format!("\x1b[1;{parameter}{final_byte}").into_bytes()
            } else {
                format!("\x1bO{final_byte}").into_bytes()
            }
        }
        FunctionalKey::Tilde(number) => {
            if parameter != "1" {
                format!("\x1b[{number};{parameter}~").into_bytes()
            } else {
                format!("\x1b[{number}~").into_bytes()
            }
        }
    };
    Some(bytes)
}

/// Encode a key with Kitty keyboard progressive enhancements.
#[allow(clippy::too_many_arguments)]
fn kitty_key_bytes(
    key: &Key,
    modifiers: ModifiersState,
    application_cursor: bool,
    flags: u16,
    event_type: u8,
    unshifted: Option<char>,
    shifted: Option<char>,
    text: Option<&str>,
) -> Option<Vec<u8>> {
    let all_keys = flags & 8 != 0;
    let event = if flags & 2 != 0 { event_type.max(1) } else { 1 };
    if let Key::Named(named) = key
        && let Some(bytes) = functional_sequence(named, modifiers, application_cursor, flags, event)
    {
        return Some(bytes);
    }
    let ctrl = modifiers.control_key();
    let alt = modifiers.alt_key();
    let super_key = modifiers.super_key();
    let shift = modifiers.shift_key();
    let text_key = key_text(key);
    let base_codepoint = match key {
        Key::Character(value) => {
            unshifted.or_else(|| value.chars().next().map(|ch| ch.to_ascii_lowercase()))
        }
        Key::Named(NamedKey::Space) => Some(' '),
        Key::Named(NamedKey::Enter) => Some('\r'),
        Key::Named(NamedKey::Tab) => Some('\t'),
        Key::Named(NamedKey::Backspace) => Some('\x7f'),
        Key::Named(NamedKey::Escape) => Some('\x1b'),
        _ => None,
    };
    if let Key::Named(named) = key {
        let code = match named {
            NamedKey::Enter => 13,
            NamedKey::Tab => 9,
            NamedKey::Backspace => 127,
            NamedKey::Escape => 27,
            NamedKey::Space => 32,
            _ => 0,
        };
        if code != 0 {
            let modified = ctrl
                || alt
                || super_key
                || (shift
                    && matches!(named, NamedKey::Enter | NamedKey::Tab | NamedKey::Backspace));
            if !all_keys {
                if !modified {
                    if matches!(named, NamedKey::Escape) {
                        return Some(kitty_csi_u(27, modifiers, flags, event, None, text));
                    }
                    if event == 3 {
                        return None;
                    }
                    return Some(match named {
                        NamedKey::Enter => b"\r".to_vec(),
                        NamedKey::Tab => b"\t".to_vec(),
                        NamedKey::Backspace => vec![0x7f],
                        NamedKey::Space => b" ".to_vec(),
                        _ => return None,
                    });
                }
                return Some(kitty_csi_u(code, modifiers, flags, event, shifted, text));
            }
            return Some(kitty_csi_u(code, modifiers, flags, event, shifted, text));
        }
        if all_keys {
            let modifier_code = match named {
                NamedKey::Shift => Some(57441),
                NamedKey::Control => Some(57442),
                NamedKey::Alt => Some(57443),
                NamedKey::Super => Some(57444),
                _ => None,
            };
            if let Some(code) = modifier_code {
                return Some(kitty_csi_u(code, modifiers, flags, event, None, None));
            }
        }
        return None;
    }
    let code = base_codepoint? as u32;
    let modified = ctrl || alt || super_key;
    if !all_keys {
        if !modified {
            if event == 3 {
                return None;
            }
            if let Some(text) = text_key {
                return Some(text.as_bytes().to_vec());
            }
            return None;
        }
        return Some(kitty_csi_u(code, modifiers, flags, event, shifted, text));
    }
    Some(kitty_csi_u(code, modifiers, flags, event, shifted, text))
}

/// Encode modified keys for xterm modifyOtherKeys fallback.
fn modify_other_keys_bytes(
    key: &Key,
    modifiers: ModifiersState,
    unshifted: Option<char>,
) -> Option<Vec<u8>> {
    if modifiers.super_key() {
        return None;
    }
    let ctrl = modifiers.control_key();
    let alt = modifiers.alt_key();
    let shift = modifiers.shift_key();
    let (code, modified) = match key {
        Key::Named(NamedKey::Enter) => (13, ctrl || alt || shift),
        Key::Named(NamedKey::Tab) => (9, ctrl || alt || shift),
        Key::Named(NamedKey::Backspace) => (127, ctrl || alt || shift),
        Key::Named(NamedKey::Escape) => (27, ctrl || alt || shift),
        Key::Named(NamedKey::Space) => (32, ctrl || alt),
        Key::Character(value) if ctrl || alt => {
            let ch =
                unshifted.or_else(|| value.chars().next().map(|ch| ch.to_ascii_lowercase()))?;
            (ch as u32, true)
        }
        _ => return None,
    };
    if !modified {
        return None;
    }
    let parameter = modifier_parameter(modifiers);
    Some(format!("\x1b[27;{parameter};{code}~").into_bytes())
}

/// Legacy xterm key encoding.
fn legacy_key_bytes(
    key: &Key,
    modifiers: ModifiersState,
    application_cursor: bool,
) -> Option<Vec<u8>> {
    if modifiers.super_key() {
        return None;
    }
    let ctrl = modifiers.control_key();
    let alt = modifiers.alt_key();
    if let Some(text) = key_text(key) {
        if ctrl {
            let byte = if matches!(key, Key::Named(NamedKey::Space)) {
                0
            } else {
                let mut chars = text.chars();
                let first = chars.next()?;
                if chars.next().is_some() {
                    return None;
                }
                control_byte(first)?
            };
            let mut output = Vec::new();
            if alt {
                output.push(0x1b);
            }
            output.push(byte);
            return Some(output);
        }
        if alt {
            let mut output = vec![0x1b];
            output.extend_from_slice(text.as_bytes());
            return Some(output);
        }
        return Some(text.as_bytes().to_vec());
    }
    let Key::Named(named) = key else {
        return None;
    };
    let parameter = modifier_parameter(modifiers);
    let bytes = match named {
        NamedKey::Enter => {
            if alt {
                vec![0x1b, b'\r']
            } else {
                vec![b'\r']
            }
        }
        NamedKey::Backspace => {
            let byte = if ctrl { 0x08 } else { 0x7f };
            if alt { vec![0x1b, byte] } else { vec![byte] }
        }
        NamedKey::Tab => {
            if modifiers.shift_key() {
                if parameter == 2 {
                    b"\x1b[Z".to_vec()
                } else {
                    format!("\x1b[1;{parameter}Z").into_bytes()
                }
            } else if alt {
                vec![0x1b, b'\t']
            } else {
                vec![b'\t']
            }
        }
        NamedKey::Escape => {
            if alt {
                vec![0x1b, 0x1b]
            } else {
                vec![0x1b]
            }
        }
        NamedKey::Delete => tilde_sequence(3, parameter),
        NamedKey::Insert => tilde_sequence(2, parameter),
        NamedKey::PageUp => tilde_sequence(5, parameter),
        NamedKey::PageDown => tilde_sequence(6, parameter),
        NamedKey::ArrowUp => cursor_sequence('A', application_cursor, parameter),
        NamedKey::ArrowDown => cursor_sequence('B', application_cursor, parameter),
        NamedKey::ArrowRight => cursor_sequence('C', application_cursor, parameter),
        NamedKey::ArrowLeft => cursor_sequence('D', application_cursor, parameter),
        NamedKey::Home => cursor_sequence('H', application_cursor, parameter),
        NamedKey::End => cursor_sequence('F', application_cursor, parameter),
        NamedKey::F1 => function_sequence('P', parameter),
        NamedKey::F2 => function_sequence('Q', parameter),
        NamedKey::F3 => function_sequence('R', parameter),
        NamedKey::F4 => function_sequence('S', parameter),
        NamedKey::F5 => tilde_sequence(15, parameter),
        NamedKey::F6 => tilde_sequence(17, parameter),
        NamedKey::F7 => tilde_sequence(18, parameter),
        NamedKey::F8 => tilde_sequence(19, parameter),
        NamedKey::F9 => tilde_sequence(20, parameter),
        NamedKey::F10 => tilde_sequence(21, parameter),
        NamedKey::F11 => tilde_sequence(23, parameter),
        NamedKey::F12 => tilde_sequence(24, parameter),
        NamedKey::F13 => function_sequence('P', 2),
        NamedKey::F14 => function_sequence('Q', 2),
        NamedKey::F15 => function_sequence('R', 2),
        NamedKey::F16 => function_sequence('S', 2),
        NamedKey::F17 => tilde_sequence(15, 2),
        NamedKey::F18 => tilde_sequence(17, 2),
        NamedKey::F19 => tilde_sequence(18, 2),
        NamedKey::F20 => tilde_sequence(19, 2),
        NamedKey::F21 => tilde_sequence(20, 2),
        NamedKey::F22 => tilde_sequence(21, 2),
        NamedKey::F23 => tilde_sequence(23, 2),
        NamedKey::F24 => tilde_sequence(24, 2),
        _ => return None,
    };
    Some(bytes)
}

#[allow(clippy::too_many_arguments)]
fn terminal_key_bytes_with(
    key: &Key,
    modifiers: ModifiersState,
    encoding: KeyEncoding,
    unshifted: Option<char>,
    shifted: Option<char>,
    text: Option<&str>,
) -> Option<Vec<u8>> {
    let flags = if modifiers.super_key() {
        0
    } else {
        encoding.kitty_flags
    };
    if flags & 0x9 != 0 {
        return kitty_key_bytes(
            key,
            modifiers,
            encoding.application_cursor,
            flags,
            encoding.event_type,
            unshifted,
            shifted,
            text,
        );
    }
    if encoding.modify_other_keys
        && let Some(bytes) = modify_other_keys_bytes(key, modifiers, unshifted)
    {
        return Some(bytes);
    }
    legacy_key_bytes(key, modifiers, encoding.application_cursor)
}

/// Encode a key event with the active terminal keyboard protocol.
fn encode_key_event(
    event: &KeyEvent,
    modifiers: ModifiersState,
    encoding: KeyEncoding,
) -> Option<Vec<u8>> {
    // Windows and some layouts report AltGr as Ctrl+Alt while also producing
    // printable text. Send that text instead of a Ctrl+Alt escape sequence.
    if modifiers.control_key()
        && modifiers.alt_key()
        && !modifiers.super_key()
        && let Some(text) = event.text.as_deref()
        && !text.is_empty()
        && text.chars().all(|ch| !ch.is_control())
    {
        return Some(text.as_bytes().to_vec());
    }
    let unshifted_key = event.key_without_modifiers();
    let unshifted = match &unshifted_key {
        Key::Character(value) => value.chars().next(),
        _ => None,
    };
    let logical = key_text(&event.logical_key).and_then(|value| value.chars().next());
    let shifted = if modifiers.shift_key() {
        logical.filter(|ch| !ch.is_control() && Some(*ch) != unshifted)
    } else {
        None
    };
    terminal_key_bytes_with(
        &event.logical_key,
        modifiers,
        encoding,
        unshifted,
        shifted,
        event.text.as_deref(),
    )
}

/// Encode a terminal keypress with legacy xterm rules.
#[cfg(test)]
fn terminal_key_bytes(
    key: &Key,
    modifiers: ModifiersState,
    application_cursor: bool,
) -> Option<Vec<u8>> {
    terminal_key_bytes_with(
        key,
        modifiers,
        KeyEncoding::legacy(application_cursor),
        None,
        None,
        None,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingId {
    Theme,
    FontFamily,
    FontSize,
    UnlimitedScrollback,
    Scrollback,
    Background,
    Foreground,
    Accent,
    WindowPadding,
    CursorShape,
    CursorBlink,
    ShowScrollbar,
    WindowDecorations,
    RememberWindowSize,
    CopyOnSelect,
    MouseClickCursor,
    StartupBanner,
    Bell,
    RestoreSession,
    RestoreScrollback,
    HighContrast,
    LocalHistory,
    Osc52Clipboard,
    PasteGuard,
    EfficiencyMode,
    TrimWorkingSets,
}

impl SettingId {
    fn section(self) -> &'static str {
        match self {
            Self::Theme
            | Self::FontFamily
            | Self::FontSize
            | Self::WindowPadding
            | Self::CursorShape
            | Self::CursorBlink
            | Self::ShowScrollbar
            | Self::Background
            | Self::Foreground
            | Self::Accent => "Appearance",
            Self::WindowDecorations | Self::RememberWindowSize | Self::CopyOnSelect => "Window",
            Self::UnlimitedScrollback
            | Self::Scrollback
            | Self::MouseClickCursor
            | Self::Bell
            | Self::StartupBanner
            | Self::HighContrast
            | Self::LocalHistory
            | Self::Osc52Clipboard
            | Self::PasteGuard => "Terminal",
            Self::RestoreSession | Self::RestoreScrollback => "Session",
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
    // SAFETY: `preferences` is a live stack value whose `cbSize` matches its
    // own type, and the pointer stays valid for the call.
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
                .with_min_inner_size(LogicalSize::new(
                    f64::from(MIN_WINDOW_WIDTH),
                    f64::from(MIN_WINDOW_HEIGHT),
                ))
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
    let workspace_restore_available = args.command_args.is_empty();
    let workspace_restore_enabled = workspace_restore_available && settings.restore_session;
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
    let available_fonts = fonts::discover_fonts();
    let (font, active_font_name) = load_font(&settings.font_family, &available_fonts)?;
    let font_size = f32::from(settings.font_size);
    let metric = measure_cell(&font, font_size);
    let chrome_font_size = chrome_font_size(settings.font_size);
    let chrome_metric = measure_cell(&font, chrome_font_size);
    let ui_font_size = font_size.clamp(11.0, 15.0);
    let ui_metric = measure_cell(&font, ui_font_size);
    let banner_font_size = font_size.clamp(11.0, 16.0);
    let banner_metric = measure_cell(&font, banner_font_size);
    let primary_ascii = ascii_charmap(&font[0]);
    let size = window.inner_size();
    let padding = u32::from(settings.window_padding);
    let (cols, rows) = grid_size(size, metric, padding, settings.show_scrollbar);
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
        let (mut terminal, output_rx) = match spawn_shell(
            &command,
            proxy.clone(),
            cols,
            rows,
            settings.effective_scrollback(),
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
        if settings.restore_scrollback
            && let Some(snapshot) = layout.and_then(|layout| layout.left_scrollback_bytes())
        {
            restore_terminal_snapshot(&mut terminal, &snapshot);
        }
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
            let (pane_cols, pane_rows) = grid_size(
                PhysicalSize::new(pane_width, size.height),
                metric,
                padding,
                settings.show_scrollbar,
            );
            match spawn_shell(
                &Args {
                    shell: args.shell.clone(),
                    command_args: Vec::new(),
                },
                proxy.clone(),
                pane_cols,
                pane_rows,
                settings.effective_scrollback(),
                layout.and_then(|layout| layout.right_directory.as_deref()),
                HistoryCapture {
                    path: history_path.clone(),
                    enabled: history_enabled.clone(),
                    entries: session_history.clone(),
                },
            ) {
                Ok((mut terminal, output_rx)) => {
                    if settings.restore_scrollback
                        && let Some(snapshot) =
                            layout.and_then(|layout| layout.right_scrollback_bytes())
                    {
                        restore_terminal_snapshot(&mut terminal, &snapshot);
                    }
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
            let (left_cols, left_rows) =
                grid_size(left_size, metric, padding, settings.show_scrollbar);
            let (right_cols, right_rows) =
                grid_size(right_size, metric, padding, settings.show_scrollbar);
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
        wheel_line_remainder: 0.0,
        wheel_notch_remainder: 0.0,
        banner: session_banner,
        banner_visible,
        proxy,
        font,
        available_fonts,
        active_font_name,
        scale_context: ScaleContext::new(),
        shape_context: ShapeContext::new(),
        glyph_cache: GlyphCache::default(),
        shape_cache: ShapeCache::default(),
        metric,
        chrome_metric,
        chrome_font_size,
        ui_metric,
        ui_font_size,
        banner_metric,
        banner_font_size,
        primary_ascii,
        modifiers: ModifiersState::empty(),
        selection_start: None,
        selection_end: None,
        mouse_cell: (0, 0),
        last_click_at: None,
        last_click_cell: (0, 0),
        click_count: 0,
        last_tab_click: None,
        selecting: false,
        selection_dragged: false,
        clipboard,
        cursor_position: (0.0, 0.0),
        should_exit: false,
        dragging_split: false,
        dragging_tab: None,
        dragging_scrollbar: false,
        open_menu: None,
        help_panel: None,
        help_scroll: 0,
        palette_query: String::new(),
        link_prompt: None,
        input_locked: false,
        fullscreen: false,
        default_font_size: settings.font_size,
        notice: None,
        settings,
        system_high_contrast,
        settings_path,
        workspace_path,
        workspace_restore_enabled,
        workspace_restore_available,
        bell_until: None,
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
        window_focused: true,
        last_input_at: None,
        cursor_blink_visible: true,
        output_redraw_due: false,
        last_draw_at: None,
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
        pending_paste_risks: Vec::new(),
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
        let mut deadline: Option<Instant> = None;
        if app.resource_panel_open
            && let Some(sampled_at) = app.resource_sampled_at
        {
            deadline = Some(sampled_at + Duration::from_secs(1));
        }
        if let Some((_, until)) = &app.notice
            && *until > Instant::now()
        {
            deadline = Some(deadline.map_or(*until, |current| current.min(*until)));
        }
        if let Some(until) = app.bell_until
            && until > Instant::now()
        {
            deadline = Some(deadline.map_or(until, |current| current.min(until)));
        }
        if app.output_redraw_due {
            let due_at = app
                .last_draw_at
                .map_or_else(Instant::now, |last| last + MIN_OUTPUT_FRAME_INTERVAL);
            deadline = Some(deadline.map_or(due_at, |current| current.min(due_at)));
        }
        if let Some(blink) = app.next_cursor_blink_deadline() {
            deadline = Some(deadline.map_or(blink, |current| current.min(blink)));
        }
        if let Some(deadline) = deadline {
            target.set_control_flow(ControlFlow::WaitUntil(deadline));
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
                let mut bell = false;
                for (index, tab) in app.tabs.iter_mut().enumerate() {
                    let main_changed = !tab.terminal.output_paused
                        && drain_pane_output(
                            &mut tab.terminal,
                            &tab.output_rx,
                            foreground,
                            background,
                        );
                    bell |= std::mem::take(&mut tab.terminal.bell_pending);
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
                        bell |= std::mem::take(&mut pane.terminal.bell_pending);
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
                if bell {
                    app.ring_bell();
                }
                if app.banner_visible
                    && any_changed
                    && app.active_terminal().parser.screen().alternate_screen()
                {
                    app.banner_visible = false;
                    app.window.request_redraw();
                }
                if active_changed {
                    app.update_window_title();
                }
                let mut osc52_writes = Vec::new();
                for tab in &app.tabs {
                    let terminals = std::iter::once(&tab.terminal)
                        .chain(tab.right.as_ref().map(|pane| &pane.terminal));
                    for terminal in terminals {
                        let pending = terminal
                            .osc52
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .take();
                        if let Some(text) = pending {
                            osc52_writes.push(text);
                        }
                    }
                }
                if let Some(text) = osc52_writes.pop() {
                    if app.settings.allow_osc52 {
                        let copied = app
                            .clipboard
                            .as_mut()
                            .is_some_and(|clipboard| clipboard.set_text(text).is_ok());
                        if copied {
                            app.set_notice("OSC 52: clipboard updated by terminal");
                        } else {
                            app.set_notice("OSC 52: clipboard unavailable");
                        }
                    } else {
                        app.set_notice("OSC 52 write blocked - enable in Preferences");
                    }
                }
                if any_changed && !app.active_terminal().modes.synchronized_updates() {
                    if output_frame_due(app.last_draw_at.map(|last| last.elapsed())) {
                        app.window.request_redraw();
                    } else {
                        app.output_redraw_due = true;
                    }
                }
            }
            Event::WindowEvent { window_id, event } if window_id == app.window.id() => {
                if let Some(adapter) = &mut app.accessibility_adapter {
                    adapter.process_event(&app.window, &event);
                }
                match event {
                    WindowEvent::CloseRequested => {
                        app.shutdown();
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
                        if app.modal_overlay_open() {
                            let lines = match delta {
                                winit::event::MouseScrollDelta::LineDelta(_, y) => {
                                    f64::from(y) * 3.0
                                }
                                winit::event::MouseScrollDelta::PixelDelta(p) => p.y / 8.0,
                            };
                            let steps = accumulate_wheel(&mut app.wheel_line_remainder, lines);
                            if steps != 0 {
                                app.scroll_active_overlay(steps);
                            }
                            return;
                        }
                        if app.banner_visible {
                            return;
                        }
                        if (MENU_BAR_HEIGHT..TAB_BAR_HEIGHT)
                            .contains(&(app.cursor_position.1.max(0.0) as u32))
                        {
                            let lines = match delta {
                                winit::event::MouseScrollDelta::LineDelta(_, y) => {
                                    f64::from(y) * 3.0
                                }
                                winit::event::MouseScrollDelta::PixelDelta(p) => p.y / 8.0,
                            };
                            let steps = accumulate_wheel(&mut app.wheel_line_remainder, lines);
                            let count = app.tabs.len();
                            if steps != 0 && count > 1 {
                                let next = if steps > 0 {
                                    (app.active_tab + count - 1) % count
                                } else {
                                    (app.active_tab + 1) % count
                                };
                                app.activate_tab(next);
                            }
                            return;
                        }
                        let lines = match delta {
                            winit::event::MouseScrollDelta::LineDelta(_, y) => f64::from(y) * 3.0,
                            winit::event::MouseScrollDelta::PixelDelta(p) => p.y / 8.0,
                        };
                        let steps = accumulate_wheel(&mut app.wheel_line_remainder, lines);
                        if steps == 0 {
                            return;
                        }
                        app.wheel_notch_remainder += f64::from(steps) / 3.0;
                        let notches_signed = app.wheel_notch_remainder.trunc() as i32;
                        app.wheel_notch_remainder -= f64::from(notches_signed);
                        if app.modifiers.control_key() || app.modifiers.super_key() {
                            if notches_signed != 0 {
                                let next = if notches_signed > 0 {
                                    app.settings.font_size.saturating_add(1)
                                } else {
                                    app.settings.font_size.saturating_sub(1)
                                };
                                app.set_font_size(next);
                            }
                            return;
                        }
                        if notches_signed != 0 {
                            app.mouse_cell =
                                app.pixel_to_cell(app.cursor_position.0, app.cursor_position.1);
                            let notches = notches_signed.unsigned_abs() as usize;
                            if app.report_mouse_wheel(notches_signed > 0, notches) {
                                return;
                            }
                            if !app.modifiers.shift_key()
                                && app.active_terminal().parser.screen().alternate_screen()
                            {
                                let key = if notches_signed > 0 {
                                    NamedKey::ArrowUp
                                } else {
                                    NamedKey::ArrowDown
                                };
                                let application_cursor =
                                    app.active_terminal().parser.screen().application_cursor();
                                if let Some(sequence) = cursor_key_bytes(&key, application_cursor) {
                                    for _ in 0..notches.clamp(1, 5) {
                                        app.write_input(sequence);
                                    }
                                    return;
                                }
                            }
                        }
                        if notches_signed == 0 {
                            return;
                        }
                        let terminal = app.active_terminal();
                        let target = (terminal.scroll + steps)
                            .clamp(0, terminal.parser.screen().scrollback_len() as i32);
                        app.scroll_terminal(target);
                    }
                    WindowEvent::CursorMoved { position, .. } => {
                        app.cursor_position = (position.x, position.y);
                        if let Some(source) = app.dragging_tab
                            && position.y >= f64::from(MENU_BAR_HEIGHT)
                            && position.y < f64::from(TAB_BAR_HEIGHT)
                        {
                            let width = app.window.inner_size().width;
                            let bar = app.top_bar(width);
                            let visible_start = app.first_visible_tab(width);
                            let relative = (position.x.max(0.0) as u32).saturating_sub(bar.tabs_x);
                            let destination = (visible_start
                                + (relative / bar.tab_width.max(1)) as usize)
                                .min(app.tabs.len().saturating_sub(1))
                                .min(visible_start + bar.capacity - 1);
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
                        if app.dragging_scrollbar {
                            app.scrollbar_drag(position.y);
                            app.window.request_redraw();
                            return;
                        }
                        if app.active_overlay().is_none()
                            && !app.banner_visible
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
                            if app.selection_start != Some(app.mouse_cell) {
                                app.selection_dragged = true;
                            }
                            app.selection_end = Some(app.mouse_cell);
                            app.window.request_redraw();
                        } else if app.mouse_cell != previous_cell {
                            app.report_mouse_motion();
                        }
                    }
                    WindowEvent::MouseInput { state, button, .. } => {
                        let Some(code) = (match button {
                            winit::event::MouseButton::Left => Some(0u8),
                            winit::event::MouseButton::Middle => Some(1),
                            winit::event::MouseButton::Right => Some(2),
                            _ => None,
                        }) else {
                            return;
                        };
                        if state == ElementState::Released && app.mouse_down == Some(code) {
                            app.mouse_down = None;
                            let (mode, _) = app.mouse_protocol();
                            if mode != MouseProtocolMode::None && mode != MouseProtocolMode::Press {
                                let bits = mouse_modifier_bits(app.modifiers);
                                let _ = app.send_mouse_report(code + bits, true);
                            }
                            app.window.request_redraw();
                            return;
                        }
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
                        if state == ElementState::Released
                            && button == winit::event::MouseButton::Left
                            && app.dragging_scrollbar
                        {
                            app.dragging_scrollbar = false;
                            app.window.request_redraw();
                            return;
                        }
                        if app.modal_overlay_open() {
                            if state == ElementState::Pressed
                                && button == winit::event::MouseButton::Left
                            {
                                let x = app.cursor_position.0.max(0.0) as u32;
                                let y = app.cursor_position.1.max(0.0) as u32;
                                app.handle_overlay_click(x, y);
                                app.window.request_redraw();
                            }
                            return;
                        }
                        if state == ElementState::Pressed && app.banner_visible {
                            app.banner_visible = false;
                            app.window.request_redraw();
                            return;
                        }
                        if state == ElementState::Pressed
                            && button == winit::event::MouseButton::Middle
                        {
                            let size = app.window.inner_size();
                            let x = app.cursor_position.0.max(0.0) as u32;
                            let y = app.cursor_position.1.max(0.0) as u32;
                            if (MENU_BAR_HEIGHT..TAB_BAR_HEIGHT).contains(&y) {
                                let bar = app.top_bar(size.width);
                                let visible_start = app.first_visible_tab(size.width);
                                let visible = app
                                    .tabs
                                    .len()
                                    .saturating_sub(visible_start)
                                    .min(bar.capacity);
                                let tab_area = Rect::new(
                                    bar.tabs_x,
                                    MENU_BAR_HEIGHT,
                                    (visible as u32).saturating_mul(bar.tab_width),
                                    TAB_ROW_HEIGHT,
                                );
                                if tab_area.contains(x, y) {
                                    let relative_x = x - bar.tabs_x;
                                    let index = (visible_start
                                        + (relative_x / bar.tab_width.max(1)) as usize)
                                        .min(app.tabs.len() - 1);
                                    app.activate_tab(index);
                                    app.close_active_tab();
                                    app.window.request_redraw();
                                }
                                return;
                            }
                        }
                        let is_left = code == 0;
                        app.mouse_cell =
                            app.pixel_to_cell(app.cursor_position.0, app.cursor_position.1);
                        if is_left && state == ElementState::Pressed {
                            let size = app.window.inner_size();
                            let x = app.cursor_position.0.max(0.0) as u32;
                            let y = app.cursor_position.1.max(0.0) as u32;
                            if y >= TAB_BAR_HEIGHT
                                && let Some(menu) = app.open_menu
                            {
                                let bar = app.top_bar(size.width);
                                let dropdown = menu_dropdown_rect(size, &bar, menu);
                                if dropdown.contains(x, y) {
                                    let row = ((y - dropdown.y) / bar.row_height.max(1)) as usize;
                                    if let Some(item) = MENUS[menu].items.get(row) {
                                        app.run_menu_action(item.action);
                                    }
                                }
                                app.open_menu = None;
                                app.window.request_redraw();
                                return;
                            }
                            if y < MENU_BAR_HEIGHT {
                                let bar = app.top_bar(size.width);
                                if bar.status.is_some_and(|rect| rect.contains(x, y)) {
                                    app.open_menu = None;
                                    app.settings_open = true;
                                    app.settings_selection = 0;
                                    app.window.request_redraw();
                                    return;
                                }
                                for index in 0..MENUS.len() {
                                    let rect = Rect::new(
                                        bar.menu_x[index],
                                        0,
                                        bar.menu_w[index],
                                        MENU_BAR_HEIGHT,
                                    );
                                    if rect.contains(x, y) {
                                        app.open_menu = if app.open_menu == Some(index) {
                                            None
                                        } else {
                                            Some(index)
                                        };
                                        app.window.request_redraw();
                                        return;
                                    }
                                }
                                app.open_menu = None;
                                if !app.settings.window_decorations && x > bar.menu_end {
                                    let _ = app.window.drag_window();
                                }
                                app.window.request_redraw();
                                return;
                            }
                            if (MENU_BAR_HEIGHT..TAB_BAR_HEIGHT).contains(&y) {
                                let bar = app.top_bar(size.width);
                                app.open_menu = None;
                                if bar.plus.contains(x, y) {
                                    if let Err(err) = app.open_tab(None, Vec::new(), None) {
                                        eprintln!("rusmux: could not open tab: {err:#}");
                                    }
                                    app.window.request_redraw();
                                    return;
                                }
                                let visible_start = app.first_visible_tab(size.width);
                                let visible = app
                                    .tabs
                                    .len()
                                    .saturating_sub(visible_start)
                                    .min(bar.capacity);
                                let tab_area = Rect::new(
                                    bar.tabs_x,
                                    MENU_BAR_HEIGHT,
                                    (visible as u32).saturating_mul(bar.tab_width),
                                    TAB_ROW_HEIGHT,
                                );
                                if tab_area.contains(x, y) {
                                    let relative_x = x - bar.tabs_x;
                                    let index = (visible_start
                                        + (relative_x / bar.tab_width.max(1)) as usize)
                                        .min(app.tabs.len() - 1);
                                    let within = relative_x % bar.tab_width.max(1);
                                    if within >= bar.tab_width.saturating_sub(TAB_CLOSE_WIDTH) {
                                        app.activate_tab(index);
                                        app.close_active_tab();
                                    } else {
                                        app.activate_tab(index);
                                        app.dragging_tab = Some(index);
                                    }
                                } else {
                                    let now = Instant::now();
                                    let double =
                                        app.last_tab_click.is_some_and(|(last, last_x)| {
                                            now.duration_since(last) <= Duration::from_millis(400)
                                                && last_x.abs_diff(x) <= 8
                                        });
                                    app.last_tab_click = Some((now, x));
                                    if double {
                                        app.last_tab_click = None;
                                        if let Err(err) = app.open_tab(None, Vec::new(), None) {
                                            eprintln!("rusmux: could not open tab: {err:#}");
                                        }
                                    } else if !app.settings.window_decorations {
                                        let _ = app.window.drag_window();
                                    }
                                }
                                app.window.request_redraw();
                                return;
                            }
                            if app.tabs[app.active_tab].right.is_some() && y >= TAB_BAR_HEIGHT {
                                let split_x = split_left_width(
                                    size.width,
                                    app.tabs[app.active_tab].split_ratio,
                                );
                                if x >= split_x.saturating_sub(6)
                                    && x <= split_x.saturating_add(SPLIT_GUTTER + 6)
                                {
                                    app.dragging_split = true;
                                    return;
                                }
                            }
                            if app.settings.show_scrollbar && y >= TAB_BAR_HEIGHT {
                                let (pane_origin, pane_width) = {
                                    let tab = &app.tabs[app.active_tab];
                                    if tab.right.is_some() {
                                        let left_w = split_left_width(size.width, tab.split_ratio);
                                        if app.active_right_pane {
                                            (
                                                left_w + SPLIT_GUTTER,
                                                split_right_width(size.width, tab.split_ratio),
                                            )
                                        } else {
                                            (0, left_w)
                                        }
                                    } else {
                                        (0, size.width)
                                    }
                                };
                                let track_top = TAB_BAR_HEIGHT + app.padding();
                                let track_bottom = size.height.saturating_sub(app.padding());
                                let gutter_x = pane_origin + pane_width.saturating_sub(8);
                                if x >= gutter_x && y >= track_top && y <= track_bottom {
                                    app.scrollbar_drag(f64::from(y));
                                    app.dragging_scrollbar = true;
                                    app.selecting = false;
                                    app.window.request_redraw();
                                    return;
                                }
                            }
                            if (app.modifiers.control_key() || app.modifiers.super_key())
                                && let Some(uri) = hyperlink_at(
                                    app.active_terminal(),
                                    app.mouse_cell.0,
                                    app.mouse_cell.1,
                                )
                            {
                                app.link_prompt = Some(uri);
                                app.window.request_redraw();
                                return;
                            }
                        }
                        if state == ElementState::Pressed
                            && app.pointer_in_active_terminal()
                            && !app.modifiers.shift_key()
                        {
                            let (mode, _) = app.mouse_protocol();
                            if mode != MouseProtocolMode::None {
                                if app.mouse_down.is_none() {
                                    let bits = mouse_modifier_bits(app.modifiers);
                                    if app.send_mouse_report(code + bits, false) {
                                        app.mouse_down = Some(code);
                                    }
                                }
                                app.window.request_redraw();
                                return;
                            }
                        }
                        if code == 2
                            && state == ElementState::Pressed
                            && app.pointer_in_active_terminal()
                        {
                            if app.selection_start.zip(app.selection_end).is_some() {
                                app.copy_selection_to_clipboard();
                                app.selection_start = None;
                                app.selection_end = None;
                            } else {
                                app.paste_from_clipboard();
                            }
                            app.window.request_redraw();
                            return;
                        }
                        if is_left {
                            match state {
                                ElementState::Pressed => {
                                    let now = Instant::now();
                                    let repeated = app.last_click_at.is_some_and(|last| {
                                        now.duration_since(last) <= Duration::from_millis(400)
                                    }) && app.last_click_cell == app.mouse_cell;
                                    app.click_count = if repeated {
                                        app.click_count.saturating_add(1).min(3)
                                    } else {
                                        1
                                    };
                                    app.last_click_at = Some(now);
                                    app.last_click_cell = app.mouse_cell;
                                    if app.click_count == 2 || app.click_count == 3 {
                                        app.select_word_or_line(app.click_count == 3);
                                    } else {
                                        app.selecting = true;
                                        app.selection_dragged = false;
                                        app.selection_start = Some(app.mouse_cell);
                                        app.selection_end = Some(app.mouse_cell);
                                    }
                                }
                                ElementState::Released => {
                                    app.selecting = false;
                                    if app.click_count == 1 && !app.selection_dragged {
                                        app.selection_start = None;
                                        app.selection_end = None;
                                        if app.pointer_in_active_terminal() {
                                            app.click_to_move_cursor();
                                        }
                                    } else if app.settings.copy_on_select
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
                        app.window_focused = focused;
                        app.send_focus_event(focused);
                        app.window.request_redraw();
                    }
                    _ => {}
                }
            }
            Event::AboutToWait => {
                if app.should_exit {
                    target.exit();
                    return;
                }
                if app
                    .notice
                    .as_ref()
                    .is_some_and(|(_, until)| Instant::now() >= *until)
                {
                    app.notice = None;
                    app.window.request_redraw();
                }
                if app.bell_until.is_some_and(|until| Instant::now() >= until) {
                    app.bell_until = None;
                    app.window.request_redraw();
                }
                if app.resource_panel_open
                    && app
                        .resource_sampled_at
                        .is_some_and(|sampled| sampled.elapsed() >= Duration::from_secs(1))
                {
                    app.window.request_redraw();
                }
                if app.output_redraw_due
                    && output_frame_due(app.last_draw_at.map(|last| last.elapsed()))
                {
                    app.output_redraw_due = false;
                    app.window.request_redraw();
                }
                let cursor_visible = app.cursor_visible();
                if cursor_visible != app.cursor_blink_visible {
                    app.cursor_blink_visible = cursor_visible;
                    app.window.request_redraw();
                }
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
    let initial_directory = working_directory
        .filter(|path| path.is_dir())
        .map(Path::to_path_buf);
    let callbacks = TerminalCallbacks {
        directory: Arc::new(Mutex::new(initial_directory)),
        history_path: Some(history_capture.path.clone()),
        history_enabled: history_capture.enabled.clone(),
        session_history: history_capture.entries.clone(),
        ..TerminalCallbacks::default()
    };
    let links = callbacks.links.clone();
    let bell = callbacks.bell.clone();
    let command_blocks = callbacks.command_blocks.clone();
    let directory = callbacks.directory.clone();
    let osc52 = callbacks.osc52.clone();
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
            bell,
            bell_pending: false,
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
            osc52,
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
        terminal.modes.keyboard_flags(),
        terminal.modes.modify_other_keys(),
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
                            bell: terminal.bell.clone(),
                            command_blocks: terminal.command_blocks.clone(),
                            directory: terminal.directory.clone(),
                            history_path: Some(terminal.history_path.clone()),
                            history_enabled: terminal.history_enabled.clone(),
                            session_history: terminal.session_history.clone(),
                            osc52: terminal.osc52.clone(),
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
                if terminal.bell.swap(false, Ordering::Relaxed) {
                    terminal.bell_pending = true;
                }
                changed = true;
            }
            Err(_) => break,
        }
    }
    changed
}

fn restore_terminal_snapshot(terminal: &mut Terminal, snapshot: &[u8]) {
    if snapshot.is_empty() || terminal.parser_failed {
        return;
    }
    terminal.parser.process(snapshot);
    terminal.parser.process(b"\r\n");
    terminal.scroll = 0;
}

fn sanitize_snapshot_line(line: &str) -> String {
    line.chars()
        .filter(|ch| {
            (!ch.is_control() || *ch == '\t')
                && !matches!(
                    *ch as u32,
                    0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
                )
        })
        .collect::<String>()
        .trim_end_matches([' ', '\t'])
        .to_owned()
}

/// Capture a bounded plain-text tail of a pane's scrollback and visible screen.
/// Plain text keeps restoration safe (no escape sequences) and cheap.
fn apply_terminal_scrollback_capacity(terminal: &mut Terminal, capacity: usize) {
    if terminal.scrollback == capacity {
        return;
    }
    terminal.scrollback = capacity;
    let screen = terminal.parser.screen_mut();
    screen.set_scrollback_capacity(capacity);
    let max_scroll = screen.scrollback_len().min(i32::MAX as usize) as i32;
    terminal.scroll = terminal.scroll.clamp(0, max_scroll);
    screen.set_scrollback(terminal.scroll as usize);
}

fn terminal_scrollback_snapshot(
    terminal: &mut Terminal,
    max_bytes: usize,
) -> Option<(String, usize)> {
    if terminal.parser_failed || max_bytes == 0 {
        return None;
    }
    scrollback_snapshot_from_parser(&mut terminal.parser, max_bytes)
}

fn scrollback_snapshot_from_parser(
    parser: &mut vt100::Parser<TerminalCallbacks>,
    max_bytes: usize,
) -> Option<(String, usize)> {
    if max_bytes == 0 {
        return None;
    }
    let screen = parser.screen_mut();
    if screen.alternate_screen() {
        return None;
    }
    let old_offset = screen.scrollback();
    let scrollback_len = screen.scrollback_len();
    let rows = usize::from(screen.size().0.get());
    let cols = screen.size().1.get();
    if rows == 0 || cols == 0 {
        screen.set_scrollback(old_offset);
        return None;
    }
    const MAX_SNAPSHOT_LINES: usize = 512;
    let want_lines = scrollback_len.saturating_add(rows).min(MAX_SNAPSHOT_LINES);
    let mut chunks: Vec<Vec<String>> = Vec::new();
    if want_lines <= rows {
        screen.set_scrollback(0);
        let skip = rows - want_lines;
        chunks.push(screen.rows(0, cols).skip(skip).collect());
    } else {
        screen.set_scrollback(0);
        chunks.push(screen.rows(0, cols).collect());
        let mut remaining_extra = want_lines - rows;
        let mut consumed_scrollback = 0usize;
        while remaining_extra > 0 {
            if remaining_extra >= rows {
                let offset = consumed_scrollback + rows;
                screen.set_scrollback(offset);
                consumed_scrollback += rows;
                remaining_extra -= rows;
                chunks.push(screen.rows(0, cols).collect());
            } else {
                let offset = consumed_scrollback + remaining_extra;
                screen.set_scrollback(offset);
                chunks.push(screen.rows(0, cols).take(remaining_extra).collect());
                remaining_extra = 0;
            }
        }
    }
    screen.set_scrollback(old_offset);

    chunks.reverse();
    let mut lines: Vec<String> = chunks
        .into_iter()
        .flatten()
        .map(|line| sanitize_snapshot_line(&line))
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    if lines.is_empty() {
        return None;
    }
    let mut kept_rev: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for line in lines.iter().rev() {
        let extra = line.len() + usize::from(!kept_rev.is_empty());
        if used.saturating_add(extra) > max_bytes {
            if kept_rev.is_empty() {
                let mut start = line.len().saturating_sub(max_bytes);
                while start < line.len() && !line.is_char_boundary(start) {
                    start += 1;
                }
                let suffix = &line[start..];
                if !suffix.is_empty() {
                    kept_rev.push(suffix);
                }
            }
            break;
        }
        used += extra;
        kept_rev.push(line);
    }
    if kept_rev.is_empty() {
        return None;
    }
    kept_rev.reverse();
    let text = kept_rev.join("\n");
    let raw_len = text.len();
    if raw_len == 0 {
        return None;
    }
    let encoded = workspace::encode_scrollback(text.as_bytes()).ok()?;
    Some((encoded, raw_len))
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

    fn top_bar(&self, width: u32) -> TopBarLayout {
        top_bar_layout(width, self.chrome_metric, self.chrome_font_size)
    }

    fn refresh_font_metrics(&mut self) {
        let font_size = f32::from(self.settings.font_size);
        self.metric = measure_cell(&self.font, font_size);
        self.chrome_font_size = chrome_font_size(self.settings.font_size);
        self.chrome_metric = measure_cell(&self.font, self.chrome_font_size);
        self.ui_font_size = font_size.clamp(11.0, 15.0);
        self.ui_metric = measure_cell(&self.font, self.ui_font_size);
        self.banner_font_size = font_size.clamp(11.0, 16.0);
        self.banner_metric = measure_cell(&self.font, self.banner_font_size);
        self.primary_ascii = ascii_charmap(&self.font[0]);
        self.glyph_cache.clear();
        self.shape_cache.clear();
    }

    fn cursor_visible(&self) -> bool {
        cursor_should_show(
            self.settings.cursor_blink,
            self.window_focused,
            self.started_at.elapsed(),
            self.last_input_at
                .map(|at| at.saturating_duration_since(self.started_at)),
        )
    }

    fn next_cursor_blink_deadline(&self) -> Option<Instant> {
        if !self.settings.cursor_blink || !self.window_focused {
            return None;
        }
        let origin = self
            .last_input_at
            .filter(|at| *at >= self.started_at)
            .unwrap_or(self.started_at);
        let elapsed = Instant::now().saturating_duration_since(origin);
        let steps = elapsed.as_nanos() / CURSOR_BLINK_INTERVAL.as_nanos() + 1;
        u32::try_from(steps)
            .ok()
            .and_then(|steps| CURSOR_BLINK_INTERVAL.checked_mul(steps))
            .map(|offset| origin + offset)
    }

    fn active_overlay(&self) -> Option<OverlayKind> {
        if self.link_prompt.is_some() {
            Some(OverlayKind::LinkPrompt)
        } else if self.history_search_query.is_some() {
            Some(OverlayKind::HistorySearch)
        } else if self.search_query.is_some() {
            Some(OverlayKind::Search)
        } else if self.pending_paste.is_some() {
            Some(OverlayKind::PendingPaste)
        } else if self.rename_input.is_some() {
            Some(OverlayKind::Rename)
        } else if self.settings_open {
            Some(OverlayKind::Settings)
        } else if self.resource_panel_open {
            Some(OverlayKind::Resource)
        } else if self.command_blocks_open {
            Some(OverlayKind::CommandBlocks)
        } else if self.help_panel.is_some() {
            Some(OverlayKind::Help)
        } else if self.palette_open {
            Some(OverlayKind::Palette)
        } else {
            None
        }
    }

    fn set_notice(&mut self, text: impl Into<String>) {
        let text: String = text.into().chars().take(96).collect();
        self.notice = Some((text, Instant::now() + Duration::from_secs(3)));
        self.window.request_redraw();
    }

    fn active_notice(&self) -> Option<&str> {
        self.notice
            .as_ref()
            .filter(|(_, until)| Instant::now() < *until)
            .map(|(text, _)| text.as_str())
    }

    fn toggle_input_lock(&mut self) {
        self.input_locked = !self.input_locked;
        let message = if self.input_locked {
            "Terminal input locked - press Ctrl+Shift+L to unlock"
        } else {
            "Terminal input unlocked"
        };
        self.set_notice(message);
    }

    fn set_font_size(&mut self, size: u8) {
        let size = size.clamp(10, 32);
        if size == self.settings.font_size {
            return;
        }
        self.settings.font_size = size;
        self.refresh_font_metrics();
        let window_size = self.window.inner_size();
        self.resize(window_size);
        self.save_settings();
        self.set_notice(format!("Font size: {size} pt"));
    }

    fn apply_font_family(&mut self, family: &str) -> Result<()> {
        let (font, active_font_name) = load_font(family, &self.available_fonts)?;
        self.font = font;
        self.active_font_name = active_font_name;
        self.refresh_font_metrics();
        let window_size = self.window.inner_size();
        self.resize(window_size);
        Ok(())
    }

    fn cycle_font_family(&mut self, direction: i8) {
        let mut choices: Vec<String> = Vec::with_capacity(self.available_fonts.len() + 1);
        choices.push("auto".into());
        choices.extend(
            self.available_fonts
                .iter()
                .map(|candidate| candidate.name.to_owned()),
        );
        let current = choices
            .iter()
            .position(|choice| *choice == self.settings.font_family)
            .unwrap_or(0) as i32;
        let next = (current + i32::from(direction)).rem_euclid(choices.len() as i32) as usize;
        let old = self.settings.font_family.clone();
        let selected = choices[next].clone();
        self.settings.font_family = selected.clone();
        match self.apply_font_family(&selected) {
            Ok(()) => {
                self.save_settings();
                let label = if selected == "auto" {
                    format!("Auto ({})", self.active_font_name)
                } else {
                    self.active_font_name.clone()
                };
                self.set_notice(format!("Font: {label}"));
            }
            Err(err) => {
                eprintln!("rusmux: could not load selected font: {err:#}");
                self.settings.font_family = old.clone();
                if let Err(restore_err) = self.apply_font_family(&old) {
                    eprintln!("rusmux: could not restore previous font: {restore_err:#}");
                }
                self.set_notice("Could not load the selected font");
            }
        }
    }

    fn clear_scrollback(&mut self) {
        let terminal = self.active_terminal_mut();
        terminal.parser.screen_mut().clear_scrollback();
        terminal.scroll = 0;
        {
            let mut links = terminal.links.lock().unwrap_or_else(|e| e.into_inner());
            links.line_offset = 0;
            links.active = None;
            links.spans.clear();
        }
        {
            let mut blocks = terminal
                .command_blocks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            blocks.line_offset = 0;
            blocks.blocks.clear();
            blocks.active = None;
            blocks.command_start = None;
        }
        self.search_match_row = None;
        self.set_notice("Scrollback cleared");
    }

    fn ring_bell(&mut self) {
        if !self.settings.bell_enabled {
            return;
        }
        self.bell_until = Some(Instant::now() + Duration::from_millis(280));
        self.window.request_redraw();
    }

    fn shutdown(&mut self) {
        let size = self.window.inner_size();
        self.remember_window_size(size);
        self.save_settings();
        self.save_workspace();
        for tab in &mut self.tabs {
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
        self.should_exit = true;
    }

    fn toggle_fullscreen(&mut self) {
        self.fullscreen = !self.fullscreen;
        if self.fullscreen {
            self.window
                .set_fullscreen(Some(Fullscreen::Borderless(None)));
        } else {
            self.window.set_fullscreen(None);
        }
        self.set_notice(if self.fullscreen {
            "Fullscreen on"
        } else {
            "Fullscreen off"
        });
    }

    fn copy_diagnostics_snapshot(&mut self) {
        let profile = self.action_shell();
        let tab_names = self.tab_display_names();
        let active_name = tab_names
            .get(self.active_tab)
            .map(String::as_str)
            .unwrap_or("terminal");
        let pane_count: usize = self
            .tabs
            .iter()
            .map(|tab| if tab.right.is_some() { 2 } else { 1 })
            .sum();
        let snapshot = format!(
            "RusmuX diagnostics\nversion: {}\nplatform: {}/{}\nshell: {}\nrenderer: {}\ntabs: {} (panes: {})\nactive: {} ({})\ntheme: {}\nfont: {}\nfont_size: {} pt\nlocal_history: {}\ninput_locked: {}\nworkspace_restore: {}\nscrollback_restore: {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            profile.kind.label(),
            self.renderer.status_label(),
            self.tabs.len(),
            pane_count,
            active_name,
            if self.active_right_pane {
                "right pane"
            } else {
                "left pane"
            },
            self.settings.theme_name(),
            self.active_font_name,
            self.settings.font_size,
            if self.settings.local_history_enabled {
                "on"
            } else {
                "off"
            },
            if self.input_locked { "yes" } else { "no" },
            if self.workspace_restore_enabled {
                "enabled"
            } else {
                "disabled"
            },
            if self.settings.restore_scrollback {
                "on"
            } else {
                "off"
            },
        );
        match self.clipboard.as_mut().map(|clip| clip.set_text(snapshot)) {
            Some(Ok(())) => self.set_notice("Diagnostics snapshot copied to clipboard"),
            _ => self.set_notice("Clipboard unavailable - diagnostics not copied"),
        }
    }

    fn paste_from_clipboard(&mut self) {
        if self.input_locked {
            self.set_notice("Input is locked - press Ctrl+Shift+L to unlock");
            return;
        }
        let Some(text) = self
            .clipboard
            .as_mut()
            .and_then(|clip| clip.get_text().ok())
        else {
            self.set_notice("Clipboard has no text");
            return;
        };
        let bracketed = self.active_terminal().parser.screen().bracketed_paste();
        let risks = if self.settings.paste_guard {
            command_guard::assess_paste(&text)
        } else {
            Vec::new()
        };
        if !risks.is_empty() {
            self.pending_paste = Some(text);
            self.pending_paste_risks = risks.into_iter().map(|risk| risk.label).collect();
            self.set_notice("Review the risky paste before sending");
        } else if is_multiline_paste(&text) && !bracketed {
            self.pending_paste = Some(text);
            self.pending_paste_risks.clear();
        } else {
            self.send_paste(&text);
            self.set_notice("Pasted from clipboard");
        }
        self.window.request_redraw();
    }

    fn scrollbar_drag(&mut self, pointer_y: f64) {
        let size = self.window.inner_size();
        let padding = self.padding();
        let (scrollback, rows) = {
            let terminal = self.active_terminal();
            (terminal.parser.screen().scrollback_len(), terminal.rows)
        };
        if scrollback == 0 {
            return;
        }
        let track_top = TAB_BAR_HEIGHT + padding;
        let track_height = size
            .height
            .saturating_sub(padding.saturating_mul(2).saturating_add(TAB_BAR_HEIGHT));
        let thumb_height = scrollbar_thumb_position(0, scrollback, rows, track_height)
            .map_or(0, |(_, height)| height);
        let target =
            scrollbar_drag_target(pointer_y, track_top, track_height, thumb_height, scrollback);
        self.scroll_terminal(target);
    }

    fn select_word_or_line(&mut self, triple: bool) {
        let cell = self.mouse_cell;
        let bounds = {
            let screen = self.active_terminal().parser.screen();
            if triple {
                line_cell_bounds(screen, cell.0)
            } else {
                word_cell_bounds(screen, cell.0, cell.1)
            }
        };
        if let Some((start, end)) = bounds {
            self.selection_start = Some((cell.0, start));
            self.selection_end = Some((cell.0, end));
            self.selecting = false;
            self.window.request_redraw();
        }
    }

    fn scroll_terminal(&mut self, target: i32) {
        let terminal = self.active_terminal_mut();
        let max = terminal.parser.screen().scrollback_len() as i32;
        terminal.scroll = target.clamp(0, max);
        terminal
            .parser
            .screen_mut()
            .set_scrollback(terminal.scroll as usize);
        self.window.request_redraw();
    }

    fn handle_link_prompt_key(&mut self, event: &KeyEvent) {
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.link_prompt = None,
            Key::Named(NamedKey::Enter) => {
                if let Some(uri) = self.link_prompt.take()
                    && let Some(validated) = validate_hyperlink_uri(uri.as_bytes())
                    && let Err(err) = open_hyperlink(&validated)
                {
                    eprintln!("rusmux: could not open hyperlink: {err:#}");
                    self.set_notice("Could not open link in the system browser");
                }
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    fn handle_help_key(&mut self, event: &KeyEvent) {
        let total = if self.help_panel == Some(0) {
            SHORTCUT_HELP.len()
        } else {
            ABOUT_LINES.len()
        };
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.help_panel = None,
            Key::Named(NamedKey::ArrowUp) => self.help_scroll = self.help_scroll.saturating_sub(1),
            Key::Named(NamedKey::ArrowDown) => {
                self.help_scroll = (self.help_scroll + 1).min(total.saturating_sub(1))
            }
            Key::Named(NamedKey::PageUp) => self.help_scroll = self.help_scroll.saturating_sub(6),
            Key::Named(NamedKey::PageDown) => {
                self.help_scroll = (self.help_scroll + 6).min(total.saturating_sub(1))
            }
            Key::Named(NamedKey::Home) => self.help_scroll = 0,
            Key::Named(NamedKey::End) => self.help_scroll = total.saturating_sub(1),
            _ => {}
        }
        self.window.request_redraw();
    }

    fn filtered_palette_actions(&self) -> Vec<usize> {
        let terms: Vec<String> = self
            .palette_query
            .split_whitespace()
            .map(|term| term.to_ascii_lowercase())
            .collect();
        actions::QUICK_ACTIONS
            .iter()
            .enumerate()
            .filter(|(_, action)| {
                if terms.is_empty() {
                    return true;
                }
                let haystack = format!(
                    "{} {} {} {}",
                    action.title,
                    action.group_label(),
                    action.unix_command,
                    action.windows_command
                )
                .to_ascii_lowercase();
                terms.iter().all(|term| haystack.contains(term))
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn run_menu_action(&mut self, action: MenuAction) {
        self.open_menu = None;
        match action {
            MenuAction::NewTab => {
                if let Err(err) = self.open_tab(None, Vec::new(), None) {
                    eprintln!("rusmux: could not open tab: {err:#}");
                }
            }
            MenuAction::CloseTab => self.close_active_tab(),
            MenuAction::RenameTab => {
                self.rename_input = Some(self.tab_base_title(self.active_tab));
            }
            MenuAction::NewWindow => {
                if let Err(err) = self.open_window() {
                    eprintln!("rusmux: could not open window: {err:#}");
                }
            }
            MenuAction::Quit => self.shutdown(),
            MenuAction::SplitPane => {
                if let Err(err) = self.split_active_tab() {
                    eprintln!("rusmux: could not split tab: {err:#}");
                }
            }
            MenuAction::FocusPane => self.focus_other_pane(),
            MenuAction::Palette => {
                self.palette_open = true;
                self.palette_selection = 0;
                self.palette_query.clear();
            }
            MenuAction::SessionHistory => self.open_history_search(),
            MenuAction::Copy => {
                if !self.copy_selection_to_clipboard() {
                    self.set_notice("Select terminal text to copy");
                }
            }
            MenuAction::Paste => self.paste_from_clipboard(),
            MenuAction::Find => {
                self.search_query = Some(String::new());
                self.search_matches.clear();
                self.search_selection = 0;
                self.search_match_row = None;
                self.search_performed = false;
            }
            MenuAction::ClearScrollback => self.clear_scrollback(),
            MenuAction::CopyDiagnostics => self.copy_diagnostics_snapshot(),
            MenuAction::Settings => self.settings_open = true,
            MenuAction::ResourceMonitor => {
                self.resource_panel_open = true;
                self.resource_selection = 0;
                self.resource_sampled_at = None;
            }
            MenuAction::ToggleInputLock => self.toggle_input_lock(),
            MenuAction::ToggleFullscreen => self.toggle_fullscreen(),
            MenuAction::ToggleBanner => {
                let show = !self.banner_visible && self.active_overlay().is_none();
                if show {
                    self.banner = banner::SessionBanner::new(self.banner.shell.clone());
                }
                self.banner_visible = show;
            }
            MenuAction::Shortcuts => {
                self.help_panel = Some(0);
                self.help_scroll = 0;
            }
            MenuAction::CommandBlocks => self.command_blocks_open = true,
            MenuAction::About => {
                self.help_panel = Some(1);
                self.help_scroll = 0;
            }
        }
        self.window.request_redraw();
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
        if let Some(input) = &mut self.rename_input {
            append_sanitized_text(input, text, MAX_TAB_NAME_CHARS);
        } else if let Some(query) = &mut self.search_query {
            append_sanitized_text(query, text, 128);
            self.search_matches.clear();
            self.search_selection = 0;
            self.search_match_row = None;
            self.search_performed = false;
        } else if let Some(query) = &mut self.history_search_query {
            append_sanitized_text(query, text, 128);
            self.refresh_history_matches();
        } else if self.palette_open {
            append_sanitized_text(&mut self.palette_query, text, 64);
            self.palette_selection = 0;
        } else if self.active_overlay().is_some() || self.banner_visible {
            return;
        } else if self.input_locked {
            self.set_notice("Input is locked - press Ctrl+Shift+L to unlock");
            return;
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
        let capacity = self.top_bar(width).capacity;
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
        let (cols, rows) = grid_size(
            size,
            self.metric,
            self.padding(),
            self.settings.show_scrollbar,
        );
        let program = program.map(resolve_program);
        let explicit_title = title.and_then(|title| normalize_tab_name(&title));
        let tab_title = explicit_title
            .clone()
            .or_else(|| program.as_deref().map(shell::short_name))
            .unwrap_or_else(|| self.default_tab_title.clone());
        let working_directory = terminal_directory(self.active_terminal());
        let command = Args {
            shell: program.or_else(|| self.default_shell.clone()),
            command_args: args,
        };
        let (terminal, output_rx) = spawn_shell(
            &command,
            self.proxy.clone(),
            cols,
            rows,
            self.settings.effective_scrollback(),
            working_directory.as_deref(),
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
            self.shutdown();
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
            self.settings.show_scrollbar,
        );
        let working_directory = terminal_directory(self.active_terminal());
        let command = Args {
            shell: self.default_shell.clone(),
            command_args: Vec::new(),
        };
        let (terminal, output_rx) = spawn_shell(
            &command,
            self.proxy.clone(),
            cols,
            rows,
            self.settings.effective_scrollback(),
            working_directory.as_deref(),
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
        self.selecting = false;
        self.resize(size);
        self.apply_efficiency_policy();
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

    fn move_active_tab(&mut self, delta: i32) {
        let last = self.tabs.len().saturating_sub(1);
        if last == 0 {
            return;
        }
        let destination = (self.active_tab as i32 + delta).clamp(0, last as i32) as usize;
        if destination != self.active_tab {
            self.tabs.swap(self.active_tab, destination);
            self.active_tab = destination;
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

    fn setting_disabled(&self, setting: SettingId) -> bool {
        setting == SettingId::Scrollback && self.settings.unlimited_scrollback
    }

    fn step_settings_selection(
        &mut self,
        entries: &[(SettingId, &'static str, String)],
        forward: bool,
    ) {
        let len = entries.len();
        if len == 0 {
            return;
        }
        let mut index = self.settings_selection.min(len - 1);
        for _ in 0..len {
            let next = if forward {
                (index + 1).min(len - 1)
            } else {
                index.saturating_sub(1)
            };
            if next == index {
                return;
            }
            index = next;
            if !self.setting_disabled(entries[index].0) {
                self.settings_selection = index;
                return;
            }
        }
    }

    fn apply_scrollback_limits(&mut self) {
        let capacity = self.settings.effective_scrollback();
        for tab in &mut self.tabs {
            apply_terminal_scrollback_capacity(&mut tab.terminal, capacity);
            if let Some(right) = &mut tab.right {
                apply_terminal_scrollback_capacity(&mut right.terminal, capacity);
            }
        }
    }

    fn save_workspace(&mut self) {
        if !self.workspace_restore_enabled {
            return;
        }
        let restore_scrollback = self.settings.restore_scrollback;
        let mut remaining_scrollback = workspace::MAX_TOTAL_SCROLLBACK_BYTES;
        let mut tabs = Vec::with_capacity(self.tabs.len());
        for tab in &mut self.tabs {
            let left_scrollback = if restore_scrollback {
                let budget = remaining_scrollback.min(workspace::MAX_SCROLLBACK_SNAPSHOT_BYTES);
                match terminal_scrollback_snapshot(&mut tab.terminal, budget) {
                    Some((encoded, used)) => {
                        remaining_scrollback = remaining_scrollback.saturating_sub(used);
                        Some(encoded)
                    }
                    None => None,
                }
            } else {
                None
            };
            let right_scrollback = if restore_scrollback && let Some(right) = &mut tab.right {
                let budget = remaining_scrollback.min(workspace::MAX_SCROLLBACK_SNAPSHOT_BYTES);
                match terminal_scrollback_snapshot(&mut right.terminal, budget) {
                    Some((encoded, used)) => {
                        remaining_scrollback = remaining_scrollback.saturating_sub(used);
                        Some(encoded)
                    }
                    None => None,
                }
            } else {
                None
            };
            tabs.push(workspace::WorkspaceTab {
                custom_title: tab.custom_title.clone(),
                split: tab.right.is_some(),
                split_ratio: tab.split_ratio,
                left_directory: terminal_directory(&tab.terminal),
                right_directory: tab
                    .right
                    .as_ref()
                    .and_then(|pane| terminal_directory(&pane.terminal)),
                left_scrollback,
                right_scrollback,
            });
        }
        let workspace = workspace::Workspace {
            tabs,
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
            Key::Named(NamedKey::Enter) => {
                if self.modifiers.shift_key() {
                    self.search_step_match(-1);
                } else {
                    self.search_step_match(1);
                }
            }
            Key::Named(NamedKey::ArrowUp) => self.search_step_match(-1),
            Key::Named(NamedKey::ArrowDown) => self.search_step_match(1),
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
            Key::Named(NamedKey::Space)
                if !self.modifiers.control_key() && !self.modifiers.super_key() =>
            {
                if let Some(query) = &mut self.search_query {
                    append_sanitized_text(query, " ", 128);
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
            Key::Named(NamedKey::Space)
                if !self.modifiers.control_key() && !self.modifiers.super_key() =>
            {
                if let Some(query) = &mut self.history_search_query {
                    append_sanitized_text(query, " ", 128);
                    self.refresh_history_matches();
                }
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    fn search_step_match(&mut self, direction: i32) {
        let query = self.search_query.clone().unwrap_or_default();
        if query.is_empty() {
            self.search_matches.clear();
            self.search_match_row = None;
            self.search_performed = true;
            return;
        }
        if !self.search_performed {
            self.search_selection = 0;
        }
        self.search_matches = find_terminal_matches(self.active_terminal_mut(), &query);
        self.search_performed = true;
        if self.search_matches.is_empty() {
            self.search_selection = 0;
            self.search_match_row = None;
            return;
        }
        let len = self.search_matches.len();
        let index = if direction >= 0 {
            let index = self.search_selection % len;
            self.search_selection = (index + 1) % len;
            index
        } else {
            let index = (self.search_selection + len - 1) % len;
            self.search_selection = index;
            index
        };
        let target_row = self.search_matches[index];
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
            Key::Named(NamedKey::Escape) => {
                self.pending_paste = None;
                self.pending_paste_risks.clear();
            }
            Key::Named(NamedKey::Enter) => {
                let risky = !self.pending_paste_risks.is_empty();
                self.pending_paste_risks.clear();
                if let Some(text) = self.pending_paste.take() {
                    if self.input_locked {
                        self.set_notice("Input is locked - paste cancelled");
                    } else {
                        self.send_paste(&text);
                        self.set_notice(if risky {
                            "Risky paste confirmed and sent"
                        } else {
                            "Pasted from clipboard"
                        });
                    }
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
        let checkbox = |value: bool| {
            if value {
                "[x] Enabled".to_owned()
            } else {
                "[ ] Disabled".to_owned()
            }
        };
        let mut entries = vec![
            (
                SettingId::Theme,
                "Theme",
                format!("< {} >", self.settings.theme_name()),
            ),
            (
                SettingId::FontFamily,
                "Font",
                if self.settings.font_family == "auto" {
                    format!("< Auto: {} >", self.active_font_name)
                } else {
                    format!("< {} >", self.active_font_name)
                },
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
                SettingId::CursorBlink,
                "Cursor blink",
                on_off(self.settings.cursor_blink),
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
                SettingId::MouseClickCursor,
                "Click moves cursor",
                on_off(self.settings.mouse_click_cursor),
            ),
            (
                SettingId::UnlimitedScrollback,
                "Unlimited scrollback",
                checkbox(self.settings.unlimited_scrollback),
            ),
            (
                SettingId::Scrollback,
                "Scrollback lines",
                format!("< {} lines >", self.settings.scrollback),
            ),
            (SettingId::Bell, "Bell", on_off(self.settings.bell_enabled)),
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
            (
                SettingId::Osc52Clipboard,
                "OSC 52 clipboard",
                on_off(self.settings.allow_osc52),
            ),
            (
                SettingId::PasteGuard,
                "Paste guard",
                on_off(self.settings.paste_guard),
            ),
            (
                SettingId::RestoreSession,
                "Restore session",
                on_off(self.settings.restore_session),
            ),
            (
                SettingId::RestoreScrollback,
                "Restore scrollback",
                on_off(self.settings.restore_scrollback),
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
        let text = selected_contents(self.active_terminal().parser.screen(), start, end);
        let copied = self
            .clipboard
            .as_mut()
            .is_some_and(|clip| clip.set_text(text).is_ok());
        if copied {
            self.set_notice("Selection copied to clipboard");
        }
        copied
    }

    fn click_to_move_cursor(&mut self) {
        if !self.settings.mouse_click_cursor
            || self.input_locked
            || self.modifiers.shift_key()
            || self.modifiers.control_key()
            || self.modifiers.super_key()
            || self.modifiers.alt_key()
            || self.banner_visible
        {
            return;
        }
        let click = self.mouse_cell;
        let terminal = self.active_terminal();
        let screen = terminal.parser.screen();
        if screen.alternate_screen() || screen.hide_cursor() || terminal.scroll != 0 {
            return;
        }
        let cols = screen.size().1.get();
        let bytes = click_cursor_move_bytes(
            screen.cursor_position(),
            click,
            cols,
            screen.application_cursor(),
        );
        if let Some(bytes) = bytes {
            self.write_input(&bytes);
        }
    }

    fn run_palette_selection(&mut self) {
        let matches = self.filtered_palette_actions();
        if let Some(&index) = matches.get(self.palette_selection) {
            let action = &actions::QUICK_ACTIONS[index];
            let runner = self.action_shell();
            let args = runner.command_args(action.command_for(runner.kind));
            let result = self.open_tab(Some(runner.program), args, Some(action.title.to_owned()));
            if let Err(err) = result {
                eprintln!("rusmux: could not start task: {err:#}");
            }
            self.palette_open = false;
        }
    }

    fn handle_overlay_click(&mut self, x: u32, y: u32) {
        let size = self.window.inner_size();
        let ui_metric = self.ui_metric;
        match self.active_overlay() {
            Some(OverlayKind::Settings) => {
                let entries = self.settings_entries();
                let rect = settings_panel_geometry(size, ui_metric).rect;
                if !rect.contains(x, y) {
                    self.settings_open = false;
                    return;
                }
                let selected = self.settings_selection.min(entries.len().saturating_sub(1));
                if let Some((index, is_value)) =
                    settings_click_target(size, ui_metric, &entries, selected, x, y)
                {
                    if self.setting_disabled(entries[index].0) {
                        return;
                    }
                    self.settings_selection = index;
                    if is_value {
                        self.adjust_setting(1);
                    }
                }
            }
            Some(OverlayKind::Palette) => {
                let matches = self.filtered_palette_actions();
                let selection = self.palette_selection.min(matches.len().saturating_sub(1));
                let (rect, rows_top, row_h, visible_rows, first_row) =
                    palette_geometry(size, ui_metric, matches.len(), selection);
                if !rect.contains(x, y) {
                    self.palette_open = false;
                    return;
                }
                if let Some(offset) = list_row_at(rows_top, row_h, visible_rows, y) {
                    let position = first_row + offset;
                    if position < matches.len() {
                        if position == selection {
                            self.run_palette_selection();
                        } else {
                            self.palette_selection = position;
                        }
                    }
                }
            }
            Some(OverlayKind::Resource) => {
                let count = self.resource_entry_count();
                let (rect, rows_top, row_h, visible_rows, first_row) =
                    resource_geometry(size, ui_metric, self.resource_selection);
                if !rect.contains(x, y) {
                    self.resource_panel_open = false;
                    return;
                }
                if let Some(offset) = list_row_at(rows_top, row_h, visible_rows, y) {
                    let index = first_row + offset;
                    if index < count {
                        if index == self.resource_selection {
                            self.toggle_resource_pause();
                        } else {
                            self.resource_selection = index;
                        }
                    }
                }
            }
            Some(OverlayKind::HistorySearch) => {
                let count = self.history_matches.len();
                let (rect, rows_top, row_h, visible_rows, first_row) =
                    history_search_geometry(size, ui_metric, self.history_selection);
                if !rect.contains(x, y) {
                    self.history_search_query = None;
                    return;
                }
                if let Some(offset) = list_row_at(rows_top, row_h, visible_rows, y) {
                    let index = first_row + offset;
                    if index < count {
                        self.history_selection = index;
                    }
                }
            }
            Some(OverlayKind::Help) => {
                if let Some(panel) = self.help_panel {
                    let rect = help_panel_geometry(size, ui_metric, panel);
                    if !rect.contains(x, y) {
                        self.help_panel = None;
                    }
                }
            }
            Some(OverlayKind::CommandBlocks) => {
                let count = self
                    .active_terminal()
                    .command_blocks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .blocks
                    .len()
                    .min(8);
                let (rect, _, _, _) = command_blocks_geometry(size, ui_metric, count);
                if !rect.contains(x, y) {
                    self.command_blocks_open = false;
                }
            }
            Some(OverlayKind::Search) => {
                let rect = modal_rect(size, 540, 128, 16);
                if !rect.contains(x, y) {
                    self.search_query = None;
                    self.search_match_row = None;
                    self.search_performed = false;
                }
            }
            Some(OverlayKind::PendingPaste) => {
                let risk_rows = self.pending_paste_risks.len().min(4) as u32;
                let desired_h = if self.pending_paste_risks.is_empty() {
                    132
                } else {
                    150 + risk_rows * (ui_metric.height + 5)
                };
                let rect = modal_rect(size, 580, desired_h, 16);
                if !rect.contains(x, y) {
                    self.pending_paste = None;
                    self.pending_paste_risks.clear();
                }
            }
            Some(OverlayKind::Rename) => {
                let rect = modal_rect(size, 480, 112, 16);
                if !rect.contains(x, y) {
                    self.rename_input = None;
                }
            }
            Some(OverlayKind::LinkPrompt) => {
                let rect = modal_rect(size, 640, 172, 16);
                if !rect.contains(x, y) {
                    self.link_prompt = None;
                }
            }
            None => {}
        }
    }

    fn scroll_active_overlay(&mut self, steps: i32) {
        let up = steps > 0;
        let delta = steps.unsigned_abs() as usize;
        match self.active_overlay() {
            Some(OverlayKind::Settings) => {
                let entries = self.settings_entries();
                for _ in 0..delta {
                    self.step_settings_selection(&entries, !up);
                }
            }
            Some(OverlayKind::Palette) => {
                let count = self.filtered_palette_actions().len();
                self.palette_selection = if up {
                    self.palette_selection.saturating_sub(delta)
                } else {
                    (self.palette_selection + delta).min(count.saturating_sub(1))
                };
            }
            Some(OverlayKind::Resource) => {
                let last = self.resource_entry_count().saturating_sub(1);
                self.resource_selection = if up {
                    self.resource_selection.saturating_sub(delta)
                } else {
                    (self.resource_selection + delta).min(last)
                };
            }
            Some(OverlayKind::HistorySearch) => {
                let last = self.history_matches.len().saturating_sub(1);
                self.history_selection = if up {
                    self.history_selection.saturating_sub(delta)
                } else {
                    (self.history_selection + delta).min(last)
                };
            }
            Some(OverlayKind::Help) => {
                let total = if self.help_panel == Some(0) {
                    SHORTCUT_HELP.len()
                } else {
                    ABOUT_LINES.len()
                };
                self.help_scroll = if up {
                    self.help_scroll.saturating_sub(delta)
                } else {
                    (self.help_scroll + delta).min(total.saturating_sub(1))
                };
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    fn adjust_setting(&mut self, direction: i8) {
        let Some(setting) = self
            .settings_entries()
            .get(self.settings_selection)
            .map(|entry| entry.0)
        else {
            return;
        };
        if self.setting_disabled(setting) {
            return;
        }
        match setting {
            SettingId::FontFamily => {
                self.cycle_font_family(direction);
                return;
            }
            SettingId::FontSize => {
                self.settings.font_size = self
                    .settings
                    .font_size
                    .saturating_add_signed(direction)
                    .clamp(10, 32);
                self.refresh_font_metrics();
                let size = self.window.inner_size();
                self.resize(size);
            }
            SettingId::UnlimitedScrollback => {
                self.settings.unlimited_scrollback = !self.settings.unlimited_scrollback;
                self.apply_scrollback_limits();
            }
            SettingId::Scrollback => {
                self.settings.scrollback = self
                    .settings
                    .scrollback
                    .saturating_add_signed(isize::from(direction) * 1000)
                    .clamp(1000, 100_000);
                if !self.settings.unlimited_scrollback {
                    self.apply_scrollback_limits();
                }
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
            SettingId::CursorBlink => {
                self.settings.cursor_blink = !self.settings.cursor_blink;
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
            SettingId::MouseClickCursor => {
                self.settings.mouse_click_cursor = !self.settings.mouse_click_cursor;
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
            SettingId::Osc52Clipboard => {
                self.settings.allow_osc52 = !self.settings.allow_osc52;
            }
            SettingId::PasteGuard => {
                self.settings.paste_guard = !self.settings.paste_guard;
            }
            SettingId::Bell => {
                self.settings.bell_enabled = !self.settings.bell_enabled;
            }
            SettingId::RestoreSession => {
                self.settings.restore_session = !self.settings.restore_session;
                if self.workspace_restore_available {
                    self.workspace_restore_enabled = self.settings.restore_session;
                }
                if self.workspace_restore_enabled {
                    self.save_workspace();
                }
            }
            SettingId::RestoreScrollback => {
                self.settings.restore_scrollback = !self.settings.restore_scrollback;
                self.save_workspace();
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
            Key::Named(NamedKey::ArrowUp) => self.step_settings_selection(&entries, false),
            Key::Named(NamedKey::ArrowDown) => self.step_settings_selection(&entries, true),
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
        // Quick actions need a real shell. Ignore a --shell override that
        // points at a non-shell program such as a REPL or editor.
        let profile = match self.default_shell.as_ref() {
            Some(program) if shell::ShellKind::from_program(program) != shell::ShellKind::Other => {
                shell::ShellProfile::new(program.clone())
            }
            _ => shell::detect(),
        };
        if cfg!(windows) && profile.kind == shell::ShellKind::Cmd {
            return shell::ShellProfile::new("powershell.exe");
        }
        profile
    }

    fn modal_overlay_open(&self) -> bool {
        self.active_overlay().is_some()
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
        if self.input_locked {
            return false;
        }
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
        let matches = self.filtered_palette_actions();
        self.palette_selection = self.palette_selection.min(matches.len().saturating_sub(1));
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.palette_open = false,
            Key::Named(NamedKey::ArrowUp) => {
                self.palette_selection = self.palette_selection.saturating_sub(1)
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.palette_selection =
                    (self.palette_selection + 1).min(matches.len().saturating_sub(1))
            }
            Key::Named(NamedKey::PageUp) => {
                self.palette_selection = self.palette_selection.saturating_sub(6)
            }
            Key::Named(NamedKey::PageDown) => {
                self.palette_selection =
                    (self.palette_selection + 6).min(matches.len().saturating_sub(1))
            }
            Key::Named(NamedKey::Backspace) => {
                self.palette_query.pop();
                self.palette_selection = 0;
            }
            Key::Named(NamedKey::Enter) => {
                self.run_palette_selection();
            }
            Key::Character(ref text)
                if !self.modifiers.control_key() && !self.modifiers.super_key() =>
            {
                append_sanitized_text(&mut self.palette_query, text, 64);
                self.palette_selection = 0;
            }
            Key::Named(NamedKey::Space)
                if !self.modifiers.control_key() && !self.modifiers.super_key() =>
            {
                append_sanitized_text(&mut self.palette_query, " ", 64);
                self.palette_selection = 0;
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
            Key::Named(NamedKey::Space)
                if !self.modifiers.control_key() && !self.modifiers.super_key() =>
            {
                if let Some(input) = &mut self.rename_input {
                    append_sanitized_text(input, " ", MAX_TAB_NAME_CHARS);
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
        if self.input_locked {
            return;
        }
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
        self.last_input_at = Some(Instant::now());
        self.cursor_blink_visible = true;
    }

    fn send_paste(&mut self, text: &str) {
        if self.input_locked {
            self.set_notice("Input is locked - press Ctrl+Shift+L to unlock");
            return;
        }
        let bracketed = self.active_terminal().parser.screen().bracketed_paste();
        let text = sanitize_paste_text(text);
        let mut payload = Vec::with_capacity(text.len() + 12);
        if bracketed {
            payload.extend_from_slice(b"\x1b[200~");
        }
        payload.extend_from_slice(text.as_bytes());
        if bracketed {
            payload.extend_from_slice(b"\x1b[201~");
        }
        self.write_input(&payload);
    }

    fn key_input(&mut self, event: KeyEvent) {
        if event.state == ElementState::Released {
            if self.input_locked
                || self.banner_visible
                || self.open_menu.is_some()
                || self.active_overlay().is_some()
            {
                return;
            }
            let (application_cursor, kitty_flags, modify_other_keys) = {
                let terminal = self.active_terminal();
                (
                    terminal.parser.screen().application_cursor(),
                    terminal.modes.keyboard_flags(),
                    terminal.modes.modify_other_keys(),
                )
            };
            if kitty_flags & 2 == 0 {
                return;
            }
            let encoding = KeyEncoding {
                application_cursor,
                kitty_flags,
                modify_other_keys,
                event_type: 3,
            };
            if let Some(bytes) = encode_key_event(&event, self.modifiers, encoding) {
                self.write_input(&bytes);
            }
            return;
        }
        if event.state != ElementState::Pressed {
            return;
        }
        let ctrl = self.modifiers.control_key();
        let super_key = self.modifiers.super_key();
        let command_mod = ctrl || super_key;
        let shift = self.modifiers.shift_key();
        if self.open_menu.is_some() {
            if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                self.open_menu = None;
                self.window.request_redraw();
                return;
            }
            self.open_menu = None;
            self.window.request_redraw();
        }
        if self.banner_visible {
            self.banner_visible = false;
            self.window.request_redraw();
            return;
        }
        match self.active_overlay() {
            Some(OverlayKind::LinkPrompt) => {
                self.handle_link_prompt_key(&event);
                return;
            }
            Some(OverlayKind::HistorySearch) => {
                self.handle_history_search_key(&event);
                return;
            }
            Some(OverlayKind::Search) => {
                self.handle_search_key(&event);
                return;
            }
            Some(OverlayKind::PendingPaste) => {
                self.handle_paste_confirmation_key(&event);
                return;
            }
            Some(OverlayKind::Rename) => {
                self.handle_tab_rename_key(&event);
                return;
            }
            Some(OverlayKind::Settings) => {
                self.handle_settings_key(&event);
                return;
            }
            Some(OverlayKind::Resource) => {
                self.handle_resource_key(&event);
                return;
            }
            Some(OverlayKind::CommandBlocks) => {
                if matches!(event.logical_key, Key::Named(NamedKey::Escape)) {
                    self.command_blocks_open = false;
                    self.window.request_redraw();
                }
                return;
            }
            Some(OverlayKind::Help) => {
                self.handle_help_key(&event);
                return;
            }
            Some(OverlayKind::Palette) => {
                self.handle_palette_key(&event);
                return;
            }
            None => {}
        }
        if !command_mod && !shift && matches!(event.logical_key, Key::Named(NamedKey::F2)) {
            self.rename_input = Some(self.tab_base_title(self.active_tab));
            self.window.request_redraw();
            return;
        }
        if !command_mod && !shift && matches!(event.logical_key, Key::Named(NamedKey::F1)) {
            self.help_panel = Some(0);
            self.help_scroll = 0;
            self.window.request_redraw();
            return;
        }
        if !command_mod && !shift && matches!(event.logical_key, Key::Named(NamedKey::F11)) {
            self.toggle_fullscreen();
            return;
        }
        if command_mod && shift {
            if matches!(event.logical_key, Key::Named(NamedKey::Backspace)) {
                self.set_font_size(self.default_font_size);
                return;
            }
            match &event.logical_key {
                Key::Named(NamedKey::F11) => {
                    self.toggle_fullscreen();
                    return;
                }
                Key::Named(NamedKey::ArrowLeft) => {
                    let last = self.tabs.len().saturating_sub(1);
                    self.activate_tab((self.active_tab + last) % self.tabs.len());
                    return;
                }
                Key::Named(NamedKey::ArrowRight) => {
                    self.activate_tab((self.active_tab + 1) % self.tabs.len());
                    return;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    let target = self.active_terminal().scroll + 1;
                    self.scroll_terminal(target);
                    return;
                }
                Key::Named(NamedKey::ArrowDown) => {
                    let target = self.active_terminal().scroll - 1;
                    self.scroll_terminal(target);
                    return;
                }
                Key::Named(NamedKey::PageUp) => {
                    let terminal = self.active_terminal();
                    let target = terminal.scroll + i32::from(terminal.rows);
                    self.scroll_terminal(target);
                    return;
                }
                Key::Named(NamedKey::PageDown) => {
                    let terminal = self.active_terminal();
                    let target = terminal.scroll - i32::from(terminal.rows);
                    self.scroll_terminal(target);
                    return;
                }
                Key::Named(NamedKey::Home) => {
                    let max = self.active_terminal().parser.screen().scrollback_len() as i32;
                    self.scroll_terminal(max);
                    return;
                }
                Key::Named(NamedKey::End) => {
                    self.scroll_terminal(0);
                    return;
                }
                Key::Character(c) if c == "," || c == "<" => {
                    self.move_active_tab(-1);
                    return;
                }
                Key::Character(c) if c == "." || c == ">" => {
                    self.move_active_tab(1);
                    return;
                }
                Key::Character(c) if c == "/" || c == "?" => {
                    self.search_query = Some(String::new());
                    self.search_matches.clear();
                    self.search_selection = 0;
                    self.search_match_row = None;
                    self.search_performed = false;
                    self.window.request_redraw();
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("f") => {
                    self.search_query = Some(String::new());
                    self.search_matches.clear();
                    self.search_selection = 0;
                    self.search_match_row = None;
                    self.search_performed = false;
                    self.window.request_redraw();
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("b") => {
                    self.command_blocks_open = true;
                    self.window.request_redraw();
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("k") => {
                    self.clear_scrollback();
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("h") => {
                    self.open_history_search();
                    self.window.request_redraw();
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("p") => {
                    self.palette_open = true;
                    self.palette_selection = 0;
                    self.palette_query.clear();
                    self.window.request_redraw();
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("t") => {
                    if self.modifiers.alt_key() {
                        self.rename_input = Some(self.tab_base_title(self.active_tab));
                        self.window.request_redraw();
                    } else if let Err(err) = self.open_tab(None, Vec::new(), None) {
                        eprintln!("rusmux: could not open tab: {err:#}");
                    }
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("d") => {
                    if let Err(err) = self.split_active_tab() {
                        eprintln!("rusmux: could not split tab: {err:#}");
                    }
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("w") || c.eq_ignore_ascii_case("q") => {
                    self.close_active_tab();
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("n") => {
                    if let Err(err) = self.open_window() {
                        eprintln!("rusmux: could not open window: {err:#}");
                    }
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("c") => {
                    if !self.copy_selection_to_clipboard() {
                        self.set_notice("Select terminal text to copy");
                    }
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("v") => {
                    self.paste_from_clipboard();
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("i") => {
                    self.copy_diagnostics_snapshot();
                    return;
                }
                Key::Character(c) if c.eq_ignore_ascii_case("l") => {
                    self.toggle_input_lock();
                    return;
                }
                Key::Character(c) if c == "=" || c == "+" => {
                    self.set_font_size(self.settings.font_size.saturating_add(1));
                    return;
                }
                Key::Character(c) if c == "-" || c == "_" => {
                    self.set_font_size(self.settings.font_size.saturating_sub(1));
                    return;
                }
                Key::Character(c) if c == "0" || c == ")" => {
                    self.set_font_size(self.default_font_size);
                    return;
                }
                Key::Named(NamedKey::Enter) => {
                    if let Err(err) = self.open_window() {
                        eprintln!("rusmux: could not open window: {err:#}");
                    }
                    return;
                }
                _ => {}
            }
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
        if command_mod && !shift && matches!(event.logical_key, Key::Character(ref c) if c == ",") {
            self.settings_open = true;
            self.window.request_redraw();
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
            && self.tabs[self.active_tab].right.is_some()
        {
            self.focus_other_pane();
            return;
        }
        let copy_shortcut = (command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("c")))
            || (super_key
                && !ctrl
                && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("c")))
            || (ctrl && matches!(event.logical_key, Key::Named(NamedKey::Insert)));
        if copy_shortcut {
            if !self.copy_selection_to_clipboard() {
                self.set_notice("Select terminal text to copy");
            }
            return;
        }
        let paste_shortcut = (command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("v")))
            || (super_key
                && !ctrl
                && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("v")))
            || (cfg!(windows)
                && ctrl
                && !shift
                && !self.modifiers.alt_key()
                && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("v")))
            || (shift && matches!(event.logical_key, Key::Named(NamedKey::Insert)));
        if paste_shortcut {
            self.paste_from_clipboard();
            return;
        }
        if !command_mod && shift {
            match &event.logical_key {
                Key::Named(NamedKey::PageUp) => {
                    let terminal = self.active_terminal();
                    let target = terminal.scroll + i32::from(terminal.rows);
                    self.scroll_terminal(target);
                    return;
                }
                Key::Named(NamedKey::PageDown) => {
                    let terminal = self.active_terminal();
                    let target = terminal.scroll - i32::from(terminal.rows);
                    self.scroll_terminal(target);
                    return;
                }
                Key::Named(NamedKey::Home) => {
                    let max = self.active_terminal().parser.screen().scrollback_len() as i32;
                    self.scroll_terminal(max);
                    return;
                }
                Key::Named(NamedKey::End) => {
                    self.scroll_terminal(0);
                    return;
                }
                _ => {}
            }
        }
        if self.input_locked {
            self.set_notice("Input is locked - press Ctrl+Shift+L to unlock");
            return;
        }
        let (application_cursor, kitty_flags, modify_other_keys) = {
            let terminal = self.active_terminal();
            (
                terminal.parser.screen().application_cursor(),
                terminal.modes.keyboard_flags(),
                terminal.modes.modify_other_keys(),
            )
        };
        let encoding = KeyEncoding {
            application_cursor,
            kitty_flags,
            modify_other_keys,
            event_type: if event.repeat { 2 } else { 1 },
        };
        if let Some(bytes) = encode_key_event(&event, self.modifiers, encoding) {
            self.write_input(&bytes);
        }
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
                let (left_cols, left_rows) = grid_size(
                    left_size,
                    self.metric,
                    padding,
                    self.settings.show_scrollbar,
                );
                let (right_cols, right_rows) = grid_size(
                    right_size,
                    self.metric,
                    padding,
                    self.settings.show_scrollbar,
                );
                resize_terminal(&mut tab.terminal, left_cols, left_rows, left_size);
                resize_terminal(&mut right.terminal, right_cols, right_rows, right_size);
            } else {
                let (cols, rows) =
                    grid_size(size, self.metric, padding, self.settings.show_scrollbar);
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
        let palette_matches = if self.palette_open {
            self.filtered_palette_actions()
        } else {
            Vec::new()
        };
        let padding = self.padding();
        let show_scrollbar = self.settings.show_scrollbar;
        let cursor_shape = self.settings.cursor_shape;
        let overlay = self.active_overlay();
        let banner_visible = self.banner_visible && overlay.is_none();
        let tab_names = self.tab_display_names();
        let bar = self.top_bar(size.width);
        let ui_font_size = self.ui_font_size;
        let ui_metric = self.ui_metric;
        let banner_font_size = self.banner_font_size;
        let banner_metric = self.banner_metric;
        let primary_ascii = self.primary_ascii;
        let show_cursor = self.cursor_visible();
        let notice_text = self.active_notice().map(str::to_owned);
        let renderer_label = self.renderer.status_label();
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
        let visible_count = self
            .tabs
            .len()
            .saturating_sub(visible_start)
            .min(bar.capacity);
        self.framebuffer.resize(pixel_count, 0);
        let buffer = &mut self.framebuffer;
        let high_contrast =
            effective_high_contrast(self.settings.high_contrast, self.system_high_contrast);
        let (background, foreground, accent) = if high_contrast {
            (0x0000_0000, 0x00FF_FFFF, 0x00FF_FF00)
        } else {
            self.settings.colors()
        };
        buffer.fill(background);
        {
            let _top_clip = ClipGuard::new(Rect::new(0, 0, size.width, TAB_BAR_HEIGHT));
            fill_rect(
                buffer,
                size.width,
                size.height,
                0,
                0,
                size.width,
                MENU_BAR_HEIGHT,
                0x0013_151E,
            );
            fill_rect(
                buffer,
                size.width,
                size.height,
                0,
                MENU_BAR_HEIGHT,
                size.width,
                TAB_ROW_HEIGHT,
                0x0018_1A24,
            );
            fill_rect(
                buffer,
                size.width,
                size.height,
                0,
                MENU_BAR_HEIGHT.saturating_sub(1),
                size.width,
                1,
                0x002B_3042,
            );
            fill_rect(
                buffer,
                size.width,
                size.height,
                0,
                TAB_BAR_HEIGHT.saturating_sub(1),
                size.width,
                1,
                0x002B_3042,
            );
            for (index, menu) in MENUS.iter().enumerate() {
                let rect = Rect::new(bar.menu_x[index], 0, bar.menu_w[index], MENU_BAR_HEIGHT);
                let _menu_clip = ClipGuard::new(rect);
                let active = self.open_menu == Some(index);
                if active {
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        rect.x,
                        0,
                        rect.w,
                        MENU_BAR_HEIGHT,
                        0x0024_2734,
                    );
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        rect.x,
                        MENU_BAR_HEIGHT.saturating_sub(2),
                        rect.w,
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
                    rect.x + 10,
                    (MENU_BAR_HEIGHT.saturating_sub(bar.metric.height)) / 2,
                    &fit_text(menu.title, rect.w.saturating_sub(20), bar.metric),
                    bar.metric,
                    bar.font_size,
                    if active { foreground } else { 0x00B8_BECD },
                );
            }
            if let Some(status_rect) = bar.status {
                let _status_clip = ClipGuard::new(status_rect);
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    status_rect.x,
                    status_rect.y,
                    status_rect.w,
                    status_rect.h,
                    0x0024_2734,
                );
                let (status_text, status_color) = if self.input_locked {
                    ("INPUT LOCKED".to_owned(), 0x00FF_C266)
                } else if let Some(notice) = &notice_text {
                    (notice.clone(), 0x00FF_D166)
                } else {
                    (renderer_label.to_owned(), 0x008F_93A2)
                };
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    status_rect.x + 8,
                    status_rect.y + (status_rect.h.saturating_sub(bar.metric.height)) / 2,
                    &fit_text(&status_text, status_rect.w.saturating_sub(16), bar.metric),
                    bar.metric,
                    bar.font_size,
                    status_color,
                );
            }
            let cursor_x = self.cursor_position.0.max(0.0) as u32;
            let cursor_y = self.cursor_position.1.max(0.0) as u32;
            for (index, name) in tab_names
                .iter()
                .enumerate()
                .skip(visible_start)
                .take(visible_count)
            {
                let x = bar.tabs_x + (index - visible_start) as u32 * bar.tab_width;
                let tab_rect = Rect::new(
                    x,
                    MENU_BAR_HEIGHT,
                    bar.tab_width.saturating_sub(2),
                    TAB_ROW_HEIGHT,
                );
                let _tab_clip = ClipGuard::new(tab_rect);
                let active = index == self.active_tab;
                let hovered = tab_rect.contains(cursor_x, cursor_y);
                let tab_bg = if active {
                    0x0024_2734
                } else if hovered {
                    0x001E_212E
                } else {
                    0x0018_1A24
                };
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    tab_rect.x,
                    MENU_BAR_HEIGHT,
                    tab_rect.w,
                    TAB_ROW_HEIGHT,
                    tab_bg,
                );
                let close_x = tab_rect.right().saturating_sub(TAB_CLOSE_WIDTH);
                let close_rect =
                    Rect::new(close_x, MENU_BAR_HEIGHT, TAB_CLOSE_WIDTH, TAB_ROW_HEIGHT);
                let label_width = close_x.saturating_sub(tab_rect.x).saturating_sub(14);
                let text_y =
                    MENU_BAR_HEIGHT + (TAB_ROW_HEIGHT.saturating_sub(bar.metric.height)) / 2;
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    tab_rect.x + 10,
                    text_y,
                    &fit_text(name, label_width, bar.metric),
                    bar.metric,
                    bar.font_size,
                    if active { foreground } else { 0x008F_93A2 },
                );
                let close_hovered = close_rect.contains(cursor_x, cursor_y);
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    close_x,
                    MENU_BAR_HEIGHT + 7,
                    close_rect.w,
                    TAB_ROW_HEIGHT.saturating_sub(14),
                    if close_hovered {
                        0x005A_2733
                    } else if active {
                        0x0030_3546
                    } else {
                        0x001F_2430
                    },
                );
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    close_x + (close_rect.w.saturating_sub(bar.metric.width)) / 2,
                    text_y,
                    "x",
                    bar.metric,
                    bar.font_size,
                    if close_hovered {
                        0x00FF_FFFF
                    } else if active {
                        foreground
                    } else {
                        0x008F_93A2
                    },
                );
                if active {
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        tab_rect.x,
                        TAB_BAR_HEIGHT.saturating_sub(2),
                        tab_rect.w,
                        2,
                        accent,
                    );
                }
            }
            let _plus_clip = ClipGuard::new(bar.plus);
            fill_rect(
                buffer,
                size.width,
                size.height,
                bar.plus.x,
                bar.plus.y,
                bar.plus.w,
                bar.plus.h,
                if bar.plus.contains(cursor_x, cursor_y) {
                    0x0032_3648
                } else {
                    0x0024_2734
                },
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                bar.plus.x + bar.plus.w.saturating_sub(bar.metric.width) / 2,
                bar.plus.y + bar.plus.h.saturating_sub(bar.metric.height) / 2,
                "+",
                bar.metric,
                bar.font_size,
                foreground,
            );
        }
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
            high_contrast,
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
            &mut self.shape_cache,
            &primary_ascii,
            show_cursor,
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
                high_contrast,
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
                &mut self.shape_cache,
                &primary_ascii,
                show_cursor,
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
        if self.bell_until.is_some_and(|until| Instant::now() < until) {
            let bell_color = if high_contrast {
                0x00FF_FF00
            } else {
                0x00FF_D166
            };
            let top = TAB_BAR_HEIGHT;
            let h = size.height.saturating_sub(TAB_BAR_HEIGHT);
            fill_rect(
                buffer,
                size.width,
                size.height,
                0,
                top,
                size.width,
                3,
                bell_color,
            );
            fill_rect(
                buffer,
                size.width,
                size.height,
                0,
                size.height.saturating_sub(3),
                size.width,
                3,
                bell_color,
            );
            fill_rect(buffer, size.width, size.height, 0, top, 3, h, bell_color);
            fill_rect(
                buffer,
                size.width,
                size.height,
                size.width.saturating_sub(3),
                top,
                3,
                h,
                bell_color,
            );
        }
        macro_rules! ui_rect {
            ($x:expr, $y:expr, $w:expr, $h:expr, $color:expr) => {
                fill_rect(buffer, size.width, size.height, $x, $y, $w, $h, $color)
            };
        }
        macro_rules! ui_text {
            ($x:expr, $y:expr, $text:expr, $color:expr) => {
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    $x,
                    $y,
                    $text,
                    ui_metric,
                    ui_font_size,
                    $color,
                )
            };
        }
        if banner_visible {
            fill_rect(
                buffer,
                size.width,
                size.height,
                0,
                TAB_BAR_HEIGHT,
                size.width,
                size.height.saturating_sub(TAB_BAR_HEIGHT),
                0x0008_0F16,
            );
            let banner_details = BannerDetails {
                local_history: self.settings.local_history_enabled,
                theme: self.settings.theme_name(),
                renderer: renderer_label,
                scrollback: self.settings.scrollback,
                unlimited_scrollback: self.settings.unlimited_scrollback,
                tab_count: self.tabs.len(),
                input_locked: self.input_locked,
            };
            draw_banner(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size,
                &self.banner,
                &banner_details,
                padding,
                banner_metric,
                banner_font_size,
            );
        }
        if overlay.is_none()
            && let Some(menu) = self.open_menu
        {
            let dropdown = menu_dropdown_rect(size, &bar, menu);
            let _menu_clip = ClipGuard::new(dropdown);
            ui_rect!(dropdown.x, dropdown.y, dropdown.w, dropdown.h, 0x0010_1622);
            ui_rect!(dropdown.x, dropdown.y, dropdown.w, 2, accent);
            ui_rect!(
                dropdown.x,
                dropdown.bottom().saturating_sub(1),
                dropdown.w,
                1,
                0x002B_3042
            );
            let cursor_x = self.cursor_position.0.max(0.0) as u32;
            let cursor_y = self.cursor_position.1.max(0.0) as u32;
            for (row, item) in MENUS[menu].items.iter().enumerate() {
                let row_rect = Rect::new(
                    dropdown.x,
                    dropdown.y + row as u32 * bar.row_height,
                    dropdown.w,
                    bar.row_height,
                );
                if row_rect.contains(cursor_x, cursor_y) {
                    ui_rect!(
                        row_rect.x + 1,
                        row_rect.y,
                        row_rect.w.saturating_sub(2),
                        row_rect.h,
                        0x0024_2734
                    );
                }
                let text_y = row_rect.y + row_rect.h.saturating_sub(bar.metric.height) / 2;
                draw_text(
                    &self.font,
                    &mut self.scale_context,
                    &mut self.glyph_cache,
                    buffer,
                    size.width,
                    size.height,
                    row_rect.x + 12,
                    text_y,
                    &fit_text(item.label, row_rect.w.saturating_sub(110), bar.metric),
                    bar.metric,
                    bar.font_size,
                    foreground,
                );
                if !item.shortcut.is_empty() {
                    let shortcut_w =
                        (item.shortcut.chars().count() as u32).saturating_mul(bar.metric.width);
                    let shortcut_x = row_rect.right().saturating_sub(12 + shortcut_w);
                    draw_text(
                        &self.font,
                        &mut self.scale_context,
                        &mut self.glyph_cache,
                        buffer,
                        size.width,
                        size.height,
                        shortcut_x,
                        text_y,
                        &fit_text(item.shortcut, shortcut_w, bar.metric),
                        bar.metric,
                        bar.font_size,
                        0x008F_93A2,
                    );
                }
            }
        }
        if overlay.is_some() {
            dim_rect(
                buffer,
                size.width,
                size.height,
                Rect::new(
                    0,
                    TAB_BAR_HEIGHT,
                    size.width,
                    size.height.saturating_sub(TAB_BAR_HEIGHT),
                ),
                120,
            );
        }
        if overlay == Some(OverlayKind::Help)
            && let Some(panel) = self.help_panel
        {
            let title = if panel == 0 {
                "Keyboard Shortcuts"
            } else {
                "About RusmuX"
            };
            let row_h = (ui_metric.height + 10).max(26);
            let total_rows = if panel == 0 {
                SHORTCUT_HELP.len()
            } else {
                ABOUT_LINES.len()
            };
            let rect = help_panel_geometry(size, ui_metric, panel);
            let _clip = ClipGuard::new(rect);
            ui_rect!(rect.x, rect.y, rect.w, rect.h, 0x0010_1622);
            ui_rect!(rect.x, rect.y, rect.w, 2, accent);
            ui_text!(
                rect.x + 20,
                rect.y + 14,
                &fit_text(title, rect.w.saturating_sub(40), ui_metric),
                accent
            );
            let header_bottom = rect.y + 14 + ui_metric.height + 10;
            ui_rect!(
                rect.x + 16,
                header_bottom,
                rect.w.saturating_sub(32),
                1,
                0x002B_3042
            );
            let footer_y = rect.bottom().saturating_sub(26);
            let rows_top = header_bottom + 8;
            let visible_rows = (footer_y.saturating_sub(rows_top + 8) / row_h).max(1) as usize;
            let first = self
                .help_scroll
                .min(total_rows.saturating_sub(visible_rows));
            if panel == 0 {
                let key_col = (rect.w * 48 / 100).max(160);
                for (offset, &(key, description)) in SHORTCUT_HELP
                    .iter()
                    .skip(first)
                    .take(visible_rows)
                    .enumerate()
                {
                    let y = rows_top + offset as u32 * row_h;
                    let _row_clip = ClipGuard::new(Rect::new(
                        rect.x + 16,
                        y.saturating_sub(2),
                        rect.w.saturating_sub(32),
                        row_h,
                    ));
                    ui_text!(
                        rect.x + 20,
                        y,
                        &fit_text(key, key_col.saturating_sub(12), ui_metric),
                        accent
                    );
                    ui_text!(
                        rect.x + 20 + key_col,
                        y,
                        &fit_text(
                            description,
                            rect.right()
                                .saturating_sub(24)
                                .saturating_sub(rect.x + 20 + key_col),
                            ui_metric,
                        ),
                        foreground
                    );
                }
            } else {
                let max_chars =
                    (rect.w.saturating_sub(48) / ui_metric.width.max(1)).max(12) as usize;
                let wrapped: Vec<String> = ABOUT_LINES
                    .iter()
                    .flat_map(|line| wrap_text(line, max_chars))
                    .collect();
                let start = self
                    .help_scroll
                    .min(wrapped.len().saturating_sub(visible_rows));
                for (offset, line) in wrapped.iter().skip(start).take(visible_rows).enumerate() {
                    let y = rows_top + offset as u32 * row_h;
                    let _row_clip = ClipGuard::new(Rect::new(
                        rect.x + 16,
                        y.saturating_sub(2),
                        rect.w.saturating_sub(32),
                        row_h,
                    ));
                    ui_text!(rect.x + 20, y, line, foreground);
                }
            }
            let footer = if total_rows > visible_rows {
                format!(
                    "Rows {}–{} of {} · Up/Down scroll · Esc close",
                    first + 1,
                    (first + visible_rows).min(total_rows),
                    total_rows
                )
            } else {
                "Esc closes this panel".to_owned()
            };
            ui_text!(
                rect.x + 20,
                footer_y,
                &fit_text(&footer, rect.w.saturating_sub(40), ui_metric),
                accent
            );
        } else if overlay == Some(OverlayKind::Settings) {
            const PANEL_BG: u32 = 0x0010_1622;
            const PANEL_BORDER: u32 = 0x001F_3A4A;
            const PANEL_ACCENT: u32 = 0x0038_E8C8;
            const PANEL_TEXT: u32 = 0x00E2_E7F0;
            const PANEL_LABEL: u32 = 0x00C3_CAD6;
            const PANEL_MUTED: u32 = 0x0091_9AB0;
            const PANEL_DISABLED: u32 = 0x0057_606F;
            const PANEL_SELECTED: u32 = 0x001D_3345;
            let geometry = settings_panel_geometry(size, ui_metric);
            let rect = geometry.rect;
            let panel_x = rect.x;
            let panel_y = rect.y;
            let panel_w = rect.w;
            let panel_h = rect.h;
            let _clip = ClipGuard::new(rect);
            ui_rect!(panel_x, panel_y, panel_w, panel_h, PANEL_BG);
            ui_rect!(panel_x, panel_y, panel_w, 2, PANEL_ACCENT);
            ui_rect!(panel_x, panel_y, 2, panel_h, PANEL_ACCENT);
            ui_rect!(
                panel_x + panel_w.saturating_sub(1),
                panel_y,
                1,
                panel_h,
                PANEL_BORDER
            );
            ui_rect!(
                panel_x,
                panel_y + panel_h.saturating_sub(1),
                panel_w,
                1,
                PANEL_BORDER
            );
            ui_text!(
                panel_x + 24,
                panel_y + 12,
                &fit_text(
                    "Preferences // RusmuX",
                    panel_w.saturating_sub(164),
                    ui_metric
                ),
                PANEL_ACCENT
            );
            ui_text!(
                panel_x + 24,
                panel_y + 12 + ui_metric.height + 2,
                &fit_text(
                    "Window, terminal, and security options - changes save immediately",
                    panel_w.saturating_sub(160),
                    ui_metric,
                ),
                PANEL_MUTED
            );
            if panel_w > 420 {
                let swatches = [background, foreground, accent];
                let swatch_x = panel_x + panel_w.saturating_sub(90);
                for (index, color) in swatches.into_iter().enumerate() {
                    let x = swatch_x + index as u32 * 24;
                    ui_rect!(x, panel_y + 14, 18, 18, PANEL_BORDER);
                    ui_rect!(x + 1, panel_y + 15, 16, 16, color);
                }
            }
            let header_h = (12 + ui_metric.height * 2 + 22).max(62);
            let footer_h = 36;
            let separator_y = panel_y + header_h.saturating_sub(8);
            ui_rect!(
                panel_x + 20,
                separator_y,
                panel_w.saturating_sub(40),
                1,
                PANEL_BORDER
            );
            let list_top = geometry.list_top;
            let row_height = geometry.row_height;
            let list_height = panel_h.saturating_sub(header_h + footer_h);
            let visible_rows = geometry.visible_rows;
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
            let first_line = settings_first_line(lines.len(), selected_line, visible_rows);
            let value_offset = geometry.value_offset;
            let max_value_chars = ((panel_w.saturating_sub(value_offset + 26))
                / ui_metric.width.max(1))
            .max(4) as usize;
            for (row, &(is_header, index, label, value)) in
                lines.iter().enumerate().skip(first_line).take(visible_rows)
            {
                let y = list_top + (row - first_line) as u32 * row_height;
                if y + row_height > list_top + list_height + row_height {
                    break;
                }
                let _row_clip = ClipGuard::new(Rect::new(
                    panel_x + 12,
                    y.saturating_sub(2),
                    panel_w.saturating_sub(24),
                    row_height,
                ));
                if is_header {
                    let heading = format!("// {label}");
                    ui_rect!(
                        panel_x + 12,
                        y.saturating_sub(2),
                        panel_w.saturating_sub(24),
                        row_height - 2,
                        0x0014_202E
                    );
                    ui_text!(panel_x + 22, y, &heading, PANEL_ACCENT);
                    continue;
                }
                let disabled = settings_entries
                    .get(index)
                    .is_some_and(|(id, _, _)| *id == SettingId::Scrollback)
                    && self.settings.unlimited_scrollback;
                if index == selected_index && !disabled {
                    ui_rect!(
                        panel_x + 10,
                        y.saturating_sub(2),
                        panel_w.saturating_sub(20),
                        row_height - 2,
                        PANEL_SELECTED
                    );
                    ui_rect!(
                        panel_x + 10,
                        y.saturating_sub(2),
                        3,
                        row_height - 2,
                        PANEL_ACCENT
                    );
                }
                ui_text!(
                    panel_x + 22,
                    y,
                    &fit_text(label, value_offset.saturating_sub(34), ui_metric),
                    if disabled {
                        PANEL_DISABLED
                    } else if index == selected_index {
                        PANEL_TEXT
                    } else {
                        PANEL_LABEL
                    }
                );
                let value: String = value.chars().take(max_value_chars).collect();
                ui_text!(
                    panel_x + value_offset,
                    y,
                    &value,
                    if disabled {
                        PANEL_DISABLED
                    } else if index == selected_index {
                        PANEL_ACCENT
                    } else {
                        PANEL_MUTED
                    }
                );
            }
            if lines.len() > visible_rows {
                let track_x = panel_x + panel_w.saturating_sub(8);
                ui_rect!(track_x, list_top, 3, list_height, 0x001B_2A3A);
                let thumb_h = ((visible_rows as u32 * list_height) / lines.len() as u32).max(18);
                let scroll_range = list_height.saturating_sub(thumb_h);
                let denominator = lines.len().saturating_sub(visible_rows).max(1) as u32;
                let thumb_y = list_top + scroll_range * first_line as u32 / denominator;
                ui_rect!(track_x, thumb_y, 3, thumb_h, PANEL_ACCENT);
            }
            let footer_separator_y = panel_y + panel_h.saturating_sub(footer_h);
            ui_rect!(
                panel_x + 20,
                footer_separator_y,
                panel_w.saturating_sub(40),
                1,
                PANEL_BORDER
            );
            ui_text!(
                panel_x + 24,
                footer_separator_y + 10,
                &fit_text(
                    "Click select · Click value change · Up/Down · Esc close",
                    panel_w.saturating_sub(48),
                    ui_metric,
                ),
                PANEL_ACCENT
            );
        } else if overlay == Some(OverlayKind::Palette) {
            let runner = palette_shell
                .as_ref()
                .expect("palette shell is detected while the palette is open");
            let (rect, rows_top, row_h, visible_rows, first_row) = palette_geometry(
                size,
                ui_metric,
                palette_matches.len(),
                self.palette_selection,
            );
            let _clip = ClipGuard::new(rect);
            ui_rect!(rect.x, rect.y, rect.w, rect.h, 0x0024_2734);
            ui_rect!(rect.x, rect.y, rect.w, 2, accent);
            ui_text!(
                rect.x + 20,
                rect.y + 12,
                &fit_text(
                    "Quick actions - searchable local checks",
                    rect.w.saturating_sub(40),
                    ui_metric
                ),
                accent
            );
            let runner_line = format!(
                "{} · {} · type to filter",
                shell::platform_label(),
                runner.kind.label()
            );
            ui_text!(
                rect.x + 20,
                rect.y + 12 + ui_metric.height + 2,
                &fit_text(&runner_line, rect.w.saturating_sub(40), ui_metric),
                0x00A6_A9B6
            );
            let query_line = if self.palette_query.is_empty() {
                "> ".to_owned()
            } else {
                format!("> {}", self.palette_query)
            };
            ui_text!(
                rect.x + 20,
                rect.y + 12 + (ui_metric.height + 2) * 2 + 4,
                &query_line,
                foreground
            );
            let footer_h = 36;
            let footer_y = rect.bottom().saturating_sub(footer_h);
            ui_rect!(
                rect.x + 16,
                footer_y,
                rect.w.saturating_sub(32),
                1,
                0x002B_3042
            );
            if palette_matches.is_empty() {
                ui_text!(
                    rect.x + 20,
                    rows_top + 10,
                    &fit_text(
                        "No actions match this filter.",
                        rect.w.saturating_sub(40),
                        ui_metric
                    ),
                    0x00A6_A9B6
                );
            } else {
                let selection = self
                    .palette_selection
                    .min(palette_matches.len().saturating_sub(1));
                for (offset, &index) in palette_matches
                    .iter()
                    .skip(first_row)
                    .take(visible_rows)
                    .enumerate()
                {
                    let action = &actions::QUICK_ACTIONS[index];
                    let y = rows_top + offset as u32 * row_h;
                    let _row_clip = ClipGuard::new(Rect::new(
                        rect.x + 8,
                        y.saturating_sub(2),
                        rect.w.saturating_sub(16),
                        row_h,
                    ));
                    if index == palette_matches[selection] {
                        ui_rect!(
                            rect.x + 8,
                            y.saturating_sub(2),
                            rect.w.saturating_sub(16),
                            row_h - 4,
                            0x0032_3544
                        );
                        ui_rect!(rect.x + 8, y.saturating_sub(2), 3, row_h - 4, accent);
                    }
                    ui_text!(
                        rect.x + 20,
                        y,
                        &fit_text(action.title, rect.w.saturating_sub(150), ui_metric),
                        foreground
                    );
                    let group = action.group_label().to_ascii_uppercase();
                    let group_w = (group.chars().count() as u32) * ui_metric.width;
                    ui_text!(
                        rect.right().saturating_sub(20 + group_w),
                        y,
                        &group,
                        if action.group == actions::ActionGroup::Security {
                            0x007A_FFA8
                        } else {
                            0x008F_93A2
                        }
                    );
                    ui_text!(
                        rect.x + 20,
                        y + ui_metric.height + 2,
                        &fit_text(
                            action.command_for(runner.kind),
                            rect.w.saturating_sub(40),
                            ui_metric
                        ),
                        0x00A6_A9B6
                    );
                }
            }
            let footer = format!(
                "{} match{} · Click select, click again to run · Up/Down · Esc close",
                palette_matches.len(),
                if palette_matches.len() == 1 { "" } else { "es" }
            );
            ui_text!(
                rect.x + 20,
                footer_y + 10,
                &fit_text(&footer, rect.w.saturating_sub(40), ui_metric),
                accent
            );
        } else if overlay == Some(OverlayKind::Resource) {
            let (rect, rows_top, row_h, visible_rows, first_row) =
                resource_geometry(size, ui_metric, self.resource_selection);
            let _clip = ClipGuard::new(rect);
            ui_rect!(rect.x, rect.y, rect.w, rect.h, 0x0024_2734);
            ui_rect!(rect.x, rect.y, rect.w, 2, accent);
            ui_text!(
                rect.x + 20,
                rect.y + 12,
                &fit_text(
                    "Resource budget - direct shell process working sets",
                    rect.w.saturating_sub(40),
                    ui_metric
                ),
                accent
            );
            let startup_elapsed = self
                .first_frame_elapsed
                .unwrap_or_else(|| self.started_at.elapsed());
            ui_text!(
                rect.x + 20,
                rect.y + 12 + ui_metric.height + 6,
                &fit_text(
                    &format!(
                        "Startup to first frame: {:.0} ms",
                        startup_elapsed.as_secs_f64() * 1000.0
                    ),
                    rect.w.saturating_sub(40),
                    ui_metric,
                ),
                foreground
            );
            ui_text!(
                rect.x + 20,
                rect.y + 12 + (ui_metric.height + 2) * 2 + 4,
                &fit_text(
                    &format!(
                        "Sum of sampled working sets (shared pages may count twice): {:.1} MiB",
                        resource_total as f64 / 1_048_576.0
                    ),
                    rect.w.saturating_sub(40),
                    ui_metric,
                ),
                foreground
            );
            ui_text!(
                rect.x + 20,
                rect.y + 12 + (ui_metric.height + 2) * 3 + 6,
                &fit_text(
                    self.resource_action_status.as_deref().unwrap_or(
                        "Select a background tab or pane and press P to pause/resume output"
                    ),
                    rect.w.saturating_sub(40),
                    ui_metric,
                ),
                accent
            );
            let footer_y = rect.bottom().saturating_sub(30);
            ui_rect!(
                rect.x + 16,
                footer_y.saturating_sub(6),
                rect.w.saturating_sub(32),
                1,
                0x002B_3042
            );
            for (offset, (index, line)) in resource_lines
                .iter()
                .enumerate()
                .skip(first_row)
                .take(visible_rows)
                .enumerate()
            {
                let y = rows_top + offset as u32 * row_h;
                let _row_clip = ClipGuard::new(Rect::new(
                    rect.x + 8,
                    y.saturating_sub(2),
                    rect.w.saturating_sub(16),
                    row_h,
                ));
                if index == self.resource_selection {
                    ui_rect!(
                        rect.x + 8,
                        y.saturating_sub(2),
                        rect.w.saturating_sub(16),
                        row_h - 2,
                        0x0032_3544
                    );
                }
                ui_text!(
                    rect.x + 20,
                    y,
                    &fit_text(line, rect.w.saturating_sub(40), ui_metric),
                    foreground
                );
            }
            ui_text!(
                rect.x + 20,
                footer_y,
                &fit_text(
                    "Click select · Click again pause/resume · Up/Down · P · Esc close",
                    rect.w.saturating_sub(40),
                    ui_metric,
                ),
                accent
            );
        } else if overlay == Some(OverlayKind::Rename)
            && let Some(input) = &self.rename_input
        {
            let rect = modal_rect(size, 480, 112, 16);
            let _clip = ClipGuard::new(rect);
            ui_rect!(rect.x, rect.y, rect.w, rect.h, 0x0024_2734);
            ui_rect!(rect.x, rect.y, rect.w, 2, accent);
            ui_text!(
                rect.x + 18,
                rect.y + 16,
                &fit_text(
                    &format!("Rename tab: {input}"),
                    rect.w.saturating_sub(36),
                    ui_metric
                ),
                foreground
            );
            ui_text!(
                rect.x + 18,
                rect.bottom().saturating_sub(ui_metric.height + 14),
                &fit_text(
                    "Enter save   Esc cancel",
                    rect.w.saturating_sub(36),
                    ui_metric
                ),
                accent
            );
        } else if overlay == Some(OverlayKind::PendingPaste)
            && let Some(text) = &self.pending_paste
        {
            let risks = &self.pending_paste_risks;
            const WARNING: u32 = 0x00FF_D166;
            let line_h = ui_metric.height + 5;
            let risk_rows = risks.len().min(4) as u32;
            let desired_h = if risks.is_empty() {
                132
            } else {
                150 + risk_rows * line_h
            };
            let rect = modal_rect(size, 580, desired_h, 16);
            let _clip = ClipGuard::new(rect);
            ui_rect!(rect.x, rect.y, rect.w, rect.h, 0x0024_2734);
            ui_rect!(
                rect.x,
                rect.y,
                rect.w,
                2,
                if risks.is_empty() { accent } else { WARNING }
            );
            let preview = sanitize_window_title(text.lines().next().unwrap_or_default());
            let (heading, heading_color) = if risks.is_empty() {
                (
                    format!("Paste {} lines into the shell?", paste_line_count(text)),
                    foreground,
                )
            } else {
                ("Paste guard: review this risky command".to_owned(), WARNING)
            };
            ui_text!(
                rect.x + 18,
                rect.y + 16,
                &fit_text(&heading, rect.w.saturating_sub(36), ui_metric),
                heading_color
            );
            let mut y = rect.y + 16 + ui_metric.height + 8;
            ui_text!(
                rect.x + 18,
                y,
                &fit_text(
                    &format!("Preview: {preview}"),
                    rect.w.saturating_sub(36),
                    ui_metric
                ),
                foreground
            );
            y += line_h;
            for risk in risks.iter().take(4) {
                ui_text!(
                    rect.x + 18,
                    y,
                    &fit_text(&format!("! {risk}"), rect.w.saturating_sub(36), ui_metric),
                    WARNING
                );
                y += line_h;
            }
            let footer = if risks.is_empty() {
                "Enter paste   Esc cancel"
            } else {
                "Enter send anyway   Esc cancel"
            };
            ui_text!(
                rect.x + 18,
                rect.bottom().saturating_sub(ui_metric.height + 14),
                &fit_text(footer, rect.w.saturating_sub(36), ui_metric),
                accent
            );
        } else if overlay == Some(OverlayKind::Search)
            && let Some(query) = &self.search_query
        {
            let rect = modal_rect(size, 540, 128, 16);
            let _clip = ClipGuard::new(rect);
            ui_rect!(rect.x, rect.y, rect.w, rect.h, 0x0024_2734);
            ui_rect!(rect.x, rect.y, rect.w, 2, accent);
            let status = if query.is_empty() {
                "Type a search and press Enter"
            } else if !self.search_performed {
                "Enter search   Esc close"
            } else if self.search_matches.is_empty() {
                "No matches"
            } else {
                "Enter next · Shift+Enter previous"
            };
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
            ui_text!(
                rect.x + 18,
                rect.y + 16,
                &fit_text(
                    &format!("Find: {query}"),
                    rect.w.saturating_sub(36),
                    ui_metric
                ),
                foreground
            );
            ui_text!(
                rect.x + 18,
                rect.y + 16 + ui_metric.height + 8,
                &fit_text(&status, rect.w.saturating_sub(36), ui_metric),
                accent
            );
            ui_text!(
                rect.x + 18,
                rect.bottom().saturating_sub(ui_metric.height + 14),
                &fit_text(
                    "Enter next · Shift+Enter/Up previous · Down next · Esc close",
                    rect.w.saturating_sub(36),
                    ui_metric
                ),
                0x00A6_A9B6
            );
        } else if overlay == Some(OverlayKind::CommandBlocks) {
            let (rect, rows_top, row_h, visible_rows) =
                command_blocks_geometry(size, ui_metric, recent_blocks.len());
            let _clip = ClipGuard::new(rect);
            ui_rect!(rect.x, rect.y, rect.w, rect.h, 0x0024_2734);
            ui_rect!(rect.x, rect.y, rect.w, 2, accent);
            ui_text!(
                rect.x + 18,
                rect.y + 14,
                &fit_text(
                    "Recent command blocks",
                    rect.w.saturating_sub(36),
                    ui_metric
                ),
                accent
            );
            ui_text!(
                rect.x + 18,
                rect.y + 14 + ui_metric.height + 4,
                if recent_blocks.is_empty() {
                    "No blocks yet; shell integration must emit OSC 133"
                } else {
                    "Exit status · duration · command"
                },
                foreground
            );
            let footer_y = rect.bottom().saturating_sub(34);
            ui_rect!(
                rect.x + 16,
                footer_y.saturating_sub(6),
                rect.w.saturating_sub(32),
                1,
                0x002B_3042
            );
            for (row, block) in recent_blocks.iter().take(visible_rows).enumerate() {
                let y = rows_top + row as u32 * row_h;
                let _row_clip = ClipGuard::new(Rect::new(
                    rect.x + 10,
                    y.saturating_sub(2),
                    rect.w.saturating_sub(20),
                    row_h,
                ));
                let status = block
                    .exit_code
                    .map_or_else(|| "?".to_owned(), |code| code.to_string());
                let line = format!(
                    "{status:>3}  {:>6} ms  {}",
                    block.duration_ms, block.command
                );
                ui_text!(
                    rect.x + 18,
                    y,
                    &fit_text(&line, rect.w.saturating_sub(36), ui_metric),
                    match block.exit_code {
                        Some(0) => 0x004A_C97A,
                        Some(_) => 0x00F3_8B8B,
                        None => 0x008F_93A2,
                    }
                );
            }
            ui_text!(
                rect.x + 18,
                footer_y + 10,
                &fit_text(
                    "OSC 133 shell markers required · Esc closes",
                    rect.w.saturating_sub(36),
                    ui_metric
                ),
                accent
            );
        } else if overlay == Some(OverlayKind::HistorySearch)
            && let Some(query) = &self.history_search_query
        {
            let (rect, rows_top, row_h, visible_rows, first) =
                history_search_geometry(size, ui_metric, self.history_selection);
            let _clip = ClipGuard::new(rect);
            ui_rect!(rect.x, rect.y, rect.w, rect.h, 0x0024_2734);
            ui_rect!(rect.x, rect.y, rect.w, 2, accent);
            ui_text!(
                rect.x + 18,
                rect.y + 14,
                &fit_text(
                    &format!("Session search: {query}"),
                    rect.w.saturating_sub(36),
                    ui_metric
                ),
                accent
            );
            let status = if self.settings.local_history_enabled {
                "Local history capture is on"
            } else {
                "Capture is off; enable it in preferences to save future commands"
            };
            ui_text!(
                rect.x + 18,
                rect.y + 14 + ui_metric.height + 4,
                &fit_text(status, rect.w.saturating_sub(36), ui_metric),
                foreground
            );
            let footer_y = rect.bottom().saturating_sub(32);
            ui_rect!(
                rect.x + 16,
                footer_y.saturating_sub(6),
                rect.w.saturating_sub(32),
                1,
                0x002B_3042
            );
            for (offset, (index, entry)) in history_matches
                .iter()
                .enumerate()
                .skip(first)
                .take(visible_rows)
                .enumerate()
            {
                let row_y = rows_top + offset as u32 * row_h;
                let _row_clip = ClipGuard::new(Rect::new(
                    rect.x + 10,
                    row_y.saturating_sub(2),
                    rect.w.saturating_sub(20),
                    row_h,
                ));
                if index == self.history_selection {
                    ui_rect!(
                        rect.x + 10,
                        row_y.saturating_sub(2),
                        rect.w.saturating_sub(20),
                        row_h - 2,
                        0x0032_3544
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
                ui_text!(
                    rect.x + 18,
                    row_y,
                    &fit_text(&line, rect.w.saturating_sub(36), ui_metric),
                    foreground
                );
                if let Some(output) = entry.output.lines().next().filter(|line| !line.is_empty()) {
                    ui_text!(
                        rect.x + 30,
                        row_y + ui_metric.height + 2,
                        &fit_text(&format!("↳ {output}"), rect.w.saturating_sub(48), ui_metric),
                        0x00A6_A9B6
                    );
                }
            }
            let footer = format!(
                "{} saved matches · Ctrl+Shift+Delete clears history · Esc closes",
                history_matches.len()
            );
            ui_text!(
                rect.x + 18,
                footer_y + 10,
                &fit_text(&footer, rect.w.saturating_sub(36), ui_metric),
                accent
            );
        } else if overlay == Some(OverlayKind::LinkPrompt)
            && let Some(uri) = &self.link_prompt
        {
            let preview: String = uri
                .chars()
                .map(|ch| {
                    if ch.is_control() || ch == '\u{202e}' || ch == '\u{2066}' {
                        '?'
                    } else {
                        ch
                    }
                })
                .take(2048)
                .collect();
            let rect = modal_rect(size, 640, 172, 16);
            let _clip = ClipGuard::new(rect);
            ui_rect!(rect.x, rect.y, rect.w, rect.h, 0x0024_2734);
            ui_rect!(rect.x, rect.y, rect.w, 2, accent);
            ui_text!(rect.x + 20, rect.y + 16, "Open this external link?", accent);
            let max_chars = (rect.w.saturating_sub(40) / ui_metric.width.max(1)).max(12) as usize;
            let wrapped = wrap_text(&preview, max_chars);
            let mut y = rect.y + 16 + ui_metric.height + 8;
            for line in wrapped.iter().take(3) {
                ui_text!(
                    rect.x + 20,
                    y,
                    &fit_text(line, rect.w.saturating_sub(40), ui_metric),
                    foreground
                );
                y += ui_metric.height + 3;
            }
            ui_text!(
                rect.x + 20,
                rect.bottom().saturating_sub(ui_metric.height * 2 + 20),
                "Only open links you trust.",
                0x00FF_D166
            );
            ui_text!(
                rect.x + 20,
                rect.bottom().saturating_sub(ui_metric.height + 14),
                &fit_text(
                    "Enter open in browser   Esc cancel",
                    rect.w.saturating_sub(40),
                    ui_metric
                ),
                accent
            );
        }
        let composition_time = frame_started.elapsed();
        self.renderer.present(buffer, size.width, size.height)?;
        self.last_draw_at = Some(Instant::now());
        self.output_redraw_due = false;
        self.cursor_blink_visible = show_cursor;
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

struct BannerDetails<'a> {
    local_history: bool,
    theme: &'a str,
    renderer: &'a str,
    scrollback: usize,
    unlimited_scrollback: bool,
    tab_count: usize,
    input_locked: bool,
}

#[allow(clippy::too_many_arguments)]
fn draw_banner(
    font: &[FontFace],
    scale_context: &mut ScaleContext,
    glyph_cache: &mut GlyphCache,
    buffer: &mut [u32],
    size: PhysicalSize<u32>,
    session: &banner::SessionBanner,
    details: &BannerDetails<'_>,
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

    let margin = padding.saturating_add(16).min(size.width / 6);
    let area = Rect::new(
        margin,
        TAB_BAR_HEIGHT.saturating_add(margin),
        size.width.saturating_sub(margin.saturating_mul(2)),
        size.height
            .saturating_sub(TAB_BAR_HEIGHT.saturating_add(margin.saturating_mul(2))),
    );
    if area.w < 280 || area.h < 140 {
        return;
    }
    let panel_w = area.w.min(960);
    let inner_w = panel_w.saturating_sub(48);
    let art_cols = session
        .art
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0)
        .min(56) as u32;
    let art_w = art_cols.saturating_mul(metric.width);
    let side_by_side = panel_w >= 700 && art_w.saturating_add(330) <= inner_w;
    let info_w = if side_by_side {
        inner_w.saturating_sub(art_w.saturating_add(28))
    } else {
        inner_w
    };
    let info_chars = (info_w / metric.width.max(1)).max(20) as usize;
    let field = |label: &str, value: &str| format!("{label:<10}: {value}");
    let separator: String = "-".repeat(info_chars.clamp(10, 28));
    let scrollback_text = if details.unlimited_scrollback {
        "Unlimited".to_owned()
    } else {
        format!("{} lines", details.scrollback)
    };
    let mut info: Vec<(String, u32)> = vec![
        (
            format!("{}@{}", session.username, session.machine),
            BANNER_GREEN,
        ),
        (separator, BANNER_MUTED),
        (String::new(), BANNER_MUTED),
        (field("OS", &session.platform), BANNER_TEXT),
        (field("Shell", &session.shell), BANNER_TEXT),
        (
            field(
                "Terminal",
                &format!("RusmuX v{}", env!("CARGO_PKG_VERSION")),
            ),
            BANNER_TEXT,
        ),
        (field("Theme", details.theme), BANNER_TEXT),
        (field("Renderer", details.renderer), BANNER_TEXT),
        (field("Local time", &session.local_time), BANNER_TEXT),
        (field("Session", "local PTY - no cloud relay"), BANNER_MUTED),
        (field("Telemetry", "none built in"), BANNER_MUTED),
        (
            field(
                "History",
                if details.local_history {
                    "ON (local, opt-in)"
                } else {
                    "OFF (local, opt-in)"
                },
            ),
            BANNER_MUTED,
        ),
        (field("Scrollback", &scrollback_text), BANNER_MUTED),
        (
            field("Tabs", &format!("{} open", details.tab_count)),
            BANNER_MUTED,
        ),
        (
            field(
                "Input",
                if details.input_locked {
                    "LOCKED - Ctrl+Shift+L"
                } else {
                    "Ready - Ctrl+Shift+L"
                },
            ),
            if details.input_locked {
                BANNER_AMBER
            } else {
                BANNER_MUTED
            },
        ),
        (String::new(), BANNER_MUTED),
    ];
    for (index, line) in wrap_text(session.wish, info_chars.saturating_sub(3))
        .into_iter()
        .enumerate()
    {
        let prefix = if index == 0 { ">> " } else { "   " };
        info.push((format!("{prefix}{line}"), BANNER_GREEN));
    }
    info.push((String::new(), BANNER_MUTED));
    for (index, line) in wrap_text(session.tip, info_chars.saturating_sub(12))
        .into_iter()
        .enumerate()
    {
        let prefix = if index == 0 {
            "tip       : "
        } else {
            "            "
        };
        info.push((format!("{prefix}{line}"), BANNER_AMBER));
    }
    let art_rows = if side_by_side { session.art.len() } else { 0 };
    let content_rows = info.len().max(art_rows) as u32;
    let header_h: u32 = 46;
    let footer_h: u32 = 34;
    let line_h = metric.height.max(1);
    let desired_h = header_h
        .saturating_add(content_rows.saturating_mul(line_h))
        .saturating_add(footer_h)
        .saturating_add(10);
    let panel_h = desired_h.min(area.h);
    if panel_h < 150 {
        return;
    }
    let panel = Rect::new(
        area.x + area.w.saturating_sub(panel_w) / 2,
        area.y + area.h.saturating_sub(panel_h) / 2,
        panel_w,
        panel_h,
    );
    let _clip = ClipGuard::new(panel);
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel.x,
        panel.y,
        panel.w,
        panel.h,
        BANNER_BG,
    );
    for (x, y, w, h) in [
        (panel.x, panel.y, panel.w, 1),
        (panel.x, panel.bottom().saturating_sub(1), panel.w, 1),
        (panel.x, panel.y, 1, panel.h),
        (panel.right().saturating_sub(1), panel.y, 1, panel.h),
    ] {
        fill_rect(buffer, size.width, size.height, x, y, w, h, BANNER_BORDER);
    }
    let corner = 52.min(panel.w / 4);
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel.x,
        panel.y,
        corner,
        2,
        BANNER_CYAN,
    );
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel.right().saturating_sub(corner),
        panel.bottom().saturating_sub(2),
        corner,
        2,
        BANNER_CYAN,
    );
    let draw_line = |buffer: &mut [u32],
                     scale_context: &mut ScaleContext,
                     glyph_cache: &mut GlyphCache,
                     x: u32,
                     y: u32,
                     text: &str,
                     color: u32| {
        draw_text(
            font,
            scale_context,
            glyph_cache,
            buffer,
            size.width,
            size.height,
            x,
            y,
            text,
            metric,
            font_size,
            color,
        );
    };
    let title = format!("{} - v{}", banner::BANNER_TITLE, env!("CARGO_PKG_VERSION"));
    let status = "LOCAL SESSION";
    let status_w = (status.chars().count() as u32).saturating_mul(metric.width);
    let title_max = if inner_w > status_w + 24 {
        inner_w.saturating_sub(status_w + 24)
    } else {
        inner_w
    };
    draw_line(
        buffer,
        scale_context,
        glyph_cache,
        panel.x + 24,
        panel.y + 14,
        &fit_text(&title, title_max, metric),
        BANNER_CYAN,
    );
    if inner_w > status_w + 24 {
        draw_line(
            buffer,
            scale_context,
            glyph_cache,
            panel.right().saturating_sub(24 + status_w),
            panel.y + 14,
            status,
            BANNER_GREEN,
        );
    }
    let divider_y = panel.y + header_h.saturating_sub(8);
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel.x + 20,
        divider_y,
        panel.w.saturating_sub(40),
        1,
        BANNER_BORDER,
    );
    let content_top = panel.y + header_h;
    let footer_top = panel.bottom().saturating_sub(footer_h);
    let content_bottom = footer_top.saturating_sub(8);
    let available_rows = (content_bottom.saturating_sub(content_top) / line_h) as usize;
    let art_x = panel.x + 24;
    if side_by_side && available_rows > 0 {
        let _art_clip = ClipGuard::new(Rect::new(
            art_x,
            content_top,
            art_w,
            content_bottom.saturating_sub(content_top),
        ));
        let (art_primary, art_secondary) = match session.art_style % 4 {
            0 => (BANNER_CYAN, BANNER_GREEN),
            1 => (BANNER_GREEN, BANNER_CYAN),
            2 => (BANNER_AMBER, BANNER_CYAN),
            _ => (BANNER_CYAN, BANNER_AMBER),
        };
        for (index, line) in session.art.iter().take(available_rows).enumerate() {
            let color = if index + 1 >= session.art.len() {
                BANNER_GREEN
            } else if session.art_style.is_multiple_of(2) {
                art_primary
            } else {
                art_secondary
            };
            let line: String = line.chars().take(art_cols as usize).collect();
            draw_line(
                buffer,
                scale_context,
                glyph_cache,
                art_x,
                content_top + index as u32 * line_h,
                &line,
                color,
            );
        }
    }
    let info_x = if side_by_side {
        art_x + art_w + 28
    } else {
        panel.x + 24
    };
    let info_right = panel.right().saturating_sub(24);
    let info_width = info_right.saturating_sub(info_x);
    {
        let _info_clip = ClipGuard::new(Rect::new(
            info_x,
            content_top,
            info_width,
            content_bottom.saturating_sub(content_top),
        ));
        for (row, (line, color)) in info.iter().take(available_rows).enumerate() {
            draw_line(
                buffer,
                scale_context,
                glyph_cache,
                info_x,
                content_top + row as u32 * line_h,
                &fit_text(line, info_width, metric),
                *color,
            );
        }
    }
    fill_rect(
        buffer,
        size.width,
        size.height,
        panel.x + 20,
        footer_top.saturating_sub(8),
        panel.w.saturating_sub(40),
        1,
        BANNER_BORDER,
    );
    let footer = format!(
        "> press any key to start session  //  {} logo art",
        session.art_name
    );
    draw_line(
        buffer,
        scale_context,
        glyph_cache,
        panel.x + 24,
        footer_top + 8,
        &fit_text(&footer, inner_w, metric),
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
    glyph_cache: &mut GlyphCache,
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
    shape_cache: &mut ShapeCache,
    primary_ascii: &[u16; 128],
    show_cursor: bool,
) {
    let _pane_clip = ClipGuard::new(Rect::new(
        pane_origin_x,
        TAB_BAR_HEIGHT,
        pane_width,
        size.height.saturating_sub(TAB_BAR_HEIGHT),
    ));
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
            if cell.dim() {
                fg = dim_color(fg, bg);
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
            let cell_span = if cell.is_wide() { 2 } else { 1 };
            if bg != background {
                fill_rect(
                    buffer,
                    size.width,
                    size.height,
                    x,
                    y,
                    metric.width.saturating_mul(cell_span),
                    metric.height,
                    bg,
                );
            }
            let contents = cell.contents();
            let is_blank = contents.is_empty() || contents == " ";
            if is_blank && !underline && !is_link {
                col += 1;
                continue;
            }
            let bold = cell.bold();
            let italic = cell.italic();
            let mut shaped = false;
            if let Some(first) = single_printable_char(cell)
                && primary_ascii[usize::from(first as u8)] != 0
            {
                let mut run = String::new();
                run.push(first);
                let mut next = col + 1;
                let mut run_cols = 1u16;
                while next < terminal.cols && run_cols < MAX_SHAPE_COLUMNS {
                    let Some(next_cell) = screen.cell(row, next) else {
                        break;
                    };
                    if next_cell.is_wide_continuation()
                        || next_cell.bold() != bold
                        || next_cell.italic()
                    {
                        break;
                    }
                    let (next_fg, next_bg, _, _) = style_for(next_cell, next);
                    if next_fg != fg || next_bg != bg {
                        break;
                    }
                    let Some(ch) = single_printable_char(next_cell) else {
                        break;
                    };
                    if primary_ascii[usize::from(ch as u8)] == 0 {
                        break;
                    }
                    run.push(ch);
                    next += 1;
                    run_cols += 1;
                }
                if run_cols >= 2 && !italic {
                    let glyphs = if let Some(cached) = shape_cache.get(&run) {
                        cached.as_deref()
                    } else {
                        let shaped = shape_text(&font[0], shape_context, &run, font_size);
                        if shape_cache.len() >= SHAPE_CACHE_LIMIT {
                            shape_cache.clear();
                        }
                        shape_cache.entry(run).or_insert(shaped).as_deref()
                    };
                    if let Some(glyphs) = glyphs {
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
                            glyphs,
                            run_width,
                            metric,
                            fg,
                            bold,
                            font_size,
                        );
                        for run_col in col..next {
                            if let Some(run_cell) = screen.cell(row, run_col) {
                                let (run_fg, _, run_link, run_underline) =
                                    style_for(run_cell, run_col);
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
            }
            if !shaped {
                for ch in contents
                    .chars()
                    .filter(|ch| !ch.is_control() && !is_invisible_format_char(*ch))
                {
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
                        italic,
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
    if !screen.hide_cursor() && terminal.scroll == 0 && show_cursor {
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
                    for ch in cell
                        .contents()
                        .chars()
                        .filter(|ch| !ch.is_control() && !is_invisible_format_char(*ch))
                    {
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
                            cell.italic(),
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

/// Format, bidi-control and variation-selector characters have no visible
/// glyph. Skip them during drawing so they do not paint a missing-glyph box
/// over adjacent text.
fn is_invisible_format_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x00AD
            | 0x061C
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xE0100..=0xE01EF
    )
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
    cache: &mut GlyphCache,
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
    let clip = active_clip();
    let mut pen = x_start as f32;
    for shaped in glyphs {
        if shaped.id != 0 {
            let key = GlyphKey::Shaped {
                font_index: 0,
                glyph_id: shaped.id,
                bold,
                size_bits: font_size.to_bits(),
            };
            if cache.len() >= GLYPH_CACHE_LIMIT && !cache.contains_key(&key) {
                cache.clear();
            }
            let glyph = cache.entry(key).or_insert_with(|| {
                rasterize_glyph_id(&fonts[0], scale_context, shaped.id, bold, false, font_size)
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
                    if let Some(clip) = clip
                        && (px < clip.x as i32
                            || py < clip.y as i32
                            || px >= clip.right() as i32
                            || py >= clip.bottom() as i32)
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
            let dest_x = x0 + dx;
            let dest_y = y0 + dy;
            if let Some(clip) = active_clip()
                && !clip.contains(dest_x, dest_y)
            {
                continue;
            }
            let destination = (dest_y * size.width + dest_x) as usize;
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

/// Map a scrollbar pointer position to a scroll value. The top of the track
/// shows the oldest output and the bottom shows the newest output.
fn scrollbar_drag_target(
    pointer_y: f64,
    track_top: u32,
    track_height: u32,
    thumb_height: u32,
    scrollback_len: usize,
) -> i32 {
    if scrollback_len == 0 || track_height == 0 {
        return 0;
    }
    let travel = f64::from(track_height.saturating_sub(thumb_height).max(1));
    let thumb = f64::from(thumb_height.min(track_height));
    let position = (pointer_y - f64::from(track_top) - thumb / 2.0).clamp(0.0, travel);
    let ratio = position / travel;
    let scroll = scrollback_len as f64 * (1.0 - ratio);
    scroll.round().clamp(0.0, scrollback_len as f64) as i32
}

/// Copy text for an inclusive selection. `vt100::Screen::contents_between`
/// treats the end column as exclusive, so add one to keep the final cell.
fn selected_contents(screen: &vt100::Screen, start: (u16, u16), end: (u16, u16)) -> String {
    let (a, b) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    let cols = screen.size().1.get();
    let end_col = b.1.saturating_add(1).min(cols);
    screen.contents_between(a.0, a.1, b.0, end_col)
}

fn is_word_cell_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || matches!(
            ch,
            '_' | '-' | '.' | '/' | '\\' | ':' | '@' | '~' | '\'' | '"'
        )
}

fn cell_char(screen: &vt100::Screen, row: u16, col: u16) -> Option<char> {
    let cell = screen.cell(row, col)?;
    if cell.is_wide_continuation() {
        return None;
    }
    cell.contents().chars().next()
}

/// Word selection bounds for double-click: paths, flags, and identifiers stay
/// together, while punctuation and whitespace select a single cell.
fn word_cell_bounds(screen: &vt100::Screen, row: u16, col: u16) -> Option<(u16, u16)> {
    let (rows, cols) = screen.size();
    if row >= rows.get() || col >= cols.get() {
        return None;
    }
    let ch = cell_char(screen, row, col)?;
    if ch.is_whitespace() || !is_word_cell_char(ch) {
        return Some((col, col));
    }
    let mut start = col;
    while start > 0 && cell_char(screen, row, start - 1).is_some_and(is_word_cell_char) {
        start -= 1;
    }
    let mut end = col;
    while end + 1 < cols.get() && cell_char(screen, row, end + 1).is_some_and(is_word_cell_char) {
        end += 1;
    }
    Some((start, end))
}

/// Line selection bounds for triple-click, trimmed to visible text.
fn line_cell_bounds(screen: &vt100::Screen, row: u16) -> Option<(u16, u16)> {
    let (rows, cols) = screen.size();
    if row >= rows.get() {
        return None;
    }
    let mut first = None;
    let mut last = 0u16;
    for col in 0..cols.get() {
        if let Some(ch) = cell_char(screen, row, col)
            && !ch.is_whitespace()
        {
            if first.is_none() {
                first = Some(col);
            }
            last = col;
        }
    }
    first.map(|first| (first, last.max(first)))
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

fn grid_size(
    size: PhysicalSize<u32>,
    metric: CellMetric,
    padding: u32,
    show_scrollbar: bool,
) -> (u16, u16) {
    let scrollbar_gutter = if show_scrollbar { 6 } else { 0 };
    let cols = size
        .width
        .saturating_sub(padding.saturating_mul(2).saturating_add(scrollbar_gutter))
        / metric.width.max(1);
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
    cache: &mut GlyphCache,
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
            false,
            font_size,
        );
        px = px.saturating_add(metric.width);
    }
}

fn load_font(
    font_family: &str,
    available: &[fonts::FontCandidate],
) -> Result<(Vec<FontFace>, String)> {
    let mut candidates = Vec::new();
    let mut resolved_name = String::from("System fallback");
    if let Some(path) = std::env::var_os("RUSMUX_FONT").map(PathBuf::from) {
        let face = load_font_file(&path)
            .with_context(|| format!("loading RUSMUX_FONT at {}", path.display()))?;
        resolved_name = "Custom (RUSMUX_FONT)".into();
        candidates.push((path, Some(face)));
    } else {
        let selected = if font_family == "auto" {
            None
        } else {
            fonts::candidate_named(available, font_family)
        };
        let chosen = selected.or_else(|| fonts::default_candidate(available));
        let mut excluded_path = None;
        if let Some(candidate) = chosen {
            match load_font_file(&candidate.path) {
                Ok(face) => {
                    resolved_name = candidate.name.to_owned();
                    excluded_path = Some(candidate.path.clone());
                    candidates.push((candidate.path.clone(), Some(face)));
                }
                Err(err) => {
                    eprintln!("rusmux: preferred font {} ignored: {err:#}", candidate.name);
                    excluded_path = Some(candidate.path.clone());
                }
            }
        }
        for candidate in fonts::fallback_candidates(available, excluded_path.as_deref(), 3) {
            candidates.push((candidate.path.clone(), None));
        }
    }
    #[cfg(windows)]
    let fallback_paths = {
        let windows_dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let fonts = windows_dir.join("Fonts");
        vec![
            fonts.join("CascadiaMono.ttf"),
            fonts.join("CascadiaCode.ttf"),
            fonts.join("consola.ttf"),
            fonts.join("lucon.ttf"),
            fonts.join("segoeui.ttf"),
            fonts.join("seguisym.ttf"),
        ]
    };
    #[cfg(not(windows))]
    let fallback_paths = vec![
        PathBuf::from("/usr/share/fonts/truetype/liberation2/LiberationMono-Regular.ttf"),
        PathBuf::from("/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf"),
        PathBuf::from("/System/Library/Fonts/Menlo.ttc"),
        PathBuf::from("/Library/Fonts/Menlo.ttc"),
        PathBuf::from("/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf"),
        PathBuf::from("/System/Library/Fonts/Supplemental/Arial.ttf"),
    ];
    for path in fallback_paths {
        candidates.push((path, None));
    }

    let mut fonts = Vec::new();
    let mut total_bytes = 0usize;
    let mut seen_paths = std::collections::HashSet::new();
    for (path, preloaded) in candidates {
        if fonts.len() >= MAX_FONT_CHAIN_FACES {
            break;
        }
        if !seen_paths.insert(path.clone()) {
            continue;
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
        if fonts.is_empty()
            && resolved_name == "System fallback"
            && let Some(candidate) = available.iter().find(|candidate| candidate.path == path)
        {
            resolved_name = candidate.name.to_owned();
        }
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
    Ok((fonts, resolved_name))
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

/// Swash reports `descent` as a positive distance below the baseline.
/// The cell must reserve ascent + descent (+ leading) so descenders are not
/// overwritten by the next row's background fill.
fn cell_vertical_metrics(ascent: f32, descent: f32, leading: f32, font_size: f32) -> (u32, u32) {
    let ascent_px = ascent.max(0.0).ceil() as u32;
    let descent_px = descent.max(0.0).ceil() as u32;
    let leading_px = leading.max(0.0).ceil() as u32;
    let height = ascent_px
        .saturating_add(descent_px)
        .saturating_add(leading_px)
        .max(font_size.max(1.0).ceil() as u32);
    (height, ascent_px)
}

fn measure_cell(fonts: &[FontFace], font_size: f32) -> CellMetric {
    let primary = fonts[0].as_ref();
    let metrics = primary.metrics(&[]).scale(font_size);
    let glyph_metrics = primary.glyph_metrics(&[]).scale(font_size);
    let m = primary.charmap().map('M');
    let advance = glyph_metrics.advance_width(m);
    let width = if advance.is_finite() && advance > 0.0 {
        advance.ceil() as u32
    } else {
        (font_size * 0.6).ceil() as u32
    };
    let mut ascent = metrics.ascent.max(0.0);
    let mut descent = metrics.descent.max(0.0);
    for face in fonts.iter().skip(1) {
        let fallback = face.as_ref().metrics(&[]).scale(font_size);
        ascent = ascent.max(fallback.ascent.max(0.0));
        descent = descent.max(fallback.descent.max(0.0));
    }
    let (height, baseline) = cell_vertical_metrics(ascent, descent, metrics.leading, font_size);
    CellMetric {
        width: width.max(1),
        height,
        baseline,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_char(
    fonts: &[FontFace],
    scale_context: &mut ScaleContext,
    cache: &mut GlyphCache,
    buffer: &mut [u32],
    width: u32,
    height: u32,
    ch: char,
    x: u32,
    y: u32,
    cell: CellMetric,
    color: u32,
    bold: bool,
    italic: bool,
    font_size: f32,
) {
    let key = GlyphKey::Char(ch, bold, italic, font_size.to_bits());
    if cache.len() >= GLYPH_CACHE_LIMIT && !cache.contains_key(&key) {
        cache.clear();
    }
    let glyph = cache
        .entry(key)
        .or_insert_with(|| rasterize_glyph(fonts, scale_context, ch, bold, italic, font_size));
    let ox = if glyph.center_horizontally {
        x as i32 + ((cell.width as i32 - glyph.width as i32) / 2).max(0)
    } else {
        x as i32 + glyph.left
    };
    let oy = y as i32 + cell.baseline as i32 - glyph.top;
    let clip = active_clip();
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
            if let Some(clip) = clip
                && (px < clip.x as i32
                    || py < clip.y as i32
                    || px >= clip.right() as i32
                    || py >= clip.bottom() as i32)
            {
                continue;
            }
            let i = (py as u32 * width + px as u32) as usize;
            blend_pixel(buffer, i, color, alpha);
        }
    }
}

/// True when a fallback face uses the same cell advance as the primary face,
/// so its glyphs can keep their native side bearings and stay on the grid.
fn fallback_matches_cell(primary: &FontFace, fallback: &FontFace, font_size: f32) -> bool {
    let advance = |font: &FontFace| -> f32 {
        let font_ref = font.as_ref();
        let glyph = font_ref.charmap().map('M');
        if glyph == 0 {
            return 0.0;
        }
        font_ref
            .glyph_metrics(&[])
            .scale(font_size)
            .advance_width(glyph)
    };
    let primary_advance = advance(primary);
    let fallback_advance = advance(fallback);
    primary_advance > 0.0
        && fallback_advance > 0.0
        && (fallback_advance - primary_advance).abs() <= primary_advance * 0.05 + 0.5
}

fn ascii_charmap(font: &FontFace) -> [u16; 128] {
    let charmap = font.as_ref().charmap();
    let mut map = [0u16; 128];
    for code in 0..128u16 {
        map[usize::from(code)] = charmap.map(char::from(code as u8));
    }
    map
}

fn rasterize_glyph(
    fonts: &[FontFace],
    context: &mut ScaleContext,
    ch: char,
    bold: bool,
    italic: bool,
    font_size: f32,
) -> CachedGlyph {
    let font_index = fonts
        .iter()
        .position(|font| font.as_ref().charmap().map(ch) != 0)
        .unwrap_or(0);
    let font = &fonts[font_index];
    let glyph_id = font.as_ref().charmap().map(ch);
    let mut glyph = rasterize_glyph_id(font, context, glyph_id, bold, italic, font_size);
    glyph.center_horizontally =
        font_index != 0 && !fallback_matches_cell(&fonts[0], font, font_size);
    glyph
}

fn rasterize_glyph_id(
    font: &FontFace,
    context: &mut ScaleContext,
    glyph_id: u16,
    bold: bool,
    italic: bool,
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
            center_horizontally: false,
        };
    };
    if image.content != swash::scale::image::Content::Mask {
        return CachedGlyph {
            left: 0,
            top: 0,
            width: 0,
            height: 0,
            alpha: Vec::new(),
            center_horizontally: false,
        };
    }
    let mut width = image.placement.width as usize;
    let height = image.placement.height as usize;
    let mut alpha = image.data;
    if italic && width > 0 && height > 0 {
        let max_shift = height.div_ceil(4);
        let slanted_width = width + max_shift;
        let mut slanted = vec![0u8; slanted_width * height];
        for gy in 0..height {
            let shift = (height - 1 - gy) / 4;
            let source = gy * width;
            let target = gy * slanted_width + shift;
            slanted[target..target + width].copy_from_slice(&alpha[source..source + width]);
        }
        width = slanted_width;
        alpha = slanted;
    }
    CachedGlyph {
        left: image.placement.left,
        top: image.placement.top,
        width,
        height,
        alpha,
        center_horizontally: false,
    }
}

/// Darken a foreground color toward the cell background for SGR dim text.
fn dim_color(fg: u32, bg: u32) -> u32 {
    let channel = |shift: u32| -> u32 {
        let f = (fg >> shift) & 255;
        let b = (bg >> shift) & 255;
        (f * 120 + b * 135) / 255
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

fn div255(value: u32) -> u32 {
    (value + 1 + (value >> 8)) >> 8
}

fn blend_pixel(buffer: &mut [u32], index: usize, color: u32, alpha: u32) {
    if alpha >= 255 {
        buffer[index] = color & 0x00FF_FFFF;
        return;
    }
    let old = buffer[index];
    let inverse = 255 - alpha;
    let r = div255(((color >> 16) & 255) * alpha + ((old >> 16) & 255) * inverse);
    let g = div255(((color >> 8) & 255) * alpha + ((old >> 8) & 255) * inverse);
    let b = div255((color & 255) * alpha + (old & 255) * inverse);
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
    let mut rect = Rect::new(x, y, rw, rh).intersect(Rect::new(0, 0, width, height));
    if let Some(clip) = active_clip() {
        rect = rect.intersect(clip);
    }
    let x2 = rect.right();
    let y2 = rect.bottom();
    for py in rect.y..y2 {
        let start = (py * width + rect.x) as usize;
        let end = (py * width + x2) as usize;
        buffer[start..end].fill(color);
    }
}

fn dim_rect(buffer: &mut [u32], width: u32, height: u32, rect: Rect, strength: u32) {
    let rect = rect.intersect(Rect::new(0, 0, width, height));
    let remaining = 255u32.saturating_sub(strength.min(255));
    for py in rect.y..rect.bottom() {
        for px in rect.x..rect.right() {
            let index = (py * width + px) as usize;
            let pixel = buffer[index];
            let r = ((pixel >> 16) & 255) * remaining / 255;
            let g = ((pixel >> 8) & 255) * remaining / 255;
            let b = (pixel & 255) * remaining / 255;
            buffer[index] = (r << 16) | (g << 8) | b;
        }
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
mod stress_tests;

#[cfg(test)]
mod security_tests {
    use super::{
        CellMetric, HyperlinkSpan, KeyEncoding, MAX_CLICK_CURSOR_STEPS, MAX_TAB_NAME_CHARS,
        MENU_BAR_HEIGHT, SettingId, TAB_BAR_HEIGHT, TAB_MAX_WIDTH, TerminalCallbacks, TopBarLayout,
        accumulate_wheel, append_sanitized_text, can_pause_terminal, cell_vertical_metrics,
        click_cursor_move_bytes, concise_tab_title, cursor_key_bytes, cursor_should_show,
        cursor_style_kind, decode_osc52, dim_color, div255, effective_high_contrast,
        encode_mouse_event, find_screen_matches, fit_text, fonts, grid_size, hyperlink_contains,
        is_invisible_format_char, is_multiline_paste, key_text, list_row_at, load_font,
        measure_cell, modal_rect, normalize_tab_name, output_frame_due, paste_line_count,
        percentile_ms, rasterize_glyph, sanitize_paste_text, sanitize_snapshot_line,
        sanitize_window_title, scrollback_snapshot_from_parser, scrollbar_thumb_position, settings,
        settings_click_target, settings_panel_geometry, should_throttle_child,
        should_trim_working_set, terminal_key_bytes, terminal_key_bytes_with, top_bar_layout,
        unique_tab_names, validate_hyperlink_uri, visible_hyperlink_ranges, wrap_text,
    };
    use std::time::Duration;
    use vt100::MouseProtocolEncoding;
    use winit::dpi::PhysicalSize;
    use winit::keyboard::{Key, ModifiersState, NamedKey};

    #[test]
    fn alphanumeric_shifted_special_and_unicode_text_reaches_the_pty() {
        let cases = [
            "a", "Z", "0", "9", "!", "@", "#", "$", "%", "^", "&", "*", "(", ")", "-", "_", "=",
            "+", "[", "]", "{", "}", "\\", "|", ";", ":", "'", "\"", ",", ".", "/", "<", ">", "?",
            "~", "`", "é", "ß", "Ω", "中", "😀",
        ];
        for text in cases {
            let key = Key::Character(text.into());
            assert_eq!(
                terminal_key_bytes(&key, ModifiersState::empty(), false),
                Some(text.as_bytes().to_vec()),
                "text {text:?} should reach the PTY unchanged"
            );
            assert_eq!(
                terminal_key_bytes(&key, ModifiersState::SHIFT, false),
                Some(text.as_bytes().to_vec()),
                "shifted text {text:?} should reach the PTY unchanged"
            );
        }
    }

    #[test]
    fn spacebar_works_as_text_and_as_a_control_key() {
        let space = Key::Named(NamedKey::Space);
        assert_eq!(key_text(&space), Some(" "));
        assert_eq!(key_text(&Key::Character(" ".into())), Some(" "));
        assert_eq!(key_text(&Key::Character("word".into())), Some("word"));
        assert_eq!(key_text(&Key::Named(NamedKey::Enter)), None);
        assert_eq!(
            terminal_key_bytes(&space, ModifiersState::empty(), false),
            Some(b" ".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(&space, ModifiersState::SHIFT, false),
            Some(b" ".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(&space, ModifiersState::CONTROL, false),
            Some(vec![0])
        );
        assert_eq!(
            terminal_key_bytes(
                &space,
                ModifiersState::CONTROL | ModifiersState::SHIFT,
                false
            ),
            Some(vec![0])
        );
    }

    #[test]
    fn control_keys_cover_letters_and_special_characters() {
        for (ch, expected) in [
            ('@', 0u8),
            ('[', 0x1b),
            ('\\', 0x1c),
            (']', 0x1d),
            ('^', 0x1e),
            ('_', 0x1f),
            ('?', 0x7f),
        ] {
            let key = Key::Character(ch.to_string().into());
            assert_eq!(
                terminal_key_bytes(&key, ModifiersState::CONTROL, false),
                Some(vec![expected]),
                "Ctrl+{ch} should emit 0x{expected:02X}"
            );
        }
        for letter in 'a'..='z' {
            let expected = (letter as u8) - b'a' + 1;
            for ch in [letter, letter.to_ascii_uppercase()] {
                let key = Key::Character(ch.to_string().into());
                assert_eq!(
                    terminal_key_bytes(&key, ModifiersState::CONTROL, false),
                    Some(vec![expected]),
                    "Ctrl+{ch} should emit 0x{expected:02X}"
                );
            }
        }
    }

    #[test]
    fn navigation_keys_emit_expected_sequences_in_both_cursor_modes() {
        let none = ModifiersState::empty();
        let plain = [
            (NamedKey::Enter, b"\r".as_slice()),
            (NamedKey::Backspace, b"\x7f".as_slice()),
            (NamedKey::Tab, b"\t".as_slice()),
            (NamedKey::Escape, b"\x1b".as_slice()),
            (NamedKey::Delete, b"\x1b[3~".as_slice()),
            (NamedKey::Insert, b"\x1b[2~".as_slice()),
            (NamedKey::PageUp, b"\x1b[5~".as_slice()),
            (NamedKey::PageDown, b"\x1b[6~".as_slice()),
            (NamedKey::ArrowUp, b"\x1b[A".as_slice()),
            (NamedKey::ArrowDown, b"\x1b[B".as_slice()),
            (NamedKey::ArrowRight, b"\x1b[C".as_slice()),
            (NamedKey::ArrowLeft, b"\x1b[D".as_slice()),
            (NamedKey::Home, b"\x1b[H".as_slice()),
            (NamedKey::End, b"\x1b[F".as_slice()),
        ];
        for (named, expected) in plain {
            assert_eq!(
                terminal_key_bytes(&Key::Named(named), none, false),
                Some(expected.to_vec()),
                "{named:?} should emit an xterm sequence"
            );
        }
        for (named, expected) in [
            (NamedKey::ArrowUp, b"\x1bOA".as_slice()),
            (NamedKey::ArrowDown, b"\x1bOB".as_slice()),
            (NamedKey::ArrowRight, b"\x1bOC".as_slice()),
            (NamedKey::ArrowLeft, b"\x1bOD".as_slice()),
            (NamedKey::Home, b"\x1bOH".as_slice()),
            (NamedKey::End, b"\x1bOF".as_slice()),
        ] {
            assert_eq!(
                terminal_key_bytes(&Key::Named(named), none, true),
                Some(expected.to_vec()),
                "{named:?} should honor application cursor mode"
            );
        }
        assert_eq!(
            terminal_key_bytes(&Key::Named(NamedKey::Tab), ModifiersState::SHIFT, false),
            Some(b"\x1b[Z".to_vec())
        );
    }

    #[test]
    fn modified_navigation_and_function_keys_encode_xterm_parameters() {
        let none = ModifiersState::empty();
        let shift = ModifiersState::SHIFT;
        let alt = ModifiersState::ALT;
        let ctrl = ModifiersState::CONTROL;
        let cases = [
            (NamedKey::ArrowUp, shift, "\x1b[1;2A"),
            (NamedKey::ArrowRight, alt, "\x1b[1;3C"),
            (NamedKey::ArrowDown, ctrl, "\x1b[1;5B"),
            (NamedKey::ArrowLeft, ctrl | shift, "\x1b[1;6D"),
            (NamedKey::Home, ctrl, "\x1b[1;5H"),
            (NamedKey::End, ctrl | alt, "\x1b[1;7F"),
            (NamedKey::PageUp, ctrl, "\x1b[5;5~"),
            (NamedKey::PageDown, shift, "\x1b[6;2~"),
            (NamedKey::Delete, shift, "\x1b[3;2~"),
            (NamedKey::Insert, alt, "\x1b[2;3~"),
            (NamedKey::F1, none, "\x1bOP"),
            (NamedKey::F2, none, "\x1bOQ"),
            (NamedKey::F3, none, "\x1bOR"),
            (NamedKey::F4, none, "\x1bOS"),
            (NamedKey::F5, none, "\x1b[15~"),
            (NamedKey::F6, none, "\x1b[17~"),
            (NamedKey::F7, none, "\x1b[18~"),
            (NamedKey::F8, none, "\x1b[19~"),
            (NamedKey::F9, none, "\x1b[20~"),
            (NamedKey::F10, none, "\x1b[21~"),
            (NamedKey::F11, none, "\x1b[23~"),
            (NamedKey::F12, none, "\x1b[24~"),
            (NamedKey::F1, shift, "\x1b[1;2P"),
            (NamedKey::F5, ctrl, "\x1b[15;5~"),
            (NamedKey::F13, none, "\x1b[1;2P"),
            (NamedKey::F17, none, "\x1b[15;2~"),
            (NamedKey::F24, none, "\x1b[24;2~"),
        ];
        for (named, modifiers, expected) in cases {
            assert_eq!(
                terminal_key_bytes(&Key::Named(named), modifiers, false),
                Some(expected.as_bytes().to_vec()),
                "{named:?} with {modifiers:?}"
            );
        }
    }

    fn kitty(key: &Key, modifiers: ModifiersState, flags: u16, event_type: u8) -> Option<Vec<u8>> {
        terminal_key_bytes_with(
            key,
            modifiers,
            KeyEncoding {
                application_cursor: false,
                kitty_flags: flags,
                modify_other_keys: false,
                event_type,
            },
            None,
            None,
            None,
        )
    }

    #[test]
    fn kitty_keyboard_disambiguates_modified_keys_for_tuis() {
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(
            kitty(&enter, ModifiersState::SHIFT, 5, 1),
            Some(b"\x1b[13;2u".to_vec())
        );
        assert_eq!(
            kitty(&enter, ModifiersState::CONTROL, 5, 1),
            Some(b"\x1b[13;5u".to_vec())
        );
        assert_eq!(
            kitty(&enter, ModifiersState::ALT, 5, 1),
            Some(b"\x1b[13;3u".to_vec())
        );
        assert_eq!(
            kitty(&enter, ModifiersState::empty(), 5, 1),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            kitty(&Key::Named(NamedKey::Escape), ModifiersState::empty(), 5, 1),
            Some(b"\x1b[27u".to_vec())
        );
        assert_eq!(
            kitty(&Key::Named(NamedKey::Tab), ModifiersState::SHIFT, 5, 1),
            Some(b"\x1b[9;2u".to_vec())
        );
        assert_eq!(
            kitty(
                &Key::Named(NamedKey::Backspace),
                ModifiersState::CONTROL,
                5,
                1
            ),
            Some(b"\x1b[127;5u".to_vec())
        );
        assert_eq!(
            kitty(&Key::Character("c".into()), ModifiersState::CONTROL, 5, 1),
            Some(b"\x1b[99;5u".to_vec())
        );
        assert_eq!(
            kitty(&Key::Character("x".into()), ModifiersState::ALT, 5, 1),
            Some(b"\x1b[120;3u".to_vec())
        );
        assert_eq!(
            kitty(&Key::Character("A".into()), ModifiersState::SHIFT, 5, 1),
            Some(b"A".to_vec())
        );
    }

    #[test]
    fn kitty_keyboard_reports_alternate_keys_events_and_text() {
        let ctrl_shift = terminal_key_bytes_with(
            &Key::Character("A".into()),
            ModifiersState::CONTROL | ModifiersState::SHIFT,
            KeyEncoding {
                application_cursor: false,
                kitty_flags: 5,
                modify_other_keys: false,
                event_type: 1,
            },
            Some('a'),
            Some('A'),
            None,
        );
        assert_eq!(ctrl_shift, Some(b"\x1b[97:65;6u".to_vec()));

        let release = terminal_key_bytes_with(
            &Key::Character("c".into()),
            ModifiersState::CONTROL,
            KeyEncoding {
                application_cursor: false,
                kitty_flags: 7,
                modify_other_keys: false,
                event_type: 3,
            },
            Some('c'),
            None,
            None,
        );
        assert_eq!(release, Some(b"\x1b[99;5:3u".to_vec()));

        let repeat = terminal_key_bytes_with(
            &Key::Named(NamedKey::Enter),
            ModifiersState::SHIFT,
            KeyEncoding {
                application_cursor: false,
                kitty_flags: 7,
                modify_other_keys: false,
                event_type: 2,
            },
            None,
            None,
            None,
        );
        assert_eq!(repeat, Some(b"\x1b[13;2:2u".to_vec()));

        let text = terminal_key_bytes_with(
            &Key::Character("A".into()),
            ModifiersState::SHIFT,
            KeyEncoding {
                application_cursor: false,
                kitty_flags: 4 | 8 | 16,
                modify_other_keys: false,
                event_type: 1,
            },
            Some('a'),
            Some('A'),
            Some("A"),
        );
        assert_eq!(text, Some(b"\x1b[97:65;2;65u".to_vec()));

        let plain = terminal_key_bytes_with(
            &Key::Character("a".into()),
            ModifiersState::empty(),
            KeyEncoding {
                application_cursor: false,
                kitty_flags: 8,
                modify_other_keys: false,
                event_type: 1,
            },
            Some('a'),
            None,
            None,
        );
        assert_eq!(plain, Some(b"\x1b[97u".to_vec()));
    }

    #[test]
    fn modify_other_keys_and_legacy_alt_and_control_encoding_stay_compatible() {
        let modified = KeyEncoding {
            application_cursor: false,
            kitty_flags: 0,
            modify_other_keys: true,
            event_type: 1,
        };
        assert_eq!(
            terminal_key_bytes_with(
                &Key::Named(NamedKey::Enter),
                ModifiersState::SHIFT,
                modified,
                None,
                None,
                None,
            ),
            Some(b"\x1b[27;2;13~".to_vec())
        );
        assert_eq!(
            terminal_key_bytes_with(
                &Key::Named(NamedKey::Backspace),
                ModifiersState::CONTROL,
                modified,
                None,
                None,
                None,
            ),
            Some(b"\x1b[27;5;127~".to_vec())
        );
        assert_eq!(
            terminal_key_bytes_with(
                &Key::Character("A".into()),
                ModifiersState::SHIFT,
                modified,
                Some('a'),
                Some('A'),
                Some("A"),
            ),
            Some(b"A".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(&Key::Character("x".into()), ModifiersState::ALT, false),
            Some(b"\x1bx".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(
                &Key::Character("c".into()),
                ModifiersState::CONTROL | ModifiersState::ALT,
                false
            ),
            Some(vec![0x1b, 0x03])
        );
        assert_eq!(
            terminal_key_bytes(&Key::Named(NamedKey::Enter), ModifiersState::ALT, false),
            Some(b"\x1b\r".to_vec())
        );
        assert_eq!(
            terminal_key_bytes(&Key::Named(NamedKey::Backspace), ModifiersState::ALT, false),
            Some(vec![0x1b, 0x7f])
        );
        assert_eq!(
            terminal_key_bytes(
                &Key::Named(NamedKey::Backspace),
                ModifiersState::CONTROL,
                false
            ),
            Some(vec![0x08])
        );
    }

    #[test]
    fn osc52_writes_are_bounded_and_strip_terminal_controls() {
        let encoded = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            "hello\nworld\t!",
        );
        assert_eq!(
            decode_osc52(&[b"52", b"c", encoded.as_bytes()]).as_deref(),
            Some("hello\nworld\t!")
        );
        let dirty = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            "a\x1b[31m\u{202e}b\r\n",
        );
        assert_eq!(
            decode_osc52(&[b"52", b"c", dirty.as_bytes()]).as_deref(),
            Some("a[31mb\n")
        );
        assert!(decode_osc52(&[b"52", b"c", b"?"]).is_none());
        assert!(decode_osc52(&[b"52", b"c", b"not-base64!"]).is_none());
        assert!(decode_osc52(&[b"52", b"s9", encoded.as_bytes()]).is_none());
        let oversized = base64::Engine::encode(
            &base64::engine::general_purpose::STANDARD,
            "x".repeat(super::MAX_OSC52_TEXT_BYTES + 1),
        );
        assert!(decode_osc52(&[b"52", b"c", oversized.as_bytes()]).is_none());
    }

    #[test]
    fn osc52_callback_queues_decoded_clipboard_text() {
        let callbacks = TerminalCallbacks::default();
        let pending = callbacks.osc52.clone();
        let mut parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(4).unwrap(),
            std::num::NonZeroU16::new(40).unwrap(),
            8,
            callbacks,
        );
        parser.process(b"\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(pending.lock().unwrap().as_deref(), Some("hello"));
    }

    #[test]
    fn dim_color_and_fast_division_preserve_channel_math() {
        assert_eq!(dim_color(0x00FF_FFFF, 0x0000_0000), 0x0078_7878);
        assert_eq!(dim_color(0x0000_0000, 0x00FF_FFFF), 0x0087_8787);
        // Blend channels stay in 0..=255*255, where this division is exact.
        for value in [0u32, 1, 254, 255, 256, 32_512, 65_024, 65_025] {
            assert_eq!(div255(value), value / 255, "value {value}");
        }
    }

    #[test]
    fn cursor_blink_phase_responds_to_focus_and_recent_input() {
        let ms = Duration::from_millis;
        assert!(cursor_should_show(false, true, ms(1000), None));
        assert!(cursor_should_show(true, false, ms(1000), None));
        assert!(cursor_should_show(true, true, ms(0), None));
        assert!(cursor_should_show(true, true, ms(529), None));
        assert!(!cursor_should_show(true, true, ms(530), None));
        assert!(!cursor_should_show(true, true, ms(1059), None));
        assert!(cursor_should_show(true, true, ms(1060), None));
        assert!(cursor_should_show(true, true, ms(2500), Some(ms(2000))));
        assert!(!cursor_should_show(true, true, ms(2600), Some(ms(2000))));
    }

    #[test]
    fn wheel_accumulator_keeps_small_touchpad_deltas() {
        let mut remainder = 0.0;
        assert_eq!(accumulate_wheel(&mut remainder, 0.4), 0);
        assert!(remainder > 0.0);
        assert_eq!(accumulate_wheel(&mut remainder, 0.8), 1);
        assert_eq!(accumulate_wheel(&mut remainder, -1.5), -1);
        let mut remainder = 0.0;
        assert_eq!(accumulate_wheel(&mut remainder, 3.0), 3);
    }

    #[test]
    fn output_frame_pacing_coalesces_rapid_redraws() {
        assert!(output_frame_due(None));
        assert!(!output_frame_due(Some(Duration::from_millis(4))));
        assert!(output_frame_due(Some(Duration::from_millis(8))));
    }

    #[test]
    fn cell_height_reserves_positive_descent_below_the_baseline() {
        let (height, baseline) = cell_vertical_metrics(13.1, 3.1, 0.0, 15.0);
        assert_eq!(baseline, 14);
        assert_eq!(height, 14 + 4);
        assert!(height > baseline);
        let (height, baseline) = cell_vertical_metrics(10.0, 2.0, 1.0, 12.0);
        assert_eq!(height, 13);
        assert_eq!(baseline, 10);
    }

    #[test]
    fn invisible_format_characters_are_skipped_but_letters_and_marks_are_kept() {
        for ch in [
            '\u{200b}', '\u{200d}', '\u{202e}', '\u{2066}', '\u{fe0f}', '\u{feff}',
        ] {
            assert!(
                is_invisible_format_char(ch),
                "expected skip for U+{:04X}",
                ch as u32
            );
        }
        for ch in ['A', '0', 'é', '\u{0301}', '漢', '─'] {
            assert!(
                !is_invisible_format_char(ch),
                "expected draw for U+{:04X}",
                ch as u32
            );
        }
    }

    #[test]
    fn glyph_cache_key_differs_between_font_sizes() {
        let small = super::GlyphKey::Char('A', false, false, 15.0f32.to_bits());
        let large = super::GlyphKey::Char('A', false, false, 32.0f32.to_bits());
        let italic = super::GlyphKey::Char('A', false, true, 15.0f32.to_bits());
        assert_ne!(small, large);
        assert_ne!(small, italic);
        assert_eq!(
            small,
            super::GlyphKey::Char('A', false, false, 15.0f32.to_bits())
        );
    }

    #[test]
    fn rasterizing_mixed_glyphs_at_many_sizes_stays_bounded() {
        let available = fonts::discover_fonts();
        if available.is_empty() {
            return;
        }
        let Ok((fonts, _)) = load_font("auto", &available) else {
            return;
        };
        let mut context = swash::scale::ScaleContext::new();
        for size in [10.0f32, 13.0, 15.0, 20.0, 32.0] {
            let metric = measure_cell(&fonts, size);
            assert!(metric.width >= 1);
            assert!(metric.height >= 1);
            assert!(metric.baseline <= metric.height);
            for ch in "AaMmeé0┌─┐█▓▒░λЖΩ✓→漢🙂".chars() {
                let glyph = rasterize_glyph(&fonts, &mut context, ch, false, false, size);
                let italic = rasterize_glyph(&fonts, &mut context, ch, false, true, size);
                assert!(italic.width >= glyph.width);
                assert_eq!(italic.alpha.len(), italic.width * italic.height);
                assert!(
                    glyph.width <= size as usize * 4 + 64,
                    "glyph U+{:04X} width {} at size {size}",
                    ch as u32,
                    glyph.width
                );
                assert!(
                    glyph.height <= size as usize * 4 + 64,
                    "glyph U+{:04X} height {} at size {size}",
                    ch as u32,
                    glyph.height
                );
                assert_eq!(glyph.alpha.len(), glyph.width * glyph.height);
            }
        }
    }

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
    fn click_to_move_cursor_encodes_same_row_arrow_keys_only() {
        assert_eq!(
            click_cursor_move_bytes((3, 5), (3, 2), 80, false).unwrap(),
            b"\x1b[D\x1b[D\x1b[D"
        );
        assert_eq!(
            click_cursor_move_bytes((3, 5), (3, 7), 80, true).unwrap(),
            b"\x1bOC\x1bOC"
        );
        assert!(click_cursor_move_bytes((3, 5), (4, 5), 80, false).is_none());
        assert!(click_cursor_move_bytes((3, 5), (3, 5), 80, false).is_none());
        assert!(click_cursor_move_bytes((3, 5), (3, 80), 80, false).is_none());
        let capped = click_cursor_move_bytes((0, 0), (0, 900), 1000, false).unwrap();
        assert_eq!(capped.len(), usize::from(MAX_CLICK_CURSOR_STEPS) * 3);
    }

    #[test]
    fn settings_click_target_maps_rows_headers_and_value_column() {
        let metric = CellMetric {
            width: 8,
            height: 16,
            baseline: 12,
        };
        let size = PhysicalSize::new(1024, 700);
        let entries = vec![
            (SettingId::Theme, "Theme", "< Midnight >".to_owned()),
            (SettingId::FontSize, "Font size", "< 15 pt >".to_owned()),
            (
                SettingId::CopyOnSelect,
                "Copy on select",
                "< Off >".to_owned(),
            ),
            (
                SettingId::MouseClickCursor,
                "Click moves cursor",
                "< On >".to_owned(),
            ),
        ];
        let geometry = settings_panel_geometry(size, metric);
        let row_y = |row: u32| geometry.list_top + row * geometry.row_height + 1;
        let value_x = geometry.rect.x + geometry.value_offset + 4;
        assert_eq!(
            settings_click_target(size, metric, &entries, 0, 80, row_y(1)),
            Some((0, false))
        );
        assert_eq!(
            settings_click_target(size, metric, &entries, 0, value_x, row_y(1)),
            Some((0, true))
        );
        assert_eq!(
            settings_click_target(size, metric, &entries, 0, 80, row_y(4)),
            Some((2, false))
        );
        assert_eq!(
            settings_click_target(size, metric, &entries, 0, 80, row_y(3)),
            None
        );
        assert_eq!(
            settings_click_target(size, metric, &entries, 0, 4, row_y(1)),
            None
        );
        assert_eq!(
            settings_click_target(size, metric, &entries, 0, 80, size.height),
            None
        );
        assert_eq!(list_row_at(100, 20, 3, 99), None);
        assert_eq!(list_row_at(100, 20, 3, 100), Some(0));
        assert_eq!(list_row_at(100, 20, 3, 159), Some(2));
        assert_eq!(list_row_at(100, 20, 3, 160), None);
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
    fn sustained_output_stream_keeps_scrollback_and_snapshots_bounded() {
        use std::sync::atomic::Ordering;

        let callbacks = TerminalCallbacks::default();
        let bell = callbacks.bell.clone();
        let mut parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(24).unwrap(),
            std::num::NonZeroU16::new(80).unwrap(),
            10_000,
            callbacks,
        );
        for index in 0..20_000 {
            let line = format!(
                "\x1b[38;2;{};{};{}mline {index} café 日本語 \x1b[0m\r\n",
                index % 255,
                (index * 3) % 255,
                (index * 7) % 255
            );
            parser.process(line.as_bytes());
        }
        assert!(parser.screen().scrollback_len() <= 10_000);
        parser.process(b"\x07");
        assert!(bell.swap(false, Ordering::Relaxed));
        let (encoded, used) = scrollback_snapshot_from_parser(&mut parser, 32 * 1024).unwrap();
        assert!(used <= 32 * 1024);
        assert!(encoded.len() <= 44 * 1024);
        let decoded =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD_NO_PAD, &encoded)
                .unwrap();
        assert!(String::from_utf8(decoded).unwrap().lines().count() <= 512);
    }

    #[test]
    fn terminal_bell_callbacks_are_tracked_for_bel_and_visual_bell() {
        use std::sync::atomic::Ordering;

        let callbacks = TerminalCallbacks::default();
        let bell = callbacks.bell.clone();
        let mut parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(2).unwrap(),
            std::num::NonZeroU16::new(20).unwrap(),
            8,
            callbacks,
        );
        parser.process(b"hello\x07");
        assert!(bell.swap(false, Ordering::Relaxed));
        assert!(!bell.load(Ordering::Relaxed));
        parser.process(b"\x1bg");
        assert!(bell.swap(false, Ordering::Relaxed));
    }

    #[test]
    fn unlimited_scrollback_capacity_changes_live_and_shrinks_cleanly() {
        use std::num::NonZeroU16;

        let mut parser =
            vt100::Parser::new(NonZeroU16::new(4).unwrap(), NonZeroU16::new(40).unwrap(), 3);
        for index in 0..10 {
            parser.process(format!("line {index}\r\n").as_bytes());
        }
        assert_eq!(parser.screen().scrollback_len(), 3);
        parser.screen_mut().set_scrollback_capacity(usize::MAX);
        assert_eq!(parser.screen().scrollback_capacity(), usize::MAX);
        for index in 10..2_010 {
            parser.process(format!("line {index}\r\n").as_bytes());
        }
        assert!(parser.screen().scrollback_len() >= 2_000);
        let oldest = parser.screen().scrollback_len();
        parser.screen_mut().set_scrollback(oldest);
        assert_eq!(parser.screen().scrollback(), oldest);
        parser.screen_mut().set_scrollback_capacity(5);
        assert_eq!(parser.screen().scrollback_len(), 5);
        assert!(parser.screen().scrollback() <= 5);
        parser.screen_mut().set_scrollback_capacity(8);
        for index in 2_010..2_020 {
            parser.process(format!("line {index}\r\n").as_bytes());
        }
        assert_eq!(parser.screen().scrollback_len(), 8);
    }

    #[test]
    fn scrollback_snapshots_keep_a_bounded_safe_tail_and_restore_cleanly() {
        use base64::{Engine as _, engine::general_purpose::STANDARD_NO_PAD};

        let mut parser = vt100::Parser::new_with_callbacks(
            std::num::NonZeroU16::new(3).unwrap(),
            std::num::NonZeroU16::new(24).unwrap(),
            16,
            TerminalCallbacks::default(),
        );
        for index in 1..=8 {
            parser.process(format!("line-{index}\x1b[31m red\x1b[0m\r\n").as_bytes());
        }
        let (encoded, used) = scrollback_snapshot_from_parser(&mut parser, 128).unwrap();
        assert!(used <= 128);
        let decoded = String::from_utf8(STANDARD_NO_PAD.decode(encoded).unwrap()).unwrap();
        assert!(decoded.contains("line-8"));
        assert!(!decoded.contains('\x1b'));
        assert!(!decoded.contains('\u{202e}'));
        assert!(decoded.len() <= 128);
        assert!(decoded.lines().count() <= 19);

        let mut restored = vt100::Parser::new(
            std::num::NonZeroU16::new(3).unwrap(),
            std::num::NonZeroU16::new(24).unwrap(),
            16,
        );
        restored.process(decoded.as_bytes());
        restored.process(b"\r\n");
        assert!(restored.screen().contents().contains("line-8"));
        assert!(scrollback_snapshot_from_parser(&mut parser, 0).is_none());
    }

    #[test]
    fn snapshot_lines_drop_controls_and_bidi_overrides() {
        assert_eq!(
            sanitize_snapshot_line("safe\u{1b}[31m\u{202e}text  \t"),
            "safe[31mtext"
        );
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

    #[test]
    fn top_bar_layout_keeps_menu_tabs_and_controls_separate() {
        let metric = CellMetric {
            width: 9,
            height: 19,
            baseline: 15,
        };
        for width in [480u32, 640, 1024, 1600, 2560] {
            let bar: TopBarLayout = top_bar_layout(width, metric, 13.0);
            assert!(bar.capacity >= 1);
            for index in 1..5 {
                assert!(bar.menu_x[index] >= bar.menu_x[index - 1] + bar.menu_w[index - 1]);
            }
            assert!(bar.menu_end <= width);
            assert!(bar.tabs_x <= bar.plus.x);
            assert!(bar.plus.x.saturating_add(bar.plus.w) <= width);
            assert!(bar.plus.y >= MENU_BAR_HEIGHT);
            assert!(bar.plus.y + bar.plus.h <= TAB_BAR_HEIGHT);
            let tab_area_end = bar
                .tabs_x
                .saturating_add((bar.capacity as u32).saturating_mul(bar.tab_width));
            assert!(
                tab_area_end <= bar.plus.x,
                "width {width}: tabs end {tab_area_end} overlaps plus at {}",
                bar.plus.x
            );
            if let Some(status) = bar.status {
                assert!(status.x >= bar.menu_end);
                assert!(status.x + status.w <= width);
                assert!(status.y + status.h <= MENU_BAR_HEIGHT);
            }
            assert!(bar.tab_width <= TAB_MAX_WIDTH);
        }
    }

    #[test]
    fn fit_text_shortens_labels_with_ellipsis_and_never_overflows() {
        let metric = CellMetric {
            width: 10,
            height: 20,
            baseline: 16,
        };
        assert_eq!(fit_text("PowerShell", 100, metric), "PowerShell");
        let fitted = fit_text("Very long terminal tab title", 100, metric);
        assert_eq!(fitted.chars().count(), 10);
        assert!(fitted.ends_with("..."));
        assert_eq!(fit_text("anything", 20, metric), "..");
    }

    #[test]
    fn modal_rect_stays_inside_the_content_area() {
        for (window_width, window_height) in [(480u32, 320u32), (1024, 700), (2560, 1440)] {
            let size = PhysicalSize::new(window_width, window_height);
            for (max_w, max_h) in [(740u32, 300u32), (540, 900), (900, 200)] {
                let rect = modal_rect(size, max_w, max_h, 16);
                assert!(rect.x >= 16);
                assert!(rect.y >= TAB_BAR_HEIGHT + 16);
                assert!(rect.right() <= window_width.saturating_sub(16));
                assert!(rect.bottom() <= window_height.saturating_sub(16));
            }
        }
    }

    #[test]
    fn grid_size_reserves_a_gutter_for_the_scrollbar() {
        let metric = CellMetric {
            width: 10,
            height: 20,
            baseline: 16,
        };
        let size = PhysicalSize::new(1000, 700);
        let (without_scrollbar, rows_without) = grid_size(size, metric, 10, false);
        let (with_scrollbar, rows_with) = grid_size(size, metric, 10, true);
        assert_eq!(without_scrollbar, 98);
        assert_eq!(with_scrollbar, 97);
        assert_eq!(rows_with, rows_without);
    }
}
