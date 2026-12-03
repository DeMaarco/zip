//! The preload with no console: `zip shaders <game folder>`, then `zip warm`,
//! each with its output read here line by line, so the window can show how
//! far it is (the loading screen) in place of a console of its own.
//!
//! `ZIP_PROGRESS=1` makes both print how far they are every 50 items
//! (`zip`'s `translate::progress_every`); the lines are the same ones a
//! console shows.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;

/// The last lines kept for the loading screen's details.
const LINES_KEPT: usize = 400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    /// `zip shaders`: every shader of the game translated into the cache.
    #[default]
    Shaders,
    /// `zip warm`: the host pipelines earlier runs wrote down, made.
    Pipelines,
    Done,
    /// Ended, but one of the two said it went wrong.
    Failed,
    Cancelled,
}

impl Phase {
    pub fn finished(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

/// How far the preload is, as the window shows it.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Progress {
    pub phase: Phase,
    /// Shaders in the cache so far, and how many the game had the last
    /// time (0: not known, the bar then has no end).
    pub shaders: u64,
    pub shaders_expected: u64,
    /// Shaders that do not translate (from `zip shaders`' last line).
    pub shader_failures: u64,
    /// Pipelines made so far, of those `zip warm` said it would make.
    pub pipelines: u64,
    pub pipelines_total: u64,
    /// Pipelines that could not be made.
    pub pipeline_failures: u64,
    /// `zip warm` said how many it would make (0 is then a real 0).
    pub pipelines_known: bool,
    /// Since the preload began, and since its current step did.
    pub elapsed_ms: u64,
    pub step_elapsed_ms: u64,
    /// What went wrong, when it did.
    pub message: String,
    /// The last lines both printed.
    pub lines: Vec<String>,
}

impl Progress {
    /// One line of `zip shaders`' output, read into the counts.
    fn shaders_line(&mut self, line: &str) {
        // "1234 shaders in the cache, 56 s" while it goes, and
        // "4536 shaders in the cache, 12 do not translate, 98 s" at the end.
        let Some((count, rest)) = line.trim().split_once(" shaders in the cache") else {
            return;
        };
        let Ok(count) = count.trim().parse::<u64>() else { return };
        self.shaders = count;
        if let Some(failed) = rest.strip_prefix(", ").and_then(|r| r.split_once(" do not translate")) {
            self.shader_failures = failed.0.trim().parse().unwrap_or(0);
        }
    }

    /// One line of `zip warm`'s output, read into the counts.
    fn pipelines_line(&mut self, line: &str) {
        let line = line.trim();
        // "N pipelines known, N made before (…), N bad; N to make, N processes"
        if line.contains(" pipelines known, ") {
            if let Some(total) = line
                .split_once(" to make")
                .and_then(|(head, _)| head.rsplit(' ').next())
                .and_then(|n| n.parse().ok())
            {
                self.pipelines_total = total;
                self.pipelines_known = true;
            }
            return;
        }
        // "N of M, T s" while it goes.
        if let Some((count, rest)) = line.split_once(" of ")
            && let Ok(count) = count.parse::<u64>()
            && let Some(Ok(total)) = rest.split(',').next().map(str::parse::<u64>)
        {
            self.pipelines = count;
            self.pipelines_total = total;
            self.pipelines_known = true;
            return;
        }
        // "pipeline N <key>: why"
        if line.starts_with("pipeline ") && line.contains(": ") && !line.starts_with("pipeline adapter") {
            self.pipeline_failures += 1;
            return;
        }
        // "N made in T s (…)" at the end.
        if let Some((count, _)) = line.split_once(" made in ")
            && let Ok(count) = count.parse::<u64>()
        {
            self.pipelines = count;
        }
    }

    fn push_line(&mut self, line: String) {
        if self.lines.len() >= LINES_KEPT {
            self.lines.remove(0);
        }
        self.lines.push(line);
    }
}

/// A preload going on (or ended), on threads of its own.
pub struct Preload {
    progress: Arc<Mutex<Progress>>,
    cancelled: Arc<AtomicBool>,
    /// The process of the step running now (0: none).
    pid: Arc<AtomicU32>,
}

/// What a step needs to start.
struct Step {
    phase: Phase,
    args: Vec<String>,
}

impl Preload {
    /// Starts `zip shaders <game_dir>` and then `zip warm`, in `root`, with
    /// the managed variables `managed` removed and `env` set.
    pub fn start(
        zip: &Path,
        game_dir: &Path,
        root: &Path,
        managed: &[&str],
        env: Vec<(&'static str, String)>,
        shaders_expected: u64,
    ) -> Self {
        let progress = Arc::new(Mutex::new(Progress { shaders_expected, ..Progress::default() }));
        let cancelled = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(0));
        let steps = [
            Step { phase: Phase::Shaders, args: vec!["shaders".into(), crate::launcher::display(game_dir)] },
            // Only the pipelines earlier runs drew with (some 2,000), not the
            // 84,000 the title creates: those take hours and the title never
            // draws with most of them. `zip warm` ends by storing them in the
            // pipeline library, so that the run loads them.
            Step { phase: Phase::Pipelines, args: vec!["warm".into(), "--used".into()] },
        ];
        let make = {
            let (zip, root) = (zip.to_path_buf(), root.to_path_buf());
            let managed: Vec<String> = managed.iter().map(|s| (*s).to_owned()).collect();
            move |args: &[String]| {
                let mut command = Command::new(&zip);
                command.args(args).current_dir(&root);
                for name in &managed {
                    command.env_remove(name);
                }
                command.envs(env.iter().map(|(k, v)| (*k, v.as_str())));
                command.env("ZIP_PROGRESS", "1");
                command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
                no_window(&mut command);
                command
            }
        };
        let (shared, stop, running) = (progress.clone(), cancelled.clone(), pid.clone());
        std::thread::spawn(move || {
            let began = Instant::now();
            let mut failures = Vec::new();
            for step in steps {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                {
                    let mut p = lock(&shared);
                    p.phase = step.phase;
                    p.step_elapsed_ms = 0;
                }
                match run_step(make(&step.args), step.phase, &shared, &running, began) {
                    Ok(()) => {}
                    Err(why) => failures.push(why),
                }
            }
            let mut p = lock(&shared);
            p.elapsed_ms = began.elapsed().as_millis() as u64;
            if stop.load(Ordering::SeqCst) {
                p.phase = Phase::Cancelled;
            } else if failures.is_empty() {
                p.phase = Phase::Done;
            } else {
                p.phase = Phase::Failed;
                p.message = failures.join(" · ");
            }
        });
        Self { progress, cancelled, pid }
    }

