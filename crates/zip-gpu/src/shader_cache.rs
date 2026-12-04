//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content, by the translator's
//! version ([`zip_shader::TRANSLATOR_VERSION`]) and by its settings.
//! A rebuild that leaves the version keeps every translation: the store
//! grows by the shaders a change made translate, not by a whole new set
//! each build (16 GB of sets of earlier builds had piled up when the key
//! was the translator's source). Entries go through `zip-pipeline`'s
//! content-addressed cache, which writes them atomically; an entry that
//! does not read back is translated again.
//!
//! Each entry also names the build of the translator that made it (the
//! BLAKE3 of its sources, `build.rs`). One of an earlier build is served
//! as it is, and counted; `zip shaders` ([`precompile`]) translates it
//! again, keeps the new one and says how many came out different (then
//! the version should have been bumped). `ZIP_SHADER_FRESH=1` does the
//! same in a run; `ZIP_SHADER_KEY=source` keys by the translator's
//! source as before (a separate set for each build).
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too, and [`FORMAT`] bumped.
//!
//! A container that does not translate is kept too, as its error
//! ([`encode_failure`]): every run went through the whole cascade of
//! retries again for it (up to a dozen lowerings of a wave64 program).
//! A failure that an earlier build of the translator kept is tried again
//! once by this one, as a fix need not bump the version.
//! `ZIP_SHADER_CACHE_FAILURES=0`: failures are not kept, as before.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The encoding of entries ([`encode`]), part of the key.
const FORMAT: u32 = 2;

/// The build fingerprint ([`build`]) that opens every cache key, in bytes.
const BUILD_LEN: usize = 32;

use zip_pipeline::{Cache, Converter};
use zip_shader::emit::{HostShader, StaticSampler, UserData};
use zip_shader::resource::RootIndexedView;
use zip_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
/// Hits on entries an earlier build of the translator made (served as they
/// are, or when refreshing translated again); of those translated again,
/// how many came out different.
static STALE: AtomicU64 = AtomicU64::new(0);
/// Containers found in the cache as kept failures (not translated again).
static FAILED_HITS: AtomicU64 = AtomicU64::new(0);
static REFRESHED: AtomicU64 = AtomicU64::new(0);
static CHANGED: AtomicU64 = AtomicU64::new(0);

/// The build of the translator (the BLAKE3 of its sources, `build.rs`).
const SOURCE: &str = env!("ZIP_TRANSLATOR");

/// How cached translations are keyed (`ZIP_SHADER_KEY`).
fn keyed_by_source() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("ZIP_SHADER_KEY").is_ok_and(|v| v == "source"))
}

/// Whether a container that does not translate is kept as its error
/// (unless `ZIP_SHADER_CACHE_FAILURES=0`).
fn failures_cached() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ZIP_SHADER_CACHE_FAILURES").is_none_or(|v| v != "0"))
}

/// Whether a run translates entries of an earlier build again
/// (`ZIP_SHADER_FRESH=1`; [`precompile`] always does).
fn refresh_in_runs() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ZIP_SHADER_FRESH").is_some_and(|v| v == "1"))
}

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "no shader cache"),
    }
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// Of [`counts`]' hits, containers that do not translate (kept failures).
pub(crate) fn failed_hits() -> u64 {
    FAILED_HITS.load(Ordering::Relaxed)
}

/// Since the start: entries of an earlier build of the translator met,
/// those of them translated again, and those that came out different.
pub fn stale_counts() -> (u64, u64, u64) {
    (STALE.load(Ordering::Relaxed), REFRESHED.load(Ordering::Relaxed), CHANGED.load(Ordering::Relaxed))
}

