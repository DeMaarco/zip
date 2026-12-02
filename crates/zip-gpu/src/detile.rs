//! Texture contents detiled by the card, not the processor
//! (`crate::texture`'s staging buffers; `ZIP_GPU_DETILE=0` turns it off).
//!
//! An element's address in a console layout is the sum of three parts: the
//! subresource's base, a part that depends on its row (and depth) alone,
//! and a part that depends on its column alone
//! (`zip_formats::texture::Layout::offset`: base, `row`, `column`). So
//! for each subresource two short tables say where every row and every
//! column of it lie in the tiled memory: one entry a row (for each depth
//! slice) with the base in it, one entry a column. They are made once,
//! when the staging buffer is, by `Layout::offset` itself, and kept at the
//! end of the staging buffer ([`Plan`]): the card reads exactly the
//! addresses the processor's detiling reads, whatever the swizzle mode,
//! the mip tail or the element size.
//!
//! At a refresh the processor copies the texture's memory into the staging
//! buffer as it is (no scatter); the list's prelude then runs [`SOURCE`]
//! over it, one dispatch a subresource, into a buffer of the card's own
//! ([`scratch`]) laid out as the host texture's subresources, and copies
//! from there into the texture as it copied from the staging buffer.
//!
//! Not with uploads ahead (`crate::texture::ahead`, `ZIP_UPLOAD_AHEAD`):
//! those copy on a copy queue, which runs no shaders, from the staging
//! buffer's linear rows.

use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::s;

use zip_formats::texture::{Dimension, Layout};

/// One thread a dword of the host texture's rows: it finds the element (or
/// the elements, for elements smaller than a dword) the dword holds in the
/// tiled memory through the tables, and stores it. Rows past the mip's
/// width keep what the scratch buffer held (the host copies only the
/// mip's width).
pub(crate) const SOURCE: &str = r#"
#define RS "RootConstants(num32BitConstants=12, b0), SRV(t0), SRV(t1), UAV(u0)"
cbuffer Part : register(b0) {
    uint cols_at;     // dword of the column table in `tables`
    uint rows_at;     // dword of the row table in `tables` (height entries a depth slice)
    uint width;       // elements
    uint height;
    uint depth;
    uint bpe;         // bytes an element: 1, 2, 4, 8 or 16
    uint out_at;      // bytes: the subresource's first row in `rows_out`
    uint pitch;       // bytes from a row to the next
    uint depth_pitch; // bytes from a depth slice to the next
    uint dwords;      // dwords a row holds: width * bpe / 4, rounded up
    uint zero;        // 1: the level is not the title's; zeros
    uint unused;
};
ByteAddressBuffer tiled : register(t0);
ByteAddressBuffer tables : register(t1);
RWByteAddressBuffer rows_out : register(u0);

uint byte_at(uint at) {
    return (tiled.Load(at & ~3u) >> ((at & 3u) * 8u)) & 0xffu;
}

[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint d = id.x;
    uint y = id.y;
    uint z = id.z;
    if (d >= dwords || y >= height || z >= depth) {
        return;
    }
    uint to = out_at + z * depth_pitch + y * pitch + d * 4u;
    if (zero != 0u) {
        rows_out.Store(to, 0u);
        return;
    }
    uint row = tables.Load((rows_at + z * height + y) * 4u);
    uint value = 0u;
    if (bpe >= 4u) {
        uint per = bpe / 4u;
        uint x = d / per;
        value = tiled.Load(row + tables.Load((cols_at + x) * 4u) + (d % per) * 4u);
    } else {
        uint per = 4u / bpe;
        [unroll]
        for (uint i = 0u; i < 4u; i++) {
            uint x = d * per + i;
            if (i < per && x < width) {
                uint at = row + tables.Load((cols_at + x) * 4u);
                uint v = byte_at(at);
                if (bpe == 2u) {
                    v |= byte_at(at + 1u) << 8u;
                }
                value |= v << (i * bpe * 8u);
            }
        }
    }
    rows_out.Store(to, value);
}
"#;

/// Whether textures are detiled by the card (`ZIP_GPU_DETILE`; on, `0`
/// turns it off). Off with uploads ahead, which need linear rows in the
/// staging buffer.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("ZIP_GPU_DETILE").is_none_or(|v| v != "0") && !crate::texture::ahead::on()
    })
}

