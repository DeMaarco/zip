//! Geometry programs ([`HwStage::Gs`](crate::native::HwStage::Gs), the GS
//! half of the console's merged ES+GS stage) lowered as DXIL geometry
//! shaders: a child module of `lower` so it shares the emitter's state.
//!
//! The I/O raising places each of the program's LDS accesses
//! ([`crate::io::Geometry`]): a read of an input vertex becomes an input
//! load at that vertex, a write of an output vertex goes to a private array
//! of the invocation's own, and each `s_sendmsg` GS emit stores the next
//! vertex of the array as the outputs and emits it (GS cut ends the strip).
//!
//! Only with `ZIP_GEOMETRY_SHADERS=1` (`super::super::geometry_shaders`):
//! otherwise no geometry program reaches the emitter.
//!
//! Ported from ReVIctory d9c46a8 (GPL-3.0-or-later).

use std::collections::HashMap;

use super::{
    Attr, Bin, Cast, Fields, Input, Inst, Lower, Operand, Parts, Reg, Shader, V, Val, Why, pred,
};
use crate::native::StageIo;
use crate::resource::Site;

/// A geometry program's vertices (`io::Geometry`): its LDS reads of input
/// vertices become input loads, its writes of output vertices go to a
/// private array, and each GS emit stores the next vertex of it as the
/// outputs and emits them.
pub(super) struct GsLower {
    /// `[max_vertices * vertex_dwords x i32]`, each invocation's own.
    out: V,
    /// The vertices emitted so far (an `i32` of each invocation's own).
    count: V,
    vertex_dwords: u32,
    max_vertices: u32,
    /// LDS reads: the input vertex and the bytes from its start.
    reads: HashMap<Site, (u8, u32)>,
    /// LDS writes: the bytes from the output base.
    writes: HashMap<Site, u32>,
}

/// `s_sendmsg` ids and GS operations (`sp3.rs`).
const MSG_GS: u16 = 2;
const MSG_GS_DONE: u16 = 3;
const GS_OP_CUT: u16 = 1;
const GS_OP_EMIT: u16 = 2;

impl GsLower {
    /// For a geometry program with its stage data and placed accesses: the
    /// shader declared a geometry shader of the console's maximum, and the
    /// private array and count. `None` for every other program.
    pub(super) fn new(s: &mut Shader, x: &Parts) -> Option<GsLower> {
        let (StageIo::Gs(g), Some(geometry)) = (&x.native.io, &x.io.geometry) else {
            return None;
        };
        s.geometry = Some(super::super::shader::Geometry {
            max_vertices: g.max_vertices,
        });
        let dwords = g.max_vertices * g.vertex_dwords;
        let zeros: Vec<V> = (0..dwords).map(|_| s.m.i32(0)).collect();
        let arr = s.m.array(dwords, s.t.i32);
        let init = s.m.aggregate(arr, &zeros);
        let out = s.m.private_global("gs_vertices", init);
        let zero = s.m.i32(0);
        let count = s.m.private_global("gs_emitted", zero);
        Some(GsLower {
            out,
            count,
            vertex_dwords: g.vertex_dwords,
            max_vertices: g.max_vertices,
            reads: geometry
                .reads
                .iter()
                .map(|&(site, v, add)| (site, (v, add)))
                .collect(),
            writes: geometry.writes.iter().copied().collect(),
        })
    }
}

