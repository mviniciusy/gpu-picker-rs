//! Conversões de string UTF-16, normalização de caminhos e pequenos utilitários.

use windows::Win32::Storage::FileSystem::GetFullPathNameW;
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::core::PCWSTR;

/// String Rust -> UTF-16 terminada em zero.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Buffer UTF-16 (até o primeiro zero) -> String.
pub fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

pub fn expand_env(s: &str) -> String {
    if !s.contains('%') {
        return s.to_string();
    }
    let w = wide(s);
    let mut buf = vec![0u16; 1024];
    let n = unsafe { ExpandEnvironmentStringsW(PCWSTR(w.as_ptr()), Some(&mut buf)) } as usize;
    if n == 0 {
        return s.to_string();
    }
    if n > buf.len() {
        buf.resize(n, 0);
        unsafe { ExpandEnvironmentStringsW(PCWSTR(w.as_ptr()), Some(&mut buf)) };
    }
    from_wide(&buf)
}

fn full_path(s: &str) -> Option<String> {
    let w = wide(s);
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetFullPathNameW(PCWSTR(w.as_ptr()), Some(&mut buf), None) } as usize;
    if n == 0 || n > buf.len() {
        return None;
    }
    Some(from_wide(&buf))
}

/// Tira aspas, expande variáveis de ambiente e devolve o caminho absoluto.
pub fn normalize_path(raw: &str) -> Option<String> {
    let t = raw.trim().trim_matches('"').trim();
    if t.is_empty() {
        return None;
    }
    let expanded = expand_env(t);
    if expanded.trim().is_empty() {
        return None;
    }
    full_path(&expanded)
}

/// Chave de comparação de caminhos (o Windows ignora maiúsculas/minúsculas).
pub fn path_key(path: &str) -> String {
    path.to_lowercase()
}

pub fn is_file(path: &str) -> bool {
    std::path::Path::new(path).is_file()
}

pub fn file_stem(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

pub fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn ends_with_ci(s: &str, suffix: &str) -> bool {
    s.len() >= suffix.len()
        && s.is_char_boundary(s.len() - suffix.len())
        && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

pub fn is_unc(path: &str) -> bool {
    path.starts_with("\\\\")
}

/// "1,3 GB" / "412 MB" no formato brasileiro.
pub fn fmt_bytes(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1000.0 {
        format!("{} GB", fmt_dec(mb / 1024.0, 1))
    } else {
        format!("{} MB", mb.round() as u64)
    }
}

pub fn fmt_gb(bytes: u64) -> String {
    fmt_dec(bytes as f64 / (1024.0 * 1024.0 * 1024.0), 1)
}

/// Número com vírgula decimal (pt-BR).
pub fn fmt_dec(v: f64, decimals: usize) -> String {
    format!("{:.*}", decimals, v).replace('.', ",")
}

/// Inteiro com ponto de milhar (pt-BR): 1371 -> "1.371".
pub fn fmt_int(v: i64) -> String {
    let s = v.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    if v < 0 { format!("-{out}") } else { out }
}
