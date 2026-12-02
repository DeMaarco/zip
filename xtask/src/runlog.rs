//! `cargo xtask log [run.log]`: what a run's log says, in a few lines.
//!
//! A log of a play session runs to tens of thousands of lines; what is
//! looked at after one is always the same: the frame rate while playing,
//! the card's memory, what was dropped and why, the pipelines the title
//! went without, and the warnings. Every figure comes from lines `zip`
//! writes at info level and above (the launcher's default).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};

/// Frame-rate lines with fewer draws are loading screens and menus, not
/// play.
const PLAY_DRAWS: f64 = 100.0;
/// The hash of the face mesh relocation program (lip sync, wrapped
/// submeshes). Without its pipeline no face is placed; with it, faces may
/// still be wrong (it ran before the d16 table view fix too).
const FACES: &str = "02384a60fda6f2d0";

pub fn run(path: &Path) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    print!("{}", summary(&text));
    // Beside the log, as `zip` names it (`run.log`: `run-crashes.log`); with
    // `.txt` after it too, as a log sent on often comes.
    let stem = path.file_name().map_or_else(|| "run".into(), |n| n.to_string_lossy().into_owned());
    let stem = stem.split('.').next().unwrap_or("run");
    for name in [format!("{stem}-crashes.log"), format!("{stem}-crashes.log.txt")] {
        let file = path.with_file_name(name);
        if let Ok(reports) = std::fs::read_to_string(&file)
            && !reports.trim().is_empty()
        {
            print!("{}", crashes(&reports, session(&text)));
            println!("  ({})", file.display());
            break;
        }
    }
    Ok(())
}

/// Seconds since 1970 of a line's timestamp (UTC, as `zip` writes it).
pub(crate) fn unix(line: &str) -> Option<f64> {
    let mut date = line.get(..10)?.split('-');
    let mut part = || date.next()?.parse::<i64>().ok();
    let (y, m, d) = (part()?, part()?, part()?);
    // Days since 1970-01-01, by the count of the years from March.
    let y = if m <= 2 { y - 1 } else { y };
    let (era, of_era) = (y.div_euclid(400), y.rem_euclid(400));
    let of_year = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    Some(days as f64 * 86_400.0 + seconds(line)?)
}

/// When a log's session began and ended (seconds since 1970).
fn session(text: &str) -> Option<(f64, f64)> {
    let mut times = text.lines().filter_map(unix);
    let first = times.next()?;
    Some((first, times.next_back().unwrap_or(first)))
}

/// A span of time in the unit it reads best in.
fn span(seconds: f64) -> String {
    match seconds {
        s if s < 120.0 => format!("{s:.0} s"),
        s if s < 7200.0 => format!("{:.0} min", s / 60.0),
        s if s < 172_800.0 => format!("{:.0} h", s / 3600.0),
        s => format!("{:.0} days", s / 86_400.0),
    }
}

/// What the crash reports beside a log say of its session.
///
/// `zip` adds reports to their file and never empties it, while it empties
/// the log at every start: a title that crashed and was started again leaves
/// its reports beside the log of the run after, which ended well. Each
/// report is placed by its time (`unix time N, process P`, then the report)
/// against the log's first and last lines.
fn crashes(reports: &str, session: Option<(f64, f64)>) -> String {
    // A report comes after its log's last line: a title that hangs before
    // it falls is still that session's.
    const EARLY: f64 = 5.0;
    const LATE: f64 = 300.0;
    let mut out = String::new();
    let mut lines = reports.lines();
    let mut all: Vec<(f64, &str)> = Vec::new();
    while let Some(line) = lines.next() {
        let time = line
            .strip_prefix("unix time ")
            .and_then(|rest| rest.split(',').next()?.trim().parse::<f64>().ok());
        if let Some(time) = time {
            all.push((time, lines.next().unwrap_or("").trim()));
        }
    }
    let unhandled = |of: &[&(f64, &str)]| of.iter().filter(|r| r.1.contains("unhandled exception")).count();
    let Some((began, ended)) = session else {
        let every: Vec<&(f64, &str)> = all.iter().collect();
        let _ = writeln!(
            out,
            "crash reports: {} ({} unhandled); the log has no times to tell whether they are this session's",
            all.len(),
            unhandled(&every)
        );
        return out;
    };
    let before: Vec<&(f64, &str)> = all.iter().filter(|r| r.0 < began - EARLY).collect();
    let after = all.iter().filter(|r| r.0 > ended + LATE).count();
    let mine: Vec<&(f64, &str)> = all.iter().filter(|r| r.0 >= began - EARLY && r.0 <= ended + LATE).collect();
    let _ = write!(
        out,
        "crash reports: {} of this session ({} unhandled)",
        mine.len(),
        unhandled(&mine)
    );
    if let Some(last) = before.iter().map(|r| r.0).reduce(f64::max) {
        let _ = write!(
            out,
            "; {} of runs before it ({} unhandled), the last {} before this log begins (that run's log is run.prev.log if the launcher started both)",
            before.len(),
            unhandled(&before),
            span(began - last)
        );
    }
    if after > 0 {
        let _ = write!(out, "; {after} of runs after it");
    }
    out.push('\n');
    let mut said: Vec<&str> = Vec::new();
    for report in &mine {
        if !report.1.is_empty() && !said.contains(&report.1) && said.len() < 3 {
            said.push(report.1);
            let _ = writeln!(out, "  {}", report.1);
        }
    }
    out
}

