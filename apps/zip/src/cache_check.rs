//! `zip cache-check`: whether the cache is whole, and whether every shader
//! of the game is in it, so that a run translates nothing while it plays.
//!
//! What can be damaged is the shader cache: its entries are written and
//! renamed without a flush, so a PC that lost power can leave one empty or
//! cut short. A run that meets such an entry removes it and translates the
//! shader again, at the draw that wanted it. Here every entry is read as a
//! run reads it (`zip_gpu::shader_cache::entry`), and with `--repair` the
//! ones that do not read are removed now. The other folders mend themselves:
//! the prepared image is compared with what it should be at every run, the
//! host refuses a pipeline library that is not its own, and the pipeline
//! lists cut a torn end off. Of those only what is left over is looked for:
//! staging files nobody finished, and empty files.
//!
//! Entries are read once: the time of the last check is kept
//! ([`CHECKED`]), and a later one reads only what was written since
//! (`--all`: every entry again).
//!
//! `zip shaders` leaves a note ([`WARMED`]) when it has been through all it
//! was given: what set of translations it made ([`translation`]) and for
//! which folders. The cache is "warmed" for a game while that note stands,
//! names the same set as this host and these settings ask for, covers the
//! game's folder, and no entry was found unreadable.
//!
//! The answer is `name=value` lines on stdout, for the launcher.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;

/// The note of a finished `zip shaders`, in the shaders' folder.
pub const WARMED: &str = "warmed.txt";
/// When the entries were last read, in the shaders' folder: seconds since
/// 1970.
const CHECKED: &str = "checked.txt";
/// A staging file younger than this may be one a `zip` is writing now.
const LEFT_OVER_AFTER: Duration = Duration::from_secs(3600);
/// Entries written this long before the last check are read again: file
/// times are coarse, and a check and a write may have overlapped.
const MARGIN: u64 = 5;

/// What tells this host's set of translations from another, or "none"
/// without a host: a note of that never matches.
fn translation() -> String {
    zip_hle::modules::d3d12x::shader_translation_id().unwrap_or_else(|| "none".to_owned())
}

/// `path` as the system names it, where it exists (two spellings of one
/// folder compare equal).
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// `zip shaders` begins: what it leaves half done is not warmed.
pub fn unmark(shaders: &Path) {
    let _ = std::fs::remove_file(shaders.join(WARMED));
}

/// `zip shaders` went through every file under `roots`.
pub fn mark(shaders: &Path, roots: &[PathBuf], translated: usize, failed: usize) -> std::io::Result<()> {
    std::fs::write(shaders.join(WARMED), note(&translation(), roots, translated, failed))
}

fn note(translation: &str, roots: &[PathBuf], translated: usize, failed: usize) -> String {
    let mut text = format!("translation={translation}\nshaders={translated}\nfailed={failed}\n");
    for root in roots {
        text += &format!("root={}\n", canonical(root).display());
    }
    text
}

/// Why the cache is not warmed for a game, or that it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Warmed {
    Yes,
    /// `zip shaders` never finished here (or the cache was cleared).
    Never,
    /// The note is of another set of translations: the translator, its
    /// settings or the card changed.
    Translator,
    /// The note is of other folders than the game's.
    Game,
    /// Entries were found unreadable: those shaders are gone.
    Damaged,
}

impl Warmed {
    fn word(self) -> &'static str {
        match self {
            Warmed::Yes => "yes",
            Warmed::Never => "never",
            Warmed::Translator => "translator",
            Warmed::Game => "game",
            Warmed::Damaged => "damaged",
        }
    }
}

fn warmed(note: Option<&str>, translation: &str, game: Option<&Path>, unreadable: usize) -> Warmed {
    let Some(note) = note else { return Warmed::Never };
    let values = |name: &str| {
        let key = format!("{name}=");
        note.lines().filter_map(move |l| l.strip_prefix(&key).map(str::to_owned)).collect::<Vec<_>>()
    };
    if values("translation").first().map(String::as_str) != Some(translation) {
        return Warmed::Translator;
    }
    if let Some(game) = game {
        let game = canonical(game);
        if !values("root").iter().any(|root| game.starts_with(root)) {
            return Warmed::Game;
        }
    }
    if unreadable > 0 { Warmed::Damaged } else { Warmed::Yes }
}

