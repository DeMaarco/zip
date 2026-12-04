//! Host work that a host library records into a title's command list in
//! place of a console one (the host's FidelityFX upscaler, say): the host
//! device, a title texture's host copy in the state the library is told,
//! and the host list itself.

use crate::tally::CardTally as _;
use windows::Win32::Graphics::Direct3D12::{
    ID3D12Device, ID3D12GraphicsCommandList, ID3D12Resource,
};

use crate::object::This;

/// The host D3D12 device, created on first use; `None` without a host GPU.
pub fn host_device() -> Option<ID3D12Device> {
    crate::host::host().map(|h| h.device.clone())
}

/// The active host list for one synchronous external recording call.
pub struct Recording<'a>(&'a crate::host::HostList);

impl Recording<'_> {
    /// Move a title texture to the state the provider will see. The list
    /// holds the backing resource through submission.
    pub fn texture(&self, resource: This, state: u32) -> Option<(ID3D12Resource, u32)> {
        let texture = crate::resource::host_resource(resource)?.clone();
        crate::list::ensure_state(self.0, resource, state);
        let state = crate::host::legal_state(&texture, state);
        Some((texture, state))
    }

    /// Prepare aliases, mip uploads and depth twins like a compute SRV.
    pub fn prepare_input(&self, resource: This) -> Option<()> {
        let texture = crate::resource::host_resource(resource)?;
        let aliased = crate::resource::alias_of(resource)
            .is_some_and(|source| crate::texture::alias(self.0, resource, source));
        if !aliased && crate::texture::title_written(texture) {
            crate::texture::upload_from(self.0, resource, 0);
        }
        self.0.twin_use(resource, false, false);
        Some(())
    }

    /// For a library that reads a depth texture as the `R32_FLOAT` its
    /// description names: of a host texture of two planes (32-bit depth and
    /// stencil, `R32G8X24`), a one-plane `R32_FLOAT` copy of its depth, in
    /// `state` as the texture is (a D3D12 state). `None` for any other
    /// texture, which the library reads as it is, or if the copy cannot be
    /// made. The copy is one per size, made again every call.
    ///
    /// FSR 4.1.2 given the two-plane texture itself streaked the picture
    /// where things come into view (FSR 3.1 reads it right; run on the
    /// 7700 XT).
    pub fn depth_alone(&self, texture: &ID3D12Resource, state: u32) -> Option<ID3D12Resource> {
        depth_alone(self.0, texture, state)
    }

    /// Access flushes any pending host barriers before the provider runs.
    pub fn commands(&self) -> &ID3D12GraphicsCommandList {
        &self.0.list
    }

    /// At a host upscale recorded here: its depth and motion textures
    /// (title resources) and constants feed frame generation for the next
    /// present, once this list has run. Nothing when it is off.
    pub fn frame_generation_inputs(&self, depth: This, motion: This, frame: FrameInputs) {
        if !crate::framegen::enabled() {
            return;
        }
        let (Some(depth), Some(motion)) = (crate::resource::host_copy(depth), crate::resource::host_copy(motion)) else {
            return;
        };
        crate::framegen::record(self.0, crate::framegen::Inputs { depth, motion, frame, pose: None });
    }
}

/// [`Recording::depth_alone`]'s copy of one size: the `R32_FLOAT` texture,
/// the buffer its depth goes through, the depth plane's footprint in it, and
/// the texture's state since its last use.
struct DepthAlone {
    size: (u64, u32),
    texture: ID3D12Resource,
    through: ID3D12Resource,
    footprint: windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    state: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
}

// SAFETY: D3D12 resources are free-threaded; used under the mutex alone.
unsafe impl Send for DepthAlone {}

static DEPTH_ALONE: std::sync::Mutex<Option<DepthAlone>> = std::sync::Mutex::new(None);

