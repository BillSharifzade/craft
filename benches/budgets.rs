//! Measures every budget from the specification with the real program in a
//! real terminal, and compares its start with other editors.
//!
//! `cargo bench --bench budgets` prints a table and fails when a budget is
//! broken. Words after `--` choose measurements, for example `-- start`.

#[path = "../tests/support/pty.rs"]
#[allow(dead_code)] // The tests use the rest of it.
mod pty;

use std::error::Error;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pty::Pty;
use rustix::fs::{Advice, fadvise};

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const CRAFT: &str = env!("CARGO_BIN_EXE_craft");
/// Ends every frame craft draws.
const FRAME_END: &[u8] = b"\x1b[?2026l";
const LONG: Duration = Duration::from_secs(20);

struct Bench {
    dir: tempfile::TempDir,
    failed: bool,
}

fn main() -> Outcome {
    let wanted: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with("--"))
        .collect();
    let on = |name: &str| wanted.is_empty() || wanted.iter().any(|w| w == name);
    let mut bench = Bench {
        // On the real disk; the usual place for temporary files is often in
        // memory, which would flatter the numbers.
        dir: tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))?,
        failed: false,
    };
    println!("{:<46} {:>12} {:>10}", "", "measured", "budget");
    if on("start") {
        bench.start()?;
    }
    if on("keys") {
        bench.keys()?;
    }
    if on("open") {
        bench.open()?;
    }
    if on("idle") {
        bench.idle()?;
    }
    if on("memory") {
        bench.memory()?;
    }
    if on("folder") {
        bench.large_folder()?;
    }
    if on("large") {
        bench.large_file()?;
    }
    if bench.failed {
        return Err("a budget is broken".into());
    }
    Ok(())
}

/// The value below which this share of the samples lies.
fn percentile(samples: &mut [Duration], share: f64) -> Duration {
    samples.sort_unstable();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let at = ((samples.len() - 1) as f64 * share).round() as usize;
    samples[at]
}

fn ms(time: Duration) -> String {
    format!("{:.1} ms", time.as_secs_f64() * 1000.0)
}

/// Removes a file from the page cache, so it has to come from the disk.
fn evict(path: &Path) -> Outcome {
    let file = File::open(path)?;
    file.sync_all()?;
    Ok(fadvise(&file, 0, None, Advice::DontNeed)?)
}

impl Pty {
    /// Time until the text is on screen.
    fn time_until(&mut self, start: Instant, text: &str) -> Outcome<Duration> {
        while !self.screen().contains(text) {
            if start.elapsed() > LONG {
                return Err(format!("no {text:?} on screen:\n{}", self.screen()).into());
            }
            self.read(Duration::from_millis(100))?;
        }
        Ok(start.elapsed())
    }

    /// Colour of the first letter of a text on screen.
    fn colour_of(&self, text: &str) -> Option<vt100::Color> {
        let screen = self.screen();
        let (row, line) = screen.lines().enumerate().find(|(_, l)| l.contains(text))?;
        let col = line[..line.find(text)?].chars().count();
        let (row, col) = (u16::try_from(row).ok()?, u16::try_from(col).ok()?);
        Some(self.parser.screen().cell(row, col)?.fgcolor())
    }

    /// Time from now until the next whole frame has arrived.
    fn next_frame(&mut self) -> Outcome<Duration> {
        let start = Instant::now();
        let from = self.output.len();
        while start.elapsed() < LONG {
            self.read(Duration::from_millis(100))?;
            let new = &self.output[from.saturating_sub(FRAME_END.len() - 1)..];
            if new.windows(FRAME_END.len()).any(|w| w == FRAME_END) {
                return Ok(start.elapsed());
            }
        }
        Err("no frame was drawn".into())
    }

    /// Reads until nothing comes any more.
    fn quiet(&mut self) -> Outcome {
        while self.read(Duration::from_millis(250))? > 0 {}
        self.output.clear();
        Ok(())
    }