/// One subresource of a staging buffer, for the shader.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    pub(crate) mip: u32,
    cols_at: u32,
    rows_at: u32,
    width: u32,
    height: u32,
    depth: u32,
    bpe: u32,
    /// Bytes from the staging layout's start (the footprint's offset).
    out_at: u32,
    pitch: u32,
    depth_pitch: u32,
}

/// A staging buffer's tables and where they go in it.
pub(crate) struct Plan {
    pub(crate) parts: Vec<Part>,
    /// The tables, in dwords: each part's column table, then its row table.
    pub(crate) tables: Vec<u32>,
    /// Bytes from the staging buffer's start to the tables (after the
    /// tiled memory, on 256).
    pub(crate) tables_at: u64,
    /// Bytes the staging buffer needs for the tiled memory and the tables.
    pub(crate) bytes: u64,
    /// Bytes of the staging layout (the host texture's subresources): what
    /// the scratch buffer must hold.
    pub(crate) linear: u64,
}

/// What [`plan`] is told of one subresource of the staging layout.
#[derive(Clone, Copy)]
pub(crate) struct Sub {
    pub(crate) mip: u32,
    pub(crate) slice: u32,
    /// The footprint's offset and row pitch, and its rows a depth slice.
    pub(crate) offset: u64,
    pub(crate) pitch: u32,
    pub(crate) rows: u32,
}

/// The tables for detiling `layout`'s memory (`read` bytes of it) into
/// the subresources `subs`, or `None` where the card cannot do it: a layout
/// without addressing (XOR modes, MSAA), more than 4 GiB of tiled memory or
/// of staging layout, or a subresource whose addresses cannot be had.
pub(crate) fn plan(layout: &Layout, read: u64, linear: u64, subs: &[Sub]) -> Option<Plan> {
    if !layout.addressable() || layout.size > u64::from(u32::MAX) || read > layout.size || linear > u64::from(u32::MAX) {
        return None;
    }
    let three_d = layout.desc.dimension == Dimension::Tex3d;
    let bpe = layout.desc.element_bytes;
    let mut tables = Vec::new();
    let mut parts = Vec::with_capacity(subs.len());
    for sub in subs {
        let m = layout.mips.get(sub.mip as usize)?;
        let depth = if three_d { m.depth } else { 1 };
        // An array slice is the z of its elements; a 3D subresource is
        // every depth slice of its mip.
        let z_of = |z: u32| if three_d { z } else { sub.slice };
        let pitch = u64::from(sub.pitch);
        let depth_pitch = pitch * u64::from(sub.rows);
        if u64::from(m.width) * u64::from(bpe) > pitch
            || m.height > sub.rows
            || sub.offset + depth_pitch * u64::from(depth) > linear + pitch
        {
            return None;
        }
        let first = layout.offset(sub.mip, 0, 0, z_of(0)).ok()?;
        let cols_at = u32::try_from(tables.len()).ok()?;
        for x in 0..m.width {
            tables.push(u32::try_from(layout.offset(sub.mip, x, 0, z_of(0)).ok()? - first).ok()?);
        }
        let rows_at = u32::try_from(tables.len()).ok()?;
        for z in 0..depth {
            for y in 0..m.height {
                tables.push(u32::try_from(layout.offset(sub.mip, 0, y, z_of(z)).ok()?).ok()?);
            }
        }
        parts.push(Part {
            mip: sub.mip,
            cols_at,
            rows_at,
            width: m.width,
            height: m.height,
            depth,
            bpe,
            out_at: u32::try_from(sub.offset).ok()?,
            pitch: sub.pitch,
            depth_pitch: u32::try_from(depth_pitch).ok()?,
        });
    }
    let tables_at = read.next_multiple_of(256);
    let bytes = tables_at + 4 * tables.len() as u64;
    // The last row of the last subresource may stand past the copyable
    // total (rows are written whole, to their pitch).
    let linear = parts
        .iter()
        .map(|p| u64::from(p.out_at) + u64::from(p.depth_pitch) * u64::from(p.depth))
        .max()
        .unwrap_or(0)
        .max(linear);
    Some(Plan { parts, tables, tables_at, bytes, linear })
}