fn depth_alone(list: &crate::host::HostList, depth: &ID3D12Resource, state: u32) -> Option<ID3D12Resource> {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    // SAFETY: a live texture.
    let desc = unsafe { depth.GetDesc() };
    let two_planes = matches!(
        desc.Format,
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT | DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS
    );
    if !two_planes || desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D || !depth_alone_on() {
        return None;
    }
    // The copy is a plain texture: a state only a depth target, render
    // target or unordered-access texture may be in (depth write, say) is
    // not one it can be left in, and the library gets the texture itself.
    if crate::host::legal_for(0, state) != state {
        return None;
    }
    let host = crate::host::host()?;
    let size = (desc.Width, desc.Height);
    let mut cache = DEPTH_ALONE.lock().unwrap_or_else(|e| e.into_inner());
    if cache.as_ref().is_none_or(|c| c.size != size) {
        // The depth plane of the first mip and slice: subresource 0.
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut bytes = 0u64;
        // SAFETY: a plain query writing one footprint.
        unsafe { host.device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut footprint), None, None, Some(&mut bytes)) };
        let through = host.uav_buffer(bytes)?;
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let one = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: desc.Width,
            Height: desc.Height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..Default::default()
        };
        let mut texture: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a texture.
        unsafe {
            host.device.create_committed(&heap, D3D12_HEAP_FLAG_NONE, &one, D3D12_RESOURCE_STATE_COMMON, None, &mut texture)
        }
        .ok()?;
        let texture = texture?;
        crate::host::name(&texture, || "FidelityFX: depth alone".into());
        crate::host::name(&through, || "FidelityFX: depth alone, on its way".into());
        tracing::info!(
            width = desc.Width,
            height = desc.Height,
            format = desc.Format.0,
            "FidelityFX: the depth has a stencil plane beside it; the upscaler is given a copy of the depth alone (ZIP_FSR_DEPTH_ALONE=0: not)"
        );
        // (The last one's list may still run: it holds what it used.)
        *cache = Some(DepthAlone { size, texture, through, footprint, state: D3D12_RESOURCE_STATE_COMMON });
    }
    let c = cache.as_mut()?;
    let wanted = D3D12_RESOURCE_STATES(state as i32);
    let (source, dest, common) = (D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
    let barrier = crate::host::transition;
    let location = |resource: &ID3D12Resource, placed: Option<&D3D12_PLACED_SUBRESOURCE_FOOTPRINT>| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(resource) },
        Type: if placed.is_some() { D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT } else { D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX },
        Anonymous: match placed {
            Some(p) => D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *p },
            None => D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        },
    };
    // The depth plane into the buffer as the host lays it out for copies,
    // and from there into the one-plane texture; the depth texture goes
    // back to the state it was in.
    // The depth plane's footprint names its typeless format; the one-plane
    // texture is read from the same bytes as the float it is.
    let mut as_float = c.footprint;
    as_float.Footprint.Format = DXGI_FORMAT_R32_FLOAT;
    let mut before = vec![barrier(&c.through, common, dest)];
    if wanted != source {
        before.push(barrier(depth, wanted, source));
    }
    if c.state != dest {
        before.push(barrier(&c.texture, c.state, dest));
    }
    let mut after = vec![barrier(&c.through, source, common)];
    if wanted != source {
        after.push(barrier(depth, source, wanted));
    }
    if wanted != dest {
        after.push(barrier(&c.texture, dest, wanted));
    }
    // SAFETY: an open list and live resources; the buffer was made as big as
    // the footprint, and rests in the common state between copies. (The
    // list's held barriers go first: every use goes through `Rec`.)
    unsafe {
        list.list.barriers(&before);
        list.list.CopyTextureRegion(&location(&c.through, Some(&c.footprint)), 0, 0, 0, &location(depth, None), None);
        list.list.barriers(&[barrier(&c.through, dest, source)]);
        list.list.CopyTextureRegion(&location(&c.texture, None), 0, 0, 0, &location(&c.through, Some(&as_float)), None);
        list.list.barriers(&after);
    }
    c.state = wanted;
    list.keep(&c.texture);
    list.keep(&c.through);
    Some(c.texture.clone())
}

