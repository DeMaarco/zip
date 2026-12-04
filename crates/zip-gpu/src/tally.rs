//! `ZIP_SHARED_TALLY=1` (diagnostics, off): live bytes of buffers in the
//! PC's memory the card shares (upload and shared buffers), by the line of
//! code that asked for them, for the memory heartbeat. Each buffer carries a
//! COM object of ours as private data; the buffer's last release releases it
//! and takes its bytes off its line.
//!
//! The card's own memory the same way ([`CardTally`], `ZIP_CARD_TALLY=0`:
//! not counted): every committed resource and heap of ours in it, by line,
//! and what the system counts beyond them (the driver's, and what is made
//! another way). On an RX 7700 XT (2026-12-04) 1.7 GB of the card's 10.7 GB
//! were in none of the stats panel's parts.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ZIP_SHARED_TALLY").is_some_and(|v| v == "1"))
}

type ByLine = Mutex<Option<HashMap<&'static std::panic::Location<'static>, (u64, u64)>>>;

static LIVE: ByLine = Mutex::new(None);
/// [`LIVE`] of the card's memory ([`CardTally`]).
static CARD: ByLine = Mutex::new(None);

fn add(map: &ByLine, at: &'static std::panic::Location<'static>, bytes: u64, sign: i64) {
    let mut live = map.lock().unwrap_or_else(|e| e.into_inner());
    let e = live.get_or_insert_with(HashMap::new).entry(at).or_insert((0, 0));
    if sign > 0 {
        (e.0, e.1) = (e.0 + bytes, e.1 + 1);
    } else {
        (e.0, e.1) = (e.0.saturating_sub(bytes), e.1.saturating_sub(1));
    }
}

static FRESH: Mutex<Option<HashMap<&'static std::panic::Location<'static>, (u64, u64)>>> = Mutex::new(None);

/// Buffers made since the last call, by line, the most bytes first: what
/// allocation hitches come from.
pub(crate) fn top_fresh(n: usize) -> String {
    let taken = FRESH.lock().unwrap_or_else(|e| e.into_inner()).take();
    let mut v: Vec<_> = taken.into_iter().flatten().map(|(at, (b, c))| (b, c, at)).collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    v.iter()
        .take(n)
        .map(|(b, c, at)| format!("{}:{} {} MiB ({c})", at.file().rsplit(['/', '\\']).next().unwrap_or(""), at.line(), b >> 20))
        .collect::<Vec<_>>()
        .join(", ")
}

static USED: Mutex<Option<HashMap<&'static std::panic::Location<'static>, (u64, u64)>>> = Mutex::new(None);

/// `bytes` of list scratch asked for at `at`.
pub(crate) fn used(at: &'static std::panic::Location<'static>, bytes: u64) {
    let mut u = USED.lock().unwrap_or_else(|e| e.into_inner());
    let e = u.get_or_insert_with(HashMap::new).entry(at).or_insert((0, 0));
    (e.0, e.1) = (e.0 + bytes, e.1 + 1);
}

/// List scratch asked for since the last call, by line, the most first.
pub(crate) fn top_used(n: usize) -> String {
    let taken = USED.lock().unwrap_or_else(|e| e.into_inner()).take();
    let mut v: Vec<_> = taken.into_iter().flatten().map(|(at, (b, c))| (b, c, at)).collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    v.iter()
        .take(n)
        .map(|(b, c, at)| format!("{}:{} {} MiB ({c})", at.file().rsplit(['/', '\\']).next().unwrap_or(""), at.line(), b >> 20))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The lines holding the most, as text: `file:line MiB (count)`.
pub(crate) fn top(n: usize) -> String {
    top_of(&LIVE, n).2
}

/// Of `map`: the bytes and objects of all its lines, and the `n` holding
/// the most as text.
fn top_of(map: &ByLine, n: usize) -> (u64, u64, String) {
    let live = map.lock().unwrap_or_else(|e| e.into_inner());
    let mut v: Vec<_> = live.iter().flatten().map(|(at, &(b, c))| (b, c, *at)).collect();
    v.sort_by_key(|x| std::cmp::Reverse(x.0));
    let (bytes, count) = v.iter().fold((0, 0), |(b, c), x| (b + x.0, c + x.1));
    let text = v
        .iter()
        .take(n)
        .map(|(b, c, at)| format!("{}:{} {} MiB ({c})", at.file().rsplit(['/', '\\']).next().unwrap_or(""), at.line(), b >> 20))
        .collect::<Vec<_>>()
        .join(", ");
    (bytes, count, text)
}

/// The card's memory of ours ([`CardTally`]): bytes and objects in all,
/// and the `n` lines holding the most.
pub(crate) fn card_top(n: usize) -> (u64, u64, String) {
    top_of(&CARD, n)
}

/// Whether the card's memory of ours is counted by line (`ZIP_CARD_TALLY=0`:
/// not).
pub(crate) fn card_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ZIP_CARD_TALLY").is_none_or(|v| v != "0"))
}

