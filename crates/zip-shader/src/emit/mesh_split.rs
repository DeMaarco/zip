//! Mesh programs whose outputs pass the host's 32 KiB even at the console's
//! 128 vertices (`ZIP_MESH_SPLIT=1`, off by default). Ported from
//! ReVIctory 6c1670a (GPL-3.0-or-later).
//!
//! The title's ped fire and spatter programs (`MSNC_VS_PedTransform*Fire`,
//! `*Spatter_Fire`, 71 of them) export 20 rows of outputs, 66 scalars, at
//! 128 vertices: 33 KiB, past D3D12's 32 KiB (the console exports them as
//! 15 params with f16 pairs; DXIL counts 4 bytes a scalar, 16-bit too). The
//! vertex count comes from the meshlet, so the maxima cannot come down.
//! Pruning against the pixel program (`translate_linked`) is tried first;
//! where that still does not fit, the pipeline was refused.
//!
//! With the switch such a program declares 96 vertices and each console
//! group runs as [`MESH_SPLIT`] host groups. Its vertices fall in four
//! quarters of [`MESH_QUARTER`]. Host group `g` runs console group `g / 4`
//! and writes the vertices of every quarter but `g % 4`, at their places
//! among those 96, and the primitives none of whose corners is in that
//! quarter while one is in each quarter before it. A triangle's three
//! corners leave at least one quarter out, so each is drawn by exactly one
//! host group ([`split_draws`]). Every lane's vertex work is done four times
//! over. The program marks itself with the host word
//! [`super::super::shader::USER_MESH_SPLIT`]; the host dispatches four
//! times the title's group count for it.
//!
//! Only the pruned translation splits, and only where it would otherwise
//! refuse the program: every program that runs today translates as before,
//! switch or not.

use super::super::container::{MESH_OUTPUT_LIMIT, mesh_output_bytes};
use super::super::shader::{Mesh, USER_MESH_SPLIT};
use super::{Bin, Lower, RootType, V, Val, pred};

/// Host groups per console group of a split mesh program.
pub(super) const MESH_SPLIT: u32 = 4;
/// Vertices per quarter of the console group's 128.
const MESH_QUARTER: u32 = 32;