    /// How far it is now.
    pub fn progress(&self) -> Progress {
        lock(&self.progress).clone()
    }

    pub fn finished(&self) -> bool {
        lock(&self.progress).phase.finished()
    }

    /// Stops it: the step running now and the processes it started
    /// (`zip warm`'s workers) are ended.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let pid = self.pid.load(Ordering::SeqCst);
        if pid != 0 {
            kill_tree(pid);
        }
    }
}

/// Runs one step to its end, its lines read into `shared`.
fn run_step(
    mut command: Command,
    phase: Phase,
    shared: &Arc<Mutex<Progress>>,
    running: &AtomicU32,
    began: Instant,
) -> Result<(), String> {
    let name = if phase == Phase::Shaders { "zip shaders" } else { "zip warm" };
    let mut child = command.spawn().map_err(|e| format!("no se pudo ejecutar {name}: {e}"))?;
    running.store(child.id(), Ordering::SeqCst);
    let step_began = Instant::now();
    // stderr on a thread of its own, so neither pipe fills while the other
    // is read.
    let errors = child.stderr.take().map(|err| {
        let shared = shared.clone();
        std::thread::spawn(move || {
            let mut last = String::new();
            for line in lines(err) {
                if !line.trim().is_empty() {
                    last = line.clone();
                }
                lock(&shared).push_line(line);
            }
            last
        })
    });
    if let Some(out) = child.stdout.take() {
        for line in lines(out) {
            let mut p = lock(shared);
            match phase {
                Phase::Shaders => p.shaders_line(&line),
                _ => p.pipelines_line(&line),
            }
            p.push_line(line);
            p.elapsed_ms = began.elapsed().as_millis() as u64;
            p.step_elapsed_ms = step_began.elapsed().as_millis() as u64;
        }
    }
    let status = child.wait().map_err(|e| format!("{name}: {e}"))?;
    running.store(0, Ordering::SeqCst);
    let last = errors.and_then(|t| t.join().ok()).unwrap_or_default();
    if status.success() {
        Ok(())
    } else if last.is_empty() {
        Err(format!("{name} terminó con {status}"))
    } else {
        Err(format!("{name} terminó con {status}: {}", last.trim()))
    }
}

/// The lines of a pipe, invalid UTF-8 replaced.
fn lines(pipe: impl Read) -> impl Iterator<Item = String> {
    BufReader::new(pipe)
        .split(b'\n')
        .map_while(Result::ok)
        .map(|bytes| String::from_utf8_lossy(&bytes).trim_end_matches('\r').to_owned())
}

/// Ends `pid` and every process it started.
pub fn kill_tree(pid: u32) {
    let mut command = Command::new("taskkill");
    command.args(["/PID", &pid.to_string(), "/T", "/F"]).stdout(Stdio::null()).stderr(Stdio::null());
    no_window(&mut command);
    let _ = command.status();
}

/// A process started with no console window of its own.
pub fn no_window(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(crate::launcher::CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shaders_lines_are_read() {
        let mut p = Progress::default();
        p.shaders_line("1250 shaders in the cache, 12 s");
        assert_eq!(p.shaders, 1250);
        p.shaders_line("4536 shaders in the cache, 7 do not translate, 98 s");
        assert_eq!((p.shaders, p.shader_failures), (4536, 7));
        p.shaders_line("warm-up      100 shaders so far, 3 s");
        assert_eq!(p.shaders, 4536, "not one of its lines");
    }

    #[test]
    fn the_pipelines_lines_are_read() {
        let mut p = Progress::default();
        p.pipelines_line("2100 pipelines known, 300 made before (abc 1.2), 4 bad; 1796 to make, 10 processes");
        assert_eq!((p.pipelines_total, p.pipelines_known), (1796, true));
        p.pipelines_line("850 of 1796, 40 s");
        assert_eq!(p.pipelines, 850);
        p.pipelines_line("pipeline 17 0123abcd: the driver refused it");
        p.pipelines_line("pipeline adapter: AMD Radeon RX 7700 XT");
        assert_eq!(p.pipeline_failures, 1);
        p.pipelines_line("1795 made in 88 s (1 have no host pipeline, 0 ended their process); ms each: median 3.1");
        assert_eq!(p.pipelines, 1795);
    }

    #[test]
    fn only_the_last_lines_are_kept() {
        let mut p = Progress::default();
        for n in 0..LINES_KEPT + 10 {
            p.push_line(n.to_string());
        }
        assert_eq!(p.lines.len(), LINES_KEPT);
        assert_eq!(p.lines[0], "10");
    }
}
