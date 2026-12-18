//! Tipos compartilhados entre os serviços e a interface.

/// Valores usados pelo Windows em HKCU\Software\Microsoft\DirectX\UserGpuPreferences.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Pref {
    #[default]
    Auto = 0,
    PowerSaving = 1,
    HighPerformance = 2,
}

#[derive(Clone, Debug)]
pub struct GpuAdapter {
    pub name: String,
    pub short_name: String,
    pub vram_bytes: u64,
    pub vendor_id: u32,
    pub device_id: u32,
    pub luid: i64,
}

#[derive(Clone, Debug, Default)]
pub struct GpuEnv {
    pub adapters: Vec<GpuAdapter>,
    /// Índices em `adapters` que o Windows usa para cada perfil.
    pub power_saving: Option<usize>,
    pub high_perf: Option<usize>,
}

impl GpuEnv {
    pub fn is_single_gpu(&self) -> bool {
        self.adapters.len() <= 1
    }

    pub fn by_luid(&self, luid: i64) -> Option<&GpuAdapter> {
        self.adapters.iter().find(|a| a.luid == luid)
    }

    /// Placa que o Windows usaria para a preferência (None para Automático).
    pub fn expected_luid(&self, pref: Pref) -> Option<i64> {
        let idx = match pref {
            Pref::Auto => return None,
            Pref::PowerSaving => self.power_saving,
            Pref::HighPerformance => self.high_perf,
        }?;
        self.adapters.get(idx).map(|a| a.luid)
    }
}

#[derive(Clone, Debug)]
pub struct AppEntry {
    /// Caminho completo normalizado do .exe.
    pub exe_path: String,
    /// `exe_path` em minúsculas, para comparação.
    pub key: String,
    pub name: String,
    pub source: &'static str,
    pub pref: Pref,
    pub running: bool,
    pub file_exists: bool,
}

impl AppEntry {
    pub fn new(exe_path: String, name: String, source: &'static str) -> Self {
        let key = crate::util::path_key(&exe_path);
        Self { exe_path, key, name, source, pref: Pref::Auto, running: false, file_exists: true }
    }
}