/// What a look through the shaders' folder found.
#[derive(Debug, Default, PartialEq, Eq)]
struct Shaders {
    /// Entries in all, and those read this time.
    entries: usize,
    read: usize,
    unreadable: Vec<PathBuf>,
    /// Of those read, made by an earlier build of the translator.
    earlier: usize,
    /// Staging files nobody finished.
    left_over: Vec<PathBuf>,
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Whether a file last written at `modified` is a staging file given up.
fn given_up(modified: Option<SystemTime>, now: SystemTime) -> bool {
    modified.is_none_or(|m| now.duration_since(m).is_ok_and(|age| age >= LEFT_OVER_AFTER))
}

/// Looks through the shader cache in `dir` (`<two hex digits>/<the rest>`,
/// `zip_pipeline::Cache`): entries written at or after `since` are read and
/// `usable` says whether a run reads them (and whether this build made
/// them), on `threads` threads.
fn look(
    dir: &Path,
    since: u64,
    now: SystemTime,
    threads: usize,
    usable: impl Fn(&[u8]) -> Option<bool> + Sync,
) -> Shaders {
    let mut found = Shaders::default();
    let mut to_read = Vec::new();
    let folders = std::fs::read_dir(dir).into_iter().flatten().flatten();
    for folder in folders.filter(|f| f.file_type().is_ok_and(|t| t.is_dir())) {
        for file in std::fs::read_dir(folder.path()).into_iter().flatten().flatten() {
            let modified = file.metadata().ok().and_then(|m| m.modified().ok());
            if file.file_name().to_string_lossy().starts_with(".tmp-") {
                if given_up(modified, now) {
                    found.left_over.push(file.path());
                }
                continue;
            }
            found.entries += 1;
            if modified.is_none_or(|m| seconds(m) + MARGIN >= since) {
                to_read.push(file.path());
            }
        }
    }
    found.read = to_read.len();
    let next = AtomicUsize::new(0);
    let (earlier, unreadable) = (AtomicUsize::new(0), std::sync::Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..threads.clamp(1, to_read.len().max(1)) {
            s.spawn(|| {
                while let Some(path) = to_read.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match std::fs::read(path).ok().and_then(|bytes| usable(&bytes)) {
                        Some(true) => {}
                        Some(false) => {
                            earlier.fetch_add(1, Ordering::Relaxed);
                        }
                        None => unreadable.lock().unwrap_or_else(|e| e.into_inner()).push(path.clone()),
                    }
                }
            });
        }
    });
    found.earlier = earlier.into_inner();
    found.unreadable = unreadable.into_inner().unwrap_or_else(|e| e.into_inner());
    found.unreadable.sort();
    found
}

/// Staging files nobody finished and empty files in a folder of the cache
/// that mends itself (`images`, `pipelines`): the first are `.<name>.tmp`
/// (`zip_loader`'s publishing) and the pipeline library's `.next`; the
/// second the images and the binary files, which are never empty when whole.
fn strays(dir: &Path, now: SystemTime) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut left_over, mut empty) = (Vec::new(), Vec::new());
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(meta) = file.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let name = file.file_name().to_string_lossy().into_owned();
        if name.ends_with(".tmp") || name.ends_with(".next") {
            if given_up(meta.modified().ok(), now) {
                left_over.push(file.path());
            }
        } else if meta.len() == 0 && (name.ends_with(".bin") || name.ends_with(".dll")) {
            // (A list of text may well be empty: `warm` makes them so.)
            empty.push(file.path());
        }
    }
    (left_over, empty)
}

/// Removes `files`; how many went.
fn remove(files: &[PathBuf]) -> usize {
    files.iter().filter(|f| std::fs::remove_file(f).is_ok()).count()
}