/// What identifies a translation beside its container: the translator's
/// version (or with `ZIP_SHADER_KEY=source` its sources), the form of
/// entries, the settings it runs with, and what it was told of the host.
/// Not our executable: a rebuild of anything else used to translate every
/// shader again.
fn build() -> [u8; BUILD_LEN] {
    // The view heap's null slot differs by host GPU: a translation cached
    // without the clamp must not be served (`host_settings` below).
    crate::descriptor::host::probe_view_limit();
    static FIXED: OnceLock<Vec<u8>> = OnceLock::new();
    let fixed = FIXED.get_or_init(|| {
        let limit = zip_shader::emit::loop_limit();
        if limit != zip_shader::emit::DEFAULT_LOOP_LIMIT {
            tracing::warn!(
                limit,
                "ZIP_SHADER_LOOP_LIMIT: translated loops stop sooner"
            );
        }
        let mut bytes = if keyed_by_source() {
            SOURCE.as_bytes().to_vec()
        } else {
            format!("version {}", zip_shader::TRANSLATOR_VERSION).into_bytes()
        };
        bytes.extend_from_slice(&FORMAT.to_le_bytes());
        bytes.extend_from_slice(&limit.to_le_bytes());
        // Which group barriers wait is part of the translation too.
        bytes.push(zip_shader::emit::group_sync());
        // So are the switches that pick the form of a wave64 program:
        // without them here a run with `ZIP_WAVE_WIDE=0` was
        // served the translations an earlier run of the same
        // executable had cached with the switch unset.
        for name in [
            "ZIP_WAVE_WIDE",
            "ZIP_SCALAR_SPLITS",
            "ZIP_WAVE_DEEP_SKIPS",
            "ZIP_WAVE_OWN_BITS",
            "ZIP_WAVE_LOCAL",
            "ZIP_LDS_FLAGS",
            "ZIP_F16_NEAREST",
            "ZIP_HELPER_OWN",
            "ZIP_FIRSTLANE_OWN",
            "ZIP_FIRST_HALF",
            "ZIP_STRICT_JOINS",
            "ZIP_MESH_OUTPUT_STRICT",
            "ZIP_BVH_FENCES",
            "ZIP_BVH_BOUNDS",
            "ZIP_EARLY_DEPTH",
            "ZIP_CUBE_ARRAYS",
            // Rewrites the water light's tile appends before translation
            // (`zip_shader::emit::water_tile_slots`).
            "ZIP_WATER_TILE_SLOTS",
        ] {

            bytes.extend_from_slice(name.as_bytes());
            bytes.push(b'=');
            if let Some(value) = std::env::var_os(name) {
                bytes.extend_from_slice(value.as_encoded_bytes());
            }
            bytes.push(0);
        }
        // And which clean-up passes ran over the translated code.
        bytes.extend_from_slice(&zip_shader::emit::shader_opt().to_le_bytes());
        // Renderer port 5 (`ZIP_PORT_CBV=1`): constant buffers read as raw
        // bytes. Only when on, so the translations cached without it keep
        // their key.
        if zip_shader::emit::constants_raw() {
            bytes.extend_from_slice(b"ZIP_PORT_CBV=1");
        }
        // Geometry programs (`ZIP_GEOMETRY_SHADERS=1`): with it a container
        // whose program is one translates where it was refused, and the
        // refusal may be cached. Only when on, as above: off, every
        // translation is the same as without the switch (the title's
        // 25,790 hash as before), so they keep their key.
        if zip_shader::emit::geometry_shaders() {
            bytes.extend_from_slice(b"ZIP_GEOMETRY_SHADERS=1");
        }
        // Mesh programs split over host groups (`ZIP_MESH_SPLIT=1`): with
        // it a program past 32 KiB of outputs translates where it was
        // refused, and the refusal may be cached. Only when on, as above.
        if zip_shader::emit::mesh_split() {
            bytes.extend_from_slice(b"ZIP_MESH_SPLIT=1");
        }

        bytes
    });
    let mut hash = blake3::Hasher::new();
    hash.update(fixed);
    for value in zip_shader::emit::host_settings() {
        hash.update(&value.to_le_bytes());
    }
    *hash.finalize().as_bytes()
}

/// What tells one set of translations from another ([`build`]).
pub(crate) fn translation() -> [u8; BUILD_LEN] {
    build()
}

/// [`translation`] as text, for the note `zip shaders` leaves of what it
/// translated for and `zip cache-check` compares with it. The host is opened
/// first, as [`precompile`] does: what the card can do is part of it.
pub fn translation_id() -> String {
    let _ = crate::host::host();
    build().iter().map(|b| format!("{b:02x}")).collect()
}

