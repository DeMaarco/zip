//! What the detailed view of the panel reads from Windows: the process's and
//! the PC's memory, the process's disk traffic, and the card's sensors.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::LUID;

/// Memory in bytes, all read at about the same moment.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Memory {
    /// Of this process: in physical memory, the most it ever had there, and
    /// committed (which counts part of the card's memory too).
    pub(super) working: u64,
    pub(super) working_peak: u64,
    pub(super) private: u64,
    /// Page faults of this process since it began (a count).
    pub(super) faults: u64,
    /// Of the PC: physical memory, how much of it is available, committed
    /// and the most that can be, and what Windows uses as a cache.
    pub(super) total: u64,
    pub(super) available: u64,
    pub(super) commit: u64,
    pub(super) commit_limit: u64,
    pub(super) cache: u64,
}

pub(super) fn memory() -> Memory {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetPerformanceInfo, K32GetProcessMemoryInfo, PERFORMANCE_INFORMATION, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut m = Memory::default();
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } != 0 {
        m.working = c.WorkingSetSize as u64;
        m.working_peak = c.PeakWorkingSetSize as u64;
        m.private = c.PagefileUsage as u64;
        m.faults = u64::from(c.PageFaultCount);
    }
    let size = size_of::<PERFORMANCE_INFORMATION>() as u32;
    let mut p = PERFORMANCE_INFORMATION { cb: size, ..Default::default() };
    // SAFETY: a sized structure.
    if unsafe { K32GetPerformanceInfo(&mut p, size) } != 0 {
        let bytes = |pages: usize| pages as u64 * p.PageSize as u64;
        m.total = bytes(p.PhysicalTotal);
        m.available = bytes(p.PhysicalAvailable);
        m.commit = bytes(p.CommitTotal);
        m.commit_limit = bytes(p.CommitLimit);
        m.cache = bytes(p.SystemCache);
    }
    m
}

/// Bytes this process read and wrote since it began (files, and the few
/// other things Windows counts with them).
pub(super) fn disk() -> [u64; 2] {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS};
    let mut io = IO_COUNTERS::default();
    // SAFETY: our own process and a structure for the answer.
    if unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut io) } == 0 {
        return [0; 2];
    }
    [io.ReadTransferCount, io.WriteTransferCount]
}

/// The card's sensors as its driver tells them to Windows (Task Manager
/// shows the same). What a driver does not tell is `None`.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Sensors {
    pub(super) celsius: Option<f32>,
    pub(super) core_mhz: Option<u32>,
    pub(super) memory_mhz: Option<u32>,
    pub(super) fan_rpm: Option<u32>,
    /// Percent of the most the card may draw.
    pub(super) power: Option<f32>,
}

// Windows' display driver interface (`d3dkmthk.h`).
#[repr(C)]
struct OpenAdapter {
    luid: LUID,
    adapter: u32,
}

#[repr(C)]
struct QueryAdapter {
    adapter: u32,
    kind: i32,
    data: *mut std::ffi::c_void,
    size: u32,
}

/// `D3DKMT_NODE_PERFDATA`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NodePerf {
    node: u32,
    physical: u32,
    frequency: u64,
    max_frequency: u64,
    max_frequency_oc: u64,
    voltage: u32,
    voltage_max: u32,
    voltage_max_oc: u32,
    max_latency: u64,
}

/// `D3DKMT_ADAPTER_PERFDATA`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AdapterPerf {
    physical: u32,
    memory_frequency: u64,
    max_memory_frequency: u64,
    max_memory_frequency_oc: u64,
    memory_bandwidth: u64,
    pcie_bandwidth: u64,
    fan_rpm: u32,
    /// Tenths of a percent.
    power: u32,
    /// Tenths of a degree Celsius.
    temperature: u32,
    power_state_override: u8,
}

const NODE_PERF: i32 = 61;
const ADAPTER_PERF: i32 = 62;

#[link(name = "gdi32", kind = "raw-dylib")]
unsafe extern "system" {
    fn D3DKMTOpenAdapterFromLuid(open: *mut OpenAdapter) -> i32;
    fn D3DKMTQueryAdapterInfo(query: *const QueryAdapter) -> i32;
}

