//! Contadores de desempenho da GPU (os mesmos do Gerenciador de Tarefas), via PDH.
//! Usa PdhAddEnglishCounterW porque no Windows em PT-BR os nomes são traduzidos.

use crate::util::wide;
use std::collections::HashMap;
use windows::Win32::System::Performance::*;
use windows::core::PCWSTR;

pub struct Pdh {
    query: PDH_HQUERY,
    engine: PDH_HCOUNTER,
    proc_ded: PDH_HCOUNTER,
    proc_shared: PDH_HCOUNTER,
    adapter_ded: PDH_HCOUNTER,
    adapter_shared: PDH_HCOUNTER,
}

// Os handles só são usados na thread de coleta.
unsafe impl Send for Pdh {}

#[derive(Clone, Debug, Default)]
pub struct GpuStat {
    pub luid: i64,
    /// Engine mais carregada (o número grande do Gerenciador de Tarefas).
    pub util: f32,
    /// (tipo da engine, % da engine mais carregada daquele tipo), em ordem de exibição.
    pub engines: Vec<(String, f32)>,
    pub ded_used: u64,
    pub shared_used: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ProcStat {
    pub pid: u32,
    pub util: f32,
    pub ded: u64,
    pub shared: u64,
    /// Placa onde o processo tem mais memória/uso.
    pub luid: i64,
}

impl Drop for Pdh {
    fn drop(&mut self) {
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}

impl Pdh {
    pub fn open() -> Option<Self> {
        unsafe {
            let mut query = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut query) != 0 {
                return None;
            }
            let add = |path: &str| -> PDH_HCOUNTER {
                let w = wide(path);
                let mut c = PDH_HCOUNTER::default();
                PdhAddEnglishCounterW(query, PCWSTR(w.as_ptr()), 0, &mut c);
                c
            };
            let s = Self {
                query,
                engine: add(r"\GPU Engine(*)\Utilization Percentage"),
                proc_ded: add(r"\GPU Process Memory(*)\Dedicated Usage"),
                proc_shared: add(r"\GPU Process Memory(*)\Shared Usage"),
                adapter_ded: add(r"\GPU Adapter Memory(*)\Dedicated Usage"),
                adapter_shared: add(r"\GPU Adapter Memory(*)\Shared Usage"),
            };
            // A primeira coleta só serve de base para calcular a porcentagem na próxima.
            PdhCollectQueryData(query);
            Some(s)
        }
    }