struct Detiler {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Detiler {}
// SAFETY: as above.
unsafe impl Sync for Detiler {}

/// The shader and its root signature, made once; `None` if the host
/// refused them (then nothing is detiled by the card: see [`usable`]).
fn detiler() -> Option<&'static Detiler> {
    static MADE: OnceLock<Option<Detiler>> = OnceLock::new();
    MADE.get_or_init(|| match make() {
        Ok(d) => Some(d),
        Err(e) => {
            tracing::warn!(error = %e, "no shader to detile textures on the card: they are detiled by the processor");
            None
        }
    })
    .as_ref()
}

fn make() -> windows::core::Result<Detiler> {
    let host = crate::host::host().ok_or_else(windows::core::Error::empty)?;
    make_on(&host.device)
}

fn make_on(device: &ID3D12Device) -> windows::core::Result<Detiler> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; the out pointers
    // are ours, and the error blob's bytes are read while it lives.
    unsafe {
        if let Err(e) = D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            s!("detile"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        ) {
            let text = errors.map_or_else(String::new, |b| {
                String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())).into_owned()
            });
            return Err(windows::core::Error::new(e.code(), text));
        }
    }
    let code = code.ok_or_else(windows::core::Error::empty)?;
    // SAFETY: the blob's own bytes; the root signature is inside the shader.
    unsafe {
        let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
        let pso: ID3D12PipelineState = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytes.as_ptr().cast(),
                BytecodeLength: bytes.len(),
            },
            ..Default::default()
        })?;
        Ok(Detiler { root, pso })
    }
}

/// Whether the card can detile now (the host is up and took the shader).
/// A staging buffer is planned for the card only then.
pub(crate) fn usable() -> bool {
    on() && detiler().is_some()
}

/// The buffer of the card's own the shader writes the linear rows into,
/// of at least `bytes`: one for all textures, made larger when one needs
/// more. A list that records into it keeps it ([`crate::host::HostList::keep`]),
/// so one let go for a larger one lives until those lists have run.
fn scratch(bytes: u64) -> Option<ID3D12Resource> {
    struct Scratch(ID3D12Resource, u64);
    // SAFETY: D3D12 resources are free-threaded.
    unsafe impl Send for Scratch {}
    static SCRATCH: Mutex<Option<Scratch>> = Mutex::new(None);
    let mut held = SCRATCH.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(Scratch(buffer, size)) = held.as_ref()
        && *size >= bytes
    {
        return Some(buffer.clone());
    }
    let size = bytes.max(4 << 20).next_power_of_two();
    let buffer = crate::host::host()?.uav_buffer(size)?;
    crate::host::name(&buffer, || format!("textures detiled by the card ({} MB)", size >> 20));
    *held = Some(Scratch(buffer.clone(), size));
    Some(buffer)
}

