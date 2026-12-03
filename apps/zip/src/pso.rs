//! `zip pso`: what the descriptions saved by `ZIP_DUMP_PSO` are made of
//! (device methods 0x1c8 and 0x218, which fail today: `zip-gpu`'s
//! `device::unknown_pipeline` and `pso_dump`), so that the two methods can
//! be written.
//!
//! What it prints is counts, sizes and reasons, no bytes of the game beyond
//! the first word of a part where it tells a format: the text can leave the
//! machine the dump is on.
//!
//! The question it answers for 0x218: its description reads as a root
//! signature and four parts of 0x1c bytes, 0x14 bytes, code and metadata,
//! which is what an `ACCC` part's `FSPX` table holds as its kinds 0, 1, 6
//! and 7 (`zip_shader::fspx_program`). Each description is put together as
//! one, as the device method does, and translated: the method is the plain
//! compute pipeline with its container taken apart.
//!
//! For 0x1c8 (graphics), not understood yet, it prints the shape: which
//! words hold parts, their sizes, which parts decode as GFX10 code, where
//! a part names the size of the code before it, and how a part divides
//! into 32-byte records.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use zip_shader::{ShaderError, gfx10};

/// A file of the dump (`pso_dump`'s layout, version 1).
struct Dump {
    slot: u32,
    /// Whether the description's first word was one of our root signatures.
    rooted: bool,
    /// That root signature's serialized form.
    root: Vec<u8>,
    /// The parts: the word of the description their address was in, and
    /// their bytes.
    parts: Vec<(u32, Vec<u8>)>,
}

fn parse(f: &[u8]) -> Option<Dump> {
    let mut at = 0usize;
    let mut take = |n: usize| {
        let b = f.get(at..at.checked_add(n)?)?;
        at += n;
        Some(b)
    };
    let u32_of = |b: &[u8]| u32::from_le_bytes(b.try_into().expect("4 bytes"));
    if take(4)? != b"ZPSO" || u32_of(take(4)?) != 1 {
        return None;
    }
    let slot = u32_of(take(4)?);
    let head = u32_of(take(4)?) as usize;
    take(head)?;
    let root = u32_of(take(4)?) as usize;
    let root = take(root)?.to_vec();
    let count = u32_of(take(4)?) as usize;
    let mut parts = Vec::new();
    for _ in 0..count {
        let word = u32_of(take(4)?);
        take(12)?;
        let size = u64::from_le_bytes(take(8)?.try_into().expect("8 bytes"));
        parts.push((word, take(usize::try_from(size).ok()?)?.to_vec()));
    }
    Some(Dump { slot, rooted: !root.is_empty(), root, parts })
}

/// The words of a description that are its own: the head saved is longer
/// than a 0x218 description (twelve words), and the title keeps those in a
/// row, so what follows is the next one's.
fn own(slot: u32) -> u32 {
    if slot == 0x218 { 12 } else { u32::MAX }
}

/// An error without where in the code it is, so that the same reason counts
/// as one.
fn reason(e: &ShaderError) -> String {
    match e {
        ShaderError::Isa { reason, .. } => (*reason).to_owned(),
        ShaderError::Unsupported { what, .. } => format!("{what} is not supported"),
        other => other.to_string(),
    }
}