/// What a file of the cache holds ([`entry`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// A translation a run reads; `this_build`: made by this build of the
    /// translator (one of an earlier build is served as it is, or belongs
    /// to a version no run asks for any more).
    Shader { this_build: bool },
    /// A container kept as its error ([`encode_failure`]).
    Failure { this_build: bool },
    /// Neither: a run would remove it and translate again, in the middle of
    /// play.
    Unreadable,
}

/// What the bytes of a cache file are, by the reading a run does of them
/// ([`cached_by`]).
pub fn entry(bytes: &[u8]) -> Entry {
    if let Some((_, made_by)) = decode_failure(bytes) {
        return Entry::Failure { this_build: made_by == SOURCE.as_bytes() };
    }
    match decode(bytes) {
        Some((_, made_by)) => Entry::Shader { this_build: made_by == SOURCE.as_bytes() },
        None => Entry::Unreadable,
    }
}

/// The translator's answer for `container`. A panic of the translator is a
/// reason like another: the shader does not translate and its draws are
/// dropped, where the panic would take the thread that asked (a worker that
/// makes pipelines, or the title's own) with it. Three of the compute
/// programs a title hands over as parts (device method 0x218) make it panic
/// ("forward reference outside a phi": a value used where its definition
/// does not reach).
fn translate_guarded(container: &[u8]) -> Result<HostShader, String> {
    match std::panic::catch_unwind(|| zip_shader::emit::translate(container)) {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(panic) => {
            let what = panic
                .downcast_ref::<&str>()
                .map(|m| (*m).to_owned())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            Err(format!("the translator panicked: {what}"))
        }
    }
}

/// Puts the translation of `container` into the cache before any title asks
/// for it (`zip shaders`): whether it was there already, or why it does
/// not translate. The host is opened first, as a run does: what the card
/// can do decides the form of some programs.
pub fn precompile(container: &[u8]) -> Result<bool, String> {
    let _ = crate::host::host();
    let misses = MISSES.load(Ordering::Relaxed);
    let translate = translate_guarded;
    match CACHE.get() {
        Some(cache) => cached(cache, &build(), container, translate, true)?,
        None => translate(container)?,
    };
    // (Counts other threads' misses too: the caller only adds them up.)
    Ok(MISSES.load(Ordering::Relaxed) == misses)
}

/// The translation of a console shader container, from the cache when
/// there is one.
pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    let translate = translate_guarded;
    match CACHE.get() {
        Some(cache) => cached(cache, &build(), container, translate, refresh_in_runs()),
        None => translate(container),
    }
}

/// The cache entry's converter: the build and the container in, the
/// encoded translation (or with `keep_failures` the encoded error) out.
/// `ran` tells a miss from a hit.
struct Translate<'a, F> {
    translate: F,
    /// The build of the translator, written into the entry.
    source: &'a str,
    keep_failures: bool,
    ran: AtomicBool,
}

impl<F: Fn(&[u8]) -> Result<HostShader, String> + Send + Sync> Converter for Translate<'_, F> {
    fn id(&self) -> &'static str {
        "shader.dxil"
    }
    fn version(&self) -> u32 {
        // The build fingerprint in the input does the versioning.
        1
    }
    fn convert(&self, input: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.ran.store(true, Ordering::Relaxed);
        // The build fingerprint [`build`] wrote; an entry that does not
        // start with a whole one is not one of ours.
        let container = input.get(BUILD_LEN..).ok_or_else(|| {
            anyhow::anyhow!(
                "cache key of {} bytes is shorter than its {BUILD_LEN}-byte build prefix",
                input.len()
            )
        })?;
        match (self.translate)(container) {
            Ok(shader) => Ok(encode(&shader, self.source)),
            Err(e) if self.keep_failures => Ok(encode_failure(&e, self.source)),
            Err(e) => Err(anyhow::Error::msg(e)),
        }
    }
}