/// Whether memory of heap properties `p` is the card's own: a default heap,
/// a custom one in the card's pool, or one the CPU writes through the bus
/// into the card (`GPU_UPLOAD`).
fn local(p: &D3D12_HEAP_PROPERTIES) -> bool {
    const GPU_UPLOAD: i32 = 5;
    p.Type == D3D12_HEAP_TYPE_DEFAULT
        || p.Type.0 == GPU_UPLOAD
        || (p.Type == D3D12_HEAP_TYPE_CUSTOM && p.MemoryPoolPreference == D3D12_MEMORY_POOL_L1)
}

/// Creation of committed resources and heaps that counts what lands in the
/// card's memory by the caller's line ([`card_top`]), until its last
/// release. The same arguments as the device's methods.
pub(crate) trait CardTally {
    /// `CreateCommittedResource`, counted.
    #[track_caller]
    unsafe fn create_committed<T: Interface>(
        &self,
        properties: *const D3D12_HEAP_PROPERTIES,
        flags: D3D12_HEAP_FLAGS,
        desc: *const D3D12_RESOURCE_DESC,
        state: D3D12_RESOURCE_STATES,
        clear: Option<*const D3D12_CLEAR_VALUE>,
        out: *mut Option<T>,
    ) -> windows::core::Result<()>;

    /// `CreateHeap`, counted.
    #[track_caller]
    unsafe fn create_heap<T: Interface>(&self, desc: *const D3D12_HEAP_DESC, out: *mut Option<T>) -> windows::core::Result<()>;
}

impl CardTally for ID3D12Device {
    #[track_caller]
    unsafe fn create_committed<T: Interface>(
        &self,
        properties: *const D3D12_HEAP_PROPERTIES,
        flags: D3D12_HEAP_FLAGS,
        desc: *const D3D12_RESOURCE_DESC,
        state: D3D12_RESOURCE_STATES,
        clear: Option<*const D3D12_CLEAR_VALUE>,
        out: *mut Option<T>,
    ) -> windows::core::Result<()> {
        let at = std::panic::Location::caller();
        // SAFETY: the caller's, as for the device's method.
        let made = unsafe { self.CreateCommittedResource(properties, flags, desc, state, clear, out) };
        if made.is_ok() && card_on() {
            // SAFETY: the caller's pointers, read once; `out` was just written.
            unsafe {
                if let (Some(p), Some(d), Some(o)) = (properties.as_ref(), desc.as_ref(), out.as_ref().and_then(Option::as_ref))
                    && local(p)
                    && let Ok(object) = o.cast::<ID3D12Object>()
                {
                    let bytes = self.GetResourceAllocationInfo(0, std::slice::from_ref(d)).SizeInBytes;
                    tag(&object, bytes, at, true);
                }
            }
        }
        made
    }

    #[track_caller]
    unsafe fn create_heap<T: Interface>(&self, desc: *const D3D12_HEAP_DESC, out: *mut Option<T>) -> windows::core::Result<()> {
        let at = std::panic::Location::caller();
        // SAFETY: the caller's, as for the device's method.
        let made = unsafe { self.CreateHeap(desc, out) };
        if made.is_ok() && card_on() {
            // SAFETY: as above.
            unsafe {
                if let (Some(d), Some(o)) = (desc.as_ref(), out.as_ref().and_then(Option::as_ref))
                    && local(&d.Properties)
                    && let Ok(object) = o.cast::<ID3D12Object>()
                {
                    tag(&object, d.SizeInBytes, at, true);
                }
            }
        }
        made
    }
}