/// What the translator makes of a 0x218 description taken as a compute
/// program, as the device method does (`zip_shader::native::fspx_container`):
/// translated, or the step that stopped it and why.
fn as_compute(parts: &[(u32, Vec<u8>)], root: &[u8]) -> String {
    let part = |word: u32| parts.iter().find(|(w, _)| *w == word).map(|(_, b)| b.as_slice());
    let (Some(packet), Some(pipeline), Some(code), Some(program)) = (part(1), part(3), part(5), part(7))
    else {
        return "a part of the four is missing (it did not read)".to_owned();
    };
    let container = zip_shader::native::fspx_container(packet, pipeline, code, program, root);
    let read = zip_shader::Container::parse(&container).and_then(|c| {
        let part = c.part(zip_shader::FourCC::ACCC).ok_or(ShaderError::Malformed("no ACCC part"))?;
        zip_shader::native::fspx_program(part.data)
    });
    let native = match read {
        Ok(n) => n,
        Err(e) => return format!("not read as an FSPX program: {}", reason(&e)),
    };
    // Root constants are told apart: an `FSPX` table does not say how many
    // there are (`fspx_program` takes them to reach the next parameter).
    let constants = if native.layout.iter().any(|p| p.root == zip_shader::RootType::Constants) {
        ", with root constants"
    } else {
        ""
    };
    // A panic of the translator is an outcome too: in a run it would take
    // the thread that translates with it.
    match std::panic::catch_unwind(|| zip_shader::emit::translate(&container)) {
        // A root signature holds 64 dwords: each user-data dword one, a root constant
        // buffer two, another root view at least one (as a table of one). A program
        // that asks for more translates and is then refused by the card
        // ("host root signature refused" in a run's log).
        Ok(Ok(host))
            if host.user_data_dwords() + 2 * host.root_cbvs.len() as u32
                + (host.root_srvs.len() + host.root_uavs.len()) as u32
                > zip_shader::emit::ROOT_SIGNATURE_DWORDS =>
        {
            format!(
                "read and lowered, but its root signature does not fit{constants}: {} user-data dwords and {} root views",
                host.user_data_dwords(),
                host.root_cbvs.len() + host.root_srvs.len() + host.root_uavs.len(),
            )
        }
        Ok(Ok(_)) => format!("translated (waves of {} lanes{constants})", if native.wave64 { 64 } else { 32 }),
        Ok(Err(e)) => format!("read, but not translated{constants}: {}", reason(&e)),
        Err(panic) => format!(
            "THE TRANSLATOR PANICKED{constants}: {}",
            panic
                .downcast_ref::<&str>()
                .map(|m| (*m).to_owned())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_default()
        ),
    }
}

