//! Drives the whole program except the terminal: real threads, real files,
//! simulated keys, mouse and time.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use craft::app::{App, Surroundings};
use craft::cli::Target;
use craft::config::Config;
use craft::workers::{Event, Setup, Signal, Workers};
use crossbeam_channel::{Receiver, unbounded};
use crossterm::event::{
    Event as TermEvent, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use tempfile::TempDir;

pub type Outcome = Result<(), Box<dyn Error>>;

pub struct Craft {
    pub app: App,
    workers: Workers,
    events: Receiver<Event>,
    now: Instant,
    area: Rect,
    buffer: Buffer,
    pub cursor: Option<Position>,
    pub root: PathBuf,
    // Dropped last, after the threads have let go of it.
    _dirs: Vec<TempDir>,
}

/// Creates a project with these files; names ending in `/` are folders.
pub fn project(files: &[(&str, &str)]) -> std::io::Result<TempDir> {
    let dir = tempfile::Builder::new().prefix("craft-test-").tempdir()?;
    let root = dir.path().join("project");
    fs::create_dir(&root)?;
    for (name, text) in files {
        let path = root.join(name);
        if name.ends_with('/') {
            fs::create_dir_all(path)?;
            continue;
        }
        fs::create_dir_all(path.parent().unwrap_or(&root))?;
        fs::write(path, text)?;
    }
    Ok(dir)
}

impl Craft {
    /// Opens a new project, and one of its files unless `file` is empty.
    pub fn new(files: &[(&str, &str)], file: &str) -> Result<Self, Box<dyn Error>> {
        Self::with(files, file, Config::default())
    }

    pub fn with(
        files: &[(&str, &str)],
        file: &str,
        config: Config,
    ) -> Result<Self, Box<dyn Error>> {
        let dir = project(files)?;
        let root = fs::canonicalize(dir.path().join("project"))?;
        let state = dir.path().join("state");
        let mut craft = Self::start(&root, file, &state, config);
        craft._dirs.push(dir);
        Ok(craft)
    }

    /// Starts in an existing project, like a second start would.
    pub fn start(root: &Path, file: &str, state: &Path, config: Config) -> Self {
        let (sender, events) = unbounded();
        let setup = Setup {
            state_dir: Some(state.to_path_buf()),
            no_clipboard: true,
        };
        let area = Rect::new(0, 0, 80, 20);
        let target = Target {
            root: root.to_path_buf(),
            file: (!file.is_empty()).then(|| root.join(file)),
            line: None,
        };
        let surroundings = Surroundings {
            true_color: true,
            ssh: false,
        };
        let mut craft = Self {
            app: App::new(config, &target, area, surroundings),
            workers: Workers::new(sender, setup),
            events,
            now: Instant::now(),
            area,
            buffer: Buffer::empty(area),
            cursor: None,
            root: root.to_path_buf(),
            _dirs: Vec::new(),
        };
        craft.frame();
        craft.app.after_first_frame();
        craft.settle();
        craft
    }

    fn frame(&mut self) {
        self.app.prepare();
        self.buffer = Buffer::empty(self.area);
        self.cursor = self.app.draw(&mut self.buffer);
    }

    /// Runs until every job is done and everything due has happened.
    pub fn settle(&mut self) {
        let start = Instant::now();
        loop {
            if self.app.dirty {
                self.frame();
            }
            for job in self.app.jobs.drain(..) {
                self.workers.send(job);
            }
            // Threads without a visible answer, like the watcher, get a
            // moment too.
            match self.events.recv_timeout(Duration::from_millis(10)) {
                Ok(event) => self.app.handle(event, self.now),
                Err(_) => match self.app.deadline() {
                    Some(due) => {
                        self.now = self.now.max(due);
                        self.app.tick(self.now);
                    }
                    None if self.app.is_waiting() => {}
                    None => return,
                },
            }
            assert!(start.elapsed() < Duration::from_secs(20), "never settles");
        }
    }

    /// Waits until something is on screen, for news from the watcher.
    pub fn wait_for(&mut self, text: &str) {
        self.wait_until(text, |craft| craft.screen().contains(text));
    }

    pub fn wait_until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            self.settle();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "waited in vain for {what}:\n{}",
                self.screen()
            );
        }
    }

    pub fn wait(&mut self, time: Duration) {
        self.now += time;
    }

    fn send(&mut self, event: TermEvent) {
        self.app.handle(Event::Input(event), self.now);
        if self.app.dirty {
            self.frame();
        }
    }

    /// Presses keys such as `ctrl+s`, `shift+left` or `enter`.
    pub fn keys(&mut self, keys: &str) -> &mut Self {
        for key in keys.split(' ') {
            self.send(TermEvent::Key(parse(key)));
            self.settle();
        }
        self
    }

    /// Sends keys without waiting for anything in between.
    pub fn burst(&mut self, keys: &str) {
        for key in keys.split(' ') {
            self.send(TermEvent::Key(parse(key)));
        }
    }

    pub fn typed(&mut self, text: &str) -> &mut Self {
        for c in text.chars() {
            let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
            self.send(TermEvent::Key(key));
        }
        self.settle();
        self
    }

    pub fn pasted(&mut self, text: &str) {
        self.send(TermEvent::Paste(text.to_owned()));
        self.settle();
    }

    pub fn signal(&mut self, signal: Signal) {
        self.app.handle(Event::Signal(signal), self.now);
    }

    fn mouse(&mut self, kind: MouseEventKind, (column, row): (u16, u16)) {
        self.send(TermEvent::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }));
    }

    pub fn press(&mut self, button: MouseButton, at: (u16, u16)) {
        self.mouse(MouseEventKind::Down(button), at);
        self.mouse(MouseEventKind::Up(button), at);
    }

    /// One separate click with the left button.
    pub fn click(&mut self, at: (u16, u16)) {
        self.wait(Duration::from_secs(1));
        self.press(MouseButton::Left, at);
        self.settle();
    }

    pub fn right_click(&mut self, at: (u16, u16)) {
        self.press(MouseButton::Right, at);
        self.settle();
    }

    pub fn drag(&mut self, path: &[(u16, u16)]) {
        self.wait(Duration::from_secs(1));
        self.drag_on(path);
    }

    /// Like `drag`, but as the next click of a double click.
    pub fn drag_on(&mut self, path: &[(u16, u16)]) {
        self.mouse(MouseEventKind::Down(MouseButton::Left), path[0]);
        for at in &path[1..] {
            self.mouse(MouseEventKind::Drag(MouseButton::Left), *at);
        }
    }

    /// Lets time pass without any event.
    pub fn tick(&mut self, time: Duration) {
        self.now += time;
        self.app.tick(self.now);
        if self.app.dirty {
            self.frame();
        }
    }

    pub fn release(&mut self) {
        self.mouse(MouseEventKind::Up(MouseButton::Left), (0, 0));
        self.settle();
    }

    pub fn wheel(&mut self, at: (u16, u16), down: bool) {
        self.mouse(
            if down {
                MouseEventKind::ScrollDown
            } else {
                MouseEventKind::ScrollUp
            },
            at,
        );
        self.settle();
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.resize_only(width, height);
        self.settle();
    }

    pub fn resize_only(&mut self, width: u16, height: u16) {
        self.area = Rect::new(0, 0, width, height);
        self.app.resize(self.area);
        self.frame();
    }

    /// The screen as text, one line per row.
    pub fn screen(&self) -> String {
        let row = |y| {
            let mut line = String::new();
            let mut x = self.area.left();
            while x < self.area.right() {
                let symbol = self.buffer[(x, y)].symbol();
                line.push_str(symbol);
                x += u16::try_from(craft_ui::paint::width(symbol)).unwrap_or(1);
            }
            line.trim_end().to_owned() + "\n"
        };
        let screen: String = (self.area.top()..self.area.bottom()).map(row).collect();
        // The temporary folder has another name every time.
        screen.replace(&*self.root.to_string_lossy(), "/project")
    }

    /// Where a text is on screen; it has to be there exactly once.
    pub fn at(&self, text: &str) -> (u16, u16) {
        let screen = self.screen();
        let mut found = None;
        for (y, line) in screen.lines().enumerate() {
            for (byte, _) in line.match_indices(text) {
                assert!(found.is_none(), "{text:?} is there twice:\n{screen}");
                let x = craft_ui::paint::width(&line[..byte]);
                found = Some((x, y));
            }
        }
        let Some((x, y)) = found else {
            panic!("{text:?} is not on screen:\n{screen}");
        };
        (u16::try_from(x).unwrap_or(0), u16::try_from(y).unwrap_or(0))
    }

    pub fn text(&self) -> String {
        let open = self.app.active();
        open.map(|open| open.doc.text.to_string())
            .unwrap_or_default()
    }

    pub fn selected(&self) -> String {
        let Some(open) = self.app.active() else {
            return String::new();
        };
        let range = open.doc.selection.range();
        open.doc.text.slice(range).to_string()
    }

    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.root.join(name)).unwrap_or_else(|e| format!("<{e}>"))
    }

    pub fn message(&self) -> &str {
        self.app.message().unwrap_or_default()
    }

    pub fn titles(&self) -> Vec<String> {
        self.app.docs.iter().map(|open| open.doc.title()).collect()
    }

    /// Ends all threads the way leaving does.
    pub fn finish(mut self) -> Vec<TempDir> {
        for job in self.app.jobs.drain(..) {
            self.workers.send(job);
        }
        self.workers.finish();
        std::mem::take(&mut self._dirs)
    }
}

fn parse(key: &str) -> KeyEvent {
    let mut modifiers = KeyModifiers::NONE;
    let mut rest = key;
    while let Some((modifier, after)) = rest.split_once('+') {
        modifiers |= match modifier {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => panic!("unknown modifier in {key}"),
        };
        rest = after;
    }
    let code = match rest {
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "tab" if modifiers.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
        "tab" => KeyCode::Tab,
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "space" => KeyCode::Char(' '),
        f if f.len() > 1 && f.starts_with('f') => KeyCode::F(f[1..].parse().unwrap_or(0)),
        c => KeyCode::Char(c.chars().next().unwrap_or('?')),
    };
    KeyEvent::new(code, modifiers)
}
