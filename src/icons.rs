//! Ícones dos executáveis já no tamanho exato da tela (sem reescala borrada).

use crate::util::wide;
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Shell::{SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGetFileInfoW};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON, PrivateExtractIconsW};
use windows::core::PCWSTR;

/// Devolve um HICON (como isize, para cruzar threads) ou 0.
pub fn load(path: &str, size: i32) -> isize {
    let w = wide(path);
    if w.len() <= 260 {
        let mut name = [0u16; 260];
        name[..w.len()].copy_from_slice(&w);
        let mut icons = [HICON::default(); 1];
        let mut id = 0u32;
        let n = unsafe { PrivateExtractIconsW(&name, 0, size, size, Some(&mut icons), Some(&mut id), 0) };
        if n != 0 && n != u32::MAX && !icons[0].is_invalid() {
            return icons[0].0 as isize;
        }
    }
    // Sem ícone próprio: usa o ícone genérico que o Explorer mostraria.
    let mut info = SHFILEINFOW::default();
    unsafe {
        SHGetFileInfoW(
            PCWSTR(w.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
    }
    info.hIcon.0 as isize
}

pub fn destroy(h: isize) {
    if h != 0 {
        unsafe {
            let _ = DestroyIcon(HICON(h as *mut _));
        }
    }
}
