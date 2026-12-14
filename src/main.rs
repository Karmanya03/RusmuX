use anyhow::{Context, Result, bail};
use clap::Parser as ClapParser;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Write},
    num::NonZeroU16,
    path::PathBuf,
    process::Command,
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

mod actions;
mod graphics;
mod renderer;
mod settings;

const PAD_X: u32 = 18;
const PAD_Y: u32 = 18;
const TAB_BAR_HEIGHT: u32 = 32;
const TAB_WIDTH: u32 = 160;
const MAX_TERMINAL_TABS: usize = 32;
const SPLIT_GUTTER: u32 = 2;
const MAX_FONT_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FRAMEBUFFER_BYTES: usize = 256 * 1024 * 1024;
const PTY_READ_BYTES: usize = 16 * 1024;
const PTY_QUEUE_CHUNKS: usize = 64;

#[derive(ClapParser, Debug, Default)]
#[command(version, about = "A graphical terminal emulator")]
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
    graphics: graphics::KittyGraphics,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    cols: u16,
    rows: u16,
    scroll: i32,
    alive: Arc<Mutex<bool>>,
    child_killer: Box<dyn ChildKiller + Send + Sync>,
}

struct TerminalTab {
    terminal: Terminal,
    output_rx: Receiver<Vec<u8>>,
    title: String,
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
    proxy: EventLoopProxy<()>,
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
    cursor_position: (f64, f64),
    should_exit: bool,
    settings: settings::Settings,
    settings_path: PathBuf,
    settings_open: bool,
    settings_selection: usize,
    palette_open: bool,
    palette_selection: usize,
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
    let renderer = renderer::Renderer::new(window.clone(), window.inner_size())?;
    let settings_path = settings::config_path()?;
    let settings = settings::Settings::load(&settings_path).unwrap_or_else(|err| {
        eprintln!("rusmux: preferences ignored: {err:#}");
        settings::Settings::default()
    });
    let font = load_font()?;
    let metric = measure_cell(&font, f32::from(settings.font_size));
    let size = window.inner_size();
    let (cols, rows) = grid_size(size, metric);
    let (terminal, output_rx) = spawn_shell(&args, proxy.clone(), cols, rows, settings.scrollback)?;
    let clipboard = arboard::Clipboard::new().ok();
    let mut app = App {
        window,
        renderer,
        framebuffer: Vec::new(),
        tabs: vec![TerminalTab {
            terminal,
            output_rx,
            title: "Shell 1".into(),
            right: None,
        }],
        active_tab: 0,
        active_right_pane: false,
        default_shell: args.shell.clone(),
        proxy,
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
        cursor_position: (0.0, 0.0),
        should_exit: false,
        settings,
        settings_path,
        settings_open: false,
        settings_selection: 0,
        palette_open: false,
        palette_selection: 0,
    };
    app.update_window_title();