/// What the files of one method showed.
#[derive(Default)]
struct Slot {
    files: usize,
    rooted: usize,
    /// The words with parts, per description.
    shapes: BTreeMap<Vec<u32>, usize>,
    /// Per word: the sizes of its parts.
    sizes: BTreeMap<u32, BTreeMap<usize, usize>>,
    /// Per word: the first four bytes of its parts.
    first: BTreeMap<u32, BTreeMap<u32, usize>>,
    /// Per word: parts that decode whole as GFX10 code, and of those the
    /// ones with every opcode known.
    code: BTreeMap<u32, [usize; 2]>,
    /// Parts that name the size of the part before them: by word, offset
    /// of the number in the part, and its unit.
    names: BTreeMap<(u32, usize, &'static str), usize>,
    /// Parts that are a header and whole 32-byte records: by word and
    /// header size, the first byte of each record.
    records: BTreeMap<(u32, usize), BTreeMap<u8, usize>>,
    /// 0x218: [`as_compute`].
    compute: BTreeMap<String, usize>,
    /// 0x218: the kinds of resources the programs read, as their metadata
    /// names them.
    resources: BTreeMap<String, usize>,
}

impl Slot {
    /// `compute`: [`as_compute`] of a 0x218 description.
    fn add(&mut self, d: &Dump, compute: Option<String>) {
        self.files += 1;
        self.rooted += usize::from(d.rooted);
        let parts: Vec<&(u32, Vec<u8>)> = d.parts.iter().filter(|(w, _)| *w < own(d.slot)).collect();
        *self.shapes.entry(parts.iter().map(|(w, _)| *w).collect()).or_default() += 1;
        for (i, (word, bytes)) in parts.iter().enumerate() {
            *self.sizes.entry(*word).or_default().entry(bytes.len()).or_default() += 1;
            if let Some(first) = bytes.first_chunk::<4>() {
                *self.first.entry(*word).or_default().entry(u32::from_le_bytes(*first)).or_default() += 1;
            }
            if let Ok(list) = gfx10::decode(bytes) {
                let code = self.code.entry(*word).or_default();
                code[0] += 1;
                code[1] += usize::from(list.iter().all(|i| i.name().is_some()));
            }
            if let Some((_, before)) = i.checked_sub(1).map(|b| parts[b]) {
                for (k, n) in bytes.chunks_exact(4).take(8).enumerate() {
                    let n = u32::from_le_bytes(n.try_into().expect("4 bytes")) as usize;
                    if n == before.len() {
                        *self.names.entry((*word, 4 * k, "bytes")).or_default() += 1;
                    } else if n * 4 == before.len() {
                        *self.names.entry((*word, 4 * k, "dwords")).or_default() += 1;
                    }
                }
            }
            for header in [0x10usize, 0x18] {
                if bytes.len() > header && (bytes.len() - header).is_multiple_of(32) {
                    let tags = self.records.entry((*word, header)).or_default();
                    for r in bytes[header..].chunks_exact(32) {
                        *tags.entry(r[0]).or_default() += 1;
                    }
                }
            }
        }
        if let Some(compute) = compute {
            *self.compute.entry(compute).or_default() += 1;
        }
        if d.slot == 0x218 {
            // The resources its code reads (records 0x41 of the metadata).
            if let Some((_, program)) = d.parts.iter().find(|(w, _)| *w == 7) {
                let le = |e: &[u8], at: usize| u32::from_le_bytes(e[at..at + 4].try_into().expect("4 bytes"));
                for e in program.get(0x18..).unwrap_or(&[]).chunks_exact(32).filter(|e| e[0] == 0x41) {
                    // What is not a table's is rare enough to say whole.
                    let key = if e[5] == 3 {
                        format!("root type 3, resource type {}, {} descriptor dwords", e[4], e[20])
                    } else {
                        format!(
                            "root type {}, resource type {}, table offset {}, register {}, word at 16 {:#x}, \
                             {} descriptor dwords, user-data dword {}, root slot {}, words at 24 {:#x} {:#x}",
                            e[5],
                            e[4],
                            le(e, 8),
                            le(e, 12),
                            le(e, 16),
                            e[20],
                            e[21],
                            e[22],
                            le(e, 24),
                            le(e, 28),
                        )
                    };
                    *self.resources.entry(key).or_default() += 1;
                }
            }
        }
    }

