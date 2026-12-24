//! Takes over the terminal and always gives it back.

use std::cell::RefCell;
use std::io::{self, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use ratatui::{TerminalOptions, Viewport};

/// Alternate screen, mouse buttons and dragging in SGR form, bracketed
/// paste and a bar cursor. Plain mouse movement is not asked for, because
/// it would wake craft for nothing.
const ENTER: &[u8] = b"\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[6 q\x1b[2J";
const LEAVE: &[u8] =
    b"\x1b[?2026l\x1b[?2004l\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[0m\x1b[0 q\x1b[?25h\x1b[?1049l";

/// Set while the terminal belongs to craft.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Restores the terminal when dropped.
#[derive(Debug)]
pub struct TermGuard(());

impl TermGuard {
    /// Switches the terminal to raw mode and the alternate screen.
    ///
    /// # Errors
    /// Fails when there is no usable terminal.
    pub fn new() -> io::Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        ACTIVE.store(true, Ordering::SeqCst);
        let guard = Self(());
        let mut out = io::stdout().lock();
        out.write_all(ENTER)?;
        out.flush()?;
        Ok(guard)
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        restore();
    }
}

/// Gives the terminal back. Safe to call at any time and more than once.
pub fn restore() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        // Nothing can be done when the terminal is already gone.
        let mut out = io::stdout().lock();
        let _ = out.write_all(LEAVE);
        let _ = out.flush();
        let _ = crossterm::terminal::disable_raw_mode();
    }
}

/// Makes a panic leave a usable terminal with a readable message.
///
/// Worker threads catch their own panics and report them, so theirs must
/// not write over the screen.
pub fn install_panic_hook() {
    let main = std::thread::current().id();
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == main {
            restore();
            default(info);
        }
    }));
}

/// Collects the output of a frame; flushing does nothing until the end.
#[derive(Clone, Debug, Default)]
struct Pending(Rc<RefCell<Vec<u8>>>);

impl Write for Pending {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Draws frames, each as one write inside a synchronized update.
#[derive(Debug)]
pub struct Screen {
    terminal: Terminal<CrosstermBackend<Pending>>,
    pending: Pending,
}

impl Screen {
    /// # Errors
    /// Fails when the size makes no sense to the backend.
    pub fn new(area: Rect) -> io::Result<Self> {
        let pending = Pending::default();
        let options = TerminalOptions {
            // Resizing is done on a signal. Any other choice would ask the
            // system for the size on every single frame.
            viewport: Viewport::Fixed(area),
        };
        let backend = CrosstermBackend::new(pending.clone());
        Ok(Self {
            terminal: Terminal::with_options(backend, options)?,
            pending,
        })
    }

    /// # Errors
    /// Fails when the terminal cannot be written to.
    pub fn resize(&mut self, area: Rect) -> io::Result<()> {
        self.terminal.resize(area)
    }

    /// Sends something to the terminal along with the next frame.
    pub fn queue(&mut self, bytes: &[u8]) {
        self.pending.0.borrow_mut().extend_from_slice(bytes);
    }

    /// Draws a frame; only changed cells are sent.
    ///
    /// # Errors
    /// Fails when the terminal cannot be written to.
    pub fn draw(&mut self, render: impl FnOnce(&mut ratatui::Frame<'_>)) -> io::Result<()> {
        self.queue(b"\x1b[?2026h");
        self.terminal.draw(render)?;
        self.queue(b"\x1b[?2026l");
        self.send()
    }

    /// Sends what is queued.
    ///
    /// # Errors
    /// Fails when the terminal cannot be written to.
    pub fn send(&mut self) -> io::Result<()> {
        let mut pending = self.pending.0.borrow_mut();
        let mut out = io::stdout().lock();
        let sent = out.write_all(&pending).and_then(|()| out.flush());
        pending.clear();
        sent
    }
}