/// Whether mesh programs past the host's 32 KiB of outputs at 128 vertices
/// are split over host groups (`ZIP_MESH_SPLIT=1`). Off: they are refused,
/// as before. Part of the translation: the shader cache keys on it
/// (`super::super::mesh_split`, `zip-gpu`'s cache).
pub(crate) fn mesh_split_on() -> bool {

    #[cfg(test)]
    if let Some(on) = TEST_SPLIT.with(std::cell::Cell::get) {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ZIP_MESH_SPLIT").is_some_and(|v| v == "1"))
}

#[cfg(test)]
thread_local! {
    static TEST_SPLIT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with the switch on or off on this thread (tests).
#[cfg(test)]
pub(crate) fn with_mesh_split<R>(on: bool, f: impl FnOnce() -> R) -> R {
    let was = TEST_SPLIT.with(|s| s.replace(Some(on)));
    let out = f();
    TEST_SPLIT.with(|s| s.set(was));
    out
}

/// Whether the host group leaving out quarter `part` draws a triangle
/// whose corners are in the quarters of the bits of `touched`: every
/// quarter before `part` touched, `part` not. What [`Lower::split_indices`]
/// emits.
#[cfg(test)]
pub(crate) fn split_draws(touched: u32, part: u32) -> bool {
    touched & ((2 << part) - 1) == (1 << part) - 1
}

impl Lower<'_> {
    /// Mesh, pruned: whether the console group is split over host groups,
    /// and the maxima declared if so. Before the inputs, which read the
    /// group id ([`Self::console_group`]).
    pub(super) fn mesh_split_fit(&mut self) {
        if !self.pruned || !mesh_split_on() {
            return;
        }
        let (Some(mesh), Some(threads)) = (self.s.mesh, self.s.threads) else {
            return;
        };
        let (outputs, prims) = (&self.s.outputs, &self.s.prims);
        let fits =
            |m: Mesh| mesh_output_bytes(outputs, prims, m.max_vertices, m.max_primitives) <= MESH_OUTPUT_LIMIT;
        // What `mesh_prologue` declares when the maxima do not fit.
        let lanes = Mesh {
            max_vertices: mesh.max_vertices.min(threads[0]),
            max_primitives: mesh.max_primitives.min(threads[0]),
            ..mesh
        };
        let quarters = Mesh {
            max_vertices: 3 * MESH_QUARTER,
            ..lanes
        };
        let split = mesh.topology == 2
            && threads[0] == MESH_SPLIT * MESH_QUARTER
            && mesh.max_vertices <= 256
            && mesh.max_primitives <= 256
            && !fits(mesh)
            && !fits(lanes)
            && lanes.max_vertices == MESH_SPLIT * MESH_QUARTER
            && fits(quarters);
        if split {
            self.s.mesh = Some(quarters);
            self.mesh_split = MESH_SPLIT;
            // The host's mark: it runs MESH_SPLIT groups per console group.
            let _ = self.host_word(RootType::Other(USER_MESH_SPLIT), 0, MESH_SPLIT);
        }
    }

    /// Mesh: the console group of the host group id `g`.
    pub(super) fn console_group(&mut self, g: V) -> V {
        if self.mesh_split == 0 {
            return g;
        }
        let k = self.s.m.i32(self.mesh_split.trailing_zeros());
        self.s.m.bin(self.s.entry, Bin::LShr, g, k)
    }

    /// Mesh: the console group's vertices lanes write (lane n vertex n):
    /// the declared maximum or the lanes, the fewer; all 128 lanes' of a
    /// split group.
    pub(super) fn console_vertices(&self) -> Option<u32> {
        let threads = self.s.threads.map_or(u32::MAX, |t| t[0]);
        match self.s.mesh {
            Some(_) if self.mesh_split > 0 => Some(MESH_SPLIT * MESH_QUARTER),
            Some(m) => Some(m.max_vertices.min(threads)),
            None => None,
        }
    }

    /// Split: the quarter of the console group's vertices this host group
    /// leaves out (its group id modulo [`MESH_SPLIT`]).
    fn split_part(&mut self) -> V {
        let Val::I32(g) = self.compute_id("groupId.i32", 94, 0) else {
            unreachable!()
        };
        let mask = self.s.m.i32(MESH_SPLIT - 1);
        self.s.m.bin(self.s.entry, Bin::And, g, mask)
    }

    /// Split: the host vertex slot of console vertex `v`, and whether this
    /// host group writes it (it is not in the quarter `part` leaves out).
    fn split_vertex(&mut self, v: V, part: V) -> (V, V) {
        let c = self.cur;
        let shift = self.s.m.i32(MESH_QUARTER.trailing_zeros());
        let quarter = self.s.m.bin(c, Bin::LShr, v, shift);
        let mine = self.s.m.cmp(c, pred::NE, quarter, part);
        let above = self.s.m.cmp(c, pred::IUGT, quarter, part);
        let (k, z) = (self.s.m.i32(MESH_QUARTER), self.s.m.i32(0));
        let less = self.s.m.select(c, above, k, z);
        (self.s.m.bin(c, Bin::Sub, v, less), mine)
    }

    /// Split: a vertex store's guard (the lane's own and whether this host
    /// group writes the lane's vertex) and the slot it writes.
    pub(super) fn split_store(&mut self, guard: Option<V>) -> (V, V) {
        let flat = self.mesh_thread();
        let part = self.split_part();
        let (slot, mine) = self.split_vertex(flat, part);
        let g = match guard {
            Some(g) => self.s.m.bin(self.cur, Bin::And, g, mine),
            None => mine,
        };
        (g, slot)
    }

    /// Split: a primitive's corners (console vertices, all under 128) as
    /// slots of this host group, and `culled` with the primitives another
    /// host group draws: the one whose left-out quarter is the first its
    /// corners leave out ([`split_draws`]).
    pub(super) fn split_indices(&mut self, culled: V, indices: &mut [V; 3]) -> V {
        let part = self.split_part();
        let c = self.cur;
        let (z, one) = (self.s.m.i32(0), self.s.m.i32(1));
        let shift = self.s.m.i32(MESH_QUARTER.trailing_zeros());
        let mut touched = z;
        for &i in indices.iter() {
            let quarter = self.s.m.bin(c, Bin::LShr, i, shift);
            let bit = self.s.m.bin(c, Bin::Shl, one, quarter);
            touched = self.s.m.bin(c, Bin::Or, touched, bit);
        }
        // touched & ((2 << part) - 1) == (1 << part) - 1
        let below = self.s.m.bin(c, Bin::Shl, one, part);
        let upto = self.s.m.bin(c, Bin::Add, below, below);
        let upto = self.s.m.bin(c, Bin::Sub, upto, one);
        let below = self.s.m.bin(c, Bin::Sub, below, one);
        let seen = self.s.m.bin(c, Bin::And, touched, upto);
        let other = self.s.m.cmp(c, pred::NE, seen, below);
        for slot in indices.iter_mut() {
            *slot = self.split_vertex(*slot, part).0;
        }
        self.s.m.bin(c, Bin::Or, culled, other)
    }
}