/// The text after `key` up to the next space, comma, semicolon or bracket.
fn after<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = &line[line.find(key)? + key.len()..];
    let end = rest.find([' ', ',', ';', ')', ']']).unwrap_or(rest.len());
    Some(rest[..end].trim_matches('"'))
}

pub(crate) fn num(line: &str, key: &str) -> Option<f64> {
    after(line, key)?.parse().ok()
}

/// The number right before `key` (`"12.0 fps"` → 12.0).
pub(crate) fn before(line: &str, key: &str) -> Option<f64> {
    let head = &line[..line.find(key)?];
    head.rsplit(' ').next()?.parse().ok()
}

/// A value of the memory line of every minute (`memory trend, minute 3:
/// private 22591 MB, title copies 4509, ...; since the first line: ...`):
/// megabytes of the entry `name`, or with `count` the entry of the same name
/// that is a number alone. `None` for a line that is not one, and for a log
/// of a version that did not write that entry.
pub(crate) fn trend(line: &str, name: &str, count: bool) -> Option<f64> {
    let values = line.split_once("memory trend, minute ")?.1.split_once(": ")?.1;
    values.split(';').next()?.split(", ").find_map(|entry| {
        let value = entry.strip_prefix(name)?.strip_prefix(' ')?;
        match (value.strip_suffix(" MB"), count) {
            (Some(mb), false) => mb.parse().ok(),
            (None, true) => value.parse().ok(),
            _ => None,
        }
    })
}