    fn report(&self, slot: u32, out: &mut String) {
        let _ = writeln!(
            out,
            "\nmethod {slot:#x}: {} descriptions, {} with one of our root signatures first",
            self.files, self.rooted
        );
        // The most first.
        let most = |counts: Vec<(String, usize)>, top: usize| -> String {
            let mut counts = counts;
            counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
            let more = counts.len().saturating_sub(top);
            let mut text: Vec<String> = counts.iter().take(top).map(|(what, n)| format!("{what} x{n}")).collect();
            if more > 0 {
                text.push(format!("{more} more"));
            }
            text.join(", ")
        };
        let _ = writeln!(out, "  words with parts:");
        let mut shapes: Vec<_> = self.shapes.iter().collect();
        shapes.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        for (words, n) in shapes.iter().take(8) {
            let _ = writeln!(out, "    {words:?} x{n}");
        }
        if shapes.len() > 8 {
            let _ = writeln!(out, "    {} more", shapes.len() - 8);
        }
        for (word, sizes) in &self.sizes {
            let count: usize = sizes.values().sum();
            let (least, most_bytes) = (sizes.keys().next().unwrap_or(&0), sizes.keys().next_back().unwrap_or(&0));
            let _ = writeln!(
                out,
                "  word {word}: {count} parts of {least:#x} to {most_bytes:#x} bytes ({} sizes: {})",
                sizes.len(),
                most(sizes.iter().map(|(s, n)| (format!("{s:#x}"), *n)).collect(), 4)
            );
            if let Some(first) = self.first.get(word) {
                let _ = writeln!(
                    out,
                    "    first word: {}",
                    most(first.iter().map(|(v, n)| (format!("{v:#x}"), *n)).collect(), 3)
                );
            }
            if let Some([decoded, named]) = self.code.get(word) {
                let _ = writeln!(
                    out,
                    "    decode whole as GFX10 code: {decoded} ({named} with every opcode known)"
                );
            }
            for ((_, at, unit), n) in self.names.iter().filter(|((w, ..), _)| w == word) {
                let _ = writeln!(out, "    at +{at:#x} the size of the part before it, in {unit}: {n}");
            }
            for ((_, header), tags) in self.records.iter().filter(|((w, _), _)| w == word) {
                let _ = writeln!(
                    out,
                    "    as a header of {header:#x} bytes and 32-byte records, the records' first bytes: {}",
                    most(tags.iter().map(|(t, n)| (format!("{t:#x}"), *n)).collect(), 6)
                );
            }
        }
        if !self.compute.is_empty() {
            let _ = writeln!(out, "  taken as a compute program (an FSPX table of the parts at words 1, 3, 5, 7):");
            let mut outcomes: Vec<_> = self.compute.iter().collect();
            outcomes.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
            for (what, n) in outcomes {
                let _ = writeln!(out, "    {n}: {what}");
            }
        }
        if !self.resources.is_empty() {
            let _ = writeln!(out, "  the resources their code reads:");
            let mut kinds: Vec<_> = self.resources.iter().collect();
            kinds.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
            for (what, n) in kinds {
                let _ = writeln!(out, "    {n}: {what}");
            }
        }
    }
}

/// A description whose translation takes longer than this is named while
/// it runs: one that never ends would hang a run the same way.
const SLOW: std::time::Duration = std::time::Duration::from_secs(20);

/// [`as_compute`] of each 0x218 description of `dumps`, on every core.
fn outcomes(dumps: &[(String, Dump)], kept: &Path) -> Vec<Option<String>> {
    use std::io::Write;
    use std::sync::Mutex;
    // The title makes the same program many times over: each is translated
    // once, at the first description with its parts and root signature.
    let mut firsts: std::collections::HashMap<(&[(u32, Vec<u8>)], &[u8]), usize> = std::collections::HashMap::new();
    let first: Vec<usize> = dumps
        .iter()
        .enumerate()
        .map(|(i, (_, d))| *firsts.entry((&d.parts[..], &d.root[..])).or_insert(i))
        .collect();
    // Each outcome goes to the kept file as it comes (a later line of a name
    // is the one read), so a pass cut short leaves what it got to.
    let log = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(kept).ok());
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let next = AtomicUsize::new(0);
    let done = AtomicBool::new(false);
    // What each thread is at, since when, and whether it was named as slow.
    let at: Vec<Mutex<Option<(usize, std::time::Instant, bool)>>> = (0..threads).map(|_| Mutex::new(None)).collect();
    let out: Vec<Mutex<Option<String>>> = dumps.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        let workers: Vec<_> = at
            .iter()
            .map(|mine| {
                scope.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some((_, d)) = dumps.get(i) else { break };
                        if d.slot != 0x218 || first[i] != i {
                            continue;
                        }
                        *mine.lock().unwrap_or_else(|e| e.into_inner()) = Some((i, std::time::Instant::now(), false));
                        let outcome = as_compute(&d.parts, &d.root);
                        if let Some(file) = log.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                            let lines: String = (i..dumps.len())
                                .filter(|&j| first[j] == i)
                                .map(|j| format!("{}	{outcome}
", dumps[j].0))
                                .collect();
                            let _ = file.write_all(lines.as_bytes());
                        }
                        *out[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
                        *mine.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    }
                })
            })
            .collect();
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(500));
                for slot in &at {
                    if let Some((i, since, said)) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
                        && !*said
                        && since.elapsed() > SLOW
                    {
                        *said = true;
                        eprintln!("{}: more than {} s in the translator, still at it", dumps[*i].0, SLOW.as_secs());
                    }
                }
            }
        });
        for w in workers {
            let _ = w.join();
        }
        done.store(true, Ordering::Relaxed);
    });
    let out: Vec<Option<String>> = out.into_iter().map(|o| o.into_inner().unwrap_or_else(|e| e.into_inner())).collect();
    (0..out.len()).map(|i| out[first[i]].clone().filter(|_| dumps[i].1.slot == 0x218)).collect()
}

