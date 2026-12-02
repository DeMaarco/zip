//! Mesh programs past 32 KiB of outputs at 128 vertices, split over four
//! host groups (`lower/mesh_split.rs`, `ZIP_MESH_SPLIT=1`).

use super::container::{self, SigElement};
use super::lower::KeptOutputs;
use super::lower::mesh_split::{split_draws, with_mesh_split};
use super::shader::USER_MESH_SPLIT;
use super::{Container, FourCC, HostShader, ShaderError};
use crate::ir;
use crate::native::{HwStage, MeshIo, NativeProgram, RootType, StageIo, Usage, VsOutput};

/// Generic output rows besides the position: 17 rows of 4 at 128 vertices
/// are 34 KiB, at 96 25.5 KiB.
const PARAMS: u8 = 16;

/// Each triangle of three corners under 128 is drawn by exactly one of the
/// four host groups, and that group writes all three corners.
#[test]
fn every_triangle_is_drawn_by_one_host_group() {
    for a in 0..4u32 {
        for b in 0..4u32 {
            for c in 0..4u32 {
                let touched = 1 << a | 1 << b | 1 << c;
                let parts: Vec<u32> = (0..4).filter(|&p| split_draws(touched, p)).collect();
                assert_eq!(parts.len(), 1, "quarters {a} {b} {c}: drawn by {parts:?}");
                assert!(![a, b, c].contains(&parts[0]), "quarters {a} {b} {c}: a corner left out");
            }
        }
    }
}

