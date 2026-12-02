//! One memory line a minute in every build, for sessions whose memory climbs
//! (a report: about +3 GB of commit in 54 minutes, frame rate 22 to 16).
//!
//! The breakdown of the memory line ([`crate::copystat`]) is in diagnostics
//! builds only, so a release log said nothing of what grew. This line takes
//! the counters the code keeps anyway (atomics and a few short locks, once a
//! minute, on a thread of its own) and prints them with how much each grew
//! since the first line, the biggest growth first: the holder that keeps
//! climbing over a long session is the one to bound.

use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(60);
const MB: u64 = 1 << 20;

/// Starts the thread once; later calls do nothing.
pub(crate) fn start() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("zip-memory-trend".into()).spawn(|| {
            let began = Instant::now();
            let mut first: Option<Vec<(&'static str, u64)>> = None;
            loop {
                std::thread::sleep(EVERY);
                let now = sample();
                let line = format_line(began.elapsed().as_secs() / 60, first.as_deref().unwrap_or(&now), &now);
                tracing::info!("{line}");
                first.get_or_insert(now);
            }
        });
        if let Err(why) = spawned {
            tracing::warn!(%why, "memory trend: no thread, no memory lines");
        }
    });
}

/// What holds memory now, in bytes (counts are the names ending in "#").
fn sample() -> Vec<(&'static str, u64)> {
    let mut out = Vec::with_capacity(36);
    if let Some((working, private, free, commit_left, ..)) = crate::host::ram_sample() {
        out.extend([
            ("private", private),
            ("in RAM", working),
            ("PC RAM free", free),
            ("PC commit left", commit_left),
        ]);
    }
    if let Some([budget, used, shared_budget, shared_used]) = crate::host::host().and_then(|h| h.video_memory()) {
        out.extend([
            ("card used", used),
            ("card budget", budget),
            ("shared used", shared_used),
            ("shared budget", shared_budget),
        ]);
    }
    let copies = crate::shadow::memory();
    let staged = crate::texture::memory();
    let [pool_textures_mb, pool_staging_mb] = crate::pool::memory();
    let kept = crate::pipeline::kept();
    let alive: Vec<u64> = crate::host::ALIVE.iter().map(|a| a.load(Relaxed)).collect();
    out.extend([
        ("title copies", copies[1]),
        ("title copies#", copies[0]),
        ("windows", copies[3]),
        ("snapshot buffers kept", copies[5]),
        ("texture staging", staged[1]),
        ("host textures", crate::resource::HOST_TEXTURES[1].load(Relaxed)),
        ("host textures#", crate::resource::HOST_TEXTURES[0].load(Relaxed)),
        ("texture blocks", pool_textures_mb * MB),
        ("texture blocks free", crate::pool::texture_room()),
        ("staging blocks", pool_staging_mb * MB),
        ("shader containers", kept[1]),
        ("translations", kept[3]),
        ("translations#", kept[2]),
        ("pipeline library file", kept[4]),
        ("list scratch", alive[2]),
        ("list upload buffers", alive[7]),
        ("host lists#", alive[0]),
    ]);
    out.extend(textures());
    out
}

/// Whether the card's memory is held by textures that could go: the host
/// copies of textures the title fills that are alive, how much of them
/// nothing asked for in 10 and in 60 seconds, and what the sweep
/// (`crate::resource::let_go_idle`) let go and what was made again since
/// the start. A card at its budget with many idle bytes and few let go has
/// copies something still holds (a list, a slot of the view heap); with few
/// idle bytes the scene needs what is there.
///
/// The idle bytes are a walk of the texture table under its lock (about a
/// millisecond for 18,000 textures), once a minute, on this thread.
fn textures() -> [(&'static str, u64); 10] {
    let kinds = |i: usize| crate::resource::KINDS[i].load(Relaxed);
    let stale = |i: usize| crate::resource::STALE_GONE[i].load(Relaxed);
    let [_, idle_10, idle_60] = crate::resource::idle_census();
    [
        ("title textures", kinds(1)),
        ("title textures#", kinds(0)),
        ("title textures idle 10 s", idle_10),
        ("title textures idle 60 s", idle_60),
        ("textures let go", kinds(3)),
        ("textures let go#", kinds(2)),
        ("textures made again", kinds(5)),
        ("textures made again#", kinds(4)),
        ("textures let go as their memory went", stale(1)),
        ("textures let go as their memory went#", stale(0)),
    ]
}

/// The line: every value now, then what grew since the first sample, the
/// most first (budgets and free memory are left out of the growth: they
/// move the other way or are not ours).
fn format_line(minutes: u64, first: &[(&'static str, u64)], now: &[(&'static str, u64)]) -> String {
    let show = |name: &str, v: u64| {
        if let Some(name) = name.strip_suffix('#') { format!("{name} {v}") } else { format!("{name} {} MB", v / MB) }
    };
    let values: Vec<String> = now.iter().map(|&(name, v)| show(name, v)).collect();
    let mut grown: Vec<(&str, i64)> = now
        .iter()
        .filter(|(name, _)| !name.ends_with('#') && !name.contains("budget") && !name.starts_with("PC "))
        .filter_map(|&(name, v)| {
            let was = first.iter().find(|(n, _)| *n == name)?.1;
            let delta = v as i64 - was as i64;
            (delta.unsigned_abs() >= 16 * MB).then_some((name, delta))
        })
        .collect();
    grown.sort_by_key(|&(_, delta)| std::cmp::Reverse(delta));
    let grown: Vec<String> = grown.iter().map(|(name, delta)| format!("{name} {:+} MB", delta / MB as i64)).collect();
    format!(
        "memory trend, minute {minutes}: {}; since the first line: {}",
        values.join(", "),
        if grown.is_empty() { "nothing moved 16 MB or more".into() } else { grown.join(", ") }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_puts_the_biggest_growth_first_and_leaves_budgets_out() {
        let first = [("private", 6000 * MB), ("translations", 300 * MB), ("card budget", 15000 * MB), ("title copies#", 10)];
        let now = [("private", 9000 * MB), ("translations", 900 * MB), ("card budget", 14000 * MB), ("title copies#", 40)];
        let line = format_line(54, &first, &now);
        assert!(line.starts_with("memory trend, minute 54: private 9000 MB, translations 900 MB, card budget 14000 MB, title copies 40;"), "{line}");
        assert!(line.ends_with("since the first line: private +3000 MB, translations +600 MB"), "{line}");
    }

    #[test]
    fn small_moves_are_not_growth() {
        let first = [("private", 6000 * MB)];
        let now = [("private", 6010 * MB)];
        assert!(format_line(1, &first, &now).ends_with("nothing moved 16 MB or more"));
    }
}