/// The report of the dump in `dir`, and how many files were not dumps.
/// Where the outcome of each 0x218 description is kept between calls: a file
/// beside the dump's folder (a run that dumps makes the folder anew), a line
/// per file of the dump, its name, a tab, [`as_compute`]'s answer.
fn outcomes_file(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push("-outcomes.txt");
    dir.with_file_name(name)
}

fn saved_outcomes(dir: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(outcomes_file(dir))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(name, outcome)| (name.to_owned(), outcome.to_owned()))
        .collect()
}

/// The report of the dump in `dir`, and how many files were not dumps.
/// With `only`, of the 0x218 descriptions alone whose outcome the last time
/// had that text in it: a change to the translator is tried on the programs
/// it is for in seconds, where all of them take minutes.
fn summary(dir: &Path, only: Option<&str>) -> Result<(String, usize)> {
    let mut saved = saved_outcomes(dir);
    // Nothing kept to choose by: all of them, which also keeps their outcomes.
    let only = only.filter(|_| !saved.is_empty());
    let mut dumps = Vec::new();
    let mut other = 0;
    let entries = std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "bin") {
            continue;
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Some(text) = only
            && !saved.get(&name).is_some_and(|outcome| outcome.contains(text))
        {
            continue;
        }
        match std::fs::read(&path).ok().as_deref().and_then(parse) {
            Some(d) => dumps.push((name, d)),
            None => other += 1,
        }
    }
    let mut slots: BTreeMap<u32, Slot> = BTreeMap::new();
    for ((name, d), compute) in dumps.iter().zip(outcomes(&dumps, &outcomes_file(dir))) {
        if let Some(outcome) = &compute {
            saved.insert(name.clone(), outcome.clone());
        }
        slots.entry(d.slot).or_default().add(d, compute);
    }
    let text: String = saved.iter().map(|(name, outcome)| format!("{name}\t{outcome}\n")).collect();
    // (Not kept: the next call translates them all again.)
    let _ = std::fs::write(outcomes_file(dir), text);
    let mut out = String::new();
    for (slot, s) in &slots {
        s.report(*slot, &mut out);
    }
    Ok((out, other))
}

