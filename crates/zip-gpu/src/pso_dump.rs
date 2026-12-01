//! `ZIP_DUMP_PSO=<dir>`: the descriptions the title hands device methods
//! 0x1c8 and 0x218 (`device::unknown_pipeline`), saved whole, so that the
//! two methods can be written from them away from the game.
//!
//! The 0x1c8 description is not decoded: a root signature, then (address,
//! size) pairs of the parts the title keeps in its own pipeline cache
//! (registers, input layout, the code and metadata of each stage). Each
//! distinct description is one file, `<slot>-<n>-<hash>.bin`:
//!
//! | bytes | what |
//! |-------|------|
//! | 4 | `ZPSO` |
//! | 4 | format version, [`VERSION`] |
//! | 4 | method slot (`0x1c8`, `0x218`) |
//! | 4 | length of the head that follows, [`HEAD`] |
//! | head | the description's first bytes as the title passed them |
//! | 4 | length of the root signature's serialized form; 0 when the first word is not one of ours |
//! | that | the serialized form |
//! | 4 | count of parts |
//!
//! then per part: `u32` the word of the head its address is in, `u32` 0,
//! `u64` address, `u64` size, the bytes. A part is any word that reads as
//! an address followed by a size of 1 byte to 1 MiB whose bytes read. The
//! same description, made again or asked for again (the title asks again
//! for a pipeline it went without), is not written again: what tells two
//! apart is their bytes, not the addresses. Game-derived data: the folder
//! must be outside the repository or in its `cache` folder (rule #1).

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// Raised with any change to the file layout above.
pub(crate) const VERSION: u32 = 1;
/// Bytes of the description saved and searched for parts: past the six
/// pairs of 0x1c8 and the stages a graphics description may add.
pub(crate) const HEAD: usize = 256;
/// The most files per method: the title asks again and again, and what is
/// distinct runs to some thousands.
const FILES: usize = 4096;
/// The largest part read.
const PART: u64 = 1 << 20;

struct Dump {
    dir: PathBuf,
    /// Per method (0x1c8, 0x218): the descriptions written, by hash.
    seen: [HashSet<u64>; 2],
}

/// The dump, when `ZIP_DUMP_PSO` names a folder it may write to.
fn dump() -> Option<&'static Mutex<Dump>> {
    static DUMP: OnceLock<Option<Mutex<Dump>>> = OnceLock::new();
    DUMP.get_or_init(|| {
        let dir = PathBuf::from(std::env::var_os("ZIP_DUMP_PSO").filter(|v| !v.is_empty())?);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            tracing::warn!(dir = %dir.display(), "ZIP_DUMP_PSO: the folder cannot be made: {e}");
            return None;
        }
        if let Err(e) = zip_core::ensure_outside_repo(&dir) {
            tracing::warn!("ZIP_DUMP_PSO: {e}; nothing is dumped");
            return None;
        }
        tracing::info!(dir = %dir.display(), "dumping the descriptions of device methods 0x1c8 and 0x218");
        Some(Mutex::new(Dump { dir, seen: [HashSet::new(), HashSet::new()] }))
    })
    .as_ref()
}

/// One part of a description.
struct Part {
    word: u32,
    at: u64,
    bytes: Vec<u8>,
}

/// The parts of a description head: each word that reads as an address
/// followed by a size whose bytes read.
fn parts(words: &[u64], read: impl Fn(u64, usize) -> Option<Vec<u8>>) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut i = 1;
    while i + 1 < words.len() {
        let (at, size) = (words[i], words[i + 1]);
        if at >= 0x1_0000
            && (1..=PART).contains(&size)
            && let Some(bytes) = read(at, size as usize)
        {
            parts.push(Part {
                word: i as u32,
                at,
                bytes,
            });
            i += 2;
        } else {
            i += 1;
        }
    }
    parts
}

/// What tells two descriptions apart: the method, the root signature and
/// the parts' places and bytes, not their addresses.
fn key(slot: usize, root: &[u8], parts: &[Part]) -> u64 {
    let mut h = DefaultHasher::new();
    slot.hash(&mut h);
    root.hash(&mut h);
    for p in parts {
        (p.word, &p.bytes).hash(&mut h);
    }
    h.finish()
}

/// The file's bytes (the layout in the module's documentation).
fn file(slot: usize, head: &[u8], root: &[u8], parts: &[Part]) -> Vec<u8> {
    let mut f = Vec::with_capacity(
        32 + head.len() + root.len() + parts.iter().map(|p| 24 + p.bytes.len()).sum::<usize>(),
    );
    f.extend(b"ZPSO");
    f.extend(VERSION.to_le_bytes());
    f.extend((slot as u32).to_le_bytes());
    f.extend((head.len() as u32).to_le_bytes());
    f.extend(head);
    f.extend((root.len() as u32).to_le_bytes());
    f.extend(root);
    f.extend((parts.len() as u32).to_le_bytes());
    for p in parts {
        f.extend(p.word.to_le_bytes());
        f.extend(0u32.to_le_bytes());
        f.extend(p.at.to_le_bytes());
        f.extend((p.bytes.len() as u64).to_le_bytes());
        f.extend(&p.bytes);
    }
    f
}

