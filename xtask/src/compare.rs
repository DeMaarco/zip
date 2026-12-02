//! `cargo xtask compare [old] [new]`: two runs' logs side by side.
//!
//! Compared is the last stretch of play of each (a minute unless told
//! otherwise): loading and its stutters come before it. Figures of the frame
//! lines are medians, and lines of few draws are left out. What makes a
//! comparison unfair (another card, another scene, pipelines still being
//! made) is said under the table.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};

use crate::runlog::{Stats, before, num, trend, unix};

/// Frame lines with fewer draws are not the world.
const WORLD_DRAWS: f64 = 1000.0;
/// Fewer frame lines than this say little.
const FEW: usize = 6;

pub fn run(old: &Path, new: &Path, seconds: f64) -> Result<()> {
    let read = |path: &Path| std::fs::read_to_string(path).with_context(|| format!("no se puede leer {}", path.display()));
    print!("{}", table(&Run::of(&read(old)?, seconds), &Run::of(&read(new)?, seconds), seconds));
    Ok(())
}

#[derive(Default)]
struct Run {
    began: String,
    build: String,
    card: String,
    lines: usize,
    frame: Stats,
    preparing: Stats,
    copies: Stats,
    textures: Stats,
    texture_mb: Stats,
    gpu: Stats,
    back: Stats,
    draws: Stats,
    presents: f64,
    present_ms: f64,
    over_100: f64,
    typical: Stats,
    worst: Stats,
    idle: Stats,
    stood: Stats,
    fetches: Stats,
    made: Stats,
    again: Stats,
    waits: Option<(f64, f64)>,
    /// Pipelines made in the run.
    pipelines: f64,
    free_ram: f64,
    /// Of the last memory line up to the end of play, in megabytes: the
    /// card's memory in use and its budget, the host copies of the title's
    /// textures, those not asked for in 10 and 60 s, and those let go and
    /// made again since the start. `None` where the log has no such entry.
    memory: [Option<f64>; 7],
}

/// The entries of the memory line [`Run::memory`] holds, in its order.
const MEMORY: [&str; 7] = [
    "card used",
    "card budget",
    "title textures",
    "title textures idle 10 s",
    "title textures idle 60 s",
    "textures let go",
    "textures made again",
];

/// The number before `key`, an opening bracket before it left out.
fn bracketed(line: &str, key: &str) -> Option<f64> {
    line[..line.find(key)?].rsplit([' ', '(']).next()?.parse().ok()
}

/// What follows `key="`, up to the closing quote.
fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_once(&format!("{key}=\""))?.1.split('"').next()
}

/// How fast a count since the start (`N times, M ms`) grew: a second.
fn rate(points: &[(f64, f64, f64)]) -> Option<(f64, f64)> {
    let (a, b) = (points.first()?, points.last()?);
    let time = b.0 - a.0;
    (time > 0.0).then(|| ((b.1 - a.1) / time, (b.2 - a.2) / time))
}

