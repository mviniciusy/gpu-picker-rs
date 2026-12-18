//! Registro: wrapper mínimo + preferências de GPU (HKCU) + backup/restauração em .reg.

use crate::model::Pref;
use crate::util::{from_wide, normalize_path, path_key, wide};
use std::collections::HashMap;
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::System::Registry::*;
use windows::core::PCWSTR;

pub const PREFS_PATH: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const GLOBAL_SETTINGS: &str = "DirectXUserGlobalSettings";
const PREF_TOKEN: &str = "GpuPreference";

pub struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

impl RegKey {
    pub fn open(root: HKEY, path: &str, access: REG_SAM_FLAGS) -> Option<Self> {
        let w = wide(path);
        let mut h = HKEY::default();
        let r = unsafe { RegOpenKeyExW(root, PCWSTR(w.as_ptr()), None, access, &mut h) };
        (r == ERROR_SUCCESS).then_some(RegKey(h))
    }

    pub fn create(root: HKEY, path: &str) -> Option<Self> {
        let w = wide(path);
        let mut h = HKEY::default();
        let r = unsafe {
            RegCreateKeyExW(
                root,
                PCWSTR(w.as_ptr()),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                None,
                &mut h,
                None,
            )
        };
        (r == ERROR_SUCCESS).then_some(RegKey(h))
    }

    pub fn open_sub(&self, name: &str) -> Option<Self> {
        Self::open(self.0, name, KEY_READ)
    }

    pub fn subkeys(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut buf = [0u16; 512];
        let mut i = 0;
        loop {
            let mut len = buf.len() as u32;
            let r = unsafe {
                RegEnumKeyExW(
                    self.0,
                    i,
                    Some(windows::core::PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if r == ERROR_NO_MORE_ITEMS {
                break;
            }
            if r == ERROR_SUCCESS {
                out.push(String::from_utf16_lossy(&buf[..len as usize]));
            }
            i += 1;
            if i > 100_000 {
                break;
            }
        }
        out
    }

    /// Nomes e dados (como texto) de todos os valores REG_SZ/REG_EXPAND_SZ.
    pub fn string_values(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut name = vec![0u16; 2048];
        let mut data = vec![0u8; 4096];
        let mut i = 0;
        loop {
            let mut name_len = name.len() as u32;
            let mut data_len = data.len() as u32;
            let mut ty = 0u32;
            let r = unsafe {
                RegEnumValueW(
                    self.0,
                    i,
                    Some(windows::core::PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut ty),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len),
                )
            };
            if r == ERROR_NO_MORE_ITEMS {
                break;
            }
            if r == ERROR_MORE_DATA {
                // Valor maior que o buffer: aumenta e tenta o mesmo índice de novo.
                data.resize((data_len as usize).max(data.len() * 2), 0);
                name.resize(name.len() * 2, 0);
                continue;
            }
            if r == ERROR_SUCCESS && (ty == REG_SZ.0 || ty == REG_EXPAND_SZ.0) {
                let n = String::from_utf16_lossy(&name[..name_len as usize]);
                out.push((n, bytes_to_string(&data[..data_len as usize])));
            }
            i += 1;
        }
        out
    }

    pub fn get_string(&self, name: &str) -> Option<String> {
        let w = wide(name);
        let mut ty = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        unsafe {
            if RegQueryValueExW(self.0, PCWSTR(w.as_ptr()), None, Some(&mut ty), None, Some(&mut len))
                != ERROR_SUCCESS
            {
                return None;
            }
            if ty != REG_SZ && ty != REG_EXPAND_SZ {
                return None;
            }
            let mut data = vec![0u8; len as usize + 2];
            let mut len2 = data.len() as u32;
            if RegQueryValueExW(self.0, PCWSTR(w.as_ptr()), None, None, Some(data.as_mut_ptr()), Some(&mut len2))
                != ERROR_SUCCESS
            {
                return None;
            }
            Some(bytes_to_string(&data[..len2 as usize]))
        }
    }

    pub fn get_dword(&self, name: &str) -> Option<u32> {
        let w = wide(name);
        let mut ty = REG_VALUE_TYPE::default();
        let mut v = 0u32;
        let mut len = 4u32;
        let r = unsafe {
            RegQueryValueExW(
                self.0,
                PCWSTR(w.as_ptr()),
                None,
                Some(&mut ty),
                Some(&mut v as *mut u32 as *mut u8),
                Some(&mut len),
            )
        };
        (r == ERROR_SUCCESS && ty == REG_DWORD).then_some(v)
    }

    pub fn set_string(&self, name: &str, value: &str) -> bool {
        let n = wide(name);
        let v = wide(value);
        let bytes = unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2) };
        unsafe { RegSetValueExW(self.0, PCWSTR(n.as_ptr()), None, REG_SZ, Some(bytes)) == ERROR_SUCCESS }
    }

