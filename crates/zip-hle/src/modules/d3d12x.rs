//! `d3d12_xs.dll`: virtual memory setup, device creation, root signature
//! serialization. The device and everything it creates live in
//! `zip-gpu`.

use std::ffi::c_void;

use zip_gpu::device;
use zip_gpu::object::{HRESULT, Iid, Object};

use crate::{HleExport, HleModule};

/// Device creation; first hands the device the title's general allocator
/// (`XMemAlloc`, which honours the title's hooks) for resource memory.
extern "system" fn create_device(
    adapter: *const c_void,
    parameters: *const u32,
    iid: *const Iid,
    out: *mut *const Object,
) -> HRESULT {
    zip_gpu::resource::use_allocator(super::xmem::XMemAlloc, super::xmem::XMemFree);
    zip_gpu::resource::use_page_mapper(super::xmem::map_alias);
    zip_gpu::resource::use_many_page_mapper(super::xmem::map_aliases);
    #[cfg(windows)]
    zip_gpu::on_failure(host_gpu_failed);
    device::create(adapter, parameters, iid, out)
}

/// A host GPU failure ends the run like a crash: reported to the crash log,
/// then the process ends as the console ends a title.
#[cfg(windows)]
fn host_gpu_failed(what: &str) -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    zip_loader::log_crash(&format!("Zip: host GPU failure: {what}"));
    zip_gpu::pipeline::known::flush_on_gpu_failure();
    const DXGI_ERROR_DEVICE_REMOVED: u32 = 0x887A_0005;
    // SAFETY: ends our own process.
    unsafe { TerminateProcess(GetCurrentProcess(), DXGI_ERROR_DEVICE_REMOVED) };
    unreachable!("the process has ended")
}

/// Translates `container` into the cache ([`use_shader_cache`]) ahead of
/// any run: whether it was there already, or why it does not translate.
pub fn precompile(container: &[u8]) -> Result<bool, String> {
    #[cfg(windows)]
    {
        zip_gpu::shader_cache::precompile(container)
    }
    #[cfg(not(windows))]
    {
        let _ = container;
        Err("no host".into())
    }
}

/// Of the cached translations met since the start: those an earlier build
/// of the translator made, those translated again, and those that came out
/// different (`zip_gpu::shader_cache`).
pub fn stale_shaders() -> (u64, u64, u64) {
    #[cfg(windows)]
    {
        zip_gpu::shader_cache::stale_counts()
    }
    #[cfg(not(windows))]
    {
        (0, 0, 0)
    }
}

/// What tells this host's set of translations from another (the
/// translator's version and settings, what the card can do), as text: `zip
/// shaders` notes it and `zip cache-check` compares with it. `None` without
/// a host.
pub fn shader_translation_id() -> Option<String> {
    #[cfg(windows)]
    {
        Some(zip_gpu::shader_cache::translation_id())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// The host card's name and whether the CPU maps its memory (a resizable
/// BAR that is on, with a system and driver that offer it); `None` without
/// a host.
pub fn card_mapped_memory() -> Option<(String, bool)> {
    #[cfg(windows)]
    {
        zip_gpu::card_mapped_memory()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Whether the bytes of a file of the shader cache are something a run
/// reads (`Some`: and whether this build of the translator made it), or
/// would be removed and translated again in the middle of play (`None`).
pub fn shader_cache_entry(bytes: &[u8]) -> Option<bool> {
    #[cfg(windows)]
    {
        use zip_gpu::shader_cache::Entry;
        match zip_gpu::shader_cache::entry(bytes) {
            Entry::Shader { this_build } | Entry::Failure { this_build } => Some(this_build),
            Entry::Unreadable => None,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = bytes;
        None
    }
}

/// The fork's offline warm-up (`zip translate --warm`), by
/// [`precompile`]: whether it was translated now.
pub fn warm_shader(container: &[u8]) -> Result<bool, String> {
    #[cfg(windows)]
    {
        zip_gpu::shader_cache::precompile(container).map(|was_there| !was_there)
    }
    #[cfg(not(windows))]
    {
        let _ = container;
        Err("no shader cache on this host".into())
    }
}

/// Keeps the host's translations of the title's shaders in `dir` (a
/// folder of the cache) across runs, and its compiled pipelines beside it
/// (`pipelines`).
pub fn use_shader_cache(dir: std::path::PathBuf) {
    #[cfg(windows)]
    {
        zip_gpu::pipeline::use_pipeline_cache(dir.with_file_name("pipelines"));
        zip_gpu::shader_cache::use_shader_cache(dir);
    }
    #[cfg(not(windows))]
    let _ = dir;
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "d3d12x",
        dlls: &["d3d12_xs.dll"],
        exports: vec![
            HleExport {
                name: "D3D12ConfigureVirtualMemoryX",
                address: device::configure_virtual_memory as *const () as usize,
            },
            HleExport {
                name: "D3D12XboxCreateDevice",
                address: create_device as *const () as usize,
            },
            HleExport {
                name: "D3D12SerializeRootSignature",
                address: zip_gpu::root::serialize as *const () as usize,
            },
            HleExport {
                name: "D3D12SerializeVersionedRootSignature",
                address: zip_gpu::root::serialize_versioned as *const () as usize,
            },
            // The AMD upscaler's (Series S).
            HleExport {
                name: "D3D12CreateRootSignatureDeserializer",
                address: zip_gpu::root::create_deserializer as *const () as usize,
            },
            // A data import: the title reads the id at this address.
            HleExport {
                name: "IID_ID3D12Device",
                address: (&raw const device::IID) as usize,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HleResolver, HostPolicy};
    use zip_loader::ImportResolver;
    use zip_loader::Resolution;
    use zip_pe::ImportSymbol;

    #[test]
    fn the_interface_id_import_is_bound_to_data() {
        let symbol = ImportSymbol::Name {
            hint: 0,
            name: "IID_ID3D12Device".into(),
        };
        let r = HleResolver::new(HostPolicy::none());
        let Resolution::Found { address, .. } = r.resolve("d3d12_xs.dll", &symbol) else {
            panic!("not bound");
        };
        // SAFETY: the address is our static id.
        assert_eq!(unsafe { *(address as *const [u8; 16]) }, device::IID);
    }
}
