#![cfg_attr(not(test), windows_subsystem = "windows")]

mod adl;
mod discovery;
mod gpu;
mod icons;
mod model;
mod perf;
mod reg;
mod sampler;
mod gfx;
mod shortcuts;
mod ui;
mod util;

fn main() {
    if std::env::args().any(|a| a == "--diag") {
        diag();
        return;
    }
    ui::run();
}

/// `gpupicker.exe --diag > diag.txt`: testa DXGI, PDH, ADL e a descoberta sem abrir janela.
fn diag() {
    use std::io::Write;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    let mut o = std::io::stdout();

    let env = gpu::detect();
    let _ = writeln!(o, "=== GPUs (DXGI) ===");
    for a in &env.adapters {
        let _ = writeln!(
            o,
            "{} | curto: {} | VRAM {} | vendor {:#06x} device {:#06x} | luid {:#x}",
            a.name,
            a.short_name,
            util::fmt_bytes(a.vram_bytes),
            a.vendor_id,
            a.device_id,
            a.luid
        );
    }
    let _ = writeln!(o, "economia: {:?} | alto desempenho: {:?}", env.power_saving, env.high_perf);

    let _ = writeln!(o, "\n=== ADL ===");
    let mut lines = Vec::new();
    let adl = adl::Adl::open_diag(&mut |s| lines.push(s));
    for l in lines {
        let _ = writeln!(o, "{l}");
    }
    match adl {
        Some(a) => {
            let _ = writeln!(o, "placas: {:?}", a.device_ids());
            for (idx, sensors) in a.dump() {
                let _ = writeln!(o, "adapter {idx}: {sensors:?}");
            }
            for g in &env.adapters {
                let _ = writeln!(o, "{}: {:?}", g.short_name, a.read(g.device_id));
            }
        }
        None => {
            let _ = writeln!(o, "ADL indisponível");
        }
    }

    let _ = writeln!(o, "\n=== PDH (2 amostras) ===");
    let pdh = perf::Pdh::open();
    let _ = writeln!(o, "pdh aberto: {}", pdh.is_some());
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let ids = env.adapters.iter().map(|a| (a.luid, a.vendor_id, a.device_id)).collect();
    let t = std::time::Instant::now();
    let snap = sampler::collect(pdh.as_ref(), None, &ids, &mut Default::default());
    let _ = writeln!(o, "coleta em {:?}", t.elapsed());
    for g in &snap.gpus {
        let _ = writeln!(
            o,
            "luid {:#x}: util {:.1}% | ded {} | shared {} | engines {:?}",
            g.luid,
            g.util,
            util::fmt_bytes(g.ded_used),
            util::fmt_bytes(g.shared_used),
            g.engines
        );
    }
    let mut procs = snap.procs.clone();
    procs.sort_by(|a, b| b.stat.ded.cmp(&a.stat.ded));
    for p in procs.iter().take(15) {
        let _ = writeln!(
            o,
            "  pid {:>6} {:>5.1}% ded {:>8} shared {:>8} luid {:#x} {}",
            p.stat.pid,
            p.stat.util,
            util::fmt_bytes(p.stat.ded),
            util::fmt_bytes(p.stat.shared),
            p.stat.luid,
            p.path
        );
    }

    let _ = writeln!(o, "\n=== Descoberta ===");
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let t = std::time::Instant::now();
    let prefs = reg::read_all_prefs();
    let apps = discovery::discover_all(&prefs);
    let _ = writeln!(o, "{} apps em {:?} ({} prefs no registro)", apps.len(), t.elapsed(), prefs.len());
    for a in apps.iter().filter(|a| a.pref != model::Pref::Auto || a.running).take(20) {
        let _ = writeln!(o, "  [{:?}] {} ({}) {}", a.pref, a.name, a.source, a.exe_path);
    }
}