#[repr(C)]
struct Tag {
    methods: &'static [*const (); 3],
    references: AtomicU32,
    at: &'static std::panic::Location<'static>,
    bytes: u64,
    /// Of the card's memory ([`CARD`]), not the shared ([`LIVE`]).
    card: bool,
}

struct Methods([*const (); 3]);
// SAFETY: function addresses only.
unsafe impl Sync for Methods {}
static METHODS: Methods = Methods([query as *const (), add_ref as *const (), release as *const ()]);

unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: COM's arguments.
    unsafe {
        if out.is_null() {
            return HRESULT(0x8000_4003_u32 as i32);
        }
        if iid.as_ref().is_some_and(|iid| *iid == IUnknown::IID) {
            add_ref(this);
            *out = this;
            return HRESULT(0);
        }
        *out = std::ptr::null_mut();
    }
    HRESULT(0x8000_4002_u32 as i32)
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    // SAFETY: one of ours, alive while a reference is.
    unsafe { (*this.cast::<Tag>()).references.fetch_add(1, Ordering::Relaxed) + 1 }
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    // SAFETY: as above; the last reference frees the box.
    unsafe {
        let left = (*this.cast::<Tag>()).references.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            let gone = Box::from_raw(this.cast::<Tag>());
            add(if gone.card { &CARD } else { &LIVE }, gone.at, gone.bytes, -1);
        }
        left
    }
}

/// Counts `buffer` (`bytes`) under `at` until its last release.
pub(crate) fn made(buffer: &ID3D12Resource, bytes: u64, at: &'static std::panic::Location<'static>) {
    {
        let mut f = FRESH.lock().unwrap_or_else(|e| e.into_inner());
        let e = f.get_or_insert_with(HashMap::new).entry(at).or_insert((0, 0));
        (e.0, e.1) = (e.0 + bytes, e.1 + 1);
    }
    if let Ok(object) = buffer.cast::<ID3D12Object>() {
        tag(&object, bytes, at, false);
    }
}

/// Counts `object` (`bytes`) under `at` in the card's map or the shared one
/// until its last release.
fn tag(object: &ID3D12Object, bytes: u64, at: &'static std::panic::Location<'static>, card: bool) {
    // One key each: a resource may be in both.
    const SHARED_KEY: GUID = GUID::from_u128(0x2b7d_51c4_8e0a_4f3b_9c61_0d5e_a4f7_13c9);
    const CARD_KEY: GUID = GUID::from_u128(0x6e1f_a832_47c0_4d9b_b215_93c8_0f6a_d2e4);
    let map = if card { &CARD } else { &LIVE };
    let tag = Box::into_raw(Box::new(Tag { methods: &METHODS.0, references: AtomicU32::new(1), at, bytes, card }));
    // (Counted first: if the object takes no tag, the tag's drop here takes
    // the bytes off again.)
    add(map, at, bytes, 1);
    // SAFETY: a COM object of ours with one reference, dropped at the end;
    // the object takes its own (and releases it at its last release, which
    // takes the bytes off).
    unsafe {
        let tagged = IUnknown::from_raw(tag.cast());
        let _ = object.SetPrivateDataInterface(if card { &CARD_KEY } else { &SHARED_KEY }, &tagged);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cards_memory_is_default_custom_in_its_pool_or_written_through_the_bus() {
        let of = |t: i32, pool: D3D12_MEMORY_POOL| D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE(t), MemoryPoolPreference: pool, ..Default::default() };
        assert!(local(&of(D3D12_HEAP_TYPE_DEFAULT.0, D3D12_MEMORY_POOL_UNKNOWN)));
        assert!(local(&of(5, D3D12_MEMORY_POOL_UNKNOWN)));
        assert!(local(&of(D3D12_HEAP_TYPE_CUSTOM.0, D3D12_MEMORY_POOL_L1)));
        assert!(!local(&of(D3D12_HEAP_TYPE_CUSTOM.0, D3D12_MEMORY_POOL_L0)));
        assert!(!local(&of(D3D12_HEAP_TYPE_UPLOAD.0, D3D12_MEMORY_POOL_UNKNOWN)));
        assert!(!local(&of(D3D12_HEAP_TYPE_READBACK.0, D3D12_MEMORY_POOL_UNKNOWN)));
    }
}
