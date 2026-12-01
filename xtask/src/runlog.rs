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
    let crashes = path.with_file_name("run-crashes.log");
    if std::fs::metadata(&crashes).is_ok_and(|m| m.len() > 0) {
        println!("crash reports: {} (not empty)", crashes.display());
    }
    Ok(())
}

/// The text after `key` up to the next space, comma, semicolon or bracket.
fn after<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = &line[line.find(key)? + key.len()..];
    let end = rest.find([' ', ',', ';', ')', ']']).unwrap_or(rest.len());
    Some(rest[..end].trim_matches('"'))
}

fn num(line: &str, key: &str) -> Option<f64> {
    after(line, key)?.parse().ok()
}

/// The number right before `key` (`"12.0 fps"` → 12.0).
fn before(line: &str, key: &str) -> Option<f64> {
    let head = &line[..line.find(key)?];
    head.rsplit(' ').next()?.parse().ok()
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
struct Stats {
    values: Vec<f64>,
}

impl Stats {
    fn push(&mut self, v: f64) {
        if v.is_finite() {
            self.values.push(v);
        }
    }
    fn mean(&self) -> f64 {
        self.values.iter().sum::<f64>() / self.values.len().max(1) as f64
    }
    fn quantile(&self, q: f64) -> f64 {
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
    let _ = writeln!(
        out,
        "textures refused for want of room: {}; brought up to date with no room: {}; host memory pressure: {pressure}x",
        refused.map_or("?".to_owned(), |n| format!("{n:.0}")),
        stale.map_or("0".to_owned(), |n| format!("{n:.0}")),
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