    pub fn delete_value(&self, name: &str) -> bool {
        let n = wide(name);
        unsafe { RegDeleteValueW(self.0, PCWSTR(n.as_ptr())) == ERROR_SUCCESS }
    }
}

fn bytes_to_string(data: &[u8]) -> String {
    let words: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    from_wide(&words)
}

// ---------------------------------------------------------------------------
// Preferências de GPU
// ---------------------------------------------------------------------------

/// Lê todas as preferências de executáveis. Chave do mapa: caminho normalizado.
pub fn read_all_prefs() -> HashMap<String, (String, Pref)> {
    let mut out = HashMap::new();
    let Some(key) = RegKey::open(HKEY_CURRENT_USER, PREFS_PATH, KEY_READ) else {
        return out;
    };
    for (name, data) in key.string_values() {
        if name.eq_ignore_ascii_case(GLOBAL_SETTINGS) || !crate::util::ends_with_ci(&name, ".exe") {
            continue;
        }
        let normalized = normalize_path(&name).unwrap_or(name);
        out.insert(path_key(&normalized), (normalized, parse_pref(&data)));
    }
    out
}

/// Grava a preferência preservando os outros tokens (AppStatus, AutoHDREnable...).
pub fn set_pref(exe_path: &str, pref: Pref) -> bool {
    let target = normalize_path(exe_path).unwrap_or_else(|| exe_path.to_string());
    let key = if pref == Pref::Auto {
        match RegKey::open(HKEY_CURRENT_USER, PREFS_PATH, KEY_READ | KEY_WRITE) {
            Some(k) => k,
            None => return true, // nada gravado, nada a remover
        }
    } else {
        match RegKey::create(HKEY_CURRENT_USER, PREFS_PATH) {
            Some(k) => k,
            None => return false,
        }
    };

    // Reaproveita o nome exato já gravado para não duplicar com outra capitalização.
    let target_key = path_key(&target);
    let existing = key.string_values().into_iter().find(|(n, _)| {
        path_key(n) == target_key || normalize_path(n).map(|p| path_key(&p)) == Some(target_key.clone())
    });
    let (name, raw) = match existing {
        Some((n, d)) => (n, Some(d)),
        None => (target, None),
    };

    match update_tokens(raw.as_deref(), pref) {
        Some(v) => key.set_string(&name, &v),
        None => {
            key.delete_value(&name);
            true
        }
    }
}

/// Troca só o token GpuPreference. None = nada restou (apagar o valor).
pub fn update_tokens(existing: Option<&str>, pref: Pref) -> Option<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut gpu_idx: Option<usize> = None;
    for part in existing.unwrap_or("").split(';').map(str::trim).filter(|p| !p.is_empty()) {
        if is_pref_token(part) {
            if gpu_idx.is_none() {
                gpu_idx = Some(tokens.len());
                tokens.push(part.to_string());
            }
            continue;
        }
        tokens.push(part.to_string());
    }

    match pref {
        Pref::PowerSaving | Pref::HighPerformance => {
            let t = format!("{PREF_TOKEN}={}", pref as i32);
            match gpu_idx {
                Some(i) => tokens[i] = t,
                None => tokens.push(t),
            }
        }
        Pref::Auto => {
            if let Some(i) = gpu_idx {
                tokens.remove(i);
            }
        }
    }

    if tokens.is_empty() { None } else { Some(tokens.join(";") + ";") }
}

fn is_pref_token(t: &str) -> bool {
    t.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(PREF_TOKEN))
}

fn parse_pref(raw: &str) -> Pref {
    for part in raw.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            if k.trim().eq_ignore_ascii_case(PREF_TOKEN) {
                return match v.trim() {
                    "1" => Pref::PowerSaving,
                    "2" => Pref::HighPerformance,
                    _ => Pref::Auto,
                };
            }
        }
    }
    Pref::Auto
}

// ---------------------------------------------------------------------------
// Backup / restauração (.reg compatível com o Editor do Registro)
// ---------------------------------------------------------------------------

