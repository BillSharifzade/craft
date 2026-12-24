//! The real program in a real terminal: starting, ending and surviving.

#[path = "support/pty.rs"]
mod pty;

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pty::Pty;
use rustix::process::Signal;
use tempfile::TempDir;

type Outcome = Result<(), Box<dyn Error>>;

const CRAFT: &str = env!("CARGO_BIN_EXE_craft");
const LEFT_SCREEN: &str = "\x1b[?1049l";

/// A project with one file, and a home that is not the user's.
struct Place {
    dir: TempDir,
}

impl Place {
    fn new(text: &str) -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        fs::create_dir(dir.path().join("project"))?;
        fs::write(dir.path().join("project/notes.txt"), text)?;
        Ok(Self { dir })
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("project/notes.txt")
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state/craft")
    }

    fn run(&self, command: &[&str]) -> std::io::Result<Pty> {
        let folder = |name: &str| self.dir.path().join(name);
        let env = [
            ("HOME", self.dir.path()),
            ("XDG_STATE_HOME", &folder("state")),
            ("XDG_CONFIG_HOME", &folder("config")),
            ("XDG_DATA_HOME", &folder("data")),
            ("CRAFT_TEST_PANIC", Path::new("1")),
        ];
        Pty::spawn(command, &folder("project"), &env)
    }

    fn open(&self) -> Result<Pty, Box<dyn Error>> {
        let mut pty = self.run(&[CRAFT, "notes.txt"])?;
        pty.wait_for("Ln 1, Col 1")?;
        Ok(pty)
    }

    /// Counts complete journals; one still being written has another name.
    fn journals(&self) -> usize {
        let Ok(dir) = fs::read_dir(self.state()) else {
            return 0;
        };
        dir.flatten()
            .filter(|e| e.path().extension().is_some_and(|e| e == "journal"))
            .count()
    }

    fn wait_for_journal(&self) -> Outcome {
        let start = Instant::now();
        while self.journals() == 0 {
            if start.elapsed() > Duration::from_secs(5) {
                return Err("no journal was written".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

#[test]
fn leaves_the_terminal_as_it_was() -> Outcome {
    let place = Place::new("text\n")?;
    let mut pty = place.run(&["sleep", "0"])?;
    pty.wait_exit()?;
    let before = pty.settings()?;
    let mut pty = place.open()?;
    assert_ne!(pty.settings()?.local_modes, before.local_modes);
    pty.send("\x11")?;
    assert!(pty.wait_exit()?.success());
    let after = pty.settings()?;
    assert_eq!(after.local_modes, before.local_modes);
    assert_eq!(after.input_modes, before.input_modes);
    let output = String::from_utf8_lossy(&pty.output).into_owned();
    let (_, last) = output.rsplit_once("\x1b[?1049h").ok_or("no own screen")?;
    for mode in ["1049", "1000", "1002", "1006", "2004"] {
        assert!(
            last.contains(&format!("\x1b[?{mode}l")),
            "{mode} is left on"
        );
    }
    assert!(output.ends_with(LEFT_SCREEN));
    Ok(())
}

#[test]
fn reports_wrong_arguments_without_touching_the_screen() -> Outcome {
    let place = Place::new("")?;
    let mut pty = place.run(&[CRAFT, "--wrong"])?;
    assert_eq!(pty.wait_exit()?.code(), Some(1));
    assert!(pty.screen().contains("craft: unknown option --wrong"));
    assert!(!pty.output.contains(&0x1b));
    Ok(())
}

#[test]
fn draws_every_frame_as_a_whole() -> Outcome {
    let place = Place::new("text\n")?;
    let mut pty = place.open()?;
    pty.send("x")?;
    pty.wait_for("xtext")?;
    let output = String::from_utf8_lossy(&pty.output).into_owned();
    let begins = output.matches("\x1b[?2026h").count();
    assert!(begins >= 2);
    assert_eq!(begins, output.matches("\x1b[?2026l").count());
    // No request for plain mouse movement, which would never let it sleep.
    assert!(!output.contains("\x1b[?1003h"));
    Ok(())
}

#[test]
fn mouse_and_resizing_reach_the_program() -> Outcome {
    let place = Place::new("one\ntwo\n")?;
    let mut pty = place.open()?;
    // A click on the second line, third column of the text.
    pty.send("\x1b[<0;8;3M\x1b[<0;8;3m")?;
    pty.wait_for("Ln 2, Col 3")?;
    pty.resize(60, 12)?;
    let start = Instant::now();
    loop {
        pty.read(Duration::from_millis(20))?;
        let screen = pty.screen();
        if screen.lines().last().is_some_and(|l| l.contains("Ln 2")) && screen.lines().count() == 12
        {
            break;
        }
        if start.elapsed() > Duration::from_secs(5) {
            return Err(format!("not resized:\n{screen}").into());
        }
    }
    Ok(())
}

#[test]
fn sleeps_when_there_is_nothing_to_do() -> Outcome {
    let place = Place::new("text\n")?;
    let mut pty = place.open()?;
    while pty.read(Duration::from_millis(300))? > 0 {}
    // Every thread counts: how often was one of them woken up?
    let task = format!("/proc/{}/task", pty.child.id());
    let wakeups = || -> std::io::Result<u64> {
        let mut sum = 0;
        for thread in fs::read_dir(&task)? {
            let status = fs::read_to_string(thread?.path().join("status"))?;
            let lines = status.lines().filter(|l| l.contains("ctxt_switches"));
            sum += lines
                .filter_map(|l| l.split_whitespace().last()?.parse::<u64>().ok())
                .sum::<u64>();
        }
        Ok(sum)
    };
    let before = wakeups()?;
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(wakeups()?, before, "a thread woke up for nothing");
    assert_eq!(pty.read(Duration::ZERO)?, 0);
    Ok(())
}

#[test]
fn a_signal_saves_edits_and_restores_the_terminal() -> Outcome {
    for signal in [Signal::TERM, Signal::HUP, Signal::INT] {
        let place = Place::new("text\n")?;
        let mut pty = place.open()?;
        pty.send("edited ")?;
        pty.wait_for("edited text")?;
        pty.signal(signal)?;
        let status = pty.wait_exit()?;
        assert_eq!(status.code(), Some(128 + signal.as_raw()));
        assert!(pty.output.ends_with(LEFT_SCREEN.as_bytes()));
        assert_eq!(fs::read_to_string(place.file())?, "text\n");
        assert_eq!(place.journals(), 1);

        let mut pty = place.open()?;
        pty.wait_for("Unsaved edits found")?;
        std::thread::sleep(Duration::from_millis(600));
        pty.send("\r")?;
        pty.wait_for("edited text")?;
        pty.send("\x13")?;
        pty.wait_for("Saved notes.txt")?;
        assert_eq!(fs::read_to_string(place.file())?, "edited text\n");
        pty.send("\x11")?;
        assert!(pty.wait_exit()?.success());
        assert_eq!(place.journals(), 0);
    }
    Ok(())
}

#[test]
fn ends_when_its_window_is_closed() -> Outcome {
    let place = Place::new("text\n")?;
    let mut pty = place.open()?;
    pty.send("edited ")?;
    pty.wait_for("edited text")?;
    let mut child = pty.close();
    let start = Instant::now();
    while child.try_wait()?.is_none() {
        if start.elapsed() > Duration::from_secs(5) {
            child.kill()?;
            return Err("still running without a terminal".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(place.journals(), 1);
    Ok(())
}

#[test]
fn a_panic_restores_the_terminal_and_keeps_the_edits() -> Outcome {
    let place = Place::new("text\n")?;
    let mut pty = place.open()?;
    let raw = pty.settings()?.local_modes;
    pty.send("edited ")?;
    pty.wait_for("edited text")?;
    pty.send("\x1b[20~")?;
    assert_eq!(pty.wait_exit()?.code(), Some(101));
    assert_ne!(pty.settings()?.local_modes, raw);
    // The message comes after leaving the own screen, so it can be read.
    let output = String::from_utf8_lossy(&pty.output).into_owned();
    let (_, after) = output.rsplit_once(LEFT_SCREEN).ok_or("still there")?;
    assert!(after.contains("a panic on request"), "{after}");
    assert_eq!(fs::read_to_string(place.file())?, "text\n");
    let mut pty = place.open()?;
    pty.wait_for("Unsaved edits found")?;
    std::thread::sleep(Duration::from_millis(600));
    pty.send("\r")?;
    pty.wait_for("edited text")?;
    Ok(())
}

#[test]
fn edits_survive_sigkill() -> Outcome {
    let place = Place::new("text\n")?;
    let mut pty = place.open()?;
    pty.send("edited ")?;
    pty.wait_for("edited text")?;
    let typed = Instant::now();
    place.wait_for_journal()?;
    assert!(typed.elapsed() < Duration::from_secs(2));
    pty.signal(Signal::KILL)?;
    pty.wait_exit()?;
    assert_eq!(fs::read_to_string(place.file())?, "text\n");
    let mut pty = place.open()?;
    pty.wait_for("Unsaved edits found")?;
    std::thread::sleep(Duration::from_millis(600));
    pty.send("\r")?;
    pty.wait_for("edited text")?;
    Ok(())
}

/// Kills craft at many moments of a save. The file must always be the old
/// version or the new one, and unsaved text must be recoverable.
#[test]
fn killing_a_save_never_damages_the_file() -> Outcome {
    let old = "old line of text\n".repeat(60_000);
    let new = format!("X{old}");
    let mut outcomes = [0, 0];
    for round in 0..24u64 {
        let place = Place::new(&old)?;
        if round % 3 == 0 {
            // A second name makes craft write the file in place.
            fs::hard_link(place.file(), place.dir.path().join("other"))?;
        }
        let mut pty = place.open()?;
        pty.send("X")?;
        pty.wait_for("Xold line")?;
        place.wait_for_journal()?;
        pty.send("\x13")?;
        std::thread::sleep(Duration::from_micros(round * 700));
        pty.signal(Signal::KILL)?;
        pty.wait_exit()?;

        let found = fs::read_to_string(place.file())?;
        if found == new {
            outcomes[1] += 1;
        } else if found == old {
            outcomes[0] += 1;
        } else {
            // Only writing in place can be cut short, and then both
            // versions have to be there.
            assert_eq!(round % 3, 0, "damaged after {round}");
        }
        if found != new {
            let mut pty = place.open()?;
            pty.wait_for("Unsaved edits found")?;
            std::thread::sleep(Duration::from_millis(600));
            pty.send("\r")?;
            pty.wait_for("Restored")?;
            pty.send("\x13")?;
            let start = Instant::now();
            while fs::read_to_string(place.file())? != new {
                pty.read(Duration::from_millis(10))?;
                if pty.screen().contains("Changed on disk") {
                    // The half-written file is noticed as well.
                    pty.send("\t\r")?;
                }
                if start.elapsed() > Duration::from_secs(10) {
                    return Err(format!("not recovered:\n{}", pty.screen()).into());
                }
            }
        }
    }
    println!("old version: {}, new version: {}", outcomes[0], outcomes[1]);
    Ok(())
}

/// A limit on the file size makes every larger write fail, as a full disk
/// does.
#[test]
fn a_failing_disk_keeps_file_and_buffer() -> Outcome {
    let old = "old line of text\n".repeat(20_000);
    let place = Place::new(&old)?;
    let limited = "trap '' XFSZ; ulimit -f 100; exec \"$0\" notes.txt";
    let mut pty = place.run(&["bash", "-c", limited, CRAFT])?;
    pty.wait_for("Ln 1, Col 1")?;
    pty.send("X")?;
    pty.wait_for("Xold line")?;
    pty.wait_for("Unsaved edits are not protected")?;
    pty.send("\x13")?;
    pty.wait_for("notes.txt was not saved: File too large")?;
    pty.wait_for("Xold line")?;
    assert_eq!(fs::read_to_string(place.file())?, old);
    let names = fs::read_dir(place.dir.path().join("project"))?.count();
    assert_eq!(names, 1, "a temporary file is left");
    // Leaving still asks, because nothing is safe.
    pty.send("\x11")?;
    pty.wait_for("These files have unsaved changes:")?;
    Ok(())
}

/// The same with a disk that really is full: a small one in memory, which
/// only this process can see.
#[test]
fn a_full_disk_keeps_file_and_buffer() -> Outcome {
    let old = "old line of text\n".repeat(20_000);
    let place = Place::new(&old)?;
    let full = "mount -t tmpfs -o size=500k none . && cd \"$PWD\" && cp ../old notes.txt; \
                trap '' TERM; (trap - TERM; exec \"$0\" notes.txt); \
                cp notes.txt ../after; ls > ../names";
    fs::write(place.dir.path().join("old"), &old)?;
    let allowed = std::process::Command::new("unshare")
        .args(["--map-root-user", "--mount", "true"])
        .status()?;
    if !allowed.success() {
        println!("skipped: this system does not allow private mounts");
        return Ok(());
    }
    let command = [
        "unshare",
        "--map-root-user",
        "--mount",
        "sh",
        "-c",
        full,
        CRAFT,
    ];
    let mut pty = place.run(&command)?;
    pty.wait_for("Ln 1, Col 1")?;
    pty.send("X")?;
    pty.wait_for("Xold line")?;
    place.wait_for_journal()?;
    pty.send("\x13")?;
    pty.wait_for("notes.txt was not saved: No space left on device")?;
    pty.wait_for("Xold line")?;
    // The edits are in the journal, so they can be left there.
    pty.signal_all(Signal::TERM)?;
    pty.wait_exit()?;
    assert_eq!(place.journals(), 1);
    let read = |name| fs::read_to_string(place.dir.path().join(name));
    assert_eq!(read("after")?, old);
    assert_eq!(read("names")?, "notes.txt\n", "a temporary file is left");
    Ok(())
}

#[test]
fn deleting_uses_the_trash() -> Outcome {
    let place = Place::new("precious\n")?;
    let mut pty = place.open()?;
    pty.send("\x05\x1b[3~")?;
    pty.wait_for("Move “notes.txt” to the trash?")?;
    pty.send("\r")?;
    pty.wait_for("notes.txt was moved to the trash")?;
    assert!(!place.file().exists());
    let trash = place.dir.path().join("data/Trash");
    assert_eq!(
        fs::read_to_string(trash.join("files/notes.txt"))?,
        "precious\n"
    );
    let info = fs::read_to_string(trash.join("info/notes.txt.trashinfo"))?;
    assert!(info.contains("Path=") && info.contains("DeletionDate="));
    Ok(())
}