    /// Presses a key many times and waits for the frame of each.
    fn key_times(&mut self, keys: &[&str], count: usize) -> Outcome<Vec<Duration>> {
        let mut times = Vec::new();
        for key in keys.iter().cycle().take(count) {
            self.send(key)?;
            times.push(self.next_frame()?);
            // Colours may follow in a frame of their own; let them, so they
            // are not taken for the answer to the next key.
            while self.read(Duration::from_millis(4))? > 0 {}
        }
        Ok(times)
    }

    fn status(&self, file: &str, field: &str) -> Outcome<u64> {
        let text = fs::read_to_string(format!("/proc/{}/{file}", self.child.id()))?;
        let line = text.lines().find(|l| l.starts_with(field));
        let value = line.and_then(|l| l.split_whitespace().nth(1));
        Ok(value.ok_or("no such field")?.parse()?)
    }

    fn end(mut self) -> Outcome {
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }
}

impl Bench {
    fn report(&mut self, name: &str, measured: &str, budget: &str, met: bool) {
        self.failed |= !met;
        let mark = if met { "" } else { "  BROKEN" };
        println!("{name:<46} {measured:>12} {budget:>10}{mark}");
    }

    fn time(&mut self, name: &str, time: Duration, budget: u64) {
        let met = time < Duration::from_millis(budget);
        self.report(name, &ms(time), &format!("< {budget} ms"), met);
    }

    fn folder(&self, name: &str) -> std::io::Result<PathBuf> {
        let path = self.dir.path().join(name);
        fs::create_dir_all(&path)?;
        Ok(path)
    }

    fn run(&self, command: &[&str], cwd: &Path) -> Outcome<Pty> {
        let home = self.folder("home")?;
        let env = [
            ("HOME", home.as_path()),
            ("XDG_STATE_HOME", &home.join("state")),
            ("XDG_CONFIG_HOME", &home.join("config")),
        ];
        // Unsaved edits of an earlier run must not lead to questions.
        let _ = fs::remove_dir_all(home.join("state"));
        Ok(Pty::spawn(command, cwd, &env)?)
    }

    fn start(&mut self) -> Outcome {
        let project = self.folder("start")?;
        fs::write(project.join("main.rs"), "fn main() {}\n".repeat(200))?;
        let run = |command: &[&str], cold: Option<&str>, frame: bool| -> Outcome<Duration> {
            let mut times = Vec::new();
            for _ in 0..40 {
                if let Some(file) = cold {
                    evict(Path::new(file))?;
                }
                let start = Instant::now();
                let mut pty = self.run(command, &project)?;
                times.push(if frame {
                    pty.next_frame()?;
                    start.elapsed()
                } else {
                    pty.time_until(start, "fn main")?
                });
                pty.end()?;
            }
            Ok(percentile(&mut times, 0.5))
        };
        let nothing = run(&["echo", "fn main"], None, false)?;
        let cold = run(&[CRAFT, "main.rs"], Some(CRAFT), true)?;
        let warm = run(&[CRAFT, "main.rs"], None, true)?;
        let mut others = Vec::new();
        for editor in ["craft", "nano", "vim", "micro"] {
            let program = if editor == "craft" { CRAFT } else { editor };
            let Some(file) = find_program(program) else {
                println!("{editor} is not installed and was not measured");
                continue;
            };
            let cold = run(&[program, "main.rs"], Some(&file), false)?;
            let warm = run(&[program, "main.rs"], None, false)?;
            others.push((editor, cold, warm));
        }
        self.time("first frame, program not in memory (median)", cold, 20);
        self.time("first frame, program in memory (median)", warm, 20);
        println!(
            "{:<46} {:>12}",
            "  of which starting any program at all",
            ms(nothing)
        );
        for (editor, cold, warm) in others {
            let name = format!("  {editor}: file on screen, cold / warm");
            println!("{name:<46} {:>12} {:>10}", ms(cold), ms(warm));
        }
        Ok(())
    }