impl Run {
    fn of(text: &str, seconds: f64) -> Run {
        let mut run = Run { free_ram: f64::INFINITY, ..Run::default() };
        let frame_line = |l: &str| l.contains(" fps, ") && before(l, " draws/frame").is_some_and(|d| d >= WORLD_DRAWS);
        let last = text.lines().rev().find(|l| frame_line(l)).and_then(unix).unwrap_or(f64::MAX);
        let from = last - seconds;
        let mut mapped: Vec<(f64, f64, f64)> = Vec::new();
        let mut resident: Vec<(f64, f64, f64)> = Vec::new();
        for l in text.lines() {
            let put = |to: &mut Stats, v: Option<f64>| to.push(v.unwrap_or(f64::NAN));
            // Of the whole run.
            if run.build.is_empty() && l.contains("INFO zip: zip version=") {
                run.began = l.get(..16).unwrap_or("").replace('T', " ");
                run.build = match quoted(l, "commit") {
                    Some(commit) => commit.to_owned(),
                    None => "no lo dice (versión antigua)".to_owned(),
                };
            }
            if run.began.is_empty() {
                run.began = l.get(..16).unwrap_or("").replace('T', " ");
            }
            if run.card.is_empty() && l.contains("host D3D12 adapter") {
                run.card = quoted(l, "adapter").unwrap_or("?").to_owned();
            }
            if l.contains("host pipeline library saved") {
                run.pipelines = num(l, "made=").unwrap_or(run.pipelines);
            }
            if l.contains("memory trend")
                && let Some(free) = num(l, "PC RAM free ")
            {
                run.free_ram = run.free_ram.min(free);
            }
            // (Once a minute: the stretch compared may hold none.)
            if trend(l, MEMORY[0], false).is_some() && unix(l).is_some_and(|at| at <= last) {
                run.memory = MEMORY.map(|name| trend(l, name, false));
            }
            // Of the stretch compared.
            let Some(at) = unix(l) else { continue };
            if at < from || at > last {
                continue;
            }
            if frame_line(l) {
                run.lines += 1;
                put(&mut run.frame, before(l, " ms/frame"));
                put(&mut run.preparing, bracketed(l, " preparing:"));
                put(&mut run.copies, num(l, "copies "));
                put(&mut run.textures, num(l, ", textures "));
                put(&mut run.texture_mb, l.split_once(", textures ").and_then(|(_, r)| before(r, " MB")));
                put(&mut run.gpu, before(l, " on the GPU"));
                put(&mut run.back, before(l, " copying back"));
                put(&mut run.draws, before(l, " draws/frame"));
            } else if l.contains("present pacing:") {
                let (n, ms) = (num(l, "n=").unwrap_or(0.0), num(l, "avg=").unwrap_or(0.0));
                run.presents += n;
                run.present_ms += n * ms;
                run.over_100 += num(l, "spikes100=").unwrap_or(0.0);
                put(&mut run.typical, num(l, "p50="));
                put(&mut run.worst, num(l, "p95="));
            } else if l.contains("the card's clock per frame") {
                put(&mut run.idle, num(l, "nothing of ours queued "));
                put(&mut run.stood, num(l, "stood waiting for the card "));
            } else if l.contains("the relay per frame") {
                put(&mut run.fetches, num(l, "nothing to land and "));
            } else if l.contains("copies of their own bytes made per frame") {
                put(&mut run.made, before(l, " copies of their own bytes"));
                put(&mut run.again, bracketed(l, " of them on a buffer used before"));
            } else if l.contains("new card memory waited for until") || l.contains("new memory waited for") {
                let to = if l.contains("new card memory") { &mut mapped } else { &mut resident };
                if let (Some(n), Some(ms)) = (num(l, "since the start: "), num(l, " times, ")) {
                    to.push((at, n, ms));
                }
            }
        }
        // (Both are counted for the same memory; the times add up.)
        run.waits = match (rate(&mapped), rate(&resident)) {
            (Some(a), Some(b)) => Some((a.0.max(b.0), a.1 + b.1)),
            (a, b) => a.or(b),
        };
        run
    }
}

