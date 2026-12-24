//! The main loop: wait for an event, change the state, draw once.

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use ratatui::layout::Rect;
use rustix::event::{PollFd, PollFlags, poll};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGWINCH};

use crate::app::{App, Surroundings};
use crate::cli::Target;
use crate::config::{Config, Places};
use crate::term_guard::{Screen, TermGuard, install_panic_hook};
use crate::workers::{Event, Setup, Signal, Workers};

/// Events are handled for at most this long before a frame is drawn.
const BATCH: Duration = Duration::from_millis(8);

fn screen_area() -> io::Result<Rect> {
    let (width, height) = crossterm::terminal::size()?;
    Ok(Rect::new(0, 0, width, height))
}

fn surroundings() -> Surroundings {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let color = std::env::var("COLORTERM").unwrap_or_default();
    Surroundings {
        true_color: matches!(color.as_str(), "truecolor" | "24bit"),
        ssh: set("SSH_CONNECTION") || set("SSH_TTY"),
    }
}

/// Runs craft until the user leaves. Returns the exit code.
///
/// # Errors
/// Fails when there is no terminal to work with.
pub fn run(target: &Target) -> io::Result<i32> {
    let places = Places::from_env();
    let (config, warning) = places
        .config
        .as_deref()
        .map(Config::load)
        .unwrap_or_default();
    let (sender, events) = unbounded();
    let setup = Setup {
        state_dir: places.state,
        no_clipboard: false,
    };
    let mut workers = Workers::new(sender.clone(), setup);
    let mut app = App::new(config, target, screen_area()?, surroundings());
    if let Some(warning) = warning {
        app.warn(warning);
    }
    // Reading the folder and the file starts now, on other threads, while
    // this one sets up the terminal.
    app.jobs.drain(..).for_each(|job| workers.send(job));

    install_panic_hook();
    listen_for_signals(sender.clone())?;
    let guard = TermGuard::new()?;
    let mut screen = Screen::new(screen_area()?)?;
    read_input(sender)?;

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        work(&mut app, &mut workers, &mut screen, &events)
    }));
    // A slow disk should not keep the terminal busy.
    drop(guard);
    if !matches!(outcome, Ok(Ok(()))) {
        // Whatever went wrong, unsaved edits must survive it.
        let _ = catch_unwind(AssertUnwindSafe(|| app.save_journals()));
        app.jobs.drain(..).for_each(|job| workers.send(job));
    }
    workers.finish();
    match outcome {
        Ok(result) => result.map(|()| app.exit.unwrap_or(0)),
        Err(panic) => resume_unwind(panic),
    }
}

fn work(
    app: &mut App,
    workers: &mut Workers,
    screen: &mut Screen,
    events: &Receiver<Event>,
) -> io::Result<()> {
    let mut started = false;
    // Small folders are often read before the first frame is drawn.
    while let Ok(event) = events.try_recv() {
        app.handle(event, Instant::now());
    }
    loop {
        if app.dirty {
            app.prepare();
            screen.draw(|frame| {
                if let Some(cursor) = app.draw(frame.buffer_mut()) {
                    frame.set_cursor_position(cursor);
                }
            })?;
            if !started {
                started = true;
                app.after_first_frame();
            }
        }
        app.jobs.drain(..).for_each(|job| workers.send(job));
        if !app.terminal.is_empty() {
            screen.queue(&std::mem::take(&mut app.terminal));
            screen.send()?;
        }
        if app.exit.is_some() {
            return Ok(());
        }

        // Sleeps here until something happens; there is no polling.
        let event = match app.deadline() {
            Some(deadline) => events.recv_deadline(deadline),
            None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let start = Instant::now();
        match event {
            Ok(event) => handle(app, screen, event)?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        while app.exit.is_none()
            && start.elapsed() < BATCH
            && let Ok(event) = events.try_recv()
        {
            handle(app, screen, event)?;
        }
        app.tick(Instant::now());
    }
}

fn handle(app: &mut App, screen: &mut Screen, event: Event) -> io::Result<()> {
    #[cfg(debug_assertions)]
    panic_on_request(&event);
    if matches!(event, Event::Signal(Signal::Resize)) {
        let area = screen_area()?;
        screen.resize(area)?;
        app.resize(area);
    }
    app.handle(event, Instant::now());
    Ok(())
}

/// Lets a test see what a bug would do: with `CRAFT_TEST_PANIC` set, F9 is
/// one. Release builds do not have this.
#[cfg(debug_assertions)]
fn panic_on_request(event: &Event) {
    use crossterm::event::{Event as TermEvent, KeyCode};
    if let Event::Input(TermEvent::Key(key)) = event
        && key.code == KeyCode::F(9)
        && std::env::var_os("CRAFT_TEST_PANIC").is_some()
    {
        panic!("a panic on request");
    }
}

fn listen_for_signals(events: Sender<Event>) -> io::Result<()> {
    let mut signals = signal_hook::iterator::Signals::new([SIGWINCH, SIGTERM, SIGHUP, SIGINT])?;
    let thread = std::thread::Builder::new().name("signals".to_owned());
    thread.spawn(move || {
        for signal in signals.forever() {
            let signal = if signal == SIGWINCH {
                Signal::Resize
            } else {
                Signal::End(signal)
            };
            if events.send(Event::Signal(signal)).is_err() {
                return;
            }
        }
    })?;
    Ok(())
}

/// The terminal, found the same way crossterm finds it.
fn terminal_input() -> io::Result<OwnedFd> {
    let stdin = io::stdin();
    if rustix::termios::isatty(&stdin) {
        return stdin.as_fd().try_clone_to_owned();
    }
    Ok(std::fs::File::open("/dev/tty")?.into())
}

/// Reads keys and the mouse on a thread of its own.
fn read_input(events: Sender<Event>) -> io::Result<()> {
    let tty = terminal_input()?;
    let thread = std::thread::Builder::new().name("input".to_owned());
    thread.spawn(move || {
        if read_until_hangup(&tty, &events).is_err() {
            let _ = events.send(Event::Signal(Signal::Hangup));
        }
    })?;
    Ok(())
}

fn read_until_hangup(tty: &OwnedFd, events: &Sender<Event>) -> io::Result<()> {
    loop {
        // Waiting is done here, because crossterm would spin at full speed
        // once the terminal is gone.
        let mut ready = [PollFd::new(tty, PollFlags::IN)];
        match poll(&mut ready, None) {
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
        }
        if ready[0]
            .revents()
            .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL)
        {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        while crossterm::event::poll(Duration::from_millis(1))? {
            let event = crossterm::event::read()?;
            // Resizing is noticed through the signal.
            if matches!(event, crossterm::event::Event::Resize(..)) {
                continue;
            }
            if events.send(Event::Input(event)).is_err() {
                return Ok(());
            }
        }
    }
}
