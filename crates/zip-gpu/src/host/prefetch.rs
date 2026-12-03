//! Pieces of copies in the card's memory brought down ahead, by the compare's
//! own list (`ZIP_PREFETCH`; on by default, `0`: off).
//!
//! The relay lands a flight in two trips to the card: the compare of its
//! copies runs behind the submission's lists, the relay's thread reads which
//! 64 KiB pieces differ, and only then sends a fetch of those pieces and
//! waits for it. On the 7700 XT (run of 3 December, commit e7f04162) the
//! second trip was 15.3 fetches and 24.6 ms a frame for some 30 MB, the
//! bytes themselves a millisecond of the bus: the rest is the queue's way
//! there and back.
//!
//! The pieces a flight's shaders change are nearly always those the last
//! landings found changed (skinning and the like write the same buffers
//! every frame). So the compare's list copies those pieces into memory of
//! ours right behind the compare, in the submission itself: when the
//! compare flags a piece that came down this way, its bytes are there when
//! the flight is landed, and the fetch is left out. A piece the guess
//! missed is fetched as before; one it took for nothing cost a copy on the
//! card.
//!
//! What the bytes are: the piece as the submission's lists left it, which
//! is what the compare hashed. Sends of title bytes to the copy up to the
//! submission's own ([`CardPlan::sent_as`]) are in them, later ones not:
//! they are merged with that number, as a copy-queue fetch is with the
//! newest landed submission's. A piece that a later flight of the same
//! landing may write too is fetched, not taken from the earlier flight's.
//!
//! Off with `ZIP_FETCH_CHECK` (`torn`), which hashes what a fetch brought.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use super::*;
use crate::shadow::Shadow;

/// `ZIP_PREFETCH`: on unless `0`; never with `ZIP_FETCH_CHECK`.
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ZIP_PREFETCH").is_none_or(|v| v != "0")) && !torn::on()
}

/// The most bytes one submission brings down ahead; the rest of its guesses
/// are fetched as before.
const MOST: u64 = 8 << 20;

/// Buffers of [`MOST`] bytes kept for the next submissions.
const POOL_MOST: usize = 48;

/// A piece found changed in the last this many frames is guessed again.
const FRESH: u64 = 2;

/// Pieces found changed lately: (copy, piece) and the frame.
static LATELY: Mutex<Option<HashMap<(u64, u32), u64>>> = Mutex::new(None);

/// Since the last frame-rate line: pieces and bytes brought down ahead;
/// of them taken by a landing, pieces and bytes; landings whose every piece
/// was there (no fetch); pieces still fetched.
static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// Buffer and mapping, [`MOST`] bytes each.
static POOL: Mutex<Vec<(ID3D12Resource, usize)>> = Mutex::new(Vec::new());

/// The compare found piece `piece` of copy `copy` changed.
pub(super) fn changed(copy: u64, piece: u32) {
    let now = crate::frame::current();
    let mut lately = LATELY.lock().unwrap_or_else(|e| e.into_inner());
    let lately = lately.get_or_insert_with(HashMap::new);
    lately.insert((copy, piece), now);
    if lately.len() > 1 << 16 {
        lately.retain(|_, at| now.saturating_sub(*at) <= FRESH);
    }
}

fn guessed(lately: &HashMap<(u64, u32), u64>, now: u64, copy: u64, piece: u32) -> bool {
    lately.get(&(copy, piece)).is_some_and(|&at| now.saturating_sub(at) <= FRESH)
}

/// What one submission brings down ahead.
pub(super) struct Ahead {
    buffer: ID3D12Resource,
    data: usize,
    /// The submission's send number, held ([`crate::shadow::relay_hold`])
    /// until the buffer is given back: the merge keeps out sends after it.
    sent_as: u64,
    /// Copy, from, to (offsets in the copy), where in the buffer.
    pieces: Vec<(Arc<Shadow>, usize, usize, u64)>,
}