fn table(old: &Run, new: &Run, seconds: f64) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{:<40} {:>12} {:>12} {:>9}", format!("Últimos {seconds:.0} s de juego"), "antes", "ahora", "cambio");
    let mut row = |what: &str, a: Option<f64>, b: Option<f64>| {
        let show = |v: Option<f64>| v.map_or_else(|| "-".to_owned(), |v| format!("{v:.1}"));
        let change = match (a, b) {
            (Some(a), Some(b)) if a.abs() >= 0.05 => format!("{:+.0} %", (b - a) / a * 100.0),
            _ => "-".to_owned(),
        };
        let _ = writeln!(out, "{what:<40} {:>12} {:>12} {change:>9}", show(a), show(b));
    };
    let median = |s: &Stats| (!s.values.is_empty()).then(|| s.quantile(0.5));
    let fps = |r: &Run| (r.present_ms > 0.0).then(|| r.presents / r.present_ms * 1000.0);
    let over = |r: &Run| (r.presents > 0.0).then(|| r.over_100 / r.presents * 100.0);
    row("Imágenes por segundo", fps(old), fps(new));
    row("Imagen típica (ms)", median(&old.typical), median(&new.typical));
    row("Peores imágenes, p95 (ms)", median(&old.worst), median(&new.worst));
    row("Imágenes de más de 100 ms (%)", over(old), over(new));
    row("Tiempo por imagen, media de 5 s (ms)", median(&old.frame), median(&new.frame));
    row("  Preparar (ms)", median(&old.preparing), median(&new.preparing));
    row("    Copias de datos (ms)", median(&old.copies), median(&new.copies));
    row("    Texturas (ms)", median(&old.textures), median(&new.textures));
    row("    Texturas (MB)", median(&old.texture_mb), median(&new.texture_mb));
    row("  Trabajo de la tarjeta (ms)", median(&old.gpu), median(&new.gpu));
    row("  Copiar de vuelta (ms)", median(&old.back), median(&new.back));
    row("Tarjeta sin trabajo nuestro (ms)", median(&old.idle), median(&new.idle));
    row("El envío espera a la tarjeta (ms)", median(&old.stood), median(&new.stood));
    row("Traer datos de la tarjeta (ms)", median(&old.fetches), median(&new.fetches));
    row("Copias pequeñas hechas por imagen", median(&old.made), median(&new.made));
    row("  de ellas, reutilizadas", median(&old.again), median(&new.again));
    row("Esperas por memoria nueva por segundo", old.waits.map(|w| w.0), new.waits.map(|w| w.0));
    row("  ms por segundo, todos los hilos", old.waits.map(|w| w.1), new.waits.map(|w| w.1));
    row("Objetos dibujados por imagen", median(&old.draws), median(&new.draws));
    for (i, what) in [
        "Memoria de la tarjeta en uso (MB)",
        "  su presupuesto (MB)",
        "Texturas del juego en la tarjeta (MB)",
        "  sin pedir en 10 s (MB)",
        "  sin pedir en 60 s (MB)",
        "Texturas soltadas desde el inicio (MB)",
        "  vueltas a hacer (MB)",
    ]
    .into_iter()
    .enumerate()
    {
        row(what, old.memory[i], new.memory[i]);
    }

    for (name, r) in [("antes", old), ("ahora", new)] {
        let _ = writeln!(out, "{name}: {} | {} | commit {}", r.began, r.card, if r.build.is_empty() { "?" } else { &r.build });
    }
    let mut unfair: Vec<String> = Vec::new();
    if old.lines < FEW || new.lines < FEW {
        unfair.push(format!("hay pocas mediciones ({} y {})", old.lines, new.lines));
    }
    if old.card != new.card {
        unfair.push("son tarjetas distintas".to_owned());
    }
    if let (Some(a), Some(b)) = (median(&old.draws), median(&new.draws))
        && (a - b).abs() > 0.1 * a
    {
        unfair.push(format!("la escena es distinta: {a:.0} y {b:.0} objetos por imagen"));
    }
    if (old.pipelines - new.pipelines).abs() > 50.0 {
        unfair.push(format!("una partida preparó muchos más pipelines ({:.0} y {:.0})", old.pipelines, new.pipelines));
    }
    for (name, r) in [("antes", old), ("ahora", new)] {
        if r.free_ram < 500.0 {
            unfair.push(format!("{name} hubo poca RAM libre ({:.0} MB)", r.free_ram));
        }
        if r.build.contains("+local") {
            unfair.push(format!("{name} llevaba cambios sin commit"));
        }
    }
    if unfair.is_empty() {
        let _ = writeln!(out, "Sin avisos. Son dos partidas: una diferencia pequeña puede ser azar.");
    } else {
        let _ = writeln!(out, "OJO, la comparación puede no ser justa:");
        for why in unfair {
            let _ = writeln!(out, "  - {why}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(commit: &str, card: &str, ms: f64, draws: u32) -> String {
        let mut t = format!(
            "2026-12-02T10:00:00.0Z  INFO zip: zip version=\"0.1.5\"{commit}\n\
             2026-12-02T10:00:01.0Z  INFO zip_gpu::host: host D3D12 adapter adapter=\"{card}\" vendor=0x10de\n\
             2026-12-02T10:00:20.0Z  INFO zip_gpu::host: 0.5 fps, 2000.0 ms/frame (900.0 preparing: copies 1.0 ms 2.0 MB, textures 1.0 ms 2.0 MB; 1.0 on the GPU; 1.0 copying back 1.0 MB), 5000 draws/frame, dropped 1\n"
        );
        for i in 0..8 {
            let at = format!("2026-12-02T10:02:{:02}.0Z ", i * 5);
            let _ = writeln!(
                t,
                "{at} INFO zip_gpu::host: 6.5 fps, {ms} ms/frame (39.1 preparing: copies 16.0 ms 72.4 MB, textures 4.1 ms 18.7 MB; 23.3 on the GPU; 32.1 copying back 18.7 MB), {draws} draws/frame, dropped 256\n\
                 {at} INFO zip_gpu::host: present pacing: n=40 avg=125.00 ms (8.0 fps) p50=100.00 ms p95=380.00 ms p99=397.50 ms 1%low=397.50 ms (2.5 fps) max=397.50 ms spikes50=38 spikes100=20\n\
                 {at} INFO zip_gpu::host: new memory waited for (ZIP_WAIT_RESIDENT=0: not), since the start: {} times, {}.0 ms, the longest 387.6 ms\n\
                 {at} INFO zip_gpu::shadow: buffer views off their copy's elements: 1739.9 asked for per frame, 450.3 copies of their own bytes made per frame (400.5 of them on a buffer used before; 12 spare now), 3320 kept",
                (i + 1) * 1000,
                (i + 1) * 500,
            );
        }
        // A menu after play is not it.
        t + "2026-12-02T10:05:00.0Z  INFO zip_gpu::host: 30.0 fps, 33.3 ms/frame (0.1 preparing: copies 0.0 ms 0.0 MB, textures 0.0 ms 0.0 MB; 0.0 on the GPU; 0.0 copying back 0.0 MB), 4 draws/frame, dropped 0\n"
    }

    #[test]
    fn the_last_stretch_of_play_is_read() {
        let r = Run::of(&log(" commit=\"abc1234\"", "card", 154.8, 4954), 60.0);
        assert_eq!((r.lines, r.build.as_str(), r.card.as_str(), r.began.as_str()), (8, "abc1234", "card", "2026-12-02 10:00"));
        let m = |s: &Stats| s.quantile(0.5);
        assert_eq!((m(&r.frame), m(&r.preparing), m(&r.copies)), (154.8, 39.1, 16.0), "loading and menus left out");
        assert_eq!((m(&r.textures), m(&r.texture_mb), m(&r.gpu), m(&r.back), m(&r.draws)), (4.1, 18.7, 23.3, 32.1, 4954.0));
        assert_eq!((r.presents, r.over_100, m(&r.typical), m(&r.worst)), (320.0, 160.0, 100.0, 380.0));
        assert_eq!((m(&r.made), m(&r.again)), (450.3, 400.5));
        assert_eq!(r.waits, Some((200.0, 100.0)));
    }

    #[test]
    fn changes_are_shown_and_unfair_ones_said() {
        let old = Run::of(&log("", "card", 200.0, 5000), 60.0);
        let fair = table(&old, &Run::of(&log(" commit=\"abc1234\"", "card", 100.0, 5100), 60.0), 60.0);
        assert!(fair.contains("-50 %") && fair.contains("Sin avisos"), "{fair}");
        assert!(fair.contains("commit no lo dice") && fair.contains("commit abc1234"), "{fair}");
        let other = table(&old, &Run::of(&log(" commit=\"abc1234+local\"", "other", 100.0, 9000), 60.0), 60.0);
        for said in ["tarjetas distintas", "escena es distinta", "cambios sin commit"] {
            assert!(other.contains(said), "{other}");
        }
    }

    /// The memory line read is the last one up to the end of play; a log of
    /// a version without the texture entries shows a dash for them.
    #[test]
    fn the_memory_line_before_the_end_of_play_is_read() {
        let at = |time: &str, used: u32, more: &str| {
            format!("2026-12-02T{time}.0Z  INFO zip_gpu::memtrend: memory trend, minute 1: private 20000 MB, card used {used} MB, card budget 10500 MB{more}; since the first line: nothing moved 16 MB or more\n")
        };
        let textures = ", title textures 4244 MB, title textures 65408, title textures idle 10 s 1061 MB, title textures idle 60 s 300 MB, textures let go 900 MB, textures let go 7000, textures made again 200 MB";
        let play = log("", "card", 100.0, 5000);
        // (Play ends at 10:02:35; the menu's line comes after it.)
        let old = Run::of(&(at("10:01:00", 9000, "") + &play + &at("10:04:00", 3000, "")), 60.0);
        assert_eq!(old.memory, [Some(9000.0), Some(10500.0), None, None, None, None, None]);
        let new = Run::of(&(at("10:01:00", 9000, "") + &at("10:02:00", 10000, textures) + &play), 60.0);
        assert_eq!(new.memory, [10000.0, 10500.0, 4244.0, 1061.0, 300.0, 900.0, 200.0].map(Some));
        let t = table(&old, &new, 60.0);
        assert!(t.lines().any(|l| l.starts_with("Memoria de la tarjeta en uso (MB)") && l.ends_with("+11 %")), "{t}");
        assert!(t.lines().any(|l| l.starts_with("  sin pedir en 10 s (MB)") && l.contains(" - ") && l.contains("1061.0")), "{t}");
    }

    #[test]
    fn a_log_without_play_says_so() {
        let empty = Run::of("2026-12-02T10:00:00.0Z  INFO zip: zip version=\"0.1.5\"\n", 60.0);
        assert!(table(&empty, &empty, 60.0).contains("pocas mediciones (0 y 0)"));
    }
}
