//! Descoberta de aplicativos: Menu Iniciar, Área de Trabalho, App Paths/Uninstall,
//! janelas abertas e entradas que já existem em UserGpuPreferences.

use crate::model::{AppEntry, Pref};
use crate::reg::RegKey;
use crate::shortcuts::LinkResolver;
use crate::util::*;
use std::collections::HashMap;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible};
use windows::core::{BOOL, GUID, PCWSTR, PWSTR};

const NOISE: &[&str] = &[
    "setup.exe",
    "msiexec.exe",
    "cmd.exe",
    "powershell.exe",
    "conhost.exe",
    "update.exe",
    "gpupicker.exe",
    "textinputhost.exe",
    "applicationframehost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "lockapp.exe",
];

type Map = HashMap<String, AppEntry>;

pub fn discover_all(prefs: &HashMap<String, (String, Pref)>) -> Vec<AppEntry> {
    let self_key = std::env::current_exe().ok().map(|p| path_key(&p.to_string_lossy()));
    let mut ctx = Ctx { map: HashMap::new(), self_key, links: LinkResolver::new() };

    ctx.start_menu();
    ctx.desktop();
    ctx.registry();
    ctx.running_windows();
    ctx.apply_prefs(prefs);

    let mut v: Vec<AppEntry> = ctx.map.into_values().collect();
    v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.key.cmp(&b.key)));
    v
}

struct Ctx {
    map: Map,
    self_key: Option<String>,
    links: Option<LinkResolver>,
}

impl Ctx {
    fn start_menu(&mut self) {
        for id in [FOLDERID_StartMenu, FOLDERID_CommonStartMenu] {
            if let Some(root) = known_folder(&id) {
                let mut files = Vec::new();
                walk_lnk(std::path::Path::new(&root), &mut files, 0);
                for lnk in files {
                    let lnk = lnk.to_string_lossy().into_owned();
                    if let Some(target) = self.links.as_ref().and_then(|l| l.resolve(&lnk)) {
                        self.add(&target, Some(file_stem(&lnk)), "Menu Iniciar");
                    }
                }
            }
        }
    }

    fn desktop(&mut self) {
        for id in [FOLDERID_Desktop, FOLDERID_PublicDesktop] {
            let Some(root) = known_folder(&id) else { continue };
            let Ok(rd) = std::fs::read_dir(&root) else { continue };
            for e in rd.flatten() {
                let p = e.path().to_string_lossy().into_owned();
                if ends_with_ci(&p, ".lnk") {
                    if let Some(target) = self.links.as_ref().and_then(|l| l.resolve(&p)) {
                        self.add(&target, Some(file_stem(&p)), "Área de Trabalho");
                    }
                } else if ends_with_ci(&p, ".exe") {
                    self.add(&p, None, "Área de Trabalho");
                }
            }
        }
    }

    fn registry(&mut self) {
        const APP_PATHS: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths";
        const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

        for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
            if let Some(k) = RegKey::open(root, APP_PATHS, KEY_READ) {
                for name in k.subkeys() {
                    if let Some(path) = k.open_sub(&name).and_then(|s| s.get_string("")) {
                        if let Some(c) = clean_reg_exe(&path) {
                            self.add(&c, None, "Instalado");
                        }
                    }
                }
            }
        }

        let views = [
            (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_64KEY),
            (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_32KEY),
            (HKEY_CURRENT_USER, KEY_READ),
        ];
        for (root, access) in views {
            let Some(k) = RegKey::open(root, UNINSTALL, access) else { continue };
            for name in k.subkeys() {
                let Some(app) = RegKey::open(root, &format!(r"{UNINSTALL}\{name}"), access) else { continue };
                if app.get_dword("SystemComponent") == Some(1)
                    || app.get_string("SystemComponent").as_deref() == Some("1")
                {
                    continue;
                }
                if app.get_string("ParentKeyName").is_some_and(|s| !s.trim().is_empty()) {
                    continue;
                }
                let Some(exe) = app.get_string("DisplayIcon").and_then(|s| clean_reg_exe(&s)) else { continue };
                let display = app.get_string("DisplayName").filter(|s| !s.trim().is_empty());
                self.add(&exe, display, "Instalado");
            }
        }
    }

    fn running_windows(&mut self) {
        let mut pids: Vec<u32> = Vec::new();
        unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
            unsafe {
                if IsWindowVisible(hwnd).as_bool() && GetWindowTextLengthW(hwnd) > 0 {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(hwnd, Some(&mut pid));
                    let v = &mut *(lp.0 as *mut Vec<u32>);
                    if pid != 0 && !v.contains(&pid) {
                        v.push(pid);
                    }
                }
            }
            BOOL(1)
        }
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut pids as *mut _ as isize));
        }

        for pid in pids {
            let Some(path) = process_path(pid) else { continue };
            if !self.valid(&path) {
                continue;
            }
            let key = path_key(&path);
            if let Some(e) = self.map.get_mut(&key) {
                e.running = true;
            } else {
                let mut e = AppEntry::new(path.clone(), friendly_name(&path, None, true), "Em execução");
                e.running = true;
                self.map.insert(key, e);
            }
        }
    }

    fn apply_prefs(&mut self, prefs: &HashMap<String, (String, Pref)>) {
        for (key, (path, pref)) in prefs {
            if is_unc(path) || !ends_with_ci(path, ".exe") || !std::path::Path::new(path).is_absolute() {
                continue;
            }
            let exists = is_file(path);
            if let Some(e) = self.map.get_mut(key) {
                e.pref = *pref;
                e.file_exists = exists;
            } else {
                let mut e = AppEntry::new(path.clone(), friendly_name(path, None, exists), "Registro");
                e.pref = *pref;
                e.file_exists = exists;
                self.map.insert(key.clone(), e);
            }
        }
    }

    fn add(&mut self, raw: &str, hint: Option<String>, source: &'static str) {
        let Some(path) = normalize_path(raw) else { return };
        let key = path_key(&path);
        if self.map.contains_key(&key) || !self.valid(&path) {
            return;
        }
        let name = friendly_name(&path, hint.as_deref(), true);
        self.map.insert(key, AppEntry::new(path, name, source));
    }

    fn valid(&self, path: &str) -> bool {
        if is_unc(path) || !ends_with_ci(path, ".exe") {
            return false;
        }
        let key = path_key(path);
        if self.self_key.as_deref() == Some(key.as_str()) || key.contains("\\package cache\\") {
            return false;
        }
        let name = file_name(&key);
        if name.is_empty() || is_noise(&name) {
            return false;
        }
        is_file(path)
    }
}