/// The 0x218 description of `dir` with the least code whose outcome
/// ([`as_compute`]) has `what` in it, listed for reading: its file, what
/// stopped it and where, its root parameters and resources, and its code.
fn show(dir: &Path, what: &str) -> Result<()> {
    // Sixteen hex digits are the name a run's log gives a shader (the start of
    // its container's hash, `hash=` in "shader does not translate"): the
    // description that makes that container, whatever its outcome.
    let by_hash = what.len() == 16 && what.bytes().all(|b| b.is_ascii_hexdigit());
    let named = |d: &Dump| {
        let part = |word: u32| d.parts.iter().find(|(w, _)| *w == word).map_or(&[][..], |(_, b)| b.as_slice());
        let container = zip_shader::native::fspx_container(part(1), part(3), part(5), part(7), &d.root);
        blake3::hash(&container).to_hex()[..16].eq_ignore_ascii_case(what)
    };
    // By the outcomes kept from the last report, where there are any: only
    // the programs that had `what` then are translated again.
    let saved = if by_hash { BTreeMap::new() } else { saved_outcomes(dir) };
    // The candidates by the length of their code, and the first of them that
    // still has `what`: the short ones are translated in no time.
    let mut candidates: Vec<(usize, String, Dump)> = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !saved.is_empty() && !saved.get(&name).is_some_and(|outcome| outcome.contains(what)) {
            continue;
        }
        let Some(d) = std::fs::read(&path).ok().as_deref().and_then(parse) else {
            continue;
        };
        if d.slot != 0x218 {
            continue;
        }
        let code = d.parts.iter().find(|(w, _)| *w == 5).map_or(usize::MAX, |(_, b)| b.len());
        candidates.push((code, path.display().to_string(), d));
    }
    candidates.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let least = candidates
        .into_iter()
        .find(|(_, _, d)| if by_hash { named(d) } else { as_compute(&d.parts, &d.root).contains(what) })
        .map(|(code, name, d)| (name, d, code));
    let Some((name, d, _)) = least else {
        println!("no 0x218 description there whose outcome has {what:?} in it");
        return Ok(());
    };
    let part = |word: u32| d.parts.iter().find(|(w, _)| *w == word).map_or(&[][..], |(_, b)| b.as_slice());
    let container = zip_shader::native::fspx_container(part(1), part(3), part(5), part(7), &d.root);
    let c = zip_shader::Container::parse(&container)?;
    let native = zip_shader::native::fspx_program(c.part(zip_shader::FourCC::ACCC).context("no ACCC part")?.data)?;
    println!("{name}");
    println!("{}", as_compute(&d.parts, &d.root));
    match std::panic::catch_unwind(|| zip_shader::emit::translate(&container)) {
        Ok(Err(e)) => println!("{e}"),
        // What the host is asked to bind for it: a root signature has room for 64
        // dwords, a table one, a root view two, each user-data dword one.
        Ok(Ok(host)) => println!(
            "host: {} user-data dwords (the last at {:?}), root views {} constant buffers {} read {} written, {} static samplers",
            host.user_data.len(),
            host.user_data.iter().map(|u| u.index).max(),
            host.root_cbvs.len(),
            host.root_srvs.len(),
            host.root_uavs.len(),
            host.static_samplers.len(),
        ),
        Err(_) => {}
    }
    println!("{:?}", native.io);
    for p in &native.layout {
        println!("  {p:?}");
    }
    for u in &native.used {
        println!("  {u:?}");
    }
    for i in gfx10::decode(&native.code)? {
        println!("{}", crate::shader::format_instruction(&i, native.wave64));
    }
    Ok(())
}