    event_loop.run(move |event, target| {
        target.set_control_flow(ControlFlow::Wait);
        match event {
            Event::UserEvent(()) => {
                let mut active_changed = false;
                let mut any_changed = false;
                for (index, tab) in app.tabs.iter_mut().enumerate() {
                    let main_changed = drain_pane_output(&mut tab.terminal, &tab.output_rx);
                    if main_changed {
                        let title = terminal_title(&tab.terminal);
                        if !title.is_empty() {
                            tab.title = title;
                        }
                    }
                    let right_changed = tab.right.as_mut().is_some_and(|pane| {
                        let changed = drain_pane_output(&mut pane.terminal, &pane.output_rx);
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
                if any_changed {
                    app.window.request_redraw();
                }
            }
            Event::WindowEvent { window_id, event } if window_id == app.window.id() => {
                match event {
                    WindowEvent::CloseRequested => {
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
                    WindowEvent::Resized(size) => app.resize(size),
                    WindowEvent::RedrawRequested => {
                        if let Err(err) = app.draw() {
                            eprintln!("rusmux: render error: {err:#}");
                            target.exit();
                        }
                    }
                    WindowEvent::ModifiersChanged(mods) => app.modifiers = mods.state(),
                    WindowEvent::Ime(Ime::Commit(text)) => app.write_input(text.as_bytes()),
                    WindowEvent::KeyboardInput { event, .. } => {
                        app.key_input(event);
                        if app.should_exit {
                            target.exit();
                        }
                    }
                    WindowEvent::MouseWheel { delta, .. } => {
                        let amount = match delta {
                            winit::event::MouseScrollDelta::LineDelta(_, y) => y as i32 * 3,
                            winit::event::MouseScrollDelta::PixelDelta(p) => (p.y / 20.0) as i32,
                        };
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
                        if app.tabs[app.active_tab].right.is_some() {
                            let pane_width =
                                app.window.inner_size().width.saturating_sub(SPLIT_GUTTER) / 2;
                            app.active_right_pane =
                                position.x >= f64::from(pane_width.saturating_add(SPLIT_GUTTER));
                        }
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
                                if app.cursor_position.1 < f64::from(TAB_BAR_HEIGHT) {
                                    if app.cursor_position.0
                                        >= f64::from(
                                            app.window.inner_size().width.saturating_sub(36),
                                        )
                                    {
                                        if let Err(err) = app.open_tab(None, Vec::new()) {
                                            eprintln!("rusmux: could not open tab: {err:#}");
                                        }
                                    } else {
                                        let width = app.window.inner_size().width;
                                        let index = app.first_visible_tab(width)
                                            + (app.cursor_position.0 as u32 / TAB_WIDTH) as usize;
                                        let index = index.min(app.tabs.len() - 1);
                                        app.activate_tab(index);
                                    }
                                    app.window.request_redraw();
                                    return;
                                }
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
    scrollback: usize,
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
        scrollback,
        TerminalCallbacks::default(),
    );
    Ok((
        Terminal {
            parser,
            graphics: graphics::KittyGraphics::default(),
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

fn drain_pane_output(terminal: &mut Terminal, output_rx: &Receiver<Vec<u8>>) -> bool {
    let mut changed = false;
    for _ in 0..PTY_QUEUE_CHUNKS {
        match output_rx.try_recv() {
            Ok(bytes) => {
                terminal.parser.process(&bytes);
                let (row, col) = terminal.parser.screen().cursor_position();
                terminal.graphics.feed(&bytes, col, row);
                changed = true;
            }
            Err(_) => break,
        }
    }
    changed
}

fn terminal_title(terminal: &Terminal) -> String {
    sanitize_window_title(
        &terminal
            .parser
            .callbacks()
            .title
            .lock()
            .unwrap_or_else(|e| e.into_inner()),
    )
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

    fn update_window_title(&self) {
        let tab = &self.tabs[self.active_tab];
        let title = if self.active_right_pane {
            tab.right.as_ref().map_or(&tab.title, |pane| &pane.title)
        } else {
            &tab.title
        };
        self.window.set_title(&format!("{title} — Rusmux"));
    }

    fn activate_tab(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active_tab = index;
            self.active_right_pane = false;
            self.selection_start = None;
            self.selection_end = None;
            self.selecting = false;
            self.update_window_title();
            self.window.request_redraw();
        }
    }

    fn first_visible_tab(&self, width: u32) -> usize {
        let capacity = (width.saturating_sub(36) / TAB_WIDTH).max(1) as usize;
        self.active_tab.saturating_add(1).saturating_sub(capacity)
    }

    fn open_tab(&mut self, program: Option<String>, args: Vec<String>) -> Result<()> {
        if self.tabs.len() >= MAX_TERMINAL_TABS {
            bail!("this window already has the maximum of {MAX_TERMINAL_TABS} tabs");
        }
        let size = self.window.inner_size();
        let (cols, rows) = grid_size(size, self.metric);
        let command = Args {
            shell: program
                .map(resolve_program)
                .or_else(|| self.default_shell.clone()),
            command_args: args,
        };
        let (terminal, output_rx) = spawn_shell(
            &command,
            self.proxy.clone(),
            cols,
            rows,
            self.settings.scrollback,
        )?;
        self.tabs.push(TerminalTab {
            terminal,
            output_rx,
            title: format!("Shell {}", self.tabs.len() + 1),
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
            let size = self.window.inner_size();
            self.resize(size);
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
        let pane_width = size.width.saturating_sub(SPLIT_GUTTER) / 2;
        let (cols, rows) = grid_size(PhysicalSize::new(pane_width, size.height), self.metric);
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
        )?;
        let tab = &mut self.tabs[self.active_tab];
        tab.right = Some(TerminalPane {
            terminal,
            output_rx,
            title: "Split shell".into(),
        });
        self.active_right_pane = true;
        self.selection_start = None;
        self.selection_end = None;
        self.selecting = false;
        self.resize(size);
        self.window.request_redraw();
        Ok(())
    }

    fn focus_other_pane(&mut self) {
        if self.tabs[self.active_tab].right.is_some() {
            self.active_right_pane = !self.active_right_pane;
            self.selection_start = None;
            self.selection_end = None;
            self.selecting = false;
            self.update_window_title();
            self.window.request_redraw();
        }
    }

    fn save_settings(&self) {
        if let Err(err) = self.settings.save(&self.settings_path) {
            eprintln!("rusmux: could not save preferences: {err:#}");
        }
    }

    fn adjust_setting(&mut self, direction: i8) {
        match self.settings_selection {
            0 => {
                self.settings.font_size = self
                    .settings
                    .font_size
                    .saturating_add_signed(direction)
                    .clamp(10, 32);
                self.metric = measure_cell(&self.font, f32::from(self.settings.font_size));
                self.glyph_cache.clear();
                let size = self.window.inner_size();
                self.resize(size);
            }
            1 => {
                self.settings.scrollback = self
                    .settings
                    .scrollback
                    .saturating_add_signed(isize::from(direction) * 1000)
                    .clamp(1000, 100_000);
            }
            2 => {
                let themes = [
                    ("#101118", "#D9DCE5", "#89B4FA"),
                    ("#FAFAFA", "#1F2430", "#0E7490"),
                    ("#1E1E2E", "#CDD6F4", "#CBA6F7"),
                    ("#282A36", "#F8F8F2", "#BD93F9"),
                ];
                let current = themes
                    .iter()
                    .position(|(bg, fg, accent)| {
                        self.settings.background == *bg
                            && self.settings.foreground == *fg
                            && self.settings.accent == *accent
                    })
                    .unwrap_or(0);
                let next = (current as i32 + i32::from(direction)).rem_euclid(themes.len() as i32)
                    as usize;
                (
                    self.settings.background,
                    self.settings.foreground,
                    self.settings.accent,
                ) = (
                    themes[next].0.into(),
                    themes[next].1.into(),
                    themes[next].2.into(),
                );
            }
            color_slot @ 3..=5 => {
                const COLORS: [&str; 8] = [
                    "#101118", "#D9DCE5", "#89B4FA", "#FAFAFA", "#1F2430", "#0E7490", "#1E1E2E",
                    "#CBA6F7",
                ];
                let color = match color_slot {
                    3 => &mut self.settings.background,
                    4 => &mut self.settings.foreground,
                    _ => &mut self.settings.accent,
                };
                let current = COLORS.iter().position(|value| value == color).unwrap_or(0);
                let next = (current as i32 + i32::from(direction)).rem_euclid(COLORS.len() as i32)
                    as usize;
                *color = COLORS[next].into();
            }
            _ => {}
        }
        self.save_settings();
        self.window.request_redraw();
    }

    fn handle_settings_key(&mut self, event: &KeyEvent) -> bool {
        if event.state != ElementState::Pressed {
            return true;
        }
        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.settings_open = false,
            Key::Named(NamedKey::ArrowUp) => {
                self.settings_selection = self.settings_selection.saturating_sub(1)
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.settings_selection = (self.settings_selection + 1).min(5)
            }
            Key::Named(NamedKey::ArrowLeft) => self.adjust_setting(-1),
            Key::Named(NamedKey::ArrowRight) | Key::Named(NamedKey::Enter) => {
                self.adjust_setting(1)
            }
            _ => return true,
        }
        self.window.request_redraw();
        true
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
                let result = self.open_tab(
                    Some(action.program.into()),
                    action.args.iter().map(|arg| (*arg).into()).collect(),
                );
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

    fn pixel_to_cell(&self, x: f64, y: f64) -> (u16, u16) {
        let pane_x = if self.active_right_pane {
            self.window.inner_size().width.saturating_sub(SPLIT_GUTTER) / 2 + SPLIT_GUTTER
        } else {
            0
        };
        let col = ((x.max(0.0) as u32).saturating_sub(pane_x + PAD_X) / self.metric.width.max(1))
            .min(u32::from(self.active_terminal().cols - 1));
        let row = ((y.max(0.0) as u32).saturating_sub(PAD_Y + TAB_BAR_HEIGHT)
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

    fn key_input(&mut self, event: KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let ctrl = self.modifiers.control_key();
        let super_key = self.modifiers.super_key();
        let command_mod = ctrl || super_key;
        let shift = self.modifiers.shift_key();
        if self.settings_open {
            self.handle_settings_key(&event);
            return;
        }
        if self.palette_open {
            self.handle_palette_key(&event);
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
        if command_mod
            && shift
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("t"))
        {
            if let Err(err) = self.open_tab(None, Vec::new()) {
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
            && let (Some(start), Some(end)) = (self.selection_start, self.selection_end)
        {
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
            if let Some(clip) = self.clipboard.as_mut() {
                let _ = clip.set_text(text);
                return;
            }
        }
        if (ctrl || super_key)
            && matches!(event.logical_key, Key::Character(ref c) if c.eq_ignore_ascii_case("v"))
            && let Some(text) = self
                .clipboard
                .as_mut()
                .and_then(|clip| clip.get_text().ok())
        {
            let bracketed = self.active_terminal().parser.screen().bracketed_paste();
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
        for tab in &mut self.tabs {
            if let Some(right) = tab.right.as_mut() {
                let pane_width = size.width.saturating_sub(SPLIT_GUTTER) / 2;
                let pane_size = PhysicalSize::new(pane_width, size.height);
                let (cols, rows) = grid_size(pane_size, self.metric);
                resize_terminal(&mut tab.terminal, cols, rows, pane_size);
                resize_terminal(&mut right.terminal, cols, rows, pane_size);
            } else {
                let (cols, rows) = grid_size(size, self.metric);
                resize_terminal(&mut tab.terminal, cols, rows, size);
            }
        }
        self.window.request_redraw();
    }

    fn draw(&mut self) -> Result<()> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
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
        let visible_count = (size.width.saturating_sub(36) / TAB_WIDTH).max(1) as usize;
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
        for (index, tab) in self
            .tabs
            .iter()
            .enumerate()
            .skip(visible_start)
            .take(visible_count)
        {
            let x = (index - visible_start) as u32 * TAB_WIDTH;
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
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                x + 12,
                7,
                &tab.title.chars().take(16).collect::<String>(),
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
        }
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
            (0, size.width.saturating_sub(SPLIT_GUTTER) / 2)
        } else {
            (0, size.width)
        };
        draw_terminal_pane(
            buffer,
            size,
            &self.font,
            &mut self.scale_context,
            &mut self.glyph_cache,
            &tab.terminal,
            tab.terminal.graphics.placements(),
            left_origin,
            pane_width,
            self.metric,
            foreground,
            background,
            accent,
            if self.active_right_pane {
                None
            } else {
                self.selection_start.zip(self.selection_end)
            },
            f32::from(self.settings.font_size),
        );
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
                &mut self.glyph_cache,
                &right.terminal,
                right.terminal.graphics.placements(),
                right_origin,
                pane_width,
                self.metric,
                foreground,
                background,
                accent,
                if self.active_right_pane {
                    self.selection_start.zip(self.selection_end)
                } else {
                    None
                },
                f32::from(self.settings.font_size),
            );
        }
        if self.settings_open {
            let panel_x = size.width / 8;
            let panel_y = size.height / 6;
            let panel_w = size.width.saturating_sub(panel_x * 2);
            fill_rect(
                buffer,
                size.width,
                size.height,
                panel_x,
                panel_y,
                panel_w,
                314,
                0x0024_2734,
            );
            draw_text(
                &self.font,
                &mut self.scale_context,
                &mut self.glyph_cache,
                buffer,
                size.width,
                size.height,
                panel_x + 20,
                panel_y + 16,
                "Appearance and preferences",
                self.metric,
                f32::from(self.settings.font_size),
                accent,
            );
            let (bg, fg, ac) = self.settings.colors();
            let themes = [
                ("#101118", "#D9DCE5", "#89B4FA", "Midnight"),
                ("#FAFAFA", "#1F2430", "#0E7490", "Paper"),
                ("#1E1E2E", "#CDD6F4", "#CBA6F7", "Catppuccin"),
                ("#282A36", "#F8F8F2", "#BD93F9", "Dracula"),
            ];
            let theme = themes
                .iter()
                .find(|(b, f, a, _)| {
                    self.settings.background == *b
                        && self.settings.foreground == *f
                        && self.settings.accent == *a
                })
                .map(|(_, _, _, name)| *name)
                .unwrap_or("Custom");
            let settings_lines = [
                format!("Font size: {} pt", self.settings.font_size),
                format!("Scrollback: {} lines", self.settings.scrollback),
                format!("Theme: {theme}"),
                format!("Background: {}", self.settings.background),
                format!("Foreground: {}", self.settings.foreground),
                format!("Accent: {}", self.settings.accent),
            ];
            for (index, line) in settings_lines.iter().enumerate() {
                let y = panel_y + 54 + index as u32 * 30;
                if index == self.settings_selection {
                    fill_rect(
                        buffer,
                        size.width,
                        size.height,
                        panel_x + 10,
                        y - 4,
                        panel_w.saturating_sub(20),
                        26,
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
                    panel_x + 20,
                    y,
                    line,
                    self.metric,
                    f32::from(self.settings.font_size),
                    if index == self.settings_selection {
                        fg
                    } else {
                        bg ^ 0x00A0_A0A0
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
                panel_x + 20,
                panel_y + 284,
                "Up/Down select  Left/Right change  Enter increase  Esc close",
                self.metric,
                f32::from(self.settings.font_size),
                ac,
            );
        } else if self.palette_open {
            let panel_x = size.width / 10;
            let panel_y = size.height / 8;
            let panel_w = size.width.saturating_sub(panel_x * 2);
            let panel_h = 86 + actions::QUICK_ACTIONS.len() as u32 * 44;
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
            for (index, action) in actions::QUICK_ACTIONS.iter().enumerate() {
                let y = panel_y + 48 + index as u32 * 44;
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
                    action.detail,
                    self.metric,
                    f32::from(self.settings.font_size),
                    0x00A6_A9B6,
                );
            }
        }
        self.renderer.present(buffer, size.width, size.height)?;
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_terminal_pane(
    buffer: &mut [u32],
    size: PhysicalSize<u32>,
    font: &FontFace,
    scale_context: &mut ScaleContext,
    glyph_cache: &mut HashMap<(char, bool), CachedGlyph>,
    terminal: &Terminal,
    images: &[graphics::ImagePlacement],
    pane_origin_x: u32,
    pane_width: u32,
    metric: CellMetric,
    foreground: u32,
    background: u32,
    accent: u32,
    selection: Option<((u16, u16), (u16, u16))>,
    font_size: f32,
) {
    let screen = terminal.parser.screen();
    for row in 0..terminal.rows {
        for col in 0..terminal.cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let x = pane_origin_x + PAD_X + u32::from(col) * metric.width;
            if x >= pane_origin_x.saturating_add(pane_width) {
                continue;
            }
            let y = PAD_Y + TAB_BAR_HEIGHT + u32::from(row) * metric.height;
            let (mut fg, mut bg) =
                cell_colors_with_defaults(cell.fgcolor(), cell.bgcolor(), foreground, background);
            if cell.inverse() {
                std::mem::swap(&mut fg, &mut bg);
            }
            if let Some((start, end)) = selection {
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
                buffer,
                size.width,
                size.height,
                x,
                y,
                metric.width,
                metric.height,
                bg,
            );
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
                    cell.bold(),
                    font_size,
                );
            }
            if cell.underline() {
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
        }
    }
    if terminal.scroll == 0 {
        for image in images {
            draw_kitty_image(
                buffer,
                size,
                image,
                pane_origin_x + PAD_X,
                PAD_Y + TAB_BAR_HEIGHT,
                pane_width.saturating_sub(PAD_X * 2),
                metric,
            );
        }
    }
    let (cursor_row, cursor_col) = screen.cursor_position();
    if !screen.hide_cursor() && terminal.scroll == 0 {
        let x = pane_origin_x + PAD_X + u32::from(cursor_col) * metric.width;
        let y = PAD_Y + TAB_BAR_HEIGHT + u32::from(cursor_row) * metric.height;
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
    let requested_width = placement.columns.map(|cols| u32::from(cols) * metric.width);
    let requested_height = placement.rows.map(|rows| u32::from(rows) * metric.height);
    let (draw_width, draw_height) = match (requested_width, requested_height) {
        (Some(width), Some(height)) => {
            let scale = (width as f64 / f64::from(image.width))
                .min(height as f64 / f64::from(image.height));
            (
                (f64::from(image.width) * scale).round() as u32,
                (f64::from(image.height) * scale).round() as u32,
            )
        }
        (Some(width), None) => (
            width,
            (f64::from(image.height) * f64::from(width) / f64::from(image.width)).round() as u32,
        ),
        (None, Some(height)) => (
            (f64::from(image.width) * f64::from(height) / f64::from(image.height)).round() as u32,
            height,
        ),
        (None, None) => (image.width, image.height),
    };
    if draw_width == 0 || draw_height == 0 || draw_width > 16_384 || draw_height > 16_384 {
        return;
    }
    let x0 = origin_x + u32::from(placement.col) * metric.width;
    let y0 = origin_y + u32::from(placement.row) * metric.height;
    let clip_width = pane_width.min(size.width.saturating_sub(x0));
    let clip_height = size.height.saturating_sub(y0);
    for dy in 0..draw_height.min(clip_height) {
        let source_y = (u64::from(dy) * u64::from(image.height) / u64::from(draw_height)) as u32;
        for dx in 0..draw_width.min(clip_width) {
            let source_x = (u64::from(dx) * u64::from(image.width) / u64::from(draw_width)) as u32;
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

fn grid_size(size: PhysicalSize<u32>, metric: CellMetric) -> (u16, u16) {
    let cols = size.width.saturating_sub(PAD_X * 2) / metric.width.max(1);
    let rows = size.height.saturating_sub(PAD_Y + TAB_BAR_HEIGHT + PAD_Y) / metric.height.max(1);
    (
        cols.clamp(2, u16::MAX as u32) as u16,
        rows.clamp(2, u16::MAX as u32) as u16,
    )
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    font: &FontFace,
    scale_context: &mut ScaleContext,
    cache: &mut HashMap<(char, bool), CachedGlyph>,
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
    font_size: f32,
) {
    let key = (ch, bold);
    if cache.len() >= 4096 && !cache.contains_key(&key) {
        cache.clear();
    }
    let glyph = cache
        .entry(key)
        .or_insert_with(|| rasterize_glyph(font, scale_context, ch, bold, font_size));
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
    font_size: f32,
) -> CachedGlyph {
    let font_ref = font.as_ref();
    let glyph_id = font_ref.charmap().map(ch);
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