    fn keys(&mut self) -> Outcome {
        let project = self.folder("keys")?;
        let source = include_str!("../crates/craft/src/app/docs.rs");
        fs::write(project.join("small.rs"), source)?;
        let count = (1 << 20) / source.len() + 1;
        fs::write(project.join("large.rs"), source.repeat(count))?;
        for (file, what) in [("small.rs", "40 KB"), ("large.rs", "1 MB")] {
            let mut pty = self.run(&[CRAFT, file], &project)?;
            pty.time_until(Instant::now(), "Ln 1, Col 1")?;
            pty.quiet()?;
            let mut typing = pty.key_times(&["a", "b", " ", "(", "\x7f"], 1000)?;
            let name = format!("key to screen, typing in {what} of Rust (p99)");
            self.time(&name, percentile(&mut typing, 0.99), 16);
            let mut moving = pty.key_times(&["\x1b[6~", "\x1b[B", "\x1b[6~"], 300)?;
            let name = format!("key to screen, paging through {what} (p99)");
            self.time(&name, percentile(&mut moving, 0.99), 16);
            pty.end()?;
        }
        Ok(())
    }

    fn open(&mut self) -> Outcome {
        let project = self.folder("open")?;
        let line = "let value = compute(\"text\", 42); // and a comment\n";
        fs::write(project.join("big.rs"), line.repeat((1 << 20) / line.len()))?;
        let mut plain = Vec::new();
        let mut coloured = Vec::new();
        for _ in 0..20 {
            let mut pty = self.run(&[CRAFT, "."], &project)?;
            pty.time_until(Instant::now(), "big.rs")?;
            pty.quiet()?;
            evict(&project.join("big.rs"))?;
            let start = Instant::now();
            pty.send("\r")?;
            plain.push(pty.time_until(start, "let value")?);
            // A keyword stops looking like the name behind it.
            while pty.colour_of("let") == pty.colour_of("value") {
                if start.elapsed() > LONG {
                    return Err("no colours".into());
                }
                pty.read(Duration::from_millis(100))?;
            }
            coloured.push(start.elapsed());
            pty.end()?;
        }
        self.time(
            "open 1 MB, text on screen (worst of 20)",
            percentile(&mut plain, 1.0),
            100,
        );
        self.time(
            "open 1 MB, colours on screen (worst of 20)",
            percentile(&mut coloured, 1.0),
            100,
        );
        Ok(())
    }

    fn idle(&mut self) -> Outcome {
        let project = self.folder("start")?;
        fs::write(project.join("main.rs"), "fn main() {}\n")?;
        let mut pty = self.run(&[CRAFT, "main.rs"], &project)?;
        pty.time_until(Instant::now(), "fn main")?;
        pty.send("x")?;
        pty.quiet()?;
        // Past the journal, the last thing that happens on its own.
        std::thread::sleep(Duration::from_secs(2));
        let ticks = |pty: &Pty| -> Outcome<u64> {
            let stat = fs::read_to_string(format!("/proc/{}/stat", pty.child.id()))?;
            let (_, rest) = stat.rsplit_once(')').ok_or("odd stat")?;
            let mut fields = rest.split_whitespace().skip(11);
            let mut next = || -> Outcome<u64> { Ok(fields.next().ok_or("odd stat")?.parse()?) };
            Ok(next()? + next()?)
        };
        let before = ticks(&pty)?;
        std::thread::sleep(Duration::from_secs(5));
        let used = ticks(&pty)? - before;
        self.report(
            "CPU time in 5 idle seconds",
            &format!("{} ms", used * 10),
            "0 ms",
            used == 0,
        );
        pty.end()
    }

