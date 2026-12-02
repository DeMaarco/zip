//! A run's log sent to the project when the run ends, for those who asked
//! for it in the window ("Enviar el log al terminar la partida"; off until
//! then).
//!
//! The launcher does not follow the title's process: the run's console is
//! given `zip ... & zip-launcher --send-log`, so the log goes when `zip`
//! ends, however it ended, with the window open or not. A console closed
//! with the title running sends nothing: the next start sends the log of
//! the run before, once it has its place ([`crate::keep_last_log`]). What
//! was sent is noted beside the logs ([`SENT`]), so no log goes twice.
//!
//! Before it leaves, the log loses the paths that say who plays: the
//! user's folder, the game's and the project's ([`scrub`]). It is then
//! compressed; one that is still too large for the receiving function is
//! not sent. With it go the launcher's version and a random number made
//! here once ([`new_install_id`]), which tells one machine's runs from
//! another's and nothing else.
//!
//! Where it goes is [`INTAKE_URL`], in the source: who plays builds the
//! launcher from this repository, so an address given only to one build
//! would reach nobody. A fork that keeps it sends its users' logs to this
//! project: a fork changes it, or empties it, and then there is no such
//! option and nothing is sent.

use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

/// The receiving function's address (the project's `zip-logs` function:
/// it takes uploads only, into a private store); empty: none.
const INTAKE_URL: &str = "https://zip-logs-diegos-projects-530641f9.vercel.app/api/logs";
/// The file beside the logs that names the logs sent.
const SENT: &str = "sent.txt";
/// Logs remembered as sent: more than the launcher keeps.
const SENT_KEPT: usize = 32;
/// The most of a log that is read: its start (what the machine is) and its
/// end (how the run went), with the middle left out.
const MOST_TEXT: usize = 24 << 20;
const HEAD_TEXT: usize = 4 << 20;
/// The most the receiving function takes, compressed.
const MOST_SENT: usize = 4_000_000;

/// Where logs go, if this build has such a place.
pub(crate) fn endpoint() -> Option<&'static str> {
    INTAKE_URL.starts_with("https://").then_some(INTAKE_URL)
}

/// The argument that makes the launcher send the run's log and end.
pub(crate) const SEND_ARG: &str = "--send-log";

/// A random number for this installation, as 32 hex digits. (The standard
/// library's hasher is keyed by the system's random numbers.)
pub(crate) fn new_install_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let part = || {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_nanos()));
        hasher.finish()
    };
    format!("{:016x}{:016x}", part(), part())
}

/// Whether `id` is one of ours.
pub(crate) fn is_install_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `text` with each of `places` (a path, and what stands for it) taken out,
/// whatever its case and however its separators are written (`\`, `\\` as
/// a quoted string prints them, `/`); the longest path first, so a folder
/// inside another is named by its own stand-in.
pub(crate) fn scrub(text: &str, places: &[(String, &str)]) -> String {
    let mut needles: Vec<(String, &str)> = Vec::new();
    for (path, stand_in) in places {
        let path = path.trim_end_matches(['\\', '/']);
        // (Not a drive alone, nor nothing: that would take out every path.)
        if path.len() < 4 {
            continue;
        }
        let plain = path.replace('/', "\\");
        for form in [plain.replace('\\', "\\\\"), plain.replace('\\', "/"), plain] {
            let form = form.to_ascii_lowercase();
            if !needles.iter().any(|(n, _)| *n == form) {
                needles.push((form, stand_in));
            }
        }
    }
    needles.sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
    let mut out = text.to_owned();
    for (needle, stand_in) in needles {
        // (ASCII lower case keeps every byte's place.)
        let lower = out.to_ascii_lowercase();
        let mut next = String::with_capacity(out.len());
        let mut from = 0;
        while let Some(found) = lower[from..].find(&needle) {
            let at = from + found;
            next.push_str(&out[from..at]);
            next.push_str(stand_in);
            from = at + needle.len();
        }
        next.push_str(&out[from..]);
        out = next;
    }
    out
}