impl Lower<'_> {
    /// A geometry program's system values: the primitive id and the
    /// instance. Its vertex offsets are only addresses of the LDS reads
    /// [`Self::gs_ds`] places, which do not read them.
    pub(super) fn gs_system_value(&mut self, input: Input) -> Val {
        let (entry, i32t) = (self.s.entry, self.s.t.i32);
        match input {
            Input::PrimitiveId if self.gs.is_some() => {
                Val::I32(
                    self.s
                        .op(entry, "primitiveID.i32", Attr::ReadNone, i32t, 108, &[]),
                )
            }
            Input::GsInstance if self.gs.is_some() => {
                Val::I32(
                    self.s
                        .op(entry, "gsInstanceID.i32", Attr::ReadNone, i32t, 100, &[]),
                )
            }
            Input::GsVertexOffsets(_) => {
                Val::Missing("a geometry program's vertex offsets read as data")
            }
            _ => Val::Missing("a geometry program's system value outside one"),
        }
    }

    /// A geometry program's LDS access ([`GsLower`]): a read of an input
    /// vertex, row `d / 4` and channel `d % 4` at dword `d` of the vertex
    /// (a channel the signature lacks reads 0); or a write of an output
    /// vertex's dword.
    pub(super) fn gs_ds(&mut self, inst: &Inst, b: usize, i: usize) -> Result<(), Why> {
        let Fields::Ds {
            dst,
            data,
            offset0,
            offset1,
            ..
        } = &inst.fields
        else {
            unreachable!()
        };
        let name = inst.name();
        let width = match name.rsplit('_').next() {
            Some("b32") => 1,
            Some("b64") => 2,
            Some("b96") => 3,
            Some("b128") => 4,
            _ => return Err("an LDS access of bytes or halves in a geometry program"),
        };
        let rest = name
            .strip_prefix("ds_read")
            .or_else(|| name.strip_prefix("ds_write"))
            .ok_or("an LDS operation in a geometry program")?;
        // (byte offset, dwords) per element; read2/write2 scale their two
        // offsets by the element size (×64 for st64).
        let elements: Vec<(u32, u32)> = if rest.starts_with('2') {
            let scale = 4 * width * if rest.contains("st64") { 64 } else { 1 };
            vec![
                (u32::from(*offset0) * scale, width),
                (u32::from(*offset1) * scale, width),
            ]
        } else {
            vec![(u32::from(*offset0) | u32::from(*offset1) << 8, width)]
        };
        let guard = self.memory_guard(b, i)?;
        let gs = self.gs.as_ref().expect("a geometry program");
        if name.starts_with("ds_read") {
            let &(vertex, add) = gs
                .reads
                .get(&(b, i))
                .ok_or("an LDS read I/O raising did not place")?;
            let Some(Operand::Vector { reg, .. }) = *dst else {
                return Err("an LDS read result");
            };
            let mut n = 0;
            for (off, w) in elements {
                for k in 0..w {
                    let byte = add + off + 4 * k;
                    if !byte.is_multiple_of(4) {
                        return Err("an unaligned geometry input read");
                    }
                    let d = byte / 4;
                    let x = match self.find_input((d / 4) as u8, (d % 4) as u8) {
                        Some((id, col)) if d < 4 * 32 => self.gs_input(id, col, vertex)?,
                        _ => self.s.m.i32(0),
                    };
                    self.write(inst, Reg::V(reg + n), x, guard);
                    n += 1;
                }
            }
            return Ok(());
        }
        let &add = gs
            .writes
            .get(&(b, i))
            .ok_or("an LDS write I/O raising did not place")?;
        let (out, limit) = (gs.out, gs.max_vertices * gs.vertex_dwords);
        let mut stores = Vec::new();
        for (e, (off, w)) in elements.into_iter().enumerate() {
            let vals = self.vgprs(inst, data.get(e).ok_or("an LDS write")?, w as u8)?;
            for (k, x) in vals.into_iter().enumerate() {
                let byte = add + off + 4 * k as u32;
                if !byte.is_multiple_of(4) || byte / 4 >= limit {
                    return Err("a geometry output write past the vertices it may emit");
                }
                stores.push((byte / 4, x));
            }
        }
        let at = self.begin_guarded(guard);
        for (d, x) in stores {
            let index = self.s.m.i32(d);
            let p = self.s.m.element(self.cur, out, index);
            self.s.m.store(self.cur, p, x);
        }
        self.end_guarded(at, &[]);
        Ok(())
    }

    /// Channel `col` of geometry input element `id` at input vertex `vertex`,
    /// as an `i32`.
    fn gs_input(&mut self, id: usize, col: u8, vertex: u8) -> Result<V, Why> {
        let e = &mut self.s.inputs[id];
        if e.half {
            return Err("a 16-bit geometry input");
        }
        e.usage |= 1 << col;
        let float = e.comp == 9;
        if !float && !matches!(e.comp, 4 | 5) {
            return Err("a geometry input of another component type");
        }
        let (suffix, ty) = if float {
            (".f32", self.s.t.f32)
        } else {
            (".i32", self.s.t.i32)
        };
        let entry = self.s.entry;
        let args = [
            self.s.m.i32(id as u32),
            self.s.m.i32(0),
            self.s.m.i8(col),
            self.s.m.i32(u32::from(vertex)),
        ];
        let v = self.s.op(
            entry,
            &format!("loadInput{suffix}"),
            Attr::ReadNone,
            ty,
            4,
            &args,
        );
        Ok(if float {
            self.s.m.cast(entry, Cast::Bitcast, v, self.s.t.i32)
        } else {
            v
        })
    }

    /// A geometry program's `s_sendmsg`: GS emit stores the next vertex of
    /// the output array as the outputs and emits it, GS cut ends the strip
    /// (both, for emit-cut); GS done and the rest change nothing here.
    pub(super) fn gs_message(&mut self, imm: u16, b: usize, i: usize) -> Result<(), Why> {
        let (msg, op, stream) = (imm & 0xF, imm >> 4 & 3, imm >> 8 & 3);
        if msg == MSG_GS_DONE || msg != MSG_GS || op == 0 {
            return Ok(());
        }
        if stream != 0 {
            return Err("a geometry program's emit to another stream");
        }
        let guard = self.memory_guard(b, i)?;
        let at = self.begin_guarded(guard);
        let stream = self.s.m.i8(0);
        let void = self.s.t.void;
        if op & GS_OP_EMIT != 0 {
            let gs = self.gs.as_ref().expect("a geometry program");
            let (out, count, vd, max) = (gs.out, gs.count, gs.vertex_dwords, gs.max_vertices);
            let c = self.cur;
            let k = self.s.m.load(c, count);
            // Past the vertices the program may emit (the console's ring has
            // no room for them, the host's stage drops them) the reads stay
            // inside the array.
            let n = self.s.m.i32(vd);
            let first = self.s.m.bin(c, Bin::Mul, k, n);
            let clamp_to = self.s.m.i32((max - 1) * vd);
            let in_range = self.s.m.cmp(c, pred::IULT, first, clamp_to);
            let first = self.s.m.select(c, in_range, first, clamp_to);
            for id in 0..self.s.outputs.len() {
                let (row, col0, cols, comp, half) = {
                    let e = &self.s.outputs[id];
                    (e.row, e.col, e.cols, e.comp, e.half)
                };
                let Some(row) = row else {
                    return Err("a geometry output without a register");
                };
                if half {
                    return Err("a 16-bit geometry output");
                }
                for col in 0..cols {
                    let d = row * 4 + u32::from(col0 + col);
                    if d >= vd {
                        return Err("a geometry output past the vertex the stage data sizes");
                    }
                    let c = self.cur;
                    let d = self.s.m.i32(d);
                    let index = self.s.m.bin(c, Bin::Add, first, d);
                    let p = self.s.m.element(c, out, index);
                    let x = self.s.m.load(c, p);
                    let (suffix, x) = match comp {
                        9 => (".f32", self.as_float(x)),
                        4 | 5 => (".i32", x),
                        _ => return Err("a geometry output of another component type"),
                    };
                    self.s.outputs[id].usage |= 1 << col;
                    let args = [
                        self.s.m.i32(id as u32),
                        self.s.m.i32(0),
                        self.s.m.i8(col),
                        x,
                    ];
                    self.s.op(
                        c,
                        &format!("storeOutput{suffix}"),
                        Attr::NoUnwind,
                        void,
                        5,
                        &args,
                    );
                }
            }
            let c = self.cur;
            self.s
                .op(c, "emitStream", Attr::NoUnwind, void, 97, &[stream]);
            let one = self.s.m.i32(1);
            let next = self.s.m.bin(c, Bin::Add, k, one);
            self.s.m.store(c, count, next);
        }
        if op & GS_OP_CUT != 0 {
            let c = self.cur;
            self.s
                .op(c, "cutStream", Attr::NoUnwind, void, 98, &[stream]);
        }
        self.end_guarded(at, &[]);
        Ok(())
    }
}
