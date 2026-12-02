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
//! one and given to the translator's reader, then to its first passes. If
//! they read, the method is the plain compute pipeline with its container
//! taken apart.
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
    take(root)?;
    let count = u32_of(take(4)?) as usize;
    let mut parts = Vec::new();
    for _ in 0..count {
        let word = u32_of(take(4)?);
        take(12)?;
        let size = u64::from_le_bytes(take(8)?.try_into().expect("8 bytes"));
        parts.push((word, take(usize::try_from(size).ok()?)?.to_vec()));
    }
    Some(Dump { slot, rooted: root > 0, parts })
}

/// The words of a description that are its own: the head saved is longer
/// than a 0x218 description (twelve words), and the title keeps those in a
/// row, so what follows is the next one's.
fn own(slot: u32) -> u32 {
    if slot == 0x218 { 12 } else { u32::MAX }
}

/// An `FSPX` table of the four parts of a 0x218 description, as an `ACCC`
/// part holds it (`zip_shader::fspx_program`).
fn fspx(packet: &[u8], pipeline: &[u8], code: &[u8], program: &[u8]) -> Vec<u8> {
    let parts = [(0u32, packet), (1, pipeline), (6, code), (7, program)];
    let mut at = 0x10 + 16 * parts.len();
    let total = at + parts.iter().map(|(_, b)| b.len()).sum::<usize>();
    let mut out = Vec::with_capacity(total);
    out.extend(b"FSPX");
    out.extend(1u32.to_le_bytes());
    out.extend((parts.len() as u32).to_le_bytes());
    out.extend((total as u32).to_le_bytes());
    for (kind, bytes) in parts {
        out.extend(kind.to_le_bytes());
        out.extend((at as u32).to_le_bytes());
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(0u32.to_le_bytes());
        at += bytes.len();
    }
    for (_, bytes) in parts {
        out.extend(bytes);
    }
    out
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

/// How far the translator gets with a 0x218 description taken as a compute
/// program: the step that stopped it and why, or that all of them passed.
fn as_compute(parts: &[(u32, Vec<u8>)]) -> String {
    let part = |word: u32| parts.iter().find(|(w, _)| *w == word).map(|(_, b)| b.as_slice());
    let (Some(packet), Some(pipeline), Some(code), Some(program)) = (part(1), part(3), part(5), part(7))
    else {
        return "a part of the four is missing (it did not read)".to_owned();
    };
    let native = match zip_shader::native::fspx_program(&fspx(packet, pipeline, code, program)) {
        Ok(n) => n,
        Err(e) => return format!("not read as an FSPX program: {}", reason(&e)),
    };
    let p = match zip_shader::spill::build(&native) {
        Ok(p) => p,
        Err(e) => return format!("read, but its code does not lift: {}", reason(&e)),
    };
    match zip_shader::structure::structure(&p) {
        Ok(_) => format!(
            "read, lifted and structured (waves of {} lanes)",
            if native.wave64 { 64 } else { 32 }
        ),
        Err(e) => format!("read and lifted, but not structured: {}", reason(&e)),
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
}

impl Slot {
    fn add(&mut self, d: &Dump) {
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
        if d.slot == 0x218 {
            *self.compute.entry(as_compute(&d.parts)).or_default() += 1;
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
    }
}

/// The report of the dump in `dir`, and how many files were not dumps.
fn summary(dir: &Path) -> Result<(String, usize)> {
    let mut slots: BTreeMap<u32, Slot> = BTreeMap::new();
    let mut other = 0;
    let entries = std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "bin") {
            continue;
        }
        match std::fs::read(&path).ok().as_deref().and_then(parse) {
            Some(d) => slots.entry(d.slot).or_default().add(&d),
            None => other += 1,
        }
    }
    let mut out = String::new();
    for (slot, s) in &slots {
        s.report(*slot, &mut out);
    }
    Ok((out, other))
}

pub fn run(dir: Option<PathBuf>) -> Result<()> {
    let dir = match dir {
        Some(dir) => dir,
        None => zip_core::Config::load()?.cache_dir.join("pso-dump"),
    };
    let (text, other) = summary(&dir)?;
    println!("pipeline descriptions dumped in {}", dir.display());
    if text.is_empty() {
        println!("none found: run the game with ZIP_DUMP_PSO (the launcher's \"Volcar los pipelines\") first");
    }
    print!("{text}");
    if other > 0 {
        println!("\n{other} files there are not dumps of this version");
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
        assert_eq!(as_compute(&parts), "read, lifted and structured (waves of 64 lanes)");
        // Metadata that names another size of code.
        let mut wrong = parts.clone();
        wrong[2].1.extend(END);
        assert_eq!(as_compute(&wrong), "not read as an FSPX program: malformed shader: FSPX code size disagrees");
        assert_eq!(as_compute(&parts[..3]), "a part of the four is missing (it did not read)");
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
        s.add(&d);
        s.add(&d);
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
            "    2: read, lifted and structured (waves of 64 lanes)",
        ] {
            assert!(out.lines().any(|l| l == line), "no line {line:?} in:\n{out}");
        }
    }
}
