//! Buffers of copies of single views' bytes ([`super::exact`]) that nothing
//! holds any more, kept for the next copies of the same size. Views at ring
//! positions ask for some 400 new copies a frame on cards whose raw views
//! begin on 16 bytes; a new buffer each was as many waits for memory to be
//! resident and mapped (`crate::host::mapped`), 0.3 ms of a thread each on
//! an RTX 3070.
//!
//! A buffer comes here when no list and no slot holds it (as it was let go
//! before), and goes out again only when every submission begun or queued at
//! that time has finished, and zeroed, as a new one is.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

/// The largest buffer kept (a buffer takes 64 KiB of memory however small).
const LARGEST: u64 = 64 << 10;
/// The most buffers kept.
const MOST: usize = 4096;
/// How long one is kept that nothing takes.
const IDLE_MS: u64 = 10_000;
const IDLE_FRAMES: u64 = 30;

struct Spare<B> {
    what: B,
    /// The submission that must have finished.
    after: u64,
    /// When it came (`crate::host::moment`).
    since: u64,
}

/// Spares by size, oldest first in each.
struct Spares<B> {
    by_size: HashMap<u64, VecDeque<Spare<B>>>,
    count: usize,
}

impl<B> Spares<B> {
    fn new() -> Self {
        Self { by_size: HashMap::new(), count: 0 }
    }

    /// Keeps `what`, or gives it back where there is no room for it.
    fn put(&mut self, size: u64, what: B, after: u64, since: u64) -> Option<B> {
        if size > LARGEST || self.count >= MOST {
            return Some(what);
        }
        self.by_size.entry(size).or_default().push_back(Spare { what, after, since });
        self.count += 1;
        None
    }

    /// The oldest spare of exactly `size`, if its submissions are finished.
    fn take(&mut self, size: u64, finished: u64) -> Option<B> {
        let line = self.by_size.get_mut(&size)?;
        if line.front()?.after > finished {
            return None;
        }
        self.count -= 1;
        line.pop_front().map(|s| s.what)
    }

    /// Those that may go: their submissions finished, and `idle` by when they
    /// came.
    fn trim(&mut self, finished: u64, idle: impl Fn(u64) -> bool) -> Vec<B> {
        let mut gone = Vec::new();
        for line in self.by_size.values_mut() {
            while line.front().is_some_and(|s| s.after <= finished && idle(s.since)) {
                gone.extend(line.pop_front().map(|s| s.what));
            }
        }
        self.by_size.retain(|_, line| !line.is_empty());
        self.count -= gone.len();
        gone
    }
}

/// A buffer and its mapping.
struct Mapped(ID3D12Resource, *mut u8);
// SAFETY: a free-threaded object; its mapping is used by its one owner.
unsafe impl Send for Mapped {}

static SPARES: Mutex<Option<Spares<Mapped>>> = Mutex::new(None);

/// Keeps a buffer of `size` bytes that nothing but its owner held, mapped at
/// `data`. Where there is no room it is let go.
pub(super) fn put(buffer: ID3D12Resource, data: *mut u8, size: u64) {
    let after = crate::host::submissions().0 + crate::queue::queued();
    let since = crate::host::moment();
    let refused = {
        let mut spares = SPARES.lock().unwrap_or_else(|e| e.into_inner());
        spares.get_or_insert_with(Spares::new).put(size, Mapped(buffer, data), after, since)
    };
    // (Let go outside the lock.)
    drop(refused);
}

/// A buffer of exactly `size` bytes, all zeros, and its mapping.
pub(super) fn take(size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    let finished = crate::host::submissions().1;
    let Mapped(buffer, data) = SPARES.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?.take(size, finished)?;
    // SAFETY: `size` bytes mapped at `data`, which nothing else uses: the
    // buffer was its owner's alone and the card has finished what could
    // name it.
    unsafe { std::ptr::write_bytes(data, 0, size as usize) };
    Some((buffer, data))
}

/// Lets go of the spares nothing took in a while, or of all that the card is
/// done with (`all`: memory is short).
pub(crate) fn trim(all: bool) {
    let finished = crate::host::submissions().1;
    let gone = {
        let mut spares = SPARES.lock().unwrap_or_else(|e| e.into_inner());
        let Some(spares) = spares.as_mut() else { return };
        spares.trim(finished, |since| all || crate::host::long_ago(since, IDLE_MS, IDLE_FRAMES))
    };
    drop(gone);
}

/// Spares kept now.
pub(super) fn kept() -> usize {
    SPARES.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |s| s.count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spare_goes_out_once_its_submissions_finished_and_only_for_its_size() {
        let mut s = Spares::new();
        assert!(s.put(256, 'a', 5, 0).is_none());
        assert!(s.put(256, 'b', 7, 0).is_none());
        assert_eq!(s.take(256, 4), None, "the card may still use it");
        assert_eq!(s.take(512, 9), None, "another size");
        assert_eq!(s.take(256, 5), Some('a'));
        assert_eq!(s.take(256, 6), None);
        assert_eq!(s.take(256, 7), Some('b'));
        assert_eq!((s.take(256, 99), s.count), (None, 0), "each goes out once");
    }

    #[test]
    fn large_ones_and_too_many_are_not_kept() {
        let mut s = Spares::new();
        assert_eq!(s.put(LARGEST + 256, 0, 0, 0), Some(0));
        for i in 0..MOST {
            assert!(s.put(256, i, 0, 0).is_none());
        }
        assert_eq!(s.put(256, MOST, 0, 0), Some(MOST));
        assert!(s.take(256, 0).is_some());
        assert_eq!(s.put(256, MOST, 0, 0), None, "room again");
    }

    #[test]
    fn idle_ones_go_but_not_before_the_card_is_done() {
        let mut s = Spares::new();
        s.put(256, 'a', 1, 10);
        s.put(256, 'b', 1, 30);
        s.put(512, 'c', 9, 10);
        assert_eq!(s.trim(5, |since| since < 20), ['a']);
        assert_eq!(s.count, 2);
        assert_eq!(s.trim(5, |_| true), ['b'], "'c' waits for the card");
        assert_eq!(s.trim(9, |_| true), ['c']);
        assert_eq!(s.count, 0);
    }
}
