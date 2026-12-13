use anyhow::{Context, Result, bail};
use clap::Parser as ClapParser;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Write},
    num::NonZeroU16,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
};
use swash::zeno::Format;
use swash::{
    FontRef,
    scale::{Render, ScaleContext, Source},
};
use winit::{
    dpi::{LogicalSize, PhysicalSize},
    event::{ElementState, Event, Ime, KeyEvent, WindowEvent},
    event_loop::{ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{Icon, Window},
};

const BG: u32 = 0x0010_1118;
const FG: u32 = 0x00D9_DCE5;
const PAD_X: u32 = 18;
const PAD_Y: u32 = 18;
const FONT_SIZE: f32 = 15.0;
const SCROLLBACK: usize = 10_000;
const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;
const PTY_READ_BYTES: usize = 16 * 1024;
const PTY_QUEUE_CHUNKS: usize = 64;

#[derive(ClapParser, Debug)]
#[command(version, about = "A fast, graphical terminal emulator")]
struct Args {
    /// Shell or program to run (defaults to $SHELL, then a platform shell)
    #[arg(long)]
    shell: Option<String>,
    /// Arguments passed to the shell/program
    #[arg(trailing_var_arg = true)]
    command_args: Vec<String>,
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

struct CachedGlyph {
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    alpha: Vec<u8>,
}

struct Terminal {
    parser: vt100::Parser<TerminalCallbacks>,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    cols: u16,
    rows: u16,
    scroll: i32,
    alive: Arc<Mutex<bool>>,
    child_killer: Box<dyn ChildKiller + Send + Sync>,
}

struct App {
    window: Arc<Window>,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    terminal: Terminal,
    font: FontFace,
    scale_context: ScaleContext,
    glyph_cache: HashMap<(char, bool), CachedGlyph>,
    metric: CellMetric,
    modifiers: ModifiersState,
    selection_start: Option<(u16, u16)>,
    selection_end: Option<(u16, u16)>,
    mouse_cell: (u16, u16),
    selecting: bool,
    clipboard: Option<arboard::Clipboard>,
    title: String,
    output_rx: Receiver<Vec<u8>>,
}

#[derive(Default)]
struct TerminalCallbacks {
    title: Mutex<String>,
}

impl vt100::Callbacks for TerminalCallbacks {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        let decoded = String::from_utf8_lossy(title);
        *self.title.lock().unwrap_or_else(|e| e.into_inner()) = sanitize_window_title(&decoded);
    }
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

// Winit's closure API keeps startup and shutdown handling compact; the newer
// ApplicationHandler migration can be done independently of terminal security.
#[allow(deprecated)]
fn main() -> Result<()> {
    let args = Args::parse();
    let event_loop = EventLoop::<()>::with_user_event().build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();

    let icon = application_icon()?;
    let window = Arc::new(
        event_loop.create_window(
            Window::default_attributes()
                .with_title("Rusmux")
                .with_window_icon(Some(icon))
                .with_inner_size(LogicalSize::new(1024.0, 700.0)),
        )?,
    );
    let context = softbuffer::Context::new(window.clone())
        .map_err(|e| anyhow::anyhow!("creating graphics context: {e}"))?;
    let surface = softbuffer::Surface::new(&context, window.clone())
        .map_err(|e| anyhow::anyhow!("creating window surface: {e}"))?;
    let font = load_font()?;
    let metric = measure_cell(&font);
    let size = window.inner_size();
    let (cols, rows) = grid_size(size, metric);
    let (terminal, output_rx) = spawn_shell(&args, proxy, cols, rows)?;
    let clipboard = arboard::Clipboard::new().ok();
    let mut app = App {
        window,
        surface,
        terminal,
        font,
        scale_context: ScaleContext::new(),
        glyph_cache: HashMap::new(),
        metric,
        modifiers: ModifiersState::empty(),
        selection_start: None,
        selection_end: None,
        mouse_cell: (0, 0),
        selecting: false,
        clipboard,
        title: "Rusmux".into(),
        output_rx,
    };

    event_loop.run(move |event, target| {
        target.set_control_flow(ControlFlow::Wait);
        match event {
            Event::UserEvent(()) => {
                let mut changed = false;
                for _ in 0..PTY_QUEUE_CHUNKS {
                    match app.output_rx.try_recv() {
                        Ok(bytes) => {
                            app.terminal.parser.process(&bytes);
                            changed = true;
                        }
                        Err(_) => break,
                    }
                }
                if !changed {
                    return;
                }
                let title = app
                    .terminal
                    .parser
                    .callbacks()
                    .title
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let title = sanitize_window_title(&title);
                if !title.is_empty() && title != app.title {
                    app.title = title;
                    app.window.set_title(&format!("{} — Rusmux", app.title));
                }
                app.window.request_redraw();
            }
            Event::WindowEvent { window_id, event } if window_id == app.window.id() => {
                match event {
                    WindowEvent::CloseRequested => {
                        *app.terminal.alive.lock().unwrap_or_else(|e| e.into_inner()) = false;
                        let _ = app.terminal.child_killer.kill();
                        target.exit();
                    }
                    WindowEvent::Resized(size) => app.resize(size),
                    WindowEvent::RedrawRequested => {
                        if let Err(err) = app.draw() {
                            eprintln!("rusmux: render error: {err:#}");
                            target.exit();
                        }
                    }
                    WindowEvent::ModifiersChanged(mods) => app.modifiers = mods.state(),
                    WindowEvent::Ime(Ime::Commit(text)) => app.write_input(text.as_bytes()),
                    WindowEvent::KeyboardInput { event, .. } => app.key_input(event),
                    WindowEvent::MouseWheel { delta, .. } => {
                        let amount = match delta {
                            winit::event::MouseScrollDelta::LineDelta(_, y) => y as i32 * 3,
                            winit::event::MouseScrollDelta::PixelDelta(p) => (p.y / 20.0) as i32,
                        };
                        app.terminal.scroll = (app.terminal.scroll + amount)
                            .clamp(0, app.terminal.parser.screen().scrollback_len() as i32);
                        app.terminal
                            .parser
                            .screen_mut()
                            .set_scrollback(app.terminal.scroll as usize);
                        app.window.request_redraw();
                    }
                    WindowEvent::CursorMoved { position, .. } => {
                        app.mouse_cell = app.pixel_to_cell(position.x, position.y);
                        if app.selecting {
                            app.selection_end = Some(app.mouse_cell);
                            app.window.request_redraw();
                        }
                    }
                    WindowEvent::MouseInput {
                        state,
                        button: winit::event::MouseButton::Left,
                        ..
                    } => {
                        match state {
                            ElementState::Pressed => {
                                app.selecting = true;
                                app.selection_start = Some(app.mouse_cell);
                                app.selection_end = Some(app.mouse_cell);
                            }
                            ElementState::Released => app.selecting = false,
                        }
                        app.window.request_redraw();
                    }
                    WindowEvent::Focused(false) => app.modifiers = ModifiersState::empty(),
                    _ => {}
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

fn spawn_shell(
    args: &Args,
    proxy: EventLoopProxy<()>,
    cols: u16,
    rows: u16,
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
    let shell = args.shell.clone().or_else(|| std::env::var("SHELL").ok());
    let mut command = shell
        .as_deref()
        .map(CommandBuilder::new)
        .unwrap_or_else(CommandBuilder::new_default_prog);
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
    let parser = vt100::Parser::new_with_callbacks(
        NonZeroU16::new(rows).context("zero terminal rows")?,
        NonZeroU16::new(cols).context("zero terminal columns")?,
        SCROLLBACK,
        TerminalCallbacks::default(),
    );
    Ok((
        Terminal {
            parser,
            writer,
            master: pair.master,
            cols,
            rows,
            scroll: 0,
            alive,
            child_killer,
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

impl App {
    fn pixel_to_cell(&self, x: f64, y: f64) -> (u16, u16) {
        let col = ((x.max(0.0) as u32).saturating_sub(PAD_X) / self.metric.width.max(1))
            .min(u32::from(self.terminal.cols - 1));
        let row = ((y.max(0.0) as u32).saturating_sub(PAD_Y) / self.metric.height.max(1))
            .min(u32::from(self.terminal.rows - 1));
        (row as u16, col as u16)
    }

    fn write_input(&mut self, bytes: &[u8]) {
        if let Err(err) = self
            .terminal
            .writer
            .write_all(bytes)
            .and_then(|_| self.terminal.writer.flush())
        {
            eprintln!("rusmux: PTY write failed: {err}");
        }
        self.terminal.scroll = 0;
        self.terminal.parser.screen_mut().set_scrollback(0);
    }

    fn key_input(&mut self, event: KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let ctrl = self.modifiers.control_key();
        let super_key = self.modifiers.super_key();
        if (ctrl || super_key)
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("c"))
            && let (Some(start), Some(end), Some(clip)) = (
                self.selection_start,
                self.selection_end,
                self.clipboard.as_mut(),
            )
        {
            let (a, b) = if start <= end {
                (start, end)
            } else {
                (end, start)
            };
            let text = self
                .terminal
                .parser
                .screen()
                .contents_between(a.0, a.1, b.0, b.1);
            let _ = clip.set_text(text);
            return;
        }
        if (ctrl || super_key)
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("v"))
            && let Some(text) = self
                .clipboard
                .as_mut()
                .and_then(|clip| clip.get_text().ok())
        {
            let bracketed = self.terminal.parser.screen().bracketed_paste();
            if bracketed {
                self.write_input(b"\x1b[200~");
            }
            self.write_input(text.replace('\0', "").as_bytes());
            if bracketed {
                self.write_input(b"\x1b[201~");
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
        let bytes: &[u8] = match event.logical_key {
            Key::Named(NamedKey::Enter) => b"\r",
            Key::Named(NamedKey::Backspace) => b"\x7f",
            Key::Named(NamedKey::Tab) => b"\t",
            Key::Named(NamedKey::Escape) => b"\x1b",
            Key::Named(NamedKey::ArrowUp) => b"\x1b[A",
            Key::Named(NamedKey::ArrowDown) => b"\x1b[B",
            Key::Named(NamedKey::ArrowRight) => b"\x1b[C",
            Key::Named(NamedKey::ArrowLeft) => b"\x1b[D",
            Key::Named(NamedKey::Home) => b"\x1b[H",
            Key::Named(NamedKey::End) => b"\x1b[F",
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
        let (cols, rows) = grid_size(size, self.metric);
        if cols == self.terminal.cols && rows == self.terminal.rows {
            return;
        }
        let pty_size = PtySize {
            rows,
            cols,
            pixel_width: size.width.min(u16::MAX as u32) as u16,
            pixel_height: size.height.min(u16::MAX as u32) as u16,
        };
        if let Err(e) = self.terminal.master.resize(pty_size) {
            eprintln!("rusmux: resize failed: {e}");
            return;
        }
        let Some(rows) = NonZeroU16::new(rows) else {
            return;
        };
        let Some(cols) = NonZeroU16::new(cols) else {
            return;
        };
        self.terminal.parser.set_size(rows, cols);
        self.terminal.cols = cols.get();
        self.terminal.rows = rows.get();
        self.window.request_redraw();
    }

    fn draw(&mut self) -> Result<()> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        self.surface
            .resize(
                size.width
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid framebuffer width"))?,
                size.height
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("invalid framebuffer height"))?,
            )
            .map_err(|e| anyhow::anyhow!("resizing framebuffer: {e}"))?;
        let mut buffer = self
            .surface
            .buffer_mut()
            .map_err(|e| anyhow::anyhow!("mapping framebuffer: {e}"))?;
        buffer.fill(BG);
        let screen = self.terminal.parser.screen();
        for row in 0..self.terminal.rows {
            for col in 0..self.terminal.cols {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let x = PAD_X + u32::from(col) * self.metric.width;
                let y = PAD_Y + u32::from(row) * self.metric.height;
                let (mut fg, mut bg) = cell_colors(cell.fgcolor(), cell.bgcolor());
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if let (Some(start), Some(end)) = (self.selection_start, self.selection_end) {
                    let (a, b) = if start <= end {
                        (start, end)
                    } else {
                        (end, start)
                    };
                    if (row, col) >= a && (row, col) <= b {
                        std::mem::swap(&mut fg, &mut bg);
                    }
                }
                fill_rect(
                    &mut buffer,
                    size.width,
                    size.height,
                    x,
                    y,
                    self.metric.width,
                    self.metric.height,
                    bg,
                );
                for ch in cell.contents().chars() {
                    if ch.is_control() {
                        continue;
                    }
                    draw_char(
                        &self.font,
                        &mut self.scale_context,
                        &mut self.glyph_cache,
                        &mut buffer,
                        size.width,
                        size.height,
                        ch,
                        x,
                        y,
                        self.metric,
                        fg,
                        cell.bold(),
                    );
                }
                if cell.underline() {
                    fill_rect(
                        &mut buffer,
                        size.width,
                        size.height,
                        x,
                        y + self.metric.baseline + 1,
                        self.metric.width,
                        1,
                        fg,
                    );
                }
            }
        }
        let (cursor_row, cursor_col) = screen.cursor_position();
        if !screen.hide_cursor() && self.terminal.scroll == 0 {
            let x = PAD_X + u32::from(cursor_col) * self.metric.width;
            let y = PAD_Y + u32::from(cursor_row) * self.metric.height;
            fill_rect(
                &mut buffer,
                size.width,
                size.height,
                x,
                y + self.metric.height - 2,
                self.metric.width,
                2,
                0x0089_B4FA,
            );
        }
        buffer
            .present()
            .map_err(|e| anyhow::anyhow!("presenting framebuffer: {e}"))?;
        Ok(())
    }
}

fn grid_size(size: PhysicalSize<u32>, metric: CellMetric) -> (u16, u16) {
    let cols = size.width.saturating_sub(PAD_X * 2) / metric.width.max(1);
    let rows = size.height.saturating_sub(PAD_Y * 2) / metric.height.max(1);
    (
        cols.clamp(2, u16::MAX as u32) as u16,
        rows.clamp(2, u16::MAX as u32) as u16,
    )
}

fn load_font() -> Result<FontFace> {
    if let Some(path) = std::env::var_os("RUSMUX_FONT").map(PathBuf::from) {
        return load_font_file(&path)
            .with_context(|| format!("loading RUSMUX_FONT at {}", path.display()));
    }

    let candidates = [
        PathBuf::from("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"),
        PathBuf::from("/usr/share/fonts/truetype/liberation2/LiberationMono-Regular.ttf"),
        PathBuf::from("/System/Library/Fonts/Menlo.ttc"),
        PathBuf::from("/Library/Fonts/Menlo.ttc"),
    ];
    for path in candidates {
        if path.exists()
            && let Ok(font) = load_font_file(&path)
        {
            return Ok(font);
        }
    }
    bail!("no usable monospace font found; set RUSMUX_FONT to a .ttf/.otf font file")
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

fn measure_cell(font: &FontFace) -> CellMetric {
    let font = font.as_ref();
    let metrics = font.metrics(&[]).scale(FONT_SIZE);
    let glyph_metrics = font.glyph_metrics(&[]).scale(FONT_SIZE);
    let m = font.charmap().map('M');
    CellMetric {
        width: glyph_metrics.advance_width(m).ceil() as u32 + 1,
        height: (metrics.ascent - metrics.descent + metrics.leading)
            .ceil()
            .max(FONT_SIZE) as u32,
        baseline: metrics.ascent.ceil() as u32,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_char(
    font: &FontFace,
    scale_context: &mut ScaleContext,
    cache: &mut HashMap<(char, bool), CachedGlyph>,
    buffer: &mut [u32],
    width: u32,
    height: u32,
    ch: char,
    x: u32,
    y: u32,
    cell: CellMetric,
    color: u32,
    bold: bool,
) {
    let key = (ch, bold);
    if cache.len() >= 4096 && !cache.contains_key(&key) {
        cache.clear();
    }
    let glyph = cache
        .entry(key)
        .or_insert_with(|| rasterize_glyph(font, scale_context, ch, bold));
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
    font: &FontFace,
    context: &mut ScaleContext,
    ch: char,
    bold: bool,
) -> CachedGlyph {
    let font_ref = font.as_ref();
    let glyph_id = font_ref.charmap().map(ch);
    let mut scaler = context.builder(font_ref).size(FONT_SIZE).hint(true).build();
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

fn cell_colors(fg: vt100::Color, bg: vt100::Color) -> (u32, u32) {
    let f = color_rgb(fg, FG);
    let b = color_rgb(bg, BG);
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
    use super::sanitize_window_title;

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
}