/// `refresh`: an entry an earlier build of the translator made is
/// translated again (and replaced) rather than served.
fn cached(
    cache: &Cache,
    build: &[u8; BUILD_LEN],
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
    refresh: bool,
) -> Result<HostShader, String> {
    cached_by(cache, build, SOURCE, container, translate, refresh, failures_cached())
}

/// [`cached`] with the build of the translator given (`source`), and
/// whether failures are kept.
fn cached_by(
    cache: &Cache,
    build: &[u8; BUILD_LEN],
    source: &str,
    container: &[u8],
    translate: impl Fn(&[u8]) -> Result<HostShader, String> + Send + Sync,
    refresh: bool,
    keep_failures: bool,
) -> Result<HostShader, String> {
    let input = [&build[..], container].concat();
    let converter = Translate {
        translate,
        source,
        keep_failures,
        ran: AtomicBool::new(false),
    };
    let mut old: Option<HostShader> = None;
    for _ in 0..3 {
        let path = cache
            .get_or_convert(&converter, &input)
            .map_err(|e| format!("{e:#}"))?;
        let bytes = std::fs::read(&path).ok();
        if let Some((error, made_by)) = bytes.as_deref().and_then(decode_failure) {
            let ran = converter.ran.load(Ordering::Relaxed);
            // Kept by this build: the same error again. Kept by an earlier
            // one (or kept while this run does not keep failures): tried
            // again in its place.
            if ran || (keep_failures && made_by == source.as_bytes()) {
                if ran {
                    MISSES.fetch_add(1, Ordering::Relaxed);
                } else {
                    HITS.fetch_add(1, Ordering::Relaxed);
                    FAILED_HITS.fetch_add(1, Ordering::Relaxed);
                }
                tracing::debug!(path = %path.display(), "shader that does not translate (kept)");
                return Err(error);
            }
            tracing::debug!(path = %path.display(), "kept shader failure of an earlier translator; translating again");
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if let Some((shader, made_by)) = bytes.as_deref().and_then(decode) {
            let ran = converter.ran.load(Ordering::Relaxed);
            // One of an earlier build whose root signature the card refuses
            // (more than its 64 dwords): translated again in its place, as a
            // kept failure is; this build places its user data to fit.
            if !ran
                && made_by != source.as_bytes()
                && shader.root_signature_dwords() > zip_shader::emit::ROOT_SIGNATURE_DWORDS
            {
                tracing::debug!(path = %path.display(), "shader of an earlier translator whose root signature does not fit; translating again");
                let _ = std::fs::remove_file(&path);
                continue;
            }
            if !ran && made_by != source.as_bytes() {
                STALE.fetch_add(1, Ordering::Relaxed);
                if refresh && old.is_none() {
                    // Translated again in its place; what came out before
                    // is what the new one is compared with.
                    tracing::debug!(path = %path.display(), "shader cache entry of an earlier translator; translating again");
                    old = Some(shader);
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Ordering::Relaxed) {
                    tracing::info!("shader translations of an earlier build of the translator (same version) are served; `zip shaders` translates them again");
                }
            }
            if let Some(old) = old.take() {
                REFRESHED.fetch_add(1, Ordering::Relaxed);
                if old != shader {
                    CHANGED.fetch_add(1, Ordering::Relaxed);
                }
            }
            let (counter, what) = if ran {
                (&MISSES, "translated and cached")
            } else {
                (&HITS, "from the cache")
            };
            counter.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(path = %path.display(), "shader {what}");
            return Ok(shader);
        }
        tracing::debug!(path = %path.display(), "unreadable shader cache entry; translating again");
        let _ = std::fs::remove_file(&path);
    }
    MISSES.fetch_add(1, Ordering::Relaxed);
    (converter.translate)(container)
}

const MAGIC: &[u8; 4] = b"VSH2";
/// The start of a kept failure ([`encode_failure`]). Builds before these
/// read it as a damaged entry and translate again.
const FAILED: &[u8; 4] = b"VSF1";

/// A container that does not translate: [`FAILED`], the build of the
/// translator that tried (`source`) and the error, each length-prefixed.
fn encode_failure(error: &str, source: &str) -> Vec<u8> {
    let mut out = FAILED.to_vec();
    for part in [source.as_bytes(), error.as_bytes()] {
        out.extend((part.len() as u32).to_le_bytes());
        out.extend(part);
    }
    out
}

/// The error and the build of the translator of a kept failure.
fn decode_failure(bytes: &[u8]) -> Option<(String, Vec<u8>)> {
    let mut rest = bytes.strip_prefix(FAILED.as_slice())?;
    let mut list = || -> Option<Vec<u8>> {
        let (n, tail) = rest.split_at_checked(4)?;
        let n = u32::from_le_bytes(n.try_into().ok()?) as usize;
        let (part, tail) = tail.split_at_checked(n)?;
        rest = tail;
        Some(part.to_vec())
    };
    let made_by = list()?;
    let error = String::from_utf8(list()?).ok()?;
    rest.is_empty().then_some((error, made_by))
}
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists, after the build of the
/// translator that made the entry (`source`, length-prefixed).
fn encode(s: &HostShader, source: &str) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    word(&mut out, source.len() as u32);
    out.extend(source.as_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    out
}

/// The shader and the build of the translator that made it.
fn decode(bytes: &[u8]) -> Option<(HostShader, Vec<u8>)> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let mut r = Reader(bytes);
    if r.take(4)? != MAGIC {
        return None;
    }
    let made_by = r.list()?;
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    r.0.is_empty().then_some((
        HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        },
        made_by,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shader() -> HostShader {
        HostShader {
            stage: HwStage::Ps,
            dxil: b"DXBC and the rest".to_vec(),
            user_data: vec![UserData {
                index: 8,
                slot: 1,
                root: RootType::Table,
                dword: 0,
            }],
            samplers: vec![[0x400, 0xc0_0000, 0x18f0_0000, 0]],
            static_samplers: vec![StaticSampler::from_words([
                0x400,
                0xc0_0000,
                0x18f0_0000,
                0,
            ])],
            root_cbvs: vec![2],
            root_srvs: vec![0, 3],
            root_uavs: vec![1],
            root_indexed_views: vec![RootIndexedView {
                table_slot: 1,
                constant_slot: 2,
                constant_dword: 3,
                byte_offset: 32,
                shift: 5,
            }],
        }
    }

    #[test]
    fn translations_come_back_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7u8; 32];
        let container = b"a console container".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 1, "the second came from disk");

        // Another build translates again.
        assert_eq!(cached(&cache, &[8; 32], container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 2);

        // A damaged entry is a miss, translated and stored again.
        for e in walk(dir.path()) {
            std::fs::write(e, b"VSH2 broken").unwrap();
        }
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);
        assert_eq!(cached(&cache, &build, container, translate, false), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);

        // Failures are not stored when not asked to be.
        let fails = AtomicU64::new(0);
        let fail = |_: &[u8]| {
            fails.fetch_add(1, Ordering::Relaxed);
            Err::<HostShader, _>("unsupported".to_owned())
        };
        for _ in 0..2 {
            assert!(cached_by(&cache, &build, SOURCE, b"other", fail, false, false).is_err());
        }
        assert_eq!(fails.load(Ordering::Relaxed), 2);
    }

    /// A container that does not translate is kept as its error: the same
    /// build does not try it again; another build of the translator does,
    /// once; a run that does not keep failures tries it every time.
    #[test]
    fn failures_are_kept_per_build_of_the_translator() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [5u8; 32];
        let container = b"a container that does not translate".as_slice();
        let runs = AtomicU64::new(0);
        let fail = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Err::<HostShader, _>("unsupported: v_movrels".to_owned())
        };
        let error = Err("unsupported: v_movrels".to_owned());
        assert_eq!(cached_by(&cache, &build, "build a", container, fail, false, true), error);
        assert_eq!(cached_by(&cache, &build, "build a", container, fail, false, true), error);
        assert_eq!(runs.load(Ordering::Relaxed), 1, "the second came from disk");

        // The next build of the translator tries it again, once.
        assert_eq!(cached_by(&cache, &build, "build b", container, fail, false, true), error);
        assert_eq!(cached_by(&cache, &build, "build b", container, fail, false, true), error);
        assert_eq!(runs.load(Ordering::Relaxed), 2);

        // A fix in a later build: the translation replaces the failure.
        let fixed = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(cached_by(&cache, &build, "build c", container, fixed, false, true), Ok(shader()));
        assert_eq!(cached_by(&cache, &build, "build c", container, fixed, false, true), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 3);

        // Not kept: tried every time, even over a kept failure.
        let other = b"another container".as_slice();
        assert_eq!(cached_by(&cache, &build, "build c", other, fail, false, true), error);
        assert!(cached_by(&cache, &build, "build c", other, fail, false, false).is_err());
        assert!(cached_by(&cache, &build, "build c", other, fail, false, false).is_err());
        assert_eq!(runs.load(Ordering::Relaxed), 6);
    }

    #[test]
    fn failures_round_trip_and_reject_damage() {
        let bytes = encode_failure("no such opcode", "made by");
        assert_eq!(decode_failure(&bytes), Some(("no such opcode".to_owned(), b"made by".to_vec())));
        assert_eq!(decode_failure(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode_failure(&[bytes.as_slice(), &[0]].concat()), None);
        assert_eq!(decode(&bytes), None, "not a translation");
        assert_eq!(decode_failure(&encode(&shader(), "made by")), None);
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                files.extend(walk(&e.path()));
            } else {
                files.push(e.path());
            }
        }
        files
    }

    /// A key without a whole build fingerprint is an ordinary error, not a
    /// panic: the converter is what an entry that does not parse is fed.
    #[test]
    fn a_key_shorter_than_the_build_fingerprint_is_an_error() {
        let translate = |_: &[u8]| -> Result<HostShader, String> { Ok(shader()) };
        let converter = Translate {
            translate,
            source: "build",
            keep_failures: true,
            ran: AtomicBool::new(false),
        };
        let error = converter.convert(b"short").unwrap_err();
        assert!(error.to_string().contains("shorter"), "{error}");
    }

    #[test]
    fn entries_round_trip_and_reject_damage() {
        let bytes = encode(&shader(), "made by");
        assert_eq!(decode(&bytes), Some((shader(), b"made by".to_vec())));
        assert_eq!(decode(&bytes[..bytes.len() - 1]), None);
        assert_eq!(decode(&[bytes.as_slice(), &[0]].concat()), None);
        assert_eq!(decode(b"VSH0"), None);
        // Entries of the encoding before the translator's build was in them.
        let mut v1 = bytes.clone();
        v1[3] = b'1';
        assert_eq!(decode(&v1), None);
    }

    /// An entry an earlier build of the translator made, under the same
    /// version: served as it is; when refreshing translated again in its
    /// place, and a different result counted.
    #[test]
    fn entries_of_an_earlier_translator_are_served_or_refreshed() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [9u8; 32];
        let container = b"a container of an earlier build".as_slice();
        let runs = AtomicU64::new(0);
        let old = || {
            let mut s = shader();
            s.dxil = b"the old translation".to_vec();
            s
        };
        let first = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(old())
        };
        assert_eq!(cached_by(&cache, &build, "build a", container, first, false, true), Ok(old()));
        let now = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        let (stale, refreshed, changed) = stale_counts();
        // The next build, same version: the old translation, not translated.
        assert_eq!(cached_by(&cache, &build, "build b", container, now, false, true), Ok(old()));
        assert_eq!(runs.load(Ordering::Relaxed), 1);
        // Refreshing: translated again and kept.
        assert_eq!(cached_by(&cache, &build, "build b", container, now, true, true), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 2);
        // Now the entry is this build's: served when refreshing too.
        assert_eq!(cached_by(&cache, &build, "build b", container, now, true, true), Ok(shader()));
        assert_eq!(runs.load(Ordering::Relaxed), 2);
        // (Other tests count too; these at least.)
        let (s, r, c) = stale_counts();
        assert!(s >= stale + 2 && r > refreshed && c > changed, "{s} {r} {c}");
    }
}