impl Ahead {
    /// Where the bytes `[lo, hi)` of `shadow` lie, if they came down.
    fn find(&self, shadow: &Arc<Shadow>, lo: usize, hi: usize) -> Option<usize> {
        self.pieces
            .iter()
            .find(|(s, from, to, _)| Arc::ptr_eq(s, shadow) && *from <= lo && hi <= *to)
            .map(|(_, from, _, at)| self.data + *at as usize + (lo - from))
    }
}

impl Host {
    /// For the plan's compared ranges: the pieces guessed to change, and a
    /// buffer for them. `None`: nothing guessed, or off.
    pub(super) fn prefetch_plan(&self, ranges: &[CardRange], sent_as: u64) -> Option<Ahead> {
        if !on() {
            return None;
        }
        let now = crate::frame::current();
        let mut pieces = Vec::new();
        let mut total = 0u64;
        {
            let lately = LATELY.lock().unwrap_or_else(|e| e.into_inner());
            let lately = lately.as_ref()?;
            'ranges: for r in ranges.iter().filter(|r| r.compared && !r.picked) {
                for p in 0..r.span.pieces {
                    if !guessed(lately, now, r.shadow.id(), r.span.first + p) {
                        continue;
                    }
                    let (lo, hi) = r.shadow.card_piece(&r.span, p);
                    if lo >= hi {
                        continue;
                    }
                    let len = (hi - lo) as u64;
                    if total + len > MOST {
                        break 'ranges;
                    }
                    pieces.push((r.shadow.clone(), lo, hi, total));
                    total = (total + len).next_multiple_of(256);
                }
            }
        }
        if pieces.is_empty() {
            return None;
        }
        let taken = POOL.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let (buffer, data) = match taken {
            Some(kept) => kept,
            None => {
                let (buffer, data) = self.shared_buffer(MOST)?;
                (buffer, data as usize)
            }
        };
        // Before any later submission's sends are noted and old notes
        // dropped (`crate::shadow::card_dirty`, under the same lock).
        crate::shadow::relay_hold(sent_as);
        Some(Ahead { buffer, data, sent_as, pieces })
    }
}

/// Records the copies down into the compare's list, behind the compare.
///
/// # Safety
/// `list` is open; the copies' buffers are alive until the submission ran
/// (the plan holds them).
pub(super) unsafe fn record(list: &ID3D12GraphicsCommandList, ahead: &Ahead) {
    let mut bytes = 0u64;
    for (shadow, lo, hi, at) in &ahead.pieces {
        // SAFETY: as the caller says; within both buffers.
        unsafe { list.CopyBufferRegion(&ahead.buffer, *at, &shadow.buffer, *lo as u64, (*hi - *lo) as u64) };
        bytes += (*hi - *lo) as u64;
    }
    STATS[0].fetch_add(ahead.pieces.len() as u64, Ordering::Relaxed);
    STATS[1].fetch_add(bytes, Ordering::Relaxed);
}

/// The plan is done with: its buffer is kept for the next.
pub(super) fn give_back(ahead: Ahead) {
    crate::shadow::relay_release(ahead.sent_as);
    let mut pool = POOL.lock().unwrap_or_else(|e| e.into_inner());
    if pool.len() < POOL_MOST {
        pool.push((ahead.buffer, ahead.data));
    }
}

/// A piece the landing would fetch, already down: (copy, from, to, where,
/// merged as after send number).
pub(super) type Down = (Arc<Shadow>, usize, usize, usize, u64);

