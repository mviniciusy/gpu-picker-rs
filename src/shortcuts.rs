//! Resolução de atalhos .lnk via IShellLinkW (a thread precisa ter COM inicializado).

use crate::util::{normalize_path, wide};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{Interface, PCWSTR};

pub struct LinkResolver {
    link: IShellLinkW,
    file: IPersistFile,
}

impl LinkResolver {
    pub fn new() -> Option<Self> {
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let file: IPersistFile = link.cast().ok()?;
            Some(Self { link, file })
        }
    }

    /// Caminho normalizado do alvo, ou None se o atalho for inválido.
    pub fn resolve(&self, lnk: &str) -> Option<String> {
        let w = wide(lnk);
        unsafe {
            self.file.Load(PCWSTR(w.as_ptr()), STGM_READ).ok()?;
            let mut buf = [0u16; 1024];
            self.link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
            let target = crate::util::from_wide(&buf);
            if target.trim().is_empty() {
                return None;
            }
            normalize_path(&target)
        }
    }
}
