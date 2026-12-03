//! One tracing setup for every binary.
//!
//! Filter with `ZIP_LOG` (falls back to `RUST_LOG`), e.g.
//! `ZIP_LOG=zip_loader=trace,info`. Debug and trace output exist
//! only in builds with the `diagnostics` feature; a plain release build
//! logs info and above whatever the filter asks for.
//!
//! Set `ZIP_LOG_FILE=/path/to/run.log` to mirror all log lines to a file
//! in addition to stderr (ANSI escapes disabled so the saved log is plain text).
//! The file is opened for appending, so crash reports written by another
//! handle (`zip_loader::log_crashes_to`, pointed at the same file) land
//! between the lines whole: a run is one file.
//!
//! `ZIP_LOG_SHARED=1` says this process's stdout and stderr already go to
//! that file (the launcher starts `zip` so): it is then not emptied here
//! (what was printed before this ran stays) and the lines are not written to
//! stderr a second time.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The most verbose level this build can log.
const CAP: LevelFilter = if cfg!(feature = "diagnostics") {
    LevelFilter::TRACE
} else {
    LevelFilter::INFO
};

#[derive(Clone)]
struct TeeMakeWriter {
    file: Arc<Mutex<File>>,
    /// Also to stderr (not when stderr is the file itself).
    echo: bool,
}

struct TeeWriter {
    stderr: Option<io::Stderr>,
    file: Arc<Mutex<File>>,
}

impl<'a> MakeWriter<'a> for TeeMakeWriter {
    type Writer = TeeWriter;

    fn make_writer(&'a self) -> Self::Writer {
        TeeWriter {
            stderr: self.echo.then(io::stderr),
            file: Arc::clone(&self.file),
        }
    }
}

impl Write for TeeWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(stderr) = self.stderr.as_mut() {
            let _ = stderr.write_all(buf);
        }
        if let Ok(mut f) = self.file.lock() {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(stderr) = self.stderr.as_mut() {
            let _ = stderr.flush();
        }
        if let Ok(mut f) = self.file.lock() {
            let _ = f.flush();
        }
        Ok(())
    }
}

/// The log file for appending; emptied first when `fresh`.
fn open_log_file(path: &Path, fresh: bool) -> io::Result<File> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    if fresh {
        File::create(path)?;
    }
    OpenOptions::new().create(true).append(true).open(path)
}

/// Whether stdout and stderr already go to the log file (`ZIP_LOG_SHARED=1`).
pub fn shared() -> bool {
    std::env::var_os("ZIP_LOG_SHARED").is_some_and(|v| v == "1")
}

/// The run's settings as the environment gives them: every `ZIP_` variable
/// (and `RUST_LOG`), sorted, `name=value` separated by spaces; values with
/// spaces are quoted. (`zip` writes it as the log's second line.)
pub fn settings_line() -> String {
    let mut vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.to_string_lossy().into_owned())))
        .filter(|(k, _)| k.starts_with("ZIP_") || k == "RUST_LOG")
        .collect();
    vars.sort();
    vars.iter()
        .map(|(k, v)| if v.contains(' ') || v.is_empty() { format!("{k}=\"{v}\"") } else { format!("{k}={v}") })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn init(default_level: &str) {
    let filter = std::env::var("ZIP_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .ok()
        .and_then(|v| EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| EnvFilter::new(default_level));

    let shared = shared();
    let log_file = std::env::var_os("ZIP_LOG_FILE")
        .filter(|v| !v.is_empty())
        .and_then(|p| open_log_file(Path::new(&p), !shared).ok());

    if let Some(file) = log_file {
        let tee = TeeMakeWriter {
            file: Arc::new(Mutex::new(file)),
            echo: !shared,
        };
        let _ = tracing_subscriber::registry()
            .with(CAP)
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(true)
                    .with_ansi(false)
                    .with_writer(tee),
            )
            .try_init();
    } else {
        let _ = tracing_subscriber::registry()
            .with(CAP)
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_target(true)
                    .with_writer(io::stderr),
            )
            .try_init();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_log_file_creates_parent_dirs_and_truncates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("logs").join("run.log");

        {
            let mut f = open_log_file(&path, true).unwrap();
            f.write_all(b"first run\n").unwrap();
        }
        {
            let mut f = open_log_file(&path, true).unwrap();
            f.write_all(b"second run\n").unwrap();
        }

        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "second run\n");
    }

    #[test]
    fn a_shared_log_file_keeps_what_was_there_and_two_handles_append() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.log");
        std::fs::write(&path, "printed before\n").unwrap();
        let mut ours = open_log_file(&path, false).unwrap();
        let mut crash = OpenOptions::new().append(true).open(&path).unwrap();
        ours.write_all(b"line one\n").unwrap();
        crash.write_all(b"crash report\n").unwrap();
        ours.write_all(b"line two\n").unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "printed before\nline one\ncrash report\nline two\n");
    }

    #[test]
    fn tee_writer_mirrors_output_to_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tee.log");
        let file = open_log_file(&path, true).unwrap();
        let make = TeeMakeWriter {
            file: Arc::new(Mutex::new(file)),
            echo: true,
        };

        let mut writer = make.make_writer();
        writer.write_all(b"hello log\n").unwrap();
        writer.flush().unwrap();

        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "hello log\n");
    }
}
