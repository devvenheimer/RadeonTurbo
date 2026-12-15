use std::path::{Path, PathBuf};

use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
};

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct GpuInfo {
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub vram_mb: u64,
    pub is_amd: bool,
    pub rdna_hint: &'static str,
}

impl Default for GpuInfo {
    fn default() -> Self {
        Self {
            name: "Unknown GPU".into(),
            vendor_id: 0,
            device_id: 0,
            vram_mb: 0,
            is_amd: false,
            rdna_hint: "Unknown",
        }
    }
}

#[derive(Clone, Debug)]
pub struct RuntimeStatus {
    pub root: PathBuf,
    pub larp_exe: PathBuf,
    pub larp_exists: bool,
    pub fsr_dll_exists: bool,
    pub shader_replace_count: usize,
    pub gpu: GpuInfo,
}

/// Locate the RadeonTurbo runtime directory containing `bin\Series-S-Renderer\Rat.exe`.
#[cfg(not(feature = "bootstrap"))]
pub fn find_runtime_root() -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
            // When running from `source\launcher\target\release\RadeonTurbo.exe`
            for anc in dir.ancestors().skip(1).take(5) {
                candidates.push(anc.to_path_buf());
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.clone());
        for anc in cwd.ancestors().skip(1).take(4) {
            candidates.push(anc.to_path_buf());
        }
    }
    for c in &candidates {
        let dir = c.join("bin").join("Series-S-Renderer");
        if dir.join("Rat.exe").is_file() || dir.join("larp.exe").is_file() {
            return c.clone();
        }
    }
    candidates.into_iter().next().unwrap_or_else(|| PathBuf::from("."))
}

pub fn count_shader_replacements(root: &Path) -> usize {
    let sr = root.join("bin").join("Series-S-Renderer").join("shader-replace");
    let Ok(entries) = std::fs::read_dir(sr) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("dxil"))
        })
        .count()
}

pub fn probe_runtime() -> RuntimeStatus {
    #[cfg(not(feature = "bootstrap"))]
    let root = find_runtime_root();
    #[cfg(feature = "bootstrap")]
    let root = crate::bootstrap::root().unwrap_or_default();
    let renderer_dir = root.join("bin").join("Series-S-Renderer");
    let rat_exe = renderer_dir.join("Rat.exe");
    let legacy_exe = renderer_dir.join("larp.exe");
    let larp_exe = if rat_exe.is_file() || !legacy_exe.is_file() {
        rat_exe
    } else {
        legacy_exe
    };
    let fsr_dll = root.join("bin").join("fsr").join("amd_fidelityfx_loader_dx12.dll");
    RuntimeStatus {
        larp_exists: larp_exe.is_file(),
        fsr_dll_exists: fsr_dll.is_file(),
        shader_replace_count: count_shader_replacements(&root),
        gpu: detect_primary_gpu(),
        root,
        larp_exe,
    }
}

fn classify_amd_rdna(device_id: u32) -> &'static str {
    match device_id {
        0x7310..=0x736F => "RDNA 1",
        0x73A0..=0x743F => "RDNA 2",
        0x7440..=0x749F => "RDNA 3",
        0x7550..=0x759F => "RDNA 4",
        _ => "Radeon",
    }
}

pub fn detect_primary_gpu() -> GpuInfo {
    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(f) => f,
        Err(_) => return GpuInfo::default(),
    };
    let mut best: Option<GpuInfo> = None;
    let mut idx = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(idx) } {
        idx += 1;
        let Ok(desc) = (unsafe { adapter.GetDesc1() }) else {
            continue;
        };
        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
            continue;
        }
        let end = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..end]).trim().to_string();
        let vram_mb = (desc.DedicatedVideoMemory as u64) >> 20;
        let is_amd = desc.VendorId == 0x1002;
        let info = GpuInfo {
            name,
            vendor_id: desc.VendorId,
            device_id: desc.DeviceId,
            vram_mb,
            is_amd,
            rdna_hint: if is_amd { classify_amd_rdna(desc.DeviceId) } else { "Non-AMD" },
        };
        let replace = match &best {
            None => true,
            Some(prev) => info.vram_mb > prev.vram_mb,
        };
        if replace {
            best = Some(info);
        }
    }
    best.unwrap_or_default()
}