/// A log's bytes as text, its middle left out past [`MOST_TEXT`].
fn text_of(bytes: &[u8]) -> String {
    if bytes.len() <= MOST_TEXT {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let tail = bytes.len() - (MOST_TEXT - HEAD_TEXT);
    format!(
        "{}\n[... {} bytes left out by the launcher ...]\n{}",
        String::from_utf8_lossy(&bytes[..HEAD_TEXT]),
        tail - HEAD_TEXT,
        String::from_utf8_lossy(&bytes[tail..])
    )
}

fn gzip(text: &str) -> std::io::Result<Vec<u8>> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(text.as_bytes())?;
    encoder.finish()
}

/// What tells a log from another: its size and when it was last written.
/// Moving it to its place among the kept ones changes neither.
fn mark(log: &Path) -> Option<String> {
    let meta = std::fs::metadata(log).ok()?;
    let written = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    (meta.len() > 0).then(|| format!("{}-{}", meta.len(), written.as_millis()))
}

fn was_sent(logs: &Path, mark: &str) -> bool {
    std::fs::read_to_string(logs.join(SENT)).is_ok_and(|sent| sent.lines().any(|line| line == mark))
}

fn note_sent(logs: &Path, mark: &str) {
    let sent = std::fs::read_to_string(logs.join(SENT)).unwrap_or_default();
    let mut lines: Vec<&str> = sent.lines().collect();
    lines.push(mark);
    let from = lines.len().saturating_sub(SENT_KEPT);
    let _ = std::fs::write(logs.join(SENT), lines[from..].join("\n") + "\n");
}

/// What is sent of the log at `log`: scrubbed and compressed; `None` if it
/// is still too large.
fn prepared(log: &Path, places: &[(String, &str)]) -> std::io::Result<Option<Vec<u8>>> {
    let text = scrub(&text_of(&std::fs::read(log)?), places);
    let packed = gzip(&text)?;
    Ok((packed.len() <= MOST_SENT).then_some(packed))
}