pub fn run(dir: Option<PathBuf>, show_what: Option<String>, only: Option<String>) -> Result<()> {
    let dir = match dir {
        Some(dir) => dir,
        None => zip_core::Config::load()?.cache_dir.join("pso-dump"),
    };
    if let Some(what) = show_what {
        return show(&dir, &what);
    }
    let (text, other) = summary(&dir, only.as_deref())?;
    println!("pipeline descriptions dumped in {}", dir.display());
    if text.is_empty() {
        println!("none found: run the game with ZIP_DUMP_PSO (the launcher's \"Volcar los pipelines\") first");
    }
    print!("{text}");
    if other > 0 {
        println!("
{other} files there are not dumps of this version");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file as `pso_dump` writes it.
    fn file(slot: u32, root: &[u8], parts: &[(u32, &[u8])]) -> Vec<u8> {
        let mut f = Vec::new();
        f.extend(b"ZPSO");
        f.extend(1u32.to_le_bytes());
        f.extend(slot.to_le_bytes());
        f.extend(8u32.to_le_bytes());
        f.extend([0; 8]);
        f.extend((root.len() as u32).to_le_bytes());
        f.extend(root);
        f.extend((parts.len() as u32).to_le_bytes());
        for (word, bytes) in parts {
            f.extend(word.to_le_bytes());
            f.extend(0u32.to_le_bytes());
            f.extend(0x9_0000_0000u64.to_le_bytes());
            f.extend((bytes.len() as u64).to_le_bytes());
            f.extend(*bytes);
        }
        f
    }

    /// `s_endpgm`.
    const END: [u8; 4] = 0xBF81_0000u32.to_le_bytes();

    /// The parts of a compute program that only ends: pipeline registers
    /// (a group of 8x8x1 threads), a hash, the code, and metadata with the
    /// hash record alone.
    fn compute() -> [Vec<u8>; 4] {
        let mut packet = vec![0u8; 0x1c];
        packet[0x0c..0x12].copy_from_slice(&[8, 0, 8, 0, 1, 0]);
        let mut program = Vec::new();
        program.extend(0x403u32.to_le_bytes());
        program.extend((0x18u32 + 32 - 0x14).to_le_bytes());
        program.extend(1u32.to_le_bytes());
        program.extend([0; 12]);
        program.extend([0x43; 1]);
        program.extend([0; 31]);
        [packet, vec![0; 0x14], END.to_vec(), program]
    }

    #[test]
    fn files_of_the_dump_are_read() {
        let d = parse(&file(0x218, b"root", &[(1, &[1, 2, 3]), (5, &[4])])).unwrap();
        assert_eq!(d.slot, 0x218);
        assert!(d.rooted);
        assert_eq!(d.parts, [(1, vec![1, 2, 3]), (5, vec![4])]);
        assert!(!parse(&file(0x1c8, b"", &[])).unwrap().rooted);
        // Cut short, and another version.
        let whole = file(0x218, b"root", &[(1, &[1, 2, 3])]);
        assert!(parse(&whole[..whole.len() - 1]).is_none());
        let mut later = whole;
        later[4] = 2;
        assert!(parse(&later).is_none());
    }

    #[test]
    fn a_description_of_four_parts_reads_as_a_compute_program() {
        let [packet, pipeline, code, program] = compute();
        let parts = vec![(1, packet), (3, pipeline), (5, code.clone()), (7, program.clone())];
        assert_eq!(as_compute(&parts, &[]), "translated (waves of 64 lanes)");
        // Metadata that names another size of code.
        let mut wrong = parts.clone();
        wrong[2].1.extend(END);
        assert_eq!(as_compute(&wrong, &[]), "not read as an FSPX program: malformed shader: FSPX code size disagrees");
        assert_eq!(as_compute(&parts[..3], &[]), "a part of the four is missing (it did not read)");
    }

    #[test]
    fn the_report_says_the_shape_of_each_method() {
        let [packet, pipeline, code, program] = compute();
        let mut s = Slot::default();
        let d = parse(&file(
            0x218,
            b"root",
            // (Word 13 is the next description's.)
            &[(1, &packet), (3, &pipeline), (5, &code), (7, &program), (13, &packet)],
        ))
        .unwrap();
        s.add(&d, Some(as_compute(&d.parts, &d.root)));
        s.add(&d, Some(as_compute(&d.parts, &d.root)));
        let mut out = String::new();
        s.report(0x218, &mut out);
        for line in [
            "method 0x218: 2 descriptions, 2 with one of our root signatures first",
            "    [1, 3, 5, 7] x2",
            "  word 1: 2 parts of 0x1c to 0x1c bytes (1 sizes: 0x1c x2)",
            "  word 5: 2 parts of 0x4 to 0x4 bytes (1 sizes: 0x4 x2)",
            "    decode whole as GFX10 code: 2 (2 with every opcode known)",
            "    first word: 0x403 x2",
            "    at +0x8 the size of the part before it, in dwords: 2",
            "    as a header of 0x18 bytes and 32-byte records, the records' first bytes: 0x43 x2",
            "    2: translated (waves of 64 lanes)",
        ] {
            assert!(out.lines().any(|l| l == line), "no line {line:?} in:\n{out}");
        }
    }
}