pub fn run(game: Option<PathBuf>, repair: bool, all: bool) -> Result<()> {
    let cfg = zip_core::Config::load()?;
    let shaders_dir = cfg.cache_subdir("shaders")?;
    let now = SystemTime::now();
    let since = if all {
        0
    } else {
        std::fs::read_to_string(shaders_dir.join(CHECKED)).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0)
    };
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let found = look(&shaders_dir, since, now, threads, zip_hle::modules::d3d12x::shader_cache_entry);
    let (mut left_over, mut empty) = (found.left_over.clone(), Vec::new());
    for folder in ["images", "pipelines"] {
        let (l, e) = strays(&cfg.cache_dir.join(folder), now);
        left_over.extend(l);
        empty.extend(e);
    }
    let note = std::fs::read_to_string(shaders_dir.join(WARMED)).ok();
    let translation = translation();
    let state = warmed(note.as_deref(), &translation, game.as_deref(), found.unreadable.len());

    let mut removed = 0;
    if repair {
        removed = remove(&found.unreadable) + remove(&left_over) + remove(&empty);
        // The shaders removed are not in the cache any more: `zip shaders`
        // has to go through the game again.
        if !found.unreadable.is_empty() {
            unmark(&shaders_dir);
        }
    }
    // (Entries left unreadable are read again next time.)
    if repair || found.unreadable.is_empty() {
        let _ = std::fs::write(shaders_dir.join(CHECKED), seconds(now).to_string());
    }

    println!("cache={}", cfg.cache_dir.display());
    println!("note={}", shaders_dir.join(WARMED).display());
    println!("translation={translation}");
    println!("shaders.entries={}", found.entries);
    println!("shaders.read={}", found.read);
    println!("shaders.unreadable={}", found.unreadable.len());
    println!("shaders.earlier_build={}", found.earlier);
    println!("left_over={}", left_over.len());
    println!("empty={}", empty.len());
    println!("removed={removed}");
    // (Before `warmed`, the line the launcher takes the answer by.)
    if let Some((name, mapped)) = zip_hle::modules::d3d12x::card_mapped_memory() {
        println!("card={name}");
        println!("card.mapped={}", if mapped { "yes" } else { "no" });
    }
    println!("warmed={}", state.word());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cache of four entries, one of them cut short, and two staging
    /// files, one of them old.
    fn cache(now: SystemTime) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (folder, name, bytes) in [
            ("ab", "one", &b"good"[..]),
            ("ab", "two", b"old build"),
            ("cd", "three", b""),
            ("cd", "four", b"good"),
            ("cd", ".tmp-1-0", b"half"),
            ("cd", ".tmp-1-1", b"half"),
        ] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
            std::fs::write(dir.path().join(folder).join(name), bytes).unwrap();
        }
        // (Not an entry: the notes lie beside the folders.)
        std::fs::write(dir.path().join(WARMED), "translation=a\n").unwrap();
        let old = std::fs::File::options().write(true).open(dir.path().join("cd").join(".tmp-1-0")).unwrap();
        old.set_modified(now - LEFT_OVER_AFTER - Duration::from_secs(1)).unwrap();
        dir
    }

    fn usable(bytes: &[u8]) -> Option<bool> {
        match bytes {
            b"good" => Some(true),
            b"old build" => Some(false),
            _ => None,
        }
    }

    #[test]
    fn unreadable_entries_and_old_staging_files_are_found() {
        let now = SystemTime::now();
        let dir = cache(now);
        let found = look(dir.path(), 0, now, 3, usable);
        assert_eq!((found.entries, found.read, found.earlier), (4, 4, 1));
        assert_eq!(found.unreadable, [dir.path().join("cd").join("three")]);
        assert_eq!(found.left_over, [dir.path().join("cd").join(".tmp-1-0")], "the young one may be being written");
        assert_eq!(remove(&found.unreadable) + remove(&found.left_over), 2);
        let again = look(dir.path(), 0, now, 3, usable);
        assert_eq!((again.entries, again.unreadable.len(), again.left_over.len()), (3, 0, 0));
    }

    #[test]
    fn only_entries_written_since_the_last_check_are_read() {
        let now = SystemTime::now();
        let dir = cache(now);
        let long_ago = now - Duration::from_secs(86_400);
        for (folder, name) in [("ab", "one"), ("cd", "three")] {
            let file = std::fs::File::options().write(true).open(dir.path().join(folder).join(name)).unwrap();
            file.set_modified(long_ago).unwrap();
        }
        let found = look(dir.path(), seconds(now) - 60, now, 1, usable);
        assert_eq!((found.entries, found.read), (4, 2));
        assert!(found.unreadable.is_empty(), "the cut one was read at the check before");
        assert_eq!(look(dir.path(), 0, now, 1, usable).unreadable.len(), 1, "--all reads it again");
    }

    #[test]
    fn the_cache_is_warmed_for_the_set_and_the_folder_the_note_names() {
        let games = tempfile::tempdir().unwrap();
        let (game, other) = (games.path().join("game"), games.path().join("other"));
        std::fs::create_dir_all(game.join("data")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let note = note("abc", std::slice::from_ref(&game), 100, 2);
        assert!(note.starts_with("translation=abc\nshaders=100\nfailed=2\nroot="), "{note}");
        assert_eq!(warmed(None, "abc", Some(&game), 0), Warmed::Never);
        assert_eq!(warmed(Some(&note), "abc", Some(&game), 0), Warmed::Yes);
        assert_eq!(warmed(Some(&note), "abc", Some(&game.join("data")), 0), Warmed::Yes, "a folder inside it");
        assert_eq!(warmed(Some(&note), "abc", None, 0), Warmed::Yes);
        assert_eq!(warmed(Some(&note), "abd", Some(&game), 0), Warmed::Translator);
        assert_eq!(warmed(Some(&note), "abc", Some(&other), 0), Warmed::Game);
        assert_eq!(warmed(Some(&note), "abc", Some(&game), 1), Warmed::Damaged);
        assert_eq!(warmed(Some("shaders=1\n"), "abc", Some(&game), 0), Warmed::Translator, "a note cut short");
    }

    #[test]
    fn staging_and_empty_files_of_the_other_folders_are_found() {
        let now = SystemTime::now();
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            ("zip-image-1.dll", &b"image"[..]),
            (".zip-image-1.dll.7.0.tmp", b"half"),
            ("host-pipelines.next", b"half"),
            ("slow-pipelines.txt", b""),
            ("known-shaders.bin", b""),
        ] {
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        assert_eq!(strays(dir.path(), now), (vec![], vec![dir.path().join("known-shaders.bin")]), "an empty list is whole");
        let (mut left_over, empty) = strays(dir.path(), now + LEFT_OVER_AFTER + Duration::from_secs(60));
        left_over.sort();
        assert_eq!(left_over, [dir.path().join(".zip-image-1.dll.7.0.tmp"), dir.path().join("host-pipelines.next")]);
        assert_eq!(empty.len(), 1);
        assert_eq!(strays(&dir.path().join("missing"), now), (vec![], vec![]));
    }
}
