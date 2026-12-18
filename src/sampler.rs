//! Thread de coleta: lê PDH + ADL uma vez por segundo enquanto a janela está visível
//! e avisa a janela com PostMessage. Minimizado = parado (zero CPU).

use crate::adl::{Adl, Sensors};
use crate::perf::{GpuStat, Pdh, ProcStat};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[derive(Clone, Debug, Default)]
pub struct ProcInfo {
    pub stat: ProcStat,
    /// Caminho do .exe em minúsculas (vazio se o processo é protegido).
    pub key: String,
    pub path: String,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub gpus: Vec<GpuStat>,
    pub procs: Vec<ProcInfo>,
    /// Por LUID.
    pub sensors: HashMap<i64, Sensors>,
}

pub enum Ctl {
    Active(bool),
    Quit,
}

pub struct Sampler {
    tx: Sender<Ctl>,
    pub latest: Arc<Mutex<Option<Snapshot>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// (luid, vendor_id, device_id) de cada placa.
pub type AdapterIds = Vec<(i64, u32, u32)>;

impl Sampler {
    pub fn start(hwnd: isize, msg: u32, adapters: AdapterIds) -> Self {
        let (tx, rx) = channel();
        let latest = Arc::new(Mutex::new(None));
        let out = latest.clone();
        let thread = std::thread::Builder::new()
            .name("sampler".into())
            .stack_size(256 * 1024)
            .spawn(move || run(rx, out, hwnd, msg, adapters))
            .ok();
        Self { tx, latest, thread }
    }

    pub fn set_active(&self, active: bool) {
        let _ = self.tx.send(Ctl::Active(active));
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let _ = self.tx.send(Ctl::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(rx: Receiver<Ctl>, out: Arc<Mutex<Option<Snapshot>>>, hwnd: isize, msg: u32, adapters: AdapterIds) {
    let pdh = Pdh::open();
    let adl = if adapters.iter().any(|a| a.1 == 0x1002) { Adl::open() } else { None };
    let mut paths: HashMap<u32, String> = HashMap::new();
    let mut active = true;
    let mut last = Instant::now() - Duration::from_secs(10);

    loop {
        let wait = if active {
            Duration::from_millis(1000).saturating_sub(last.elapsed())
        } else {
            Duration::from_secs(3600)
        };
        match rx.recv_timeout(wait) {
            Ok(Ctl::Active(a)) => {
                active = a;
                if !active || last.elapsed() < Duration::from_millis(900) {
                    continue;
                }
            }
            Ok(Ctl::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                if !active {
                    continue;
                }
            }
        }
        last = Instant::now();

        let snap = collect(pdh.as_ref(), adl.as_ref(), &adapters, &mut paths);
        if let Ok(mut g) = out.lock() {
            *g = Some(snap);
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn collect(pdh: Option<&Pdh>, adl: Option<&Adl>, adapters: &AdapterIds, paths: &mut HashMap<u32, String>) -> Snapshot {
    let (gpus, stats) = pdh.map(|p| p.sample()).unwrap_or_default();

    paths.retain(|pid, _| stats.iter().any(|s| s.pid == *pid));
    let procs = stats
        .into_iter()
        .map(|stat| {
            let path = paths
                .entry(stat.pid)
                .or_insert_with(|| crate::discovery::process_path(stat.pid).unwrap_or_default())
                .clone();
            ProcInfo { key: path.to_lowercase(), path, stat }
        })
        .collect();

    let mut sensors = HashMap::new();
    if let Some(adl) = adl {
        for &(luid, vendor, device) in adapters {
            if vendor == 0x1002 {
                if let Some(s) = adl.read(device) {
                    sensors.insert(luid, s);
                }
            }
        }
    }
    Snapshot { gpus, procs, sensors }
}
