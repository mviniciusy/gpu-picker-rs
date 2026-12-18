//! Enumeração das GPUs físicas via DXGI (IDXGIFactory6::EnumAdapterByGpuPreference).

use crate::model::{GpuAdapter, GpuEnv};
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

pub fn detect() -> GpuEnv {
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return GpuEnv::default();
        };

        let mut adapters: Vec<GpuAdapter> = Vec::new();
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            if let Some(info) = read_adapter(&a) {
                if !adapters.iter().any(|x| x.luid == info.luid) {
                    adapters.push(info);
                }
            }
            i += 1;
        }

        let f6: Option<IDXGIFactory6> = factory.cast().ok();
        let preferred = |p: DXGI_GPU_PREFERENCE| -> Option<usize> {
            let a = f6.as_ref()?.EnumAdapterByGpuPreference::<IDXGIAdapter1>(0, p).ok()?;
            let info = read_adapter(&a)?;
            adapters.iter().position(|x| x.luid == info.luid)
        };

        let first = if adapters.is_empty() { None } else { Some(0) };
        let power_saving = preferred(DXGI_GPU_PREFERENCE_MINIMUM_POWER).or(first);
        let high_perf = preferred(DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE).or(first);

        GpuEnv { adapters, power_saving, high_perf }
    }
}

fn read_adapter(a: &IDXGIAdapter1) -> Option<GpuAdapter> {
    let d = unsafe { a.GetDesc1() }.ok()?;
    if d.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
        return None;
    }
    // Microsoft Basic Render Driver (WARP) às vezes não vem marcado como software.
    if d.VendorId == 0x1414 && d.DeviceId == 0x8c {
        return None;
    }
    let name = crate::util::from_wide(&d.Description).trim().to_string();
    let luid = ((d.AdapterLuid.HighPart as i64) << 32) | d.AdapterLuid.LowPart as i64;
    Some(GpuAdapter {
        short_name: short_name(&name),
        name,
        vram_bytes: d.DedicatedVideoMemory as u64,
        vendor_id: d.VendorId,
        device_id: d.DeviceId,
        luid,
    })
}

/// "AMD Radeon RX 7600" -> "RX 7600"; "NVIDIA GeForce GTX 1660 SUPER" -> "GTX 1660 SUPER".
pub fn short_name(full: &str) -> String {
    let mut s = full.replace("(R)", "").replace("(TM)", "").replace("(tm)", "");
    for prefix in ["NVIDIA ", "GeForce ", "AMD ", "Radeon ", "Intel ", "Graphics "] {
        if s.starts_with(prefix) && s.len() > prefix.len() + 2 {
            s = s[prefix.len()..].to_string();
        }
    }
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() { full.to_string() } else { s }
}