/// Sends the log at `log`, in the folder `logs`, unless it went already.
/// `Ok(true)`: sent now.
pub(crate) fn send_once(logs: &Path, log: &Path, install: &str, places: &[(String, &str)]) -> anyhow::Result<bool> {
    let Some(url) = endpoint() else {
        return Ok(false);
    };
    let Some(mark) = mark(log) else {
        return Ok(false);
    };
    if !is_install_id(install) || was_sent(logs, &mark) {
        return Ok(false);
    }
    let Some(packed) = prepared(log, places)? else {
        // (Not tried again at every start.)
        note_sent(logs, &mark);
        anyhow::bail!("the log is too large to send");
    };
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).build().new_agent();
    agent
        .post(url)
        .header("content-type", "application/gzip")
        .header("x-zip-version", env!("CARGO_PKG_VERSION"))
        .header("x-zip-install", install)
        .send(&packed[..])?;
    note_sent(logs, &mark);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> Vec<(String, &'static str)> {
        vec![
            (r"C:\Users\Ana".to_owned(), "~"),
            (r"C:\Users\Ana\Documents\Juego".to_owned(), "<juego>"),
            (r"D:\zip\".to_owned(), "<zip>"),
        ]
    }

    #[test]
    fn paths_that_name_the_player_are_taken_out_however_they_are_written() {
        let log = "root=C:\\Users\\Ana\\Documents\\Juego\\x.exe hides=false\n\
                   dir=c:\\users\\ana\\AppData\\Local\\zip\\data\n\
                   quoted=\"C:\\\\Users\\\\Ana\\\\Desktop\" slashes=C:/Users/Ana/Desktop\n\
                   image=D:\\zip\\cache\\images\\a.dll adapter=\"AMD Radeon\"\n";
        let out = scrub(log, &places());
        assert!(!out.to_ascii_lowercase().contains("ana"), "{out}");
        assert!(out.contains("root=<juego>\\x.exe hides=false"), "{out}");
        assert!(out.contains("dir=~\\AppData\\Local\\zip\\data"), "{out}");
        assert!(out.contains("quoted=\"~\\\\Desktop\" slashes=~/Desktop"), "{out}");
        assert!(out.contains("image=<zip>\\cache\\images\\a.dll adapter=\"AMD Radeon\""), "{out}");
    }

    #[test]
    fn a_place_too_short_to_be_a_folder_takes_nothing_out() {
        let log = "at=C:\\Windows x=1";
        assert_eq!(scrub(log, &[("C:\\".to_owned(), "~"), (String::new(), "~")]), log);
    }

    #[test]
    fn a_long_log_keeps_its_start_and_its_end() {
        let mut bytes = b"first line\n".to_vec();
        bytes.resize(MOST_TEXT + 1000, b'x');
        bytes.extend_from_slice(b"\nlast line\n");
        let text = text_of(&bytes);
        assert!(text.starts_with("first line\n"));
        assert!(text.ends_with("\nlast line\n"));
        assert!(text.contains("bytes left out by the launcher"));
        assert!(text.len() < MOST_TEXT + 200);
    }

    #[test]
    fn an_installation_s_number_is_32_hex_digits_and_not_the_same_twice() {
        let (a, b) = (new_install_id(), new_install_id());
        assert!(is_install_id(&a) && is_install_id(&b), "{a} {b}");
        assert_ne!(a, b);
        assert!(!is_install_id(""));
        assert!(!is_install_id(&a.to_uppercase().replace(|c: char| c.is_ascii_digit(), "G")));
    }

    #[test]
    fn a_log_is_marked_as_sent_once_and_old_marks_go() {
        let dir = std::env::temp_dir().join(format!("zip-launcher-sent-{}", new_install_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("run.log");
        assert_eq!(mark(&log), None, "no log");
        std::fs::write(&log, "").unwrap();
        assert_eq!(mark(&log), None, "an empty one");
        std::fs::write(&log, "a run").unwrap();
        let first = mark(&log).unwrap();
        assert!(!was_sent(&dir, &first));
        note_sent(&dir, &first);
        assert!(was_sent(&dir, &first));
        // Moved to its place among the kept ones, it is the same log.
        let kept = dir.join("run.prev.log");
        std::fs::rename(&log, &kept).unwrap();
        assert_eq!(mark(&kept).unwrap(), first);
        for n in 0..SENT_KEPT {
            note_sent(&dir, &format!("other-{n}"));
        }
        assert!(!was_sent(&dir, &first));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `cargo test -p zip-launcher -- --ignored a_log_reaches`: one small
    /// log sent to the receiving function, under the installation number
    /// of all zeros, and not a second time.
    #[test]
    #[ignore = "sends a test log to the project's receiving function over the network"]
    fn a_log_reaches_the_receiving_function_once() {
        let dir = std::env::temp_dir().join(format!("zip-launcher-net-{}", new_install_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("run.log");
        std::fs::write(&log, "zip-launcher's own test: not a run's log. dir=C:\\Users\\Ana\\x\n").unwrap();
        let install = "0".repeat(32);
        assert!(send_once(&dir, &log, &install, &places()).unwrap(), "sent");
        assert!(!send_once(&dir, &log, &install, &places()).unwrap(), "not again");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_is_sent_is_the_scrubbed_log_compressed() {
        use std::io::Read as _;
        let dir = std::env::temp_dir().join(format!("zip-launcher-packed-{}", new_install_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("run.log");
        std::fs::write(&log, "dir=C:\\Users\\Ana\\x\n").unwrap();
        let packed = prepared(&log, &places()).unwrap().unwrap();
        assert_eq!(packed[..2], [0x1f, 0x8b]);
        let mut text = String::new();
        flate2::read::GzDecoder::new(&packed[..]).read_to_string(&mut text).unwrap();
        assert_eq!(text, "dir=~\\x\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