/// Records into `cmd` (the prelude of `list`) the detiling of a staging
/// buffer: `staging` (its GPU address: from there the tiled memory, then
/// the plan's tables), the plan, and the levels that are the title's
/// (`held`, a bit a level; the others are zeros). Returns the buffer the
/// subresources are then in, at their footprints' offsets and in the copy
/// source state; `None` if nothing was recorded.
pub(crate) fn record(
    list: &crate::host::HostList,
    cmd: &ID3D12GraphicsCommandList,
    staging: u64,
    plan: &Plan,
    held: u32,
) -> Option<ID3D12Resource> {
    let detiler = detiler()?;
    let scratch = scratch(plan.linear)?;
    list.keep(&scratch);
    // SAFETY: an open direct list (the prelude); live buffers, kept until
    // the list has run (the staging buffer by the upload, the scratch here).
    unsafe {
        let out = scratch.GetGPUVirtualAddress();
        // The scratch buffer decays to the common state after every list
        // (a buffer), and is left in it here after each texture's copy.
        cmd.ResourceBarrier(&[crate::host::transition(
            &scratch,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )]);
        cmd.SetComputeRootSignature(&detiler.root);
        cmd.SetPipelineState(&detiler.pso);
        dispatch(cmd, detiler, staging, staging + plan.tables_at, out, plan, held);
        cmd.ResourceBarrier(&[crate::host::transition(
            &scratch,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
    }
    Some(scratch)
}

/// The shader over every part of `plan`: the tiled memory at `tiled`, the
/// tables at `tables`, the rows into `out` (GPU addresses), `held` as in
/// [`record`].
///
/// # Safety
/// `cmd` is an open direct or compute list; the three ranges are live
/// buffers that hold what the plan names; `out` is in the unordered
/// access state.
unsafe fn dispatch(cmd: &ID3D12GraphicsCommandList, detiler: &Detiler, tiled: u64, tables: u64, out: u64, plan: &Plan, held: u32) {
    // SAFETY: the caller's.
    unsafe {
        cmd.SetComputeRootSignature(&detiler.root);
        cmd.SetPipelineState(&detiler.pso);
        cmd.SetComputeRootShaderResourceView(1, tiled);
        cmd.SetComputeRootShaderResourceView(2, tables);
        cmd.SetComputeRootUnorderedAccessView(3, out);
        for part in &plan.parts {
            let zero = u32::from(part.mip < 32 && held & (1 << part.mip) == 0);
            let dwords = (part.width * part.bpe).div_ceil(4);
            let constants: [u32; 12] = [
                part.cols_at,
                part.rows_at,
                part.width,
                part.height,
                part.depth,
                part.bpe,
                part.out_at,
                part.pitch,
                part.depth_pitch,
                dwords,
                zero,
                0,
            ];
            cmd.SetComputeRoot32BitConstants(0, 12, constants.as_ptr().cast(), 0);
            cmd.Dispatch(dwords.div_ceil(64), part.height, part.depth);
        }
    }
}

/// After the copies out of [`record`]'s buffer: back to the common state,
/// for the next texture's detiling (which waits for these copies).
pub(crate) fn copied(cmd: &ID3D12GraphicsCommandList, scratch: &ID3D12Resource) {
    // SAFETY: an open direct list; a live buffer.
    unsafe {
        cmd.ResourceBarrier(&[crate::host::transition(
            scratch,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
            D3D12_RESOURCE_STATE_COMMON,
        )]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip_formats::texture::{Desc, Swizzle};

    /// Dimension, width, height, depth (or array size), mips, element
    /// bytes, texels an element side, swizzle mode.
    type Case = (Dimension, u32, u32, u32, u32, u32, u32, Swizzle);

    /// Every element size, block compression, a mip tail, array slices, a
    /// linear layout and a thick volume.
    const CASES: [Case; 7] = [
        (Dimension::Tex2d, 37, 21, 1, 6, 1, 1, Swizzle::SW_64KB_S),
        (Dimension::Tex2d, 64, 64, 3, 7, 2, 1, Swizzle::SW_64KB_D),
        (Dimension::Tex2d, 100, 50, 1, 7, 4, 1, Swizzle::SW_4KB_S),
        (Dimension::Tex2d, 128, 96, 2, 8, 8, 4, Swizzle::SW_64KB_S),
        (Dimension::Tex2d, 256, 256, 1, 9, 16, 4, Swizzle::SW_64KB_S),
        (Dimension::Tex2d, 33, 17, 1, 3, 4, 1, Swizzle::LINEAR),
        (Dimension::Tex3d, 32, 16, 8, 3, 4, 1, Swizzle::SW_64KB_S),
    ];

    /// A case's layout, tiled memory of its own making, and subresources
    /// laid out as the host lays them out (rows on 256, subresources on
    /// 512), with the bytes of that layout.
    fn setup(case: Case) -> (Layout, Vec<u8>, Vec<Sub>, u64) {
        let (dimension, width, height, depth, mips, bpe, block, swizzle) = case;
        let layout = Layout::new(&Desc {
            dimension,
            width,
            height,
            depth,
            mips,
            element_bytes: bpe,
            block,
            samples: 1,
            swizzle,
        })
        .unwrap();
        let tiled: Vec<u8> = (0..layout.size).map(|i| (i * 7 + i / 251) as u8).collect();
        let three_d = dimension == Dimension::Tex3d;
        let slices = if three_d { 1 } else { depth };
        let mut subs = Vec::new();
        let mut offset = 0u64;
        for slice in 0..slices {
            for mip in 0..mips {
                let m = &layout.mips[mip as usize];
                let pitch = (m.width * bpe).next_multiple_of(256);
                let rows = m.height;
                subs.push(Sub { mip, slice, offset, pitch, rows });
                let d = if three_d { m.depth } else { 1 };
                offset = (offset + u64::from(pitch) * u64::from(rows) * u64::from(d)).next_multiple_of(512);
            }
        }
        (layout, tiled, subs, offset)
    }

    /// Checks `linear` (laid out as `subs`) row by row, in each mip's
    /// width, against the processor's detiling of `tiled`.
    fn check(layout: &Layout, tiled: &[u8], subs: &[Sub], linear: &[u8], what: &str) {
        let three_d = layout.desc.dimension == Dimension::Tex3d;
        let bpe = layout.desc.element_bytes;
        let mut cpu = vec![0u8; linear.len()];
        for sub in subs {
            let m = &layout.mips[sub.mip as usize];
            let d = if three_d { m.depth } else { 1 };
            let depth_pitch = sub.pitch as usize * sub.rows as usize;
            let at = sub.offset as usize;
            layout
                .detile(tiled, sub.mip, sub.slice, &mut cpu[at..at + depth_pitch * d as usize], sub.pitch as usize, depth_pitch)
                .unwrap();
            for z in 0..d as usize {
                for y in 0..m.height as usize {
                    let row = at + z * depth_pitch + y * sub.pitch as usize;
                    let len = (m.width * bpe) as usize;
                    assert_eq!(
                        linear[row..row + len],
                        cpu[row..row + len],
                        "{what}: {:?} {bpe} bytes, mip {} slice {} y {y} z {z}",
                        layout.desc.swizzle,
                        sub.mip,
                        sub.slice
                    );
                }
            }
        }
    }

    /// What the shader does, on the processor: each dword of each row
    /// through the tables.
    fn run(plan: &Plan, tiled: &[u8], linear: &mut [u8]) {
        for p in &plan.parts {
            let dwords = (p.width * p.bpe).div_ceil(4);
            for z in 0..p.depth {
                for y in 0..p.height {
                    let row = plan.tables[(p.rows_at + z * p.height + y) as usize] as usize;
                    for d in 0..dwords {
                        let to = (p.out_at + z * p.depth_pitch + y * p.pitch + d * 4) as usize;
                        let mut bytes = [0u8; 4];
                        if p.bpe >= 4 {
                            let per = p.bpe / 4;
                            let x = d / per;
                            let at = row + plan.tables[(p.cols_at + x) as usize] as usize + (d % per) as usize * 4;
                            bytes.copy_from_slice(&tiled[at..at + 4]);
                        } else {
                            let per = 4 / p.bpe;
                            for i in 0..per {
                                let x = d * per + i;
                                if x < p.width {
                                    let at = row + plan.tables[(p.cols_at + x) as usize] as usize;
                                    for b in 0..p.bpe {
                                        bytes[(i * p.bpe + b) as usize] = tiled[at + b as usize];
                                    }
                                }
                            }
                        }
                        linear[to..to + 4].copy_from_slice(&bytes);
                    }
                }
            }
        }
    }

    /// The tables give the processor's detiling, byte for byte, in the
    /// mip's width.
    #[test]
    fn tables_give_what_the_processor_detiles() {
        for case in CASES {
            let (layout, tiled, subs, linear) = setup(case);
            let plan = plan(&layout, layout.size, linear, &subs).unwrap();
            let mut out = vec![0u8; plan.linear as usize];
            run(&plan, &tiled, &mut out);
            check(&layout, &tiled, &subs, &out, "tables");
        }
    }

    /// Layouts the card cannot address are left to the processor.
    #[test]
    fn xor_modes_have_no_plan() {
        let layout = Layout::new(&Desc {
            dimension: Dimension::Tex2d,
            width: 64,
            height: 64,
            depth: 1,
            mips: 1,
            element_bytes: 4,
            block: 1,
            samples: 1,
            swizzle: Swizzle::SW_64KB_S_X,
        })
        .unwrap();
        let subs = [Sub { mip: 0, slice: 0, offset: 0, pitch: 256, rows: 64 }];
        assert!(plan(&layout, layout.size, 256 * 64, &subs).is_none());
    }

    fn buffer(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, size: u64, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut buffer).unwrap() };
        buffer.unwrap()
    }

    /// The shader itself, on the software adapter, through [`dispatch`] as
    /// the prelude records it: the rows it writes are the processor's, for
    /// every case; and a level that is not the title's comes out as zeros.
    #[test]
    fn the_card_detiles_as_the_processor_does() {
        use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
        use windows::core::Interface;
        let _turn = crate::indirect::tests::warp_turn();
        let Some(device) = crate::inplace::tests::warp() else { return };
        let detiler = make_on(&device).expect("the shader compiles and the host takes it");
        // SAFETY: objects of our own on the software adapter, one run at a
        // time; every buffer lives until the run it is in was waited for.
        unsafe {
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let cmd: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            cmd.Close().unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            let mut done = 0u64;
            for (n, case) in CASES.into_iter().enumerate() {
                let (layout, tiled, subs, linear) = setup(case);
                let mut plan = plan(&layout, layout.size, linear, &subs).unwrap();
                let tables = std::mem::take(&mut plan.tables);
                // The staging buffer: the memory, then the tables.
                let up = buffer(&device, D3D12_HEAP_TYPE_UPLOAD, plan.bytes, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
                let mut data = std::ptr::null_mut();
                up.Map(0, None, Some(&mut data)).unwrap();
                let data = data.cast::<u8>();
                std::ptr::copy_nonoverlapping(tiled.as_ptr(), data, tiled.len());
                std::ptr::copy_nonoverlapping(tables.as_ptr().cast::<u8>(), data.add(plan.tables_at as usize), tables.len() * 4);
                up.Unmap(0, None);
                let size = plan.linear;
                let out = buffer(&device, D3D12_HEAP_TYPE_DEFAULT, size, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
                let back = buffer(&device, D3D12_HEAP_TYPE_READBACK, size, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
                // The last case leaves its level 1 out: zeros.
                let held = if n == CASES.len() - 1 { !2u32 } else { u32::MAX };
                allocator.Reset().unwrap();
                cmd.Reset(&allocator, None).unwrap();
                cmd.ResourceBarrier(&[crate::host::transition(&out, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
                let at = up.GetGPUVirtualAddress();
                dispatch(&cmd, &detiler, at, at + plan.tables_at, out.GetGPUVirtualAddress(), &plan, held);
                cmd.ResourceBarrier(&[crate::host::transition(&out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
                cmd.CopyBufferRegion(&back, 0, &out, 0, size);
                cmd.Close().unwrap();
                queue.ExecuteCommandLists(&[Some(cmd.cast().unwrap())]);
                done += 1;
                queue.Signal(&fence, done).unwrap();
                fence.SetEventOnCompletion(done, event).unwrap();
                assert_eq!(WaitForSingleObject(event, 30_000).0, 0, "the card ran the detiling");
                device.GetDeviceRemovedReason().unwrap();
                let mut data = std::ptr::null_mut();
                back.Map(0, None, Some(&mut data)).unwrap();
                let rows = std::slice::from_raw_parts(data.cast::<u8>(), size as usize).to_vec();
                back.Unmap(0, None);
                if held == u32::MAX {
                    check(&layout, &tiled, &subs, &rows, "the card");
                } else {
                    let kept: Vec<Sub> = subs.iter().filter(|s| s.mip != 1).copied().collect();
                    check(&layout, &tiled, &kept, &rows, "the card");
                    // In the mip's width (the host copies no more).
                    for sub in subs.iter().filter(|s| s.mip == 1) {
                        let m = &layout.mips[1];
                        let d = if layout.desc.dimension == Dimension::Tex3d { m.depth } else { 1 };
                        let len = (m.width * layout.desc.element_bytes) as usize;
                        for z in 0..d as usize {
                            for y in 0..m.height as usize {
                                let row = sub.offset as usize + (z * sub.rows as usize + y) * sub.pitch as usize;
                                assert!(rows[row..row + len].iter().all(|&b| b == 0), "a level not the title's is zeros");
                            }
                        }
                    }
                }
            }
            let _ = windows::Win32::Foundation::CloseHandle(event);
            eprintln!("detiled on the software adapter: {} cases", CASES.len());
        }
    }
}