fn is_noise(lower_name: &str) -> bool {
    NOISE.contains(&lower_name)
        || lower_name.starts_with("unins")
        || lower_name.contains("uninstall")
        || lower_name.ends_with("setup.exe")
        || lower_name.starts_with("crashpad")
}

fn walk_lnk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>, depth: u32) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_dir() {
            walk_lnk(&p, out, depth + 1);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
            out.push(p);
        }
    }
}

fn known_folder(id: &GUID) -> Option<String> {
    unsafe {
        let p: PWSTR = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// `"C:\App\foo.exe",0` ou `C:\App\foo.exe,-101` -> `C:\App\foo.exe`.
fn clean_reg_exe(raw: &str) -> Option<String> {
    let mut s = raw.trim().to_string();
    if let Some(rest) = s.strip_prefix('"') {
        s = match rest.find('"') {
            Some(end) if end > 0 => rest[..end].to_string(),
            _ => rest.trim_matches('"').to_string(),
        };
    } else if let Some(comma) = s.rfind(',') {
        if comma > 0 && s[comma + 1..].trim().parse::<i32>().is_ok() {
            s.truncate(comma);
        }
    }
    let s = s.trim().trim_matches('"').to_string();
    if s.is_empty() { None } else { Some(expand_env(&s)) }
}

/// Caminho do executável de um processo (funciona sem elevação, inclusive com anti-cheat).
pub fn process_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        if len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Nome do atalho/DisplayName > FileDescription > ProductName > nome do arquivo.
pub fn friendly_name(path: &str, hint: Option<&str>, exists: bool) -> String {
    if let Some(h) = hint.map(str::trim).filter(|h| !h.is_empty()) {
        return h.to_string();
    }
    if exists {
        if let Some(n) = version_string(path, "FileDescription").or_else(|| version_string(path, "ProductName")) {
            return n;
        }
    }
    file_stem(path)
}

fn version_string(path: &str, field: &str) -> Option<String> {
    let w = wide(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(w.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(w.as_ptr()), None, size, buf.as_mut_ptr() as *mut _).ok()?;

        let mut langs: Vec<String> = Vec::new();
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let tr = wide("\\VarFileInfo\\Translation");
        if VerQueryValueW(buf.as_ptr() as *const _, PCWSTR(tr.as_ptr()), &mut p, &mut len).as_bool() && len >= 4 {
            let t = p as *const u16;
            langs.push(format!("{:04x}{:04x}", *t, *t.add(1)));
        }
        langs.extend(["040904b0", "040904e4", "041604b0", "000004b0"].map(String::from));

        for lang in langs {
            let q = wide(&format!("\\StringFileInfo\\{lang}\\{field}"));
            let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
            let mut len = 0u32;
            if VerQueryValueW(buf.as_ptr() as *const _, PCWSTR(q.as_ptr()), &mut p, &mut len).as_bool() && len > 1 {
                let s = std::slice::from_raw_parts(p as *const u16, len as usize);
                let s = from_wide(s).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
        None
    }
}

/// Valida um arquivo arrastado (.exe ou .lnk). Err = mensagem em PT-BR.
pub fn resolve_dropped(file: &str) -> Result<AppEntry, String> {
    let f = file.trim().trim_matches('"');
    if !is_file(f) {
        return Err("O arquivo não foi encontrado.".into());
    }
    let (exe, hint) = if ends_with_ci(f, ".lnk") {
        let r = LinkResolver::new().and_then(|l| l.resolve(f)).ok_or("Não foi possível resolver o destino do atalho (.lnk).")?;
        (r, Some(file_stem(f)))
    } else if ends_with_ci(f, ".exe") {
        (normalize_path(f).ok_or("O caminho do executável é inválido.")?, None)
    } else {
        return Err("Formato inválido. Arraste um arquivo .exe ou atalho .lnk.".into());
    };
    if is_unc(&exe) {
        return Err("Executáveis em caminhos de rede (UNC) não são suportados.".into());
    }
    if !ends_with_ci(&exe, ".exe") {
        return Err("O atalho não aponta para um executável (.exe).".into());
    }
    if !is_file(&exe) {
        return Err("O executável apontado pelo atalho não foi encontrado.".into());
    }
    let name = friendly_name(&exe, hint.as_deref(), true);
    Ok(AppEntry::new(exe, name, "Adicionado"))
}