/// The driver's numbers as the panel shows them. Drivers that do not know
/// one say 0; what cannot be a reading is dropped too.
fn readable(adapter: Option<AdapterPerf>, node: Option<NodePerf>) -> Sensors {
    let a = adapter.unwrap_or_default();
    let mhz = |hz: u64| u32::try_from(hz / 1_000_000).ok().filter(|v| (1..100_000).contains(v));
    Sensors {
        celsius: Some(a.temperature as f32 / 10.0).filter(|c| (1.0..150.0).contains(c)),
        core_mhz: mhz(node.unwrap_or_default().frequency),
        memory_mhz: mhz(a.memory_frequency),
        fan_rpm: Some(a.fan_rpm).filter(|v| (1..20_000).contains(v)),
        power: Some(a.power as f32 / 10.0).filter(|p| *p > 0.0 && *p <= 200.0),
    }
}

/// One of the driver's structures, `asked` filled in.
fn ask<T: Copy>(adapter: u32, kind: i32, mut asked: T) -> Option<T> {
    let query = QueryAdapter { adapter, kind, data: (&raw mut asked).cast(), size: size_of::<T>() as u32 };
    // SAFETY: an open adapter, and room of the size said for the answer.
    (unsafe { D3DKMTQueryAdapterInfo(&query) } >= 0).then_some(asked)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

static LATEST: Mutex<Option<Sensors>> = Mutex::new(None);
/// When the panel last asked: the thread rests while nobody looks.
static ASKED: Mutex<Option<Instant>> = Mutex::new(None);

/// The sensors of the card `luid`, at most a second or so old. They are read
/// on a thread of their own: a driver may take its time to answer, and this
/// is called on the thread that presents frames.
pub(super) fn sensors(luid: LUID) -> Sensors {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *lock(&ASKED) = Some(Instant::now());
    STARTED.get_or_init(|| {
        std::thread::Builder::new()
            .name("zip-panel-sensors".into())
            .spawn(move || {
                let mut open = OpenAdapter { luid, adapter: 0 };
                // SAFETY: a structure for the question and its answer. (The
                // adapter stays open as long as the process runs.)
                if unsafe { D3DKMTOpenAdapterFromLuid(&mut open) } < 0 {
                    return;
                }
                loop {
                    let wanted = lock(&ASKED).is_some_and(|at| at.elapsed() < Duration::from_secs(2));
                    if wanted {
                        let read = readable(
                            ask(open.adapter, ADAPTER_PERF, AdapterPerf::default()),
                            ask(open.adapter, NODE_PERF, NodePerf::default()),
                        );
                        *lock(&LATEST) = Some(read);
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            })
            .is_ok()
    });
    lock(&LATEST).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sizes the driver interface checks.
    #[test]
    fn structures_have_windows_sizes() {
        assert_eq!(size_of::<OpenAdapter>(), 12);
        assert_eq!(size_of::<QueryAdapter>(), 24);
        assert_eq!(size_of::<NodePerf>(), 56);
        assert_eq!(size_of::<AdapterPerf>(), 64);
    }

    #[test]
    fn what_a_driver_does_not_tell_is_left_out() {
        assert_eq!(readable(None, None), Sensors::default());
        let a = AdapterPerf {
            memory_frequency: 2_250_000_000,
            temperature: 615,
            power: 843,
            fan_rpm: 1200,
            ..AdapterPerf::default()
        };
        let n = NodePerf { frequency: 2_544_000_000, ..NodePerf::default() };
        assert_eq!(
            readable(Some(a), Some(n)),
            Sensors { celsius: Some(61.5), core_mhz: Some(2544), memory_mhz: Some(2250), fan_rpm: Some(1200), power: Some(84.3) }
        );
        let odd = AdapterPerf {
            temperature: u32::MAX,
            power: u32::MAX,
            fan_rpm: u32::MAX,
            memory_frequency: u64::MAX,
            ..AdapterPerf::default()
        };
        assert_eq!(readable(Some(odd), None), Sensors::default());
    }

    #[test]
    fn this_process_has_memory() {
        let m = memory();
        assert!(m.working > 0 && m.working <= m.working_peak, "{m:?}");
        assert!(m.available <= m.total && m.commit <= m.commit_limit, "{m:?}");
    }
}
