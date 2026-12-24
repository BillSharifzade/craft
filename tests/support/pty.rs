//! Runs a program in a pseudo-terminal and looks at what it draws.

use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Write};
use std::num::NonZero;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Termios, Winsize, tcgetattr, tcsetwinsize};

pub struct Pty {
    pub child: Child,
    master: File,
    slave: File,
    pub parser: vt100::Parser,
    /// Everything the program ever sent.
    pub output: Vec<u8>,
}

pub fn size(cols: u16, rows: u16) -> Winsize {
    Winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

fn cells(n: u16) -> NonZero<u16> {
    NonZero::new(n).unwrap_or(NonZero::<u16>::MIN)
}

impl Pty {
    /// Starts a command with a terminal of its own.
    pub fn spawn(command: &[&str], cwd: &Path, env: &[(&str, &Path)]) -> io::Result<Self> {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC;
        let master = openpt(flags)?;
        grantpt(&master)?;
        unlockpt(&master)?;
        let name = ptsname(&master, Vec::new())?;
        let name = name.to_str().map_err(io::Error::other)?;
        // Kept open, so the settings can be compared after the end.
        let slave = File::options().read(true).write(true).open(name)?;
        tcsetwinsize(&master, size(100, 30))?;
        // `setsid` makes the terminal the controlling one and then becomes
        // the program, so the process id stays the same.
        let mut process = Command::new("setsid");
        process
            .arg("--ctty")
            .args(command)
            .current_dir(cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env_remove("SSH_CONNECTION")
            .env_remove("SSH_TTY")
            // The clipboard of whoever runs this is none of our business.
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave.try_clone()?));
        for (name, value) in env {
            process.env(name, value);
        }
        Ok(Self {
            child: process.spawn()?,
            master: master.into(),
            slave,
            parser: vt100::Parser::new(cells(30), cells(100), 0),
            output: Vec::new(),
        })
    }

    pub fn settings(&self) -> io::Result<Termios> {
        Ok(tcgetattr(&self.slave)?)
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        self.parser.screen_mut().set_size(cells(rows), cells(cols));
        Ok(tcsetwinsize(&self.master, size(cols, rows))?)
    }

    pub fn send(&mut self, keys: &str) -> io::Result<()> {
        self.master.write_all(keys.as_bytes())
    }

    /// Reads what is there, waiting at most this long for the first byte.
    /// Returns the number of bytes.
    pub fn read(&mut self, wait: Duration) -> io::Result<usize> {
        let wait = Timespec::try_from(wait).map_err(io::Error::other)?;
        let mut ready = [PollFd::new(&self.master, PollFlags::IN)];
        if poll(&mut ready, Some(&wait))? == 0 {
            return Ok(0);
        }
        let mut buffer = [0; 64 * 1024];
        let n = match self.master.read(&mut buffer) {
            Ok(n) => n,
            // Everyone on the other side has closed it.
            Err(e) if e.raw_os_error() == Some(5) => 0,
            Err(e) => return Err(e),
        };
        self.parser.process(&buffer[..n]);
        self.output.extend_from_slice(&buffer[..n]);
        Ok(n)
    }

    pub fn screen(&self) -> String {
        self.parser.screen().contents()
    }

    pub fn wait_for(&mut self, text: &str) -> Result<(), Box<dyn Error>> {
        let start = Instant::now();
        while !self.screen().contains(text) {
            self.read(Duration::from_millis(20))?;
            if start.elapsed() > Duration::from_secs(10) {
                return Err(format!("no {text:?} on screen:\n{}", self.screen()).into());
            }
        }
        Ok(())
    }

    /// Waits for the program to end while reading its last words.
    pub fn wait_exit(&mut self) -> Result<ExitStatus, Box<dyn Error>> {
        let start = Instant::now();
        loop {
            self.read(Duration::from_millis(5))?;
            if let Some(status) = self.child.try_wait()? {
                while self.read(Duration::from_millis(5))? > 0 {}
                return Ok(status);
            }
            if start.elapsed() > Duration::from_secs(10) {
                return Err(format!("it does not end:\n{}", self.screen()).into());
            }
        }
    }

    /// Takes the terminal away, like closing its window does.
    pub fn close(self) -> Child {
        self.child
    }

    /// Sends a signal to everything that runs in this terminal.
    pub fn signal_all(&self, signal: rustix::process::Signal) -> io::Result<()> {
        let id = i32::try_from(self.child.id()).map_err(io::Error::other)?;
        let id = rustix::process::Pid::from_raw(id).ok_or(io::ErrorKind::NotFound)?;
        Ok(rustix::process::kill_process_group(id, signal)?)
    }

    pub fn signal(&self, signal: rustix::process::Signal) -> io::Result<()> {
        let id = i32::try_from(self.child.id()).map_err(io::Error::other)?;
        let id = rustix::process::Pid::from_raw(id).ok_or(io::ErrorKind::NotFound)?;
        Ok(rustix::process::kill_process(id, signal)?)
    }
}
