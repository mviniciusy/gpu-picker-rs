//! Sensores de placas AMD (clock, voltagem, potência, ventoinha, temperatura) pelo ADL,
//! a biblioteca que vem com o driver (atiadlxx.dll). Carregada só se existir: sem AMD, nada acontece.

use crate::util::wide;
use std::ffi::c_void;
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{PCSTR, PCWSTR};

const MAX_PATH: usize = 256;
const PMLOG_MAX_SENSORS: usize = 256;
const OD8_COUNT: usize = 77;

// Índices de ADL_PMLOG_SENSORS (adl_defines.h).
const S_GFXCLK: usize = 1;
const S_MEMCLK: usize = 2;
const S_TEMP_EDGE: usize = 8;
const S_TEMP_MEM: usize = 9;
const S_FAN_RPM: usize = 14;
const S_FAN_PCT: usize = 15;
const S_GFX_VOLTAGE: usize = 21;
const S_ASIC_POWER: usize = 23;
const S_TEMP_HOTSPOT: usize = 27;
const S_BOARD_POWER: usize = 73;
const OD8_GFXCLK_FMAX: usize = 0;

#[repr(C)]
struct AdapterInfo {
    size: i32,
    adapter_index: i32,
    udid: [u8; MAX_PATH],
    bus: i32,
    device: i32,
    function: i32,
    vendor: i32,
    adapter_name: [u8; MAX_PATH],
    display_name: [u8; MAX_PATH],
    present: i32,
    exist: i32,
    driver_path: [u8; MAX_PATH],
    driver_path_ext: [u8; MAX_PATH],
    pnp: [u8; MAX_PATH],
    os_display_index: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SensorData {
    supported: i32,
    value: i32,
}

#[repr(C)]
struct PmLogOutput {
    size: i32,
    sensors: [SensorData; PMLOG_MAX_SENSORS],
}

#[repr(C)]
struct Od8Current {
    count: i32,
    table: [i32; OD8_COUNT],
}

type MallocCb = unsafe extern "system" fn(i32) -> *mut c_void;
type FnCreate = unsafe extern "C" fn(MallocCb, i32, *mut *mut c_void) -> i32;
type FnDestroy = unsafe extern "C" fn(*mut c_void) -> i32;
type FnNum = unsafe extern "C" fn(*mut c_void, *mut i32) -> i32;
type FnInfo = unsafe extern "C" fn(*mut c_void, *mut AdapterInfo, i32) -> i32;
type FnPmLog = unsafe extern "C" fn(*mut c_void, i32, *mut PmLogOutput) -> i32;
type FnOd8 = unsafe extern "C" fn(*mut c_void, i32, *mut Od8Current) -> i32;

unsafe extern "C" {
    fn malloc(size: usize) -> *mut c_void;
}

unsafe extern "system" fn adl_malloc(size: i32) -> *mut c_void {
    unsafe { malloc(size.max(0) as usize) }
}

/// Leituras de uma placa. None = a placa/driver não informa.
#[derive(Clone, Debug, Default)]
pub struct Sensors {
    pub gfx_clock_mhz: Option<i32>,
    pub gfx_clock_max_mhz: Option<i32>,
    pub mem_clock_mhz: Option<i32>,
    pub gfx_voltage_mv: Option<i32>,
    pub board_power_w: Option<i32>,
    pub fan_rpm: Option<i32>,
    pub fan_pct: Option<i32>,
    pub temp_edge_c: Option<i32>,
    pub temp_hotspot_c: Option<i32>,
    pub temp_mem_c: Option<i32>,
}

struct AdlGpu {
    index: i32,
    device_id: u32,
    max_clock: Option<i32>,
}

pub struct Adl {
    lib: HMODULE,
    ctx: *mut c_void,
    destroy: FnDestroy,
    pmlog: FnPmLog,
    gpus: Vec<AdlGpu>,
}

// Usado só na thread de coleta.
unsafe impl Send for Adl {}

impl Drop for Adl {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.ctx);
            let _ = FreeLibrary(self.lib);
        }
    }
}

unsafe fn proc<T>(lib: HMODULE, name: &str) -> Option<T> {
    let n = format!("{name}\0");
    let p = unsafe { GetProcAddress(lib, PCSTR(n.as_ptr()))? };
    Some(unsafe { std::mem::transmute_copy(&p) })
}

impl Adl {
    pub fn open() -> Option<Self> {
        Self::open_diag(&mut |_| {})
    }