/// Saves the description `desc` of a call to method `slot`, if dumping and
/// not saved before. Reads title memory through the kernel: neither the
/// description nor its parts are known to be mapped.
#[cfg(windows)]
pub(crate) fn description(slot: usize, desc: *const u8) {
    let Some(dump) = dump() else {
        return;
    };
    let read = |at: u64, size: usize| -> Option<Vec<u8>> {
        let mut bytes = vec![0u8; size];
        (at != 0 && crate::host::read_into(at as *const u8, &mut bytes)).then_some(bytes)
    };
    let Some(head) = read(desc as u64, HEAD) else {
        return;
    };
    let words: Vec<u64> = head
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| u64::from_le_bytes(*c))
        .collect();
    let root: &[u8] = match read(words[0], 8) {
        Some(first)
            if u64::from_le_bytes(first.as_slice().try_into().unwrap_or_default())
                == crate::root::functions() as u64 =>
        {
            // SAFETY: one of our root signatures (its first word says so),
            // which the title holds for the call.
            unsafe { crate::root::blob(words[0] as usize as crate::object::This) }
        }
        _ => &[],
    };
    let parts = parts(&words, read);
    let key = key(slot, root, &parts);
    let path = {
        let Ok(mut d) = dump.lock() else {
            return;
        };
        let seen = &mut d.seen[usize::from(slot == 0x218)];
        if seen.len() >= FILES || !seen.insert(key) {
            return;
        }
        let n = seen.len();
        if n == FILES {
            tracing::info!(
                slot = format_args!("{slot:#x}"),
                "ZIP_DUMP_PSO: {FILES} descriptions saved, no more of this method"
            );
        }
        d.dir.join(format!("{slot:03x}-{n:05}-{key:016x}.bin"))
    };
    let bytes = file(slot, &head, root, &parts);
    if let Err(e) = std::fs::File::create(&path).and_then(|mut f| f.write_all(&bytes)) {
        tracing::warn!(path = %path.display(), "ZIP_DUMP_PSO: not written: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_from(memory: &[(u64, Vec<u8>)]) -> impl Fn(u64, usize) -> Option<Vec<u8>> + '_ {
        move |at, size| {
            memory.iter().find_map(|(start, bytes)| {
                let off = at.checked_sub(*start)? as usize;
                bytes.get(off..off + size).map(<[u8]>::to_vec)
            })
        }
    }

    /// The shape of a logged 0x218 description: a root signature, four
    /// pairs, then two addresses and a hash that are not pairs.
    #[test]
    fn parts_are_the_pairs_that_read() {
        let memory = vec![
            (0x9_0000_0000, vec![7u8; 0x400]),
            (0x9_4800_0000, vec![9u8; 0x200]),
        ];
        let words = [
            0x1b0_a3f8_2170, // root signature
            0x9_0000_0000,
            0x1c,
            0x9_0000_0040,
            0x14,
            0x9_4800_0000,
            0x200,
            0x9_0000_0100,
            0x158,
            0x9_0727_f880,
            0x9_0729_77c0, // not a size
            0x1a7e_4b68_5297_a20b,
            0, // not an address
            0x9_0000_0000,
            0x1c,
            0x9_0000_0040,
        ];
        let parts = parts(&words, read_from(&memory));
        let found: Vec<(u32, u64, usize)> = parts
            .iter()
            .map(|p| (p.word, p.at, p.bytes.len()))
            .collect();
        assert_eq!(
            found,
            [
                (1, 0x9_0000_0000, 0x1c),
                (3, 0x9_0000_0040, 0x14),
                (5, 0x9_4800_0000, 0x200),
                (7, 0x9_0000_0100, 0x158),
                (13, 0x9_0000_0000, 0x1c),
            ]
        );
    }

    /// The same parts at other addresses are the same description; other
    /// bytes, another.
    #[test]
    fn descriptions_are_told_apart_by_their_bytes() {
        let part = |at, byte| Part {
            word: 1,
            at,
            bytes: vec![byte; 16],
        };
        let a = key(0x1c8, b"root", &[part(0x1000, 1)]);
        assert_eq!(a, key(0x1c8, b"root", &[part(0x2000, 1)]));
        assert_ne!(a, key(0x1c8, b"root", &[part(0x1000, 2)]));
        assert_ne!(a, key(0x218, b"root", &[part(0x1000, 1)]));
        assert_ne!(a, key(0x1c8, b"other", &[part(0x1000, 1)]));
    }

    #[test]
    fn files_follow_the_documented_layout() {
        let parts = [Part {
            word: 3,
            at: 0xabc,
            bytes: vec![5; 4],
        }];
        let f = file(0x1c8, &[1; 8], &[2; 2], &parts);
        let u32_at = |o: usize| u32::from_le_bytes(f[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(f[o..o + 8].try_into().unwrap());
        assert_eq!(&f[..4], b"ZPSO");
        assert_eq!(u32_at(4), VERSION);
        assert_eq!(u32_at(8), 0x1c8);
        assert_eq!(u32_at(12), 8);
        assert_eq!(&f[16..24], &[1; 8]);
        assert_eq!(u32_at(24), 2);
        assert_eq!(&f[28..30], &[2; 2]);
        assert_eq!(u32_at(30), 1);
        assert_eq!(
            (u32_at(34), u32_at(38), u64_at(42), u64_at(50)),
            (3, 0, 0xabc, 4)
        );
        assert_eq!(&f[58..], &[5; 4]);
    }
}