/// Whether [`Recording::depth_alone`] makes its copies
/// (`ZIP_FSR_DEPTH_ALONE=0`: no, the library gets the texture itself).
fn depth_alone_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ZIP_FSR_DEPTH_ALONE").is_none_or(|v| v != "0"))
}

/// What frame generation needs of an upscaled frame besides its depth and
/// motion vectors: the upscale's constants (as its description has them)
/// and the motion and depth bits of its creation flags.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameInputs {
    pub render: [u32; 2],
    pub jitter: [f32; 2],
    pub motion_scale: [f32; 2],
    pub frame_time_ms: f32,
    pub reset: bool,
    /// Near, far, vertical field of view, metres per view-space unit.
    pub camera: [f32; 4],
    pub flags: u32,
    /// The FidelityFX descriptions of the depth and motion textures.
    pub depth_desc: [u32; 8],
    pub motion_desc: [u32; 8],
}

/// Turns on AMD frame generation for upscaled frames with
/// `amd_fidelityfx_framegeneration_dx12.dll` from `dir`: the presenter's
/// swap chain becomes its proxy. The DLL's path, or why not.
pub fn use_frame_generation(dir: &std::path::Path, ml: bool) -> Result<String, String> {
    crate::framegen::load(dir, ml)
}

/// For the F3 overlay: the PC upscaler serving the title's (FSR major
/// version, 0 none) and its last upscale, render size to output size.
static UPSCALER: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static UPSCALE: std::sync::Mutex<([u32; 2], [u32; 2])> = std::sync::Mutex::new(([0; 2], [0; 2]));

/// The host's FidelityFX upscaler of major version `version` serves the title's.
pub fn upscaler_selected(version: u8) {
    UPSCALER.store(version, std::sync::atomic::Ordering::Relaxed);
}

/// An upscale from `render` to `output` pixels ran.
pub fn upscaled(render: [u32; 2], output: [u32; 2]) {
    if let Ok(mut u) = UPSCALE.try_lock() {
        *u = (render, output);
    }
}

/// What gives the bytes the title holds of the memory it asked the system
/// for ([`title_memory_from`]).
static TITLE_MEMORY: std::sync::OnceLock<fn() -> u64> = std::sync::OnceLock::new();

/// Says where the F3 overlay gets the title's memory from, in bytes.
pub fn title_memory_from(get: fn() -> u64) {
    let _ = TITLE_MEMORY.set(get);
}

/// The bytes the title holds, for the F3 overlay (`None`: nobody counts).
pub(crate) fn title_memory() -> Option<u64> {
    TITLE_MEMORY.get().map(|get| get())
}

/// (FSR major version, 0 none; render size; output size) for the overlay.
pub(crate) fn upscaler_status() -> (u8, [u32; 2], [u32; 2]) {
    let (render, output) = *UPSCALE.lock().unwrap_or_else(|e| e.into_inner());
    (UPSCALER.load(std::sync::atomic::Ordering::Relaxed), render, output)
}

/// The producer recorded its output on the host's command list.
pub fn output_written(resource: This) {
    crate::texture::host_written(resource);
}

/// Settle submitted title work before releasing a provider's private GPU resources.
pub fn finish_submitted() {
    crate::queue::before_sync();
    crate::host::settle_for_fence();
}

/// Runs `f` with the host list behind the title list `list` (open for
/// recording); `None` without one. What `f` binds (descriptor heaps, root
/// signatures, pipeline) is replaced before the list's next draw or
/// dispatch.
pub fn record<R>(list: This, f: impl FnOnce(&Recording<'_>) -> R) -> Option<R> {
    let list = crate::list::thin::for_external(list)?;
    let mut out = None;
    crate::list::with_state(list, |host, state| {
        out = Some(f(&Recording(host)));
        state.external_compute();
    });
    out
}