const REG_HEADER: &str = "Windows Registry Editor Version 5.00";
const REG_SECTION: &str = r"[HKEY_CURRENT_USER\Software\Microsoft\DirectX\UserGpuPreferences]";

fn reg_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Exporta todos os valores da chave. Retorna quantos foram gravados.
pub fn export_backup(file: &str) -> std::io::Result<usize> {
    let values = RegKey::open(HKEY_CURRENT_USER, PREFS_PATH, KEY_READ)
        .map(|k| k.string_values())
        .unwrap_or_default();
    let mut text = format!("{REG_HEADER}\r\n\r\n{REG_SECTION}\r\n");
    for (name, data) in &values {
        text.push_str(&format!("\"{}\"=\"{}\"\r\n", reg_escape(name), reg_escape(data)));
    }
    text.push_str("\r\n");
    // O regedit espera UTF-16 LE com BOM.
    let mut bytes = vec![0xFF, 0xFE];
    for u in text.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(file, bytes)?;
    Ok(values.len())
}

/// Lê um .reg exportado e devolve os pares (nome, dado) da seção de preferências.
pub fn parse_backup(file: &str) -> Result<Vec<(String, String)>, String> {
    let bytes = std::fs::read(file).map_err(|e| format!("Não foi possível ler o arquivo: {e}"))?;
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        let words: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&words)
    } else {
        String::from_utf8_lossy(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes)).into_owned()
    };

    let mut in_section = false;
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_section = line.eq_ignore_ascii_case(REG_SECTION);
            continue;
        }
        if !in_section || !line.starts_with('"') {
            continue;
        }
        if let Some((name, data)) = parse_reg_line(line) {
            out.push((name, data));
        }
    }
    if out.is_empty() {
        return Err("O arquivo não tem preferências de GPU do GPU Picker.".into());
    }
    Ok(out)
}

/// `"C:\\a\\b.exe"="GpuPreference=2;"` -> (nome, dado).
fn parse_reg_line(line: &str) -> Option<(String, String)> {
    let mut chars = line.chars().peekable();
    let read_quoted = |chars: &mut std::iter::Peekable<std::str::Chars>| -> Option<String> {
        if chars.next()? != '"' {
            return None;
        }
        let mut s = String::new();
        loop {
            match chars.next()? {
                '\\' => s.push(chars.next()?),
                '"' => return Some(s),
                c => s.push(c),
            }
        }
    };
    let name = read_quoted(&mut chars)?;
    if chars.next()? != '=' {
        return None;
    }
    let data = read_quoted(&mut chars)?;
    Some((name, data))
}

pub fn import_backup(values: &[(String, String)]) -> usize {
    let Some(key) = RegKey::create(HKEY_CURRENT_USER, PREFS_PATH) else {
        return 0;
    };
    values.iter().filter(|(n, d)| key.set_string(n, d)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens() {
        assert_eq!(update_tokens(None, Pref::HighPerformance).as_deref(), Some("GpuPreference=2;"));
        assert_eq!(update_tokens(Some("GpuPreference=1;"), Pref::Auto), None);
        assert_eq!(
            update_tokens(Some("AppStatus=0;GpuPreference=1;AutoHDREnable=0;"), Pref::HighPerformance).as_deref(),
            Some("AppStatus=0;GpuPreference=2;AutoHDREnable=0;")
        );
        assert_eq!(
            update_tokens(Some("AppStatus=0;GpuPreference=1;"), Pref::Auto).as_deref(),
            Some("AppStatus=0;")
        );
    }

    /// Exporta o HKCU real para um arquivo temporário e lê de volta (não grava no registro).
    #[test]
    fn backup_roundtrip() {
        let file = std::env::temp_dir().join("gpupicker-test-backup.reg");
        let file = file.to_string_lossy().into_owned();
        let n = export_backup(&file).unwrap();
        let current = RegKey::open(HKEY_CURRENT_USER, PREFS_PATH, KEY_READ).map(|k| k.string_values()).unwrap_or_default();
        assert_eq!(n, current.len());
        if n > 0 {
            assert_eq!(parse_backup(&file).unwrap(), current);
        }
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn reg_line() {
        let (n, d) = parse_reg_line(r#""C:\\Games\\a \"x\".exe"="GpuPreference=2;""#).unwrap();
        assert_eq!(n, r#"C:\Games\a "x".exe"#);
        assert_eq!(d, "GpuPreference=2;");
    }
}