/// Of `pieces` (the landing's, to be fetched): those the last plan of
/// `plans` that may write them brought down ahead, taken out (the others'
/// places in the fetch's buffer laid out again, `total` their bytes).
pub(super) fn take(plans: &[(&CardPlan, u64)], pieces: &mut Vec<(Arc<Shadow>, usize, usize, u64)>, total: &mut u64) -> Vec<Down> {
    if !on() || pieces.is_empty() || plans.iter().all(|p| p.0.ahead.is_none()) {
        return Vec::new();
    }
    let mut down = Vec::new();
    pieces.retain(|(shadow, lo, hi, _)| {
        // The newest plan of the landing that declared these bytes.
        let last = plans.iter().rev().find(|(plan, _)| {
            plan.ranges.iter().any(|r| {
                !r.picked && Arc::ptr_eq(&r.shadow, shadow) && (r.span.from as usize) < *hi && *lo < r.span.to as usize
            })
        });
        let Some((plan, _)) = last else {
            return true;
        };
        match plan.ahead.as_ref().and_then(|a| a.find(shadow, *lo, *hi)) {
            Some(at) => {
                down.push((shadow.clone(), *lo, *hi, at, plan.sent_as));
                false
            }
            None => true,
        }
    });
    let bytes: u64 = down.iter().map(|d| (d.2 - d.1) as u64).sum();
    STATS[2].fetch_add(down.len() as u64, Ordering::Relaxed);
    STATS[3].fetch_add(bytes, Ordering::Relaxed);
    STATS[5].fetch_add(pieces.len() as u64, Ordering::Relaxed);
    if pieces.is_empty() && !down.is_empty() {
        STATS[4].fetch_add(1, Ordering::Relaxed);
    }
    *total = 0;
    for piece in pieces.iter_mut() {
        piece.3 = *total;
        *total += (piece.2 - piece.1) as u64;
    }
    down
}

/// Puts what came down ahead into title memory, as the fetched pieces are
/// ([`Host::relay_card_back`]); the bytes put in.
pub(super) fn merge(down: &[Down]) -> u64 {
    use crate::land;
    if down.is_empty() {
        return 0;
    }
    let mut written = 0u64;
    if land::on() {
        let titles: Vec<(usize, usize)> = down.iter().map(|(shadow, lo, hi, _, _)| (shadow.span().0 as usize + lo, hi - lo)).collect();
        let jobs = land::jobs(&titles);
        let put = AtomicU64::new(0);
        land::each(jobs.len(), &|j| {
            let working = std::time::Instant::now();
            let mut notes = land::Notes::default();
            for run in down[jobs[j].clone()].chunk_by(|a, b| Arc::ptr_eq(&a.0, &b.0) && a.4 == b.4) {
                let addressed: Vec<(usize, usize, usize)> = run.iter().map(|(_, lo, hi, at, _)| (*lo, *hi, *at)).collect();
                // SAFETY: the plan's buffer, mapped; the copy into it ran
                // with its submission, which has landed; it goes back to the
                // pool only after this landing.
                let landed = unsafe { run[0].0.land_card(&addressed, run[0].4, &mut notes) };
                crate::wc::back(run[0].0.span().0 as usize + run[0].1, landed);
                put.fetch_add(landed, Ordering::Relaxed);
            }
            notes.flush();
            land::spent(land::stat::CARD_ALL, working);
        });
        land::count(land::stat::JOBS, jobs.len() as u64);
        written = put.into_inner();
    } else {
        let mut title = Vec::new();
        for (shadow, lo, hi, at, after) in down {
            // SAFETY: as above.
            let gpu = unsafe { std::slice::from_raw_parts(*at as *const u8, hi - lo) };
            let merged = shadow.card_merge_relay(*lo, gpu, *after, &mut title);
            shadow.walls_merged(gpu.len(), merged);
            crate::wc::back(shadow.span().0 as usize + *lo, merged as u64);
            written += merged as u64;
        }
    }
    written
}

/// For the frame-rate line.
pub(super) fn log(frames: f64) {
    if !on() {
        return;
    }
    let s: Vec<f64> = STATS.iter().map(|s| s.swap(0, Ordering::Relaxed) as f64 / frames).collect();
    tracing::info!(
        "pieces brought down ahead by the compare's list, per frame (ZIP_PREFETCH): {:.1} ({:.1} MB), of them {:.1} taken \
         by landings ({:.1} MB); {:.1} pieces fetched still; {:.1} landings with nothing left to fetch",
        s[0],
        s[1] / 1048576.0,
        s[2],
        s[3] / 1048576.0,
        s[5],
        s[4],
    );
}