/// A 128-lane (four wave32) triangle mesh program of 128 vertices whose
/// lanes all export primitive `prim` and, as vertex `f` (the lane's index
/// in the group), the position (f == x ? 3 : -1, f == y ? 3 : -1, 0.5, 1)
/// and the same in [`PARAMS`] generic rows. Triangle (w, x, y) covers the
/// whole target. `keep`: translated as the linked translation is, outputs
/// pruned against what a pixel program reads.
fn quarter_mesh(prim: u32, x: u32, y: u32, keep: Option<&KeptOutputs>) -> Result<HostShader, ShaderError> {
    let mut words = vec![
        0xD765_0001u32, // v_mbcnt_lo_u32_b32 v1, -1, 0
        0x0001_00C1,
        0x9000_9803, // s_lshr_b32 s0, s3, 24 (the wave in the group)
        0x8F00_8500, // s_lshl_b32 s0, s0, 5
        0x4A02_0200, // v_add_nc_u32 v1, s0, v1
        0x7E10_02FF, // v_mov_b32 v8, 3.0
        3.0f32.to_bits(),
        0x7D84_02FF, // v_cmp_eq_u32 vcc, x, v1
        x,
        0x0208_10F3, // v_cndmask_b32 v4, -1.0, v8, vcc
        0x7D84_02FF, // v_cmp_eq_u32 vcc, y, v1
        y,
        0x020A_10F3, // v_cndmask_b32 v5, -1.0, v8, vcc
        0x7E0C_02F0, // v_mov_b32 v6, 0.5
        0x7E0E_02F2, // v_mov_b32 v7, 1.0
        0x7E12_02FF, // v_mov_b32 v9, prim
        prim,
        0xF800_0941, // exp prim v9, off, off, off done
        0x0000_0009,
    ];
    for n in 0..u32::from(PARAMS) {
        words.extend([0xF800_020F | n << 4, 0x0706_0504]); // exp param<n> v4, v5, v6, v7
    }
    words.extend([
        0xF800_08CF, // exp pos0 v4, v5, v6, v7 done
        0x0706_0504,
        0xBF81_0000, // s_endpgm
    ]);
    let native = NativeProgram {
        stage: HwStage::Ms,
        wave64: false,
        vgprs: 10,
        layout: vec![],
        used: vec![],
        io: StageIo::Ms(MeshIo {
            outputs: (0..PARAMS)
                .map(|n| VsOutput {
                    usage: Usage::Generic,
                    row: n + 1,
                    param: n,
                    fp16: false,
                    pack2: false,
                })
                .collect(),
            clip_cntl: 0,
            threads: 128,
            max_vertices: 128,
            max_primitives: 128,
            topology: 2,
            lds_bytes: 0,
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let element = |name: &str, index, kind, row| SigElement {
        name: name.into(),
        index,
        kind,
        comp: 9,
        interp: 0,
        row: Some(row),
        col: 0,
        cols: 4,
        usage: 0xF,
        half: false,
    };
    let mut outputs = vec![element("SV_Position", 0, 3, 0)];
    outputs.extend((0..PARAMS).map(|n| element("TEXCOORD", u32::from(n), 0, u32::from(n) + 1)));
    let osg1 = container::signature(&outputs, false);
    let bytes = crate::dxbc::build(&[(FourCC::OSG1, &osg1)]);
    let c = Container::parse(&bytes)?;
    let p = ir::build(&native.patched_code(), native.wave64, native.vgprs)?;
    let st = crate::structure::structure(&p)?;
    let res = crate::resource::track(&p, &native.layout, native.stage, Some(&st))?;
    let io = crate::io::raise(&p, &native)?;
    super::emit_program_pruned(&c, &native, &p, &st, &io, &res, keep).map(|(shader, _)| shader)
}

/// A pixel program that reads every generic row.
fn reads_all() -> KeptOutputs {
    (0..u32::from(PARAMS)).map(|n| (("TEXCOORD".to_owned(), n), 0xF)).collect()
}

/// Triangle (w, x, y) as a primitive export.
const fn triangle(w: u32, x: u32, y: u32) -> u32 {
    w | x << 10 | y << 20
}

/// The pruned translation of a program whose kept outputs pass 32 KiB at
/// 128 vertices is refused without the switch (as before) and with it
/// declares 96 vertices, fits, carries the host's mark and validates. The
/// translation without pruning is the same with the switch as without.
#[test]
fn over_cap_mesh_program_is_split_only_with_the_switch() {
    let keep = reads_all();
    let prim = triangle(1, 40, 100);
    let refused = with_mesh_split(false, || quarter_mesh(prim, 40, 100, Some(&keep)));
    match refused {
        Err(ShaderError::Unsupported { what, .. }) => assert!(what.contains("32 KiB"), "{what}"),
        other => panic!("refused without the switch: {:?}", other.map(|_| ())),
    }
    let split = with_mesh_split(true, || quarter_mesh(prim, 40, 100, Some(&keep))).unwrap();
    let bytes = super::mesh_output_bytes(&split.dxil).unwrap();
    assert!(bytes <= super::MESH_OUTPUT_LIMIT, "{bytes} bytes");
    assert_eq!(bytes, 4 * 17 * 4 * 96, "96 vertices of 17 rows");
    let marks: Vec<_> = split.user_data.iter().filter(|u| u.root == RootType::Other(USER_MESH_SPLIT)).collect();
    assert_eq!(marks.len(), 1);
    assert_eq!(marks[0].dword, 4, "four host groups per console group");
    #[cfg(windows)]
    if let Ok(mut v) = super::validator::Validator::load(super::validator::Validator::default_path().as_deref()) {
        v.validate(&mut split.dxil.clone()).unwrap();
    }
    // The standalone translation (over the cap, as drivers take it) is not
    // touched by the switch.
    let off = with_mesh_split(false, || quarter_mesh(prim, 40, 100, None)).unwrap();
    let on = with_mesh_split(true, || quarter_mesh(prim, 40, 100, None)).unwrap();
    assert_eq!(off.dxil, on.dxil);
    assert!(on.user_data.iter().all(|u| u.root != RootType::Other(USER_MESH_SPLIT)));
}

/// Split programs on the host GPU and on WARP (where they have mesh
/// shaders), one console group as four host groups: every triangle covers
/// the target whatever quarters its corners are in, so each host group
/// writes its vertices at the slots its indices name. Host group 0 alone
/// draws only the triangles none of whose corners is in quarter 0.
#[test]
#[cfg(windows)]
fn split_mesh_programs_draw_every_triangle() {
    use super::host::{Draw, Host, Root};
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_FEATURE_D3D12_OPTIONS7, D3D12_FEATURE_DATA_D3D12_OPTIONS7, D3D12_MESH_SHADER_TIER_NOT_SUPPORTED,
        D3D12_SHADER_VISIBILITY_MESH,
    };
    let _one = super::valu_tests::ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let ps = super::tests::constant_color();
    let keep = reads_all();
    // (w, x, y), and the quarter the host group that draws it leaves out.
    let cases = [
        ((0, 33, 66), 3),
        ((32, 65, 98), 0),
        ((1, 70, 100), 1),
        ((2, 40, 127), 2),
        ((5, 6, 100), 1),
        ((96, 97, 127), 0),
        ((64, 31, 63), 3),
        ((127, 0, 95), 1),
    ];
    let mut ran = 0;
    for (label, warp) in [("hardware", false), ("warp", true)] {
        let Ok(host) = Host::new(warp) else {
            eprintln!("no SM 6.6 {label} device; skipped");
            continue;
        };
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
        // SAFETY: the query writes the structure of the given size.
        let queried = unsafe {
            host.device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS7,
                (&raw mut options).cast(),
                size_of_val(&options) as u32,
            )
        };
        if queried.is_err() || options.MeshShaderTier == D3D12_MESH_SHADER_TIER_NOT_SUPPORTED {
            eprintln!("no mesh shaders on the {label} device; skipped");
            continue;
        }
        for ((w, x, y), part) in cases {
            let ms = with_mesh_split(true, || quarter_mesh(triangle(w, x, y), x, y, Some(&keep)))
                .unwrap_or_else(|e| panic!("{label} ({w}, {x}, {y}): {e}"));
            let root = host.root_signature_for(&[(&ms, D3D12_SHADER_VISIBILITY_MESH)]).unwrap();
            let pso = host
                .mesh_pipeline_with(&root, &ms.dxil, &ps)
                .unwrap_or_else(|e| panic!("{label}: mesh pipeline: {e}"));
            for groups in [4, 1] {
                let texels = host
                    .draw(
                        &root,
                        &pso,
                        &Draw {
                            roots: vec![(0, Root::Constants(vec![0]))],
                            textures: &[],
                            samplers: &[],
                            vertices: &[],
                            stride: 0,
                            size: (16, 16),
                            mesh_groups: groups,
                        },
                    )
                    .unwrap_or_else(|e| panic!("{label}: draw: {e}"));
                let lit = texels.iter().filter(|t| t[3] != 0.0).count();
                let drawn = groups == 4 || part == 0;
                if drawn {
                    assert!(
                        texels.iter().all(|t| *t == [1.0, 0.5, 0.25, 1.0]),
                        "{label}, ({w}, {x}, {y}), {groups} groups: {lit} of 256 texels lit"
                    );
                } else {
                    assert_eq!(lit, 0, "{label}, ({w}, {x}, {y}): host group 0 drew another's triangle");
                }
            }
        }
        eprintln!("{label}: split mesh programs drew");
        ran += 1;
    }
    if ran == 0 {
        eprintln!("no device with mesh shaders; skipped");
    }
}