/// Seconds since midnight of a line's timestamp (`2026-12-01T17:03:12.0Z`).
fn seconds(line: &str) -> Option<f64> {
    let time = line.get(11..line.find('Z')?)?;
    let mut parts = time.split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

/// The message of a line: what follows its level and target.
fn message(line: &str) -> &str {
    let mut rest = line;
    for _ in 0..3 {
        rest = rest.trim_start();
        rest = rest.find(' ').map_or("", |i| &rest[i..]);
    }
    rest.trim_start()
}

#[derive(Default)]
pub(crate) struct Stats {
    pub(crate) values: Vec<f64>,
}

impl Stats {
    pub(crate) fn push(&mut self, v: f64) {
        if v.is_finite() {
            self.values.push(v);
        }
    }
    fn mean(&self) -> f64 {
        self.values.iter().sum::<f64>() / self.values.len().max(1) as f64
    }
    pub(crate) fn quantile(&self, q: f64) -> f64 {
        let mut v = self.values.clone();
        v.sort_by(f64::total_cmp);
        v.get(((v.len().saturating_sub(1)) as f64 * q).round() as usize)
            .copied()
            .unwrap_or(0.0)
    }
    fn max(&self) -> f64 {
        self.values.iter().copied().fold(0.0, f64::max)
    }
    fn last(&self) -> f64 {
        self.values.last().copied().unwrap_or(0.0)
    }
}

pub fn summary(text: &str) -> String {
    let mut out = String::new();
    let lines: Vec<&str> = text.lines().filter(|l| l.len() > 30).collect();

    // The session.
    let (first, last) = (
        lines.first().and_then(|l| seconds(l)),
        lines.last().and_then(|l| seconds(l)),
    );
    if let (Some(a), Some(b)) = (first, last) {
        let span = if b >= a { b - a } else { b + 86_400.0 - a };
        let _ = writeln!(
            out,
            "session: {:.0} min {:.0} s, {} lines",
            (span / 60.0).floor(),
            span % 60.0,
            lines.len()
        );
    }
    if let Some(l) = lines.iter().find(|l| l.contains("auto VRAM policy active")) {
        let _ = writeln!(
            out,
            "policy: tier {} ({}), card budget {} MB, shared budget {} MB, room {} %, windows {} MB ({} %)",
            after(l, "tier=").unwrap_or("?"),
            l.split("console=\"")
                .nth(1)
                .and_then(|c| c.split('"').next())
                .unwrap_or("?"),
            after(l, "vram_budget_mb=").unwrap_or("?"),
            after(l, "shared_budget_mb=").unwrap_or("?"),
            after(l, "room_pct=").unwrap_or("?"),
            after(l, "card_windows_mb=").unwrap_or("?"),
            after(l, "card_windows_pct=").unwrap_or("?"),
        );
    }
    let ended = lines.iter().any(|l| l.contains("ending the title"));
    let _ = writeln!(
        out,
        "end: {}",
        if ended {
            "the title ended (suspended or closed)"
        } else {
            "no end in the log (crash, kill, or still running)"
        }
    );

    // Frame rate while playing.
    let (mut fps, mut ms, mut draws, mut dropped, mut making) = (
        Stats::default(),
        Stats::default(),
        Stats::default(),
        Stats::default(),
        Stats::default(),
    );
    let mut lows = Stats::default();
    let mut frame_lines = 0;
    for l in &lines {
        if l.contains(" fps, ") && l.contains("draws/frame") {
            frame_lines += 1;
            let d = before(l, " draws/frame").unwrap_or(0.0);
            if d < PLAY_DRAWS {
                continue;
            }
            fps.push(before(l, " fps,").unwrap_or(f64::NAN));
            ms.push(before(l, " ms/frame").unwrap_or(f64::NAN));
            draws.push(d);
            dropped.push(num(l, "dropped ").unwrap_or(f64::NAN));
            making.push(
                l.split(" (")
                    .find(|p| p.contains(" being made)"))
                    .and_then(|p| p.split(' ').next()?.parse().ok())
                    .unwrap_or(f64::NAN),
            );
        } else if l.contains("present pacing:")
            && let Some(low) = l
                .split("1%low=")
                .nth(1)
                .and_then(|r| r.split("ms (").nth(1))
                .and_then(|r| r.split(' ').next()?.parse().ok())
        {
            lows.push(low);
        }
    }
    if fps.values.is_empty() {
        let _ = writeln!(
            out,
            "frame rate: no play in the log ({frame_lines} lines, none of {PLAY_DRAWS} draws or more)"
        );
    } else {
        let _ = writeln!(
            out,
            "frame rate while playing ({} of {frame_lines} lines): mean {:.1} fps, median {:.1}, worst {:.1}, best {:.1}; {:.1} ms/frame median; 1% low {:.1} fps median, {:.1} worst",
            fps.values.len(),
            fps.mean(),
            fps.quantile(0.5),
            fps.quantile(0.0),
            fps.max(),
            ms.quantile(0.5),
            if lows.values.is_empty() {
                f64::NAN
            } else {
                lows.quantile(0.5)
            },
            if lows.values.is_empty() {
                f64::NAN
            } else {
                lows.quantile(0.0)
            },
        );
        let _ = writeln!(
            out,
            "draws: {:.0}/frame median; dropped without a host pipeline {:.1}/frame mean ({:.1} of them being made)",
            draws.quantile(0.5),
            dropped.mean(),
            making.mean(),
        );
    }
    let mut reasons: BTreeMap<&str, Stats> = BTreeMap::new();
    for l in &lines {
        if let Some(i) = l.find("/frame without a host pipeline: ") {
            let reason = &l[i + "/frame without a host pipeline: ".len()..];
            if let Some(n) = l[..i].rsplit(' ').next().and_then(|n| n.parse().ok()) {
                reasons.entry(reason).or_default().push(n);
            }
        }
    }
    for (reason, n) in &reasons {
        let _ = writeln!(
            out,
            "  dropped for: {reason}: {:.1}/frame mean in {} lines",
            n.mean(),
            n.values.len()
        );
    }

    // The texture pass while playing: its time on the thread that records
    // the frame, and of the refreshes on every thread how much was waiting
    // for the runtime to remap title memory (the line after a frame-rate
    // line is of the same second; it is written from 1 ms a frame on).
    let (mut pass, mut refreshes, mut remapping) = (Stats::default(), Stats::default(), Stats::default());
    let mut playing = false;
    for l in &lines {
        if l.contains(" fps, ") && l.contains("draws/frame") {
            playing = before(l, " draws/frame").unwrap_or(0.0) >= PLAY_DRAWS;
            if playing && l.contains(" preparing: copies ") {
                pass.push(num(l, ", textures ").unwrap_or(f64::NAN));
            }
        } else if playing && l.contains("texture refreshes per frame, all threads: ") {
            refreshes.push(num(l, "all threads: ").unwrap_or(f64::NAN));
            remapping.push(before(l, " ms waiting for title memory").unwrap_or(f64::NAN));
        }
    }
    if !pass.values.is_empty() {
        let _ = write!(
            out,
            "texture pass while playing: {:.1} ms/frame mean on the recording thread, {:.1} median, {:.1} at most",
            pass.mean(),
            pass.quantile(0.5),
            pass.max(),
        );
        if refreshes.values.len() == remapping.values.len() && !refreshes.values.is_empty() {
            let (all, waited) = (refreshes.mean(), remapping.mean());
            let _ = write!(
                out,
                "; refreshes on all threads {all:.1} ms/frame in {} lines, {waited:.1} of it ({:.0} %) waiting for the runtime to remap title memory",
                refreshes.values.len(),
                if all > 0.0 { waited / all * 100.0 } else { 0.0 },
            );
        }
        out.push('\n');
    }

    // The card's memory.
    let (mut vram, mut budget, mut shared) = (Stats::default(), Stats::default(), Stats::default());
    for l in lines.iter().filter(|l| l.contains("gpu memory heartbeat")) {
        vram.push(num(l, "vram_mb=").unwrap_or(f64::NAN));
        budget.push(num(l, "vram_budget_mb=").unwrap_or(f64::NAN));
        shared.push(num(l, "shared_mb=").unwrap_or(f64::NAN));
    }
    if !vram.values.is_empty() {
        let _ = writeln!(
            out,
            "card memory: {:.0} of {:.0} MB at the end, {:.0} MB at most; spilled to the PC's: {:.0} MB at the end, {:.0} MB at most",
            vram.last(),
            budget.last(),
            vram.max(),
            shared.last(),
            shared.max(),
        );
    }
    // The memory line of every minute (every build writes it): the card at
    // the last one, and whether what it holds of the title's textures could
    // go (entries a version did not write yet are left out).
    let minutes: Vec<&&str> = lines.iter().filter(|l| trend(l, "card used", false).is_some()).collect();
    if let Some(l) = minutes.last() {
        let mb = |name: &str| trend(l, name, false);
        let most = minutes.iter().filter_map(|l| trend(l, "card used", false)).fold(0.0, f64::max);
        // (The heartbeat's line above says the same, more often, where a
        // log has it.)
        if vram.values.is_empty() {
            let _ = writeln!(
            out,
            "card memory by the minute ({} lines): {:.0} of {:.0} MB at the last, {most:.0} MB at most; shared {:.0} MB; host textures {:.0} MB",
            minutes.len(),
            mb("card used").unwrap_or(f64::NAN),
            mb("card budget").unwrap_or(f64::NAN),
                mb("shared used").unwrap_or(f64::NAN),
                mb("host textures").unwrap_or(f64::NAN),
            );
        }
        if let (Some(alive), Some(idle_10), Some(idle_60)) =
            (mb("title textures"), mb("title textures idle 10 s"), mb("title textures idle 60 s"))
        {
            let n = |name: &str| trend(l, name, true).unwrap_or(f64::NAN);
            let _ = writeln!(
                out,
                "the title's textures on the card: {alive:.0} MB in {:.0}, of them not asked for in 10 s {idle_10:.0} MB ({:.0} %), in 60 s {idle_60:.0} MB; let go since the start {:.0} MB in {:.0}, made again {:.0} MB in {:.0}; free in texture blocks {:.0} MB",
                n("title textures"),
                if alive > 0.0 { idle_10 / alive * 100.0 } else { 0.0 },
                mb("textures let go").unwrap_or(f64::NAN),
                n("textures let go"),
                mb("textures made again").unwrap_or(f64::NAN),
                n("textures made again"),
                mb("texture blocks free").unwrap_or(f64::NAN),
            );
        }
    }
    let refused = lines
        .iter()
        .rev()
        .find(|l| l.contains("TEX_HEALTH (totals)"))
        .and_then(|l| num(l, "refused_no_room="));
    let stale = lines.iter().rev().find_map(|l| {
        l.contains("although the card has no room")
            .then(|| num(l, "so_far="))
            .flatten()
    });
    let pressure = lines
        .iter()
        .filter(|l| l.contains("host memory pressure"))
        .count();
    // (Said at the 1st, 2nd, 4th... time: at least so many.)
    let blocks = lines.iter().rev().find_map(|l| {
        l.contains("no new block of texture memory")
            .then(|| num(l, "so_far="))
            .flatten()
    });
    let _ = writeln!(
        out,
        "textures refused for want of room: {}; brought up to date with no room: {}; new texture blocks not made at the card's budget: {}; host memory pressure: {pressure}x",
        refused.map_or("?".to_owned(), |n| format!("{n:.0}")),
        stale.map_or("0".to_owned(), |n| format!("{n:.0}")),
        blocks.map_or("0".to_owned(), |n| format!("{n:.0} or more")),
    );

    // Pipelines.
    for (slot, name) in [("0x1c8", "graphics"), ("0x218", "compute")] {
        let calls = lines
            .iter()
            .filter(|l| {
                l.contains("pipeline creation method that is not implemented")
                    && l.contains(&format!("slot={slot} "))
            })
            .filter_map(|l| num(l, "calls="))
            .fold(0.0, f64::max);
        if calls > 0.0 {
            let _ = writeln!(
                out,
                "method {slot} ({name} pipelines the title goes without): {calls:.0} calls or more"
            );
        }
    }
    if let Some(l) = lines
        .iter()
        .rev()
        .find(|l| l.contains("host pipeline library saved"))
    {
        let _ = writeln!(
            out,
            "pipeline library: {} made, {} loaded, {} slow this run",
            after(l, "made=").unwrap_or("?"),
            after(l, "loaded=").unwrap_or("?"),
            after(l, "slow_this_run=").unwrap_or("?"),
        );
    }
    let faces = lines.iter().filter(|l| l.contains(FACES)).count();
    let faces_made = lines
        .iter()
        .any(|l| l.contains(FACES) && l.contains("made=true"));
    let _ = writeln!(
        out,
        "faces program {FACES}: {}",
        match (faces, faces_made) {
            (0, _) => "never seen".to_owned(),
            (n, true) =>
                format!("its pipeline made ({n} lines; whether faces show is seen in the game)"),
            (n, false) => format!("seen in {n} lines, not seen made"),
        }
    );

    // Warnings and errors, by message.
    let mut warnings: BTreeMap<(&str, String), usize> = BTreeMap::new();
    for l in &lines {
        let level = if l.contains(" ERROR ") {
            "ERROR"
        } else if l.contains(" WARN ") {
            "WARN"
        } else {
            continue;
        };
        let m = message(l);
        let cut: String = m
            .split(" slot=")
            .next()
            .unwrap_or(m)
            .chars()
            .take(90)
            .collect();
        *warnings.entry((level, cut)).or_default() += 1;
    }
    let mut warnings: Vec<_> = warnings.into_iter().collect();
    warnings.sort_by(|a, b| a.0.0.cmp(b.0.0).then(b.1.cmp(&a.1)));
    let total: usize = warnings.iter().map(|w| w.1).sum();
    let _ = writeln!(
        out,
        "warnings and errors: {total} lines, {} kinds",
        warnings.len()
    );
    for ((level, m), n) in warnings.iter().take(12) {
        let _ = writeln!(out, "  {n:>6} {level:<5} {m}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "\
2026-12-01T17:03:12.017664Z  INFO zip: AMD shader disk cache isolated
2026-12-01T17:03:13.619537Z  INFO zip_gpu::residency: auto VRAM policy active tier=\"12GB\" mode=\"auto\" console=\"Xbox Series S\" uma=false dedicated_mb=12080 vram_budget_mb=11312 shared_budget_mb=15162 host_ram_mb=31861 keep_pct=84 room_pct=91 targets_room_mb=1280 card_min_kb=128 card_max_mb=2262 card_windows_mb=1536 card_windows_pct=84 staging_cap_mb=512
2026-12-01T17:03:13.179392Z  WARN zip_gpu::device: a pipeline creation method that is not implemented: the title goes without this pipeline slot=0x1c8 calls=4 description=Some([1])
2026-12-01T17:03:14.179392Z  WARN zip_gpu::device: a pipeline creation method that is not implemented: the title goes without this pipeline slot=0x1c8 calls=8192 description=Some([1])
2026-12-01T17:03:18.267671Z  INFO zip_gpu::host: present pacing: n=124 avg=39.96 ms (25.0 fps) p50=33.34 ms p95=88.21 ms p99=210.35 ms 1%low=260.37 ms (3.8 fps) max=310.39 ms spikes50=8 spikes100=5
2026-12-01T17:03:18.369187Z  INFO zip_gpu::host: 30.0 fps, 33.3 ms/frame (3.1 preparing), 5 draws/frame, dropped 0 without a host pipeline (0 being made) and 0 indirect; heap
2026-12-01T17:10:34.267858Z  INFO zip_gpu::host: 12.0 fps, 83.5 ms/frame (45.5 preparing), 6868 draws/frame, dropped 146 without a host pipeline (2 being made) and 0 indirect; heap
2026-12-01T17:11:34.267858Z  INFO zip_gpu::host: 16.0 fps, 62.5 ms/frame (45.5 preparing), 5000 draws/frame, dropped 100 without a host pipeline (0 being made) and 0 indirect; heap
2026-12-01T17:11:34.267930Z  INFO zip_gpu::host: dropped 146.5/frame without a host pipeline: a stage of the ray-tracing structure builder, which is off
2026-12-01T17:12:29.655107Z  INFO zip_gpu::host: gpu memory heartbeat frame=4674 vram_mb=9654 vram_budget_mb=9791 shared_mb=3273 shared_budget_mb=15162 pool_tex_mb=4800
2026-12-01T17:12:34.267229Z  INFO zip_gpu::host: TEX_HEALTH (totals): flip_ok=136139 refused_no_room=5600811 ahead_req=0
2026-12-01T17:12:35.779209Z  INFO zip_gpu::draw: a texture already on the card is brought up to date although the card has no room for new ones so_far=947000 slot=119897
2026-12-01T17:12:41.974503Z  INFO zip_gpu::pipeline::make: a compute dispatch waited for its host pipeline ms=56 made=true shaders=[compute 02384a60fda6f2d0]
2026-12-01T17:14:36.164295Z  INFO zip_hle::modules::lifecycle: title suspended; ending the title
2026-12-01T17:14:36.168165Z  INFO zip_gpu::pipeline::library: host pipeline library saved bytes=332584 early=2528 made=2287 loaded=248 started_early=0 slow_this_run=524 new_static_samplers=161
";

    #[test]
    fn a_session_reads_in_a_few_lines() {
        let s = summary(LOG);
        for expected in [
            "session: 11 min 24 s",
            "tier 12GB (Xbox Series S), card budget 11312 MB",
            "windows 1536 MB (84 %)",
            "end: the title ended",
            "frame rate while playing (2 of 3 lines): mean 14.0 fps, median 16.0, worst 12.0, best 16.0",
            "1% low 3.8 fps median, 3.8 worst",
            "dropped without a host pipeline 123.0/frame mean (1.0 of them being made)",
            "dropped for: a stage of the ray-tracing structure builder, which is off: 146.5/frame",
            "card memory: 9654 of 9791 MB at the end",
            "spilled to the PC's: 3273 MB",
            "textures refused for want of room: 5600811; brought up to date with no room: 947000",
            "method 0x1c8 (graphics pipelines the title goes without): 8192 calls or more",
            "pipeline library: 2287 made, 248 loaded, 524 slow this run",
            "faces program 02384a60fda6f2d0: its pipeline made",
            "warnings and errors: 2 lines, 1 kinds",
        ] {
            assert!(s.contains(expected), "missing {expected:?} in:\n{s}");
        }
    }

    /// The memory line of every minute: megabytes and counts of one name are
    /// told apart, and a log of a version without the texture entries still
    /// gets its card line.
    #[test]
    fn the_memory_line_of_every_minute_is_read() {
        let old = "2026-12-02T13:49:38.0Z  INFO zip_gpu::memtrend: memory trend, minute 2: private 20406 MB, card used 9438 MB, card budget 10573 MB, shared used 2927 MB, shared budget 15162 MB, title copies 3323 MB, title copies 4532, host textures 5271 MB, host textures 48645; since the first line: host textures +520 MB\n";
        let new = "2026-12-02T13:50:38.0Z  INFO zip_gpu::memtrend: memory trend, minute 3: private 22591 MB, card used 10546 MB, card budget 10509 MB, shared used 3387 MB, shared budget 15162 MB, title copies 3911 MB, title copies 4509, host textures 6401 MB, host textures 64731, texture blocks 5440 MB, texture blocks free 132 MB, title textures 4244 MB, title textures 65408, title textures idle 10 s 1061 MB, title textures idle 60 s 300 MB, textures let go 900 MB, textures let go 7000, textures made again 200 MB, textures made again 1500; since the first line: title textures +1200 MB\n";
        assert_eq!(trend(new, "title copies", false), Some(3911.0));
        assert_eq!(trend(new, "title copies", true), Some(4509.0));
        assert_eq!(trend(new, "title textures", false), Some(4244.0), "not the idle ones, not what grew");
        assert_eq!(trend(new, "title textures", true), Some(65408.0));
        assert_eq!(trend(old, "title textures", false), None);
        assert_eq!(trend("2026-12-02T13:50:38.0Z  INFO zip: card used 5 MB", "card used", false), None);

        let s = summary(old);
        assert!(s.contains("card memory by the minute (1 lines): 9438 of 10573 MB at the last, 9438 MB at most; shared 2927 MB; host textures 5271 MB"), "{s}");
        assert!(!s.contains("the title's textures on the card"), "{s}");
        let s = summary(&format!("{old}{new}"));
        assert!(s.contains("card memory by the minute (2 lines): 10546 of 10509 MB at the last, 10546 MB at most"), "{s}");
        assert!(
            s.contains("the title's textures on the card: 4244 MB in 65408, of them not asked for in 10 s 1061 MB (25 %), in 60 s 300 MB; let go since the start 900 MB in 7000, made again 200 MB in 1500; free in texture blocks 132 MB"),
            "{s}"
        );
    }

    /// The texture pass is read while playing only, and with it how much of
    /// the refreshes waited for the runtime's remapping.
    #[test]
    fn the_texture_pass_says_what_it_waited_for() {
        let s = summary(
            "\
2026-12-01T20:12:36.000000Z  INFO zip_gpu::host: 30.0 fps, 33.3 ms/frame (1.8 preparing: copies 0.0 ms 0.0 MB, textures 90.0 ms 12.7 MB; 0.5 on the GPU; 0.0 copying back 0.0 MB), 11 draws/frame, dropped 0 without a host pipeline (0 being made) and 0 indirect; heap
2026-12-01T20:12:36.100000Z  INFO zip_gpu::host: texture refreshes per frame, all threads: 900.0 ms, of them 0.0 ms waiting for a texture another thread is refreshing, 1.0 ms asking the write watch and the guards, 890.0 ms waiting for title memory to hold still (the runtime remapping it); the rest is reading, hashing and detiling
2026-12-01T20:14:41.000000Z  INFO zip_gpu::host: 6.9 fps, 145.3 ms/frame (108.0 preparing: copies 29.9 ms 135.4 MB, textures 70.0 ms 27.4 MB; 34.1 on the GPU; 27.0 copying back 9.0 MB), 9000 draws/frame, dropped 270 without a host pipeline (0 being made) and 0 indirect; heap
2026-12-01T20:14:41.100000Z  INFO zip_gpu::host: texture refreshes per frame, all threads: 250.0 ms, of them 0.0 ms waiting for a texture another thread is refreshing, 1.1 ms asking the write watch and the guards, 240.0 ms waiting for title memory to hold still (the runtime remapping it); the rest is reading, hashing and detiling
2026-12-01T20:16:01.000000Z  INFO zip_gpu::host: 12.2 fps, 81.7 ms/frame (34.0 preparing: copies 14.8 ms 105.1 MB, textures 4.0 ms 36.1 MB; 44.5 on the GPU; 22.0 copying back 9.0 MB), 7700 draws/frame, dropped 270 without a host pipeline (0 being made) and 0 indirect; heap
2026-12-01T20:16:01.100000Z  INFO zip_gpu::host: texture refreshes per frame, all threads: 6.0 ms, of them 0.0 ms waiting for a texture another thread is refreshing, 1.0 ms asking the write watch and the guards, 0.0 ms waiting for title memory to hold still (the runtime remapping it); the rest is reading, hashing and detiling
",
        );
        let expected = "texture pass while playing: 37.0 ms/frame mean on the recording thread, 70.0 median, 70.0 at most; \
                        refreshes on all threads 128.0 ms/frame in 2 lines, 120.0 of it (94 %) waiting for the runtime to remap title memory";
        assert!(s.contains(expected), "missing {expected:?} in:\n{s}");
        // (The log above this file's tests has frame-rate lines without the
        // parts of the preparing: nothing is said of the pass.)
        assert!(!summary(LOG).contains("texture pass"));
    }

    #[test]
    fn a_line_s_time_is_counted_from_1970() {
        assert_eq!(unix("2026-12-01T20:11:42.000000Z  INFO zip: x"), Some(1_796_155_902.0));
        assert_eq!(unix("1970-01-01T00:00:01.500000Z  INFO zip: x"), Some(1.5));
        assert_eq!(unix("2024-02-29T00:00:00.000000Z  INFO zip: x"), Some(1_709_164_800.0));
        assert_eq!(unix("not a line of the log"), None);
        let (began, ended) = session(LOG).unwrap();
        assert!((ended - began - 684.150_501).abs() < 1e-3, "{began} {ended}");
    }

    /// Reports are added to their file and outlive the log of the run that
    /// made them: the ones of a run before are not this session's.
    #[test]
    fn crash_reports_are_placed_by_their_time() {
        let reports = "\
unix time 1796155902, process 4440
Zip: first-chance exception 0xc0000005 at zip-image-2d3fbea0ca5034e7.dll+0x1cef4 (write 0x0: nothing mapped there)
  rax 0xaf19dd98c rbx 0xcbaeafe210
  #0  zip-image-2d3fbea0ca5034e7.dll+0x1cef4

unix time 1796155902, process 4440
Zip: unhandled exception 0xc0000005 at zip-image-2d3fbea0ca5034e7.dll+0x1cef4 (write 0x0: nothing mapped there)
  #0  zip-image-2d3fbea0ca5034e7.dll+0x1cef4

";
        // The log that began 37 s after them and ended well.
        let after = "\
2026-12-01T20:12:19.792492Z  INFO zip: AMD shader disk cache isolated
2026-12-01T20:17:40.411541Z  INFO zip_hle::modules::lifecycle: title suspended; ending the title
";
        let s = crashes(reports, session(after));
        assert_eq!(
            s,
            "crash reports: 0 of this session (0 unhandled); 2 of runs before it (1 unhandled), the last 38 s before \
             this log begins (that run's log is run.prev.log if the launcher started both)\n"
        );
        // The log of the run that fell: its last line just before them.
        let fell = "\
2026-12-01T20:05:00.000000Z  INFO zip: AMD shader disk cache isolated
2026-12-01T20:11:41.900000Z  INFO zip_gpu::host: 11.0 fps
";
        let s = crashes(reports, session(fell));
        assert!(s.starts_with("crash reports: 2 of this session (1 unhandled)\n"), "{s}");
        assert!(s.contains("  Zip: first-chance exception 0xc0000005 at zip-image-2d3fbea0ca5034e7.dll+0x1cef4"), "{s}");
        assert!(s.contains("  Zip: unhandled exception 0xc0000005"), "{s}");
        // A log copied away, with reports of later runs beside it.
        let old = "2026-11-30T10:00:00.000000Z  INFO zip: AMD shader disk cache isolated\n";
        assert_eq!(crashes(reports, session(old)), "crash reports: 0 of this session (0 unhandled); 2 of runs after it\n");
        assert!(crashes(reports, None).starts_with("crash reports: 2 (1 unhandled); the log has no times"));
    }

    #[test]
    fn a_log_without_play_says_so() {
        let s = summary(
            "2026-12-01T17:03:18.369187Z  INFO zip_gpu::host: 30.0 fps, 33.3 ms/frame (3.1), 5 draws/frame, dropped 0 without a host pipeline (0 being made)\n",
        );
        assert!(s.contains("frame rate: no play in the log"), "{s}");
        assert!(s.contains("no end in the log"), "{s}");
        assert!(
            s.contains("faces program 02384a60fda6f2d0: never seen"),
            "{s}"
        );
    }
}