    pub fn sample(&self) -> (Vec<GpuStat>, Vec<ProcStat>) {
        unsafe {
            PdhCollectQueryData(self.query);
        }

        // (luid, engine_id) -> (tipo, soma de todos os processos)
        let mut engines: HashMap<(i64, String), (String, f64)> = HashMap::new();
        // (pid, luid, engine_id) -> %
        let mut proc_engine: HashMap<(u32, i64), HashMap<String, f64>> = HashMap::new();

        for (name, v) in read_array(self.engine, PDH_FMT_DOUBLE) {
            let Some(inst) = Instance::parse(&name) else { continue };
            let Some(eng) = inst.engine.clone() else { continue };
            let pct = unsafe { v.doubleValue };
            let e = engines.entry((inst.luid, eng.clone())).or_insert((inst.engtype.clone(), 0.0));
            e.1 += pct;
            if let Some(pid) = inst.pid {
                *proc_engine.entry((pid, inst.luid)).or_default().entry(eng).or_default() += pct;
            }
        }

        let mut gpus: HashMap<i64, GpuStat> = HashMap::new();
        for ((luid, _), (ty, pct)) in &engines {
            let g = gpus.entry(*luid).or_insert_with(|| GpuStat { luid: *luid, ..Default::default() });
            let pct = pct.min(100.0) as f32;
            g.util = g.util.max(pct);
            match g.engines.iter_mut().find(|(t, _)| t == ty) {
                Some((_, v)) => *v = v.max(pct),
                None => g.engines.push((ty.clone(), pct)),
            }
        }
        for (name, v) in read_array(self.adapter_ded, PDH_FMT_LARGE) {
            if let Some(inst) = Instance::parse(&name) {
                gpus.entry(inst.luid).or_insert_with(|| GpuStat { luid: inst.luid, ..Default::default() }).ded_used +=
                    unsafe { v.largeValue } as u64;
            }
        }
        for (name, v) in read_array(self.adapter_shared, PDH_FMT_LARGE) {
            if let Some(inst) = Instance::parse(&name) {
                gpus.entry(inst.luid).or_insert_with(|| GpuStat { luid: inst.luid, ..Default::default() }).shared_used +=
                    unsafe { v.largeValue } as u64;
            }
        }
        for g in gpus.values_mut() {
            g.engines.sort_by_key(|(t, _)| engine_order(t));
        }

        // Processos: memória por (pid, luid) + maior engine.
        let mut per: HashMap<(u32, i64), (f32, u64, u64)> = HashMap::new();
        for ((pid, luid), engs) in &proc_engine {
            let max = engs.values().cloned().fold(0.0, f64::max).min(100.0) as f32;
            per.entry((*pid, *luid)).or_default().0 = max;
        }
        for (name, v) in read_array(self.proc_ded, PDH_FMT_LARGE) {
            if let Some(Instance { pid: Some(pid), luid, .. }) = Instance::parse(&name) {
                per.entry((pid, luid)).or_default().1 += unsafe { v.largeValue } as u64;
            }
        }
        for (name, v) in read_array(self.proc_shared, PDH_FMT_LARGE) {
            if let Some(Instance { pid: Some(pid), luid, .. }) = Instance::parse(&name) {
                per.entry((pid, luid)).or_default().2 += unsafe { v.largeValue } as u64;
            }
        }

        let mut procs: HashMap<u32, ProcStat> = HashMap::new();
        let mut best: HashMap<u32, (u64, f32)> = HashMap::new();
        for ((pid, luid), (util, ded, shared)) in per {
            if pid == 0 {
                continue;
            }
            let p = procs.entry(pid).or_insert_with(|| ProcStat { pid, ..Default::default() });
            p.util = p.util.max(util);
            p.ded += ded;
            p.shared += shared;
            let b = best.entry(pid).or_insert((0, -1.0));
            if (ded, util) > *b {
                *b = (ded, util);
                p.luid = luid;
            }
        }
        let procs = procs.into_values().filter(|p| p.ded > 0 || p.shared > 0 || p.util > 0.0).collect();

        let mut gpus: Vec<GpuStat> = gpus.into_values().collect();
        gpus.sort_by_key(|g| g.luid);
        (gpus, procs)
    }
}

fn engine_order(t: &str) -> (u8, String) {
    let l = t.to_lowercase();
    let rank = if l == "3d" {
        0
    } else if l.starts_with("copy") {
        1
    } else if l.contains("decode") {
        2
    } else if l.contains("encode") {
        3
    } else if l.contains("codec") {
        4
    } else if l.starts_with("compute") {
        5
    } else {
        9
    };
    (rank, l)
}

fn read_array(counter: PDH_HCOUNTER, fmt: PDH_FMT) -> Vec<(String, PDH_FMT_COUNTERVALUE_0)> {
    if counter.0.is_null() {
        return Vec::new();
    }
    unsafe {
        let mut size = 0u32;
        let mut count = 0u32;
        let r = PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, None);
        if r != PDH_MORE_DATA || size == 0 {
            return Vec::new();
        }
        // Buffer alinhado a 8 bytes (os itens têm f64/i64).
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if PdhGetFormattedCounterArrayW(counter, fmt, &mut size, &mut count, Some(items)) != 0 {
            return Vec::new();
        }
        let slice = std::slice::from_raw_parts(items, count as usize);
        slice
            .iter()
            .filter(|it| it.FmtValue.CStatus == 0 || it.FmtValue.CStatus == 1) // VALID_DATA / NEW_DATA
            .filter_map(|it| Some((it.szName.to_string().ok()?, it.FmtValue.Anonymous)))
            .collect()
    }
}

/// `pid_1234_luid_0x00000000_0x0000D2E7_phys_0_eng_3_engtype_VideoDecode`
#[derive(Debug, Clone, PartialEq)]
struct Instance {
    pid: Option<u32>,
    luid: i64,
    engine: Option<String>,
    engtype: String,
}

impl Instance {
    fn parse(s: &str) -> Option<Self> {
        let parts: Vec<&str> = s.split('_').collect();
        let mut pid = None;
        let mut luid = None;
        let mut engine = None;
        let mut phys = "0";
        let mut engtype = String::new();
        let mut i = 0;
        while i < parts.len() {
            match parts[i] {
                "pid" => {
                    pid = parts.get(i + 1).and_then(|v| v.parse().ok());
                    i += 2;
                }
                "luid" => {
                    let hi = parts.get(i + 1).and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
                    let lo = parts.get(i + 2).and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
                    if let (Some(hi), Some(lo)) = (hi, lo) {
                        luid = Some(((hi as i64) << 32) | lo as i64);
                    }
                    i += 3;
                }
                "phys" => {
                    phys = parts.get(i + 1).copied().unwrap_or("0");
                    i += 2;
                }
                "eng" => {
                    engine = parts.get(i + 1).map(|e| format!("{phys}:{e}"));
                    i += 2;
                }
                "engtype" => {
                    // O tipo pode ter "_" (ex.: Compute_0): pega o resto inteiro.
                    engtype = parts[i + 1..].join("_");
                    break;
                }
                _ => i += 1,
            }
        }
        Some(Self { pid, luid: luid?, engine, engtype })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_instance() {
        let i = Instance::parse("pid_1234_luid_0x00000000_0x0000D2E7_phys_0_eng_3_engtype_VideoDecode").unwrap();
        assert_eq!(i.pid, Some(1234));
        assert_eq!(i.luid, 0xD2E7);
        assert_eq!(i.engine.as_deref(), Some("0:3"));
        assert_eq!(i.engtype, "VideoDecode");
        let a = Instance::parse("luid_0x00000001_0x0000D2E7_phys_0").unwrap();
        assert_eq!(a.luid, (1i64 << 32) | 0xD2E7);
        assert_eq!(a.pid, None);
        let c = Instance::parse("pid_8_luid_0x0_0x1_phys_0_eng_9_engtype_Compute_1").unwrap();
        assert_eq!(c.engtype, "Compute_1");
    }
}