    /// Igual a `open`, mas conta em `log` onde parou (usado pelo --diag).
    pub fn open_diag(log: &mut dyn FnMut(String)) -> Option<Self> {
        unsafe {
            let name = wide("atiadlxx.dll");
            let Ok(lib) = LoadLibraryW(PCWSTR(name.as_ptr())) else {
                log("atiadlxx.dll não encontrada".into());
                return None;
            };
            let mut init = || -> Option<Self> {
                let (Some(create), Some(destroy), Some(num), Some(info), Some(pmlog)) = (
                    proc::<FnCreate>(lib, "ADL2_Main_Control_Create"),
                    proc::<FnDestroy>(lib, "ADL2_Main_Control_Destroy"),
                    proc::<FnNum>(lib, "ADL2_Adapter_NumberOfAdapters_Get"),
                    proc::<FnInfo>(lib, "ADL2_Adapter_AdapterInfo_Get"),
                    proc::<FnPmLog>(lib, "ADL2_New_QueryPMLogData_Get"),
                ) else {
                    log("função do ADL ausente na DLL".into());
                    return None;
                };
                let od8: Option<FnOd8> = proc(lib, "ADL2_Overdrive8_Current_Setting_Get");

                let mut ctx = std::ptr::null_mut();
                let rc = create(adl_malloc, 1, &mut ctx);
                if rc != 0 {
                    log(format!("ADL2_Main_Control_Create = {rc}"));
                    return None;
                }
                let mut n = 0;
                num(ctx, &mut n);
                log(format!("adaptadores lógicos: {n}"));
                let mut gpus: Vec<AdlGpu> = Vec::new();
                let mut seen_bus: Vec<i32> = Vec::new();
                if n > 0 {
                    let mut infos: Vec<AdapterInfo> = (0..n).map(|_| std::mem::zeroed()).collect();
                    for i in infos.iter_mut() {
                        i.size = std::mem::size_of::<AdapterInfo>() as i32;
                    }
                    let bytes = (std::mem::size_of::<AdapterInfo>() * n as usize) as i32;
                    let rc = info(ctx, infos.as_mut_ptr(), bytes);
                    log(format!("AdapterInfo_Get = {rc}"));
                    if rc == 0 {
                        // Uma placa aparece uma vez por saída de vídeo: deduplica pelo barramento PCI.
                        for a in &infos {
                            log(format!(
                                "  idx {} vendor {} bus {} pnp {}",
                                a.adapter_index,
                                a.vendor,
                                a.bus,
                                String::from_utf8_lossy(&a.pnp).trim_end_matches('\0')
                            ));
                            // O ADL devolve o vendor "1002" como inteiro decimal, não 0x1002.
                            if (a.vendor != 1002 && a.vendor != 0x1002) || seen_bus.contains(&a.bus) {
                                continue;
                            }
                            seen_bus.push(a.bus);
                            let pnp = String::from_utf8_lossy(&a.pnp).to_uppercase();
                            let device_id = pnp
                                .find("DEV_")
                                .and_then(|p| u32::from_str_radix(pnp.get(p + 4..p + 8)?, 16).ok())
                                .unwrap_or(0);
                            let max_clock = od8.and_then(|f| {
                                let mut cur: Od8Current = std::mem::zeroed();
                                cur.count = OD8_COUNT as i32;
                                (f(ctx, a.adapter_index, &mut cur) == 0)
                                    .then_some(cur.table[OD8_GFXCLK_FMAX])
                                    .filter(|&v| v > 0)
                            });
                            gpus.push(AdlGpu { index: a.adapter_index, device_id, max_clock });
                        }
                    }
                }
                if gpus.is_empty() {
                    destroy(ctx);
                    return None;
                }
                Some(Self { lib, ctx, destroy, pmlog, gpus })
            };
            let r = init();
            if r.is_none() {
                let _ = FreeLibrary(lib);
            }
            r
        }
    }

    /// Lê os sensores da placa AMD com esse Device ID (do DXGI).
    pub fn read(&self, device_id: u32) -> Option<Sensors> {
        let g = self
            .gpus
            .iter()
            .find(|g| g.device_id == device_id)
            .or_else(|| (self.gpus.len() == 1).then(|| &self.gpus[0]))?;
        unsafe {
            let mut out: PmLogOutput = std::mem::zeroed();
            out.size = std::mem::size_of::<PmLogOutput>() as i32;
            if (self.pmlog)(self.ctx, g.index, &mut out) != 0 {
                return None;
            }
            let s = |i: usize| -> Option<i32> {
                let d = out.sensors[i];
                (d.supported != 0).then_some(d.value)
            };
            Some(Sensors {
                gfx_clock_mhz: s(S_GFXCLK),
                gfx_clock_max_mhz: g.max_clock,
                mem_clock_mhz: s(S_MEMCLK),
                gfx_voltage_mv: s(S_GFX_VOLTAGE),
                board_power_w: s(S_BOARD_POWER).filter(|&v| v > 0).or(s(S_ASIC_POWER)),
                fan_rpm: s(S_FAN_RPM),
                fan_pct: s(S_FAN_PCT),
                temp_edge_c: s(S_TEMP_EDGE),
                temp_hotspot_c: s(S_TEMP_HOTSPOT),
                temp_mem_c: s(S_TEMP_MEM),
            })
        }
    }

    /// Todos os sensores suportados (para o modo --diag).
    pub fn dump(&self) -> Vec<(i32, Vec<(usize, i32)>)> {
        self.gpus
            .iter()
            .map(|g| unsafe {
                let mut out: PmLogOutput = std::mem::zeroed();
                out.size = std::mem::size_of::<PmLogOutput>() as i32;
                (self.pmlog)(self.ctx, g.index, &mut out);
                let v = (0..PMLOG_MAX_SENSORS)
                    .filter(|&i| out.sensors[i].supported != 0)
                    .map(|i| (i, out.sensors[i].value))
                    .collect();
                (g.index, v)
            })
            .collect()
    }

    pub fn device_ids(&self) -> Vec<(u32, Option<i32>)> {
        self.gpus.iter().map(|g| (g.device_id, g.max_clock)).collect()
    }
}