    fn memory(&mut self) -> Outcome {
        // This project itself, with files in four languages.
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut pty = self.run(&[CRAFT, "."], &project)?;
        pty.time_until(Instant::now(), "README.md")?;
        for (name, lang) in [
            ("docs.rs", "Rust"),
            ("Cargo.toml", "TOML"),
            ("README.md", "Markdown"),
            ("highlighter.rs", "Rust"),
            ("PKGBUILD", "Bash"),
        ] {
            pty.send("\x10")?;
            pty.time_until(Instant::now(), "Open file")?;
            pty.send(name)?;
            pty.quiet()?;
            pty.send("\r")?;
            pty.time_until(Instant::now(), lang)?;
            pty.quiet()?;
        }
        pty.send("x")?;
        pty.quiet()?;
        let kb = pty.status("status", "VmRSS")?;
        let own = pty.status("status", "RssAnon")?;
        self.report(
            "memory with 5 files open",
            &format!("{:.1} MB", kb as f64 / 1024.0),
            "< 60 MB",
            kb < 60 * 1024,
        );
        println!(
            "{:<46} {:>9.1} MB",
            "  of which data, the rest is the program",
            own as f64 / 1024.0
        );
        pty.end()
    }

    fn large_folder(&mut self) -> Outcome {
        let project = self.folder("many")?;
        for n in 0..100_000 {
            File::create(project.join(format!("file-{n:06}.txt")))?;
        }
        let start = Instant::now();
        let mut pty = self.run(&[CRAFT, "."], &project)?;
        pty.next_frame()?;
        self.time("100,000 entries: first frame", start.elapsed(), 20);
        let listed = pty.time_until(start, "file-000000.txt")?;
        println!(
            "{:<46} {:>12}",
            "100,000 entries: names on screen",
            ms(listed)
        );
        // Keys are answered at once even while a new listing comes in.
        let mut times = Vec::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if times.len() % 20 == 0 {
                fs::write(project.join(format!("new-{}.txt", times.len())), "")?;
            }
            pty.send("\x1b[6~")?;
            times.push(pty.next_frame()?);
            std::thread::sleep(Duration::from_millis(3));
        }
        self.time(
            "100,000 entries: key to screen (p99)",
            percentile(&mut times, 0.99),
            16,
        );
        self.time(
            "100,000 entries: key to screen (worst)",
            percentile(&mut times, 1.0),
            100,
        );
        pty.end()
    }

    fn large_file(&mut self) -> Outcome {
        let project = self.folder("huge")?;
        let line = "2026-12-24 12:00:00 INFO request handled in 12 ms, all is well\n";
        fs::write(
            project.join("huge.log"),
            line.repeat((100 << 20) / line.len()),
        )?;
        fs::write(project.join("other.txt"), "")?;
        let mut pty = self.run(&[CRAFT, "."], &project)?;
        pty.time_until(Instant::now(), "huge.log")?;
        pty.quiet()?;
        let start = Instant::now();
        pty.send("\r")?;
        pty.next_frame()?;
        // Moving in the tree while it loads.
        let mut during = Vec::new();
        while !pty.screen().contains("INFO") {
            pty.send("\x1b[B")?;
            during.push(pty.next_frame()?);
            pty.send("\x1b[A")?;
            during.push(pty.next_frame()?);
        }
        println!(
            "{:<46} {:>12}",
            "100 MB file: on screen after",
            ms(start.elapsed())
        );
        let count = during.len();
        let name = format!("100 MB file: worst of {count} keys while opening");
        self.time(&name, percentile(&mut during, 1.0), 100);
        pty.quiet()?;
        let mut typing = pty.key_times(&["a", "\x1b[6~", "b", "\x7f"], 400)?;
        self.time(
            "100 MB file: key to screen (p99)",
            percentile(&mut typing, 0.99),
            16,
        );
        let kb = pty.status("status", "VmRSS")?;
        println!("{:<46} {:>9} MB", "100 MB file: memory", kb / 1024);
        pty.end()
    }
}

/// The real file behind a command, so its pages can be evicted.
fn find_program(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let found = std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())?;
    Some(found.canonicalize().ok()?.to_str()?.to_owned())
}
