//! The game started from the launcher, with no console: what `zip` prints
//! goes to a file the window reads, and a thread waits for its end (and
//! then sends its log, when asked).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// What a log is sent with: the logs folder, the installation's number and
/// the paths taken out of it (`send_log::send_once`).
pub type SendLog = (PathBuf, String, Vec<(String, &'static str)>);

pub struct Session {
    pid: u32,
    started: Instant,
    /// How it ended, once it did.
    ended: Arc<Mutex<Option<String>>>,
    console: PathBuf,
}

impl Session {
    /// Starts `command`, its output in `console` (made anew). It is written
    /// to for appending: the run log is this file too (`ZIP_LOG_SHARED`), and
    /// `zip`'s own handles to it append, so no one writes over another.
    pub fn start(mut command: Command, console: &Path, send: Option<SendLog>) -> std::io::Result<Self> {
        File::create(console)?;
        let out = std::fs::OpenOptions::new().append(true).open(console)?;
        command.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
        crate::preload::no_window(&mut command);
        let mut child = command.spawn()?;
        let pid = child.id();
        let started = Instant::now();
        let ended = Arc::new(Mutex::new(None));
        let shared = ended.clone();
        std::thread::spawn(move || {
            let said = match child.wait() {
                Ok(status) if status.success() => "sin errores".to_owned(),
                Ok(status) => match status.code() {
                    Some(code) => format!("código {code} (0x{:08x})", code as u32),
                    None => status.to_string(),
                },
                Err(e) => format!("no se supo cómo ({e})"),
            };
            *shared.lock().unwrap_or_else(|e| e.into_inner()) = Some(said);
            if let Some((logs, install, places)) = send {
                let _ = crate::send_log::send_once(&logs, &logs.join("run.log"), &install, &places);
            }
        });
        Ok(Self { pid, started, ended, console: console.to_path_buf() })
    }

    /// How it ended; `None` while it runs.
    pub fn ended(&self) -> Option<String> {
        self.ended.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Ends `zip` and what it started.
    pub fn stop(&self) {
        crate::preload::kill_tree(self.pid);
    }

    /// The last `bytes` of what `zip` printed, whole lines only.
    pub fn console_tail(&self, bytes: u64) -> String {
        tail(&self.console, bytes)
    }
}

/// The last `bytes` of `file`, from the first whole line in them.
pub fn tail(file: &Path, bytes: u64) -> String {
    let Ok(mut f) = File::open(file) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let from = len.saturating_sub(bytes);
    if f.seek(SeekFrom::Start(from)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).replace('\r', "");
    if from > 0 {
        text.split_once('\n').map(|(_, rest)| rest.to_owned()).unwrap_or_default()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tail_starts_at_a_whole_line() {
        let file = std::env::temp_dir().join(format!("zip-launcher-tail-{}", std::process::id()));
        std::fs::write(&file, "first line\r\nsecond line\nthird\n").unwrap();
        assert_eq!(tail(&file, 1000), "first line\nsecond line\nthird\n");
        assert_eq!(tail(&file, 15), "third\n");
        std::fs::remove_file(&file).unwrap();
        assert_eq!(tail(&file, 10), "");
    }
}
