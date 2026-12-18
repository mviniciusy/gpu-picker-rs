//! Janela única em Win32 puro, desenhada com GDI (CPU: a VRAM do próprio app fica perto de zero).
//! Abas: Aplicativos (escolher a GPU de cada programa) e Monitor (uso, memória, sensores, processos).

use crate::gfx::*;
use crate::model::{AppEntry, GpuEnv, Pref};
use crate::sampler::{Sampler, Snapshot};
use crate::util::*;
use crate::{discovery, icons, reg};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR, w};

const WM_DISCOVERED: u32 = WM_APP + 1;
const WM_SAMPLE: u32 = WM_APP + 2;
const WM_ICONS: u32 = WM_APP + 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
const HISTORY: usize = 60;
const EDIT_ID: usize = 100;

// Tamanhos lógicos (96 DPI).
const HEADER_H: f32 = 56.0;
const FOOTER_H: f32 = 30.0;
const PAD: f32 = 20.0;
const ROW_H: f32 = 58.0;
const ICON: f32 = 28.0;
const BTN_W: [f32; 3] = [104.0, 100.0, 100.0];

static EDIT_BRUSH: AtomicIsize = AtomicIsize::new(0);
static EDIT_HWND: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Executa `f` com o estado do app. Se já estiver em uso (mensagem reentrante), não faz nada.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| cell.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Apps,
    Monitor,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Filter {
    All,
    Running,
    UsingGpu,
    Configured,
    HighPerf,
    PowerSaving,
    Auto,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Tab(Tab),
    Filter(Filter),
    Refresh,
    Export,
    Import,
    Row(usize),
    Seg(usize, Pref),
    Thumb,
    Banner,
    GpuSel(usize),
}

impl Hit {
    fn clickable(&self) -> bool {
        !matches!(self, Hit::Row(_) | Hit::Thumb)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Info,
    Ok,
    Error,
}

enum Deferred {
    Export,
    Import,
}

#[derive(Default)]
struct Hist {
    util: Vec<f32>,
    vram: Vec<f32>,
    engines: Vec<(String, Vec<f32>)>,
}

fn push(v: &mut Vec<f32>, x: f32) {
    if v.len() >= HISTORY {
        v.remove(0);
    }
    v.push(x);
}

/// Soma de todos os processos de um mesmo executável.
#[derive(Clone, Default)]
struct Usage {
    key: String,
    path: String,
    util: f32,
    ded: u64,
    shared: u64,
    luid: i64,
    count: u32,
}

struct App {
    hwnd: HWND,
    edit: HWND,
    scale: f32,
    w: i32,
    h: i32,
    fonts: Fonts,
    buf: Option<BackBuffer>,

    env: GpuEnv,
    tab: Tab,
    filter: Filter,
    search: String,
    entries: Vec<AppEntry>,
    by_key: HashMap<String, usize>,
    view: Vec<usize>,
    icons: HashMap<String, isize>,
    loading: bool,
    generation: usize,

    list_scroll: i32,
    mon_scroll: i32,
    max_scroll: i32,
    thumb_travel: i32,
    hits: Vec<(RECT, Hit)>,
    /// Faixa vertical visível da área rolável: áreas clicáveis fora dela são cortadas.
    clip: Option<(i32, i32)>,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    drag: Option<(i32, i32)>,
    tracking: bool,

    sampler: Option<Sampler>,
    snap: Option<Snapshot>,
    hist: HashMap<i64, Hist>,
    usage: HashMap<String, Usage>,
    procs: Vec<Usage>,
    mon_gpu: usize,

    status: (String, Tone),
}

pub fn run() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst: HINSTANCE = GetModuleHandleW(None).map(|m| m.into()).unwrap_or_default();
        EDIT_BRUSH.store(CreateSolidBrush(cref(SURFACE)).0 as isize, Ordering::Relaxed);

        let icon = LoadIconW(Some(hinst), PCWSTR(1 as _)).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: icon,
            hIconSm: icon,
            lpszClassName: w!("GpuPickerWindow"),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let scale = GetDpiForSystem() as f32 / 96.0;
        let (ww, wh) = ((1080.0 * scale) as i32, (760.0 * scale) as i32);
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_ACCEPTFILES,
            w!("GpuPickerWindow"),
            w!("GPU Picker"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            ((sx - ww) / 2).max(0),
            ((sy - wh) / 2).max(0),
            ww,
            wh,
            None,
            None,
            Some(hinst),
            None,
        ) else {
            return;
        };
        let _ = ShowWindow(hwnd, SW_SHOW);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_KEYDOWN && handle_key(hwnd, msg.wParam.0 as u16) {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        CoUninitialize();
    }
}

fn edit_hwnd() -> HWND {
    HWND(EDIT_HWND.load(Ordering::Relaxed) as *mut _)
}

fn edit_text() -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(edit_hwnd(), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

/// Atalhos: Ctrl+F busca, Esc limpa, F5 atualiza, Ctrl+Tab troca de aba, Ctrl+A no campo de busca.
fn handle_key(hwnd: HWND, vk: u16) -> bool {
    let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
    let focus_edit = unsafe { GetFocus() } == edit_hwnd();
    let key = VIRTUAL_KEY(vk);
    unsafe {
        if ctrl && key == VK_F {
            with_app(|a| a.set_tab(Tab::Apps));
            let _ = SetFocus(Some(edit_hwnd()));
            SendMessageW(edit_hwnd(), 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
            return true;
        }
        if ctrl && key == VK_A && focus_edit {
            SendMessageW(edit_hwnd(), 0x00B1, Some(WPARAM(0)), Some(LPARAM(-1)));
            return true;
        }
        if key == VK_ESCAPE && focus_edit {
            let _ = SetWindowTextW(edit_hwnd(), w!(""));
            return true;
        }
        if key == VK_F5 {
            with_app(|a| a.start_discovery());
            return true;
        }
        if ctrl && key == VK_TAB {
            with_app(|a| {
                let t = if a.tab == Tab::Apps { Tab::Monitor } else { Tab::Apps };
                a.set_tab(t);
            });
            return true;
        }
        if !focus_edit {
            let step = match key {
                VK_PRIOR => Some(-600),
                VK_NEXT => Some(600),
                VK_HOME => Some(-1_000_000),
                VK_END => Some(1_000_000),
                VK_UP => Some(-60),
                VK_DOWN => Some(60),
                _ => None,
            };
            if let Some(d) = step {
                with_app(|a| a.scroll_by(d));
                invalidate(hwnd);
                return true;
            }
        }
    }
    false
}

fn lo(v: isize) -> i32 {
    (v & 0xFFFF) as i16 as i32
}
fn hi(v: isize) -> i32 {
    ((v >> 16) & 0xFFFF) as i16 as i32
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                let app = App::new(hwnd);
                APP.with(|c| *c.borrow_mut() = Some(app));
                with_app(|a| {
                    a.start_discovery();
                    a.start_sampler();
                });
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                with_app(|a| a.paint(hdc));
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_SIZE => {
                let minimized = wp.0 as u32 == SIZE_MINIMIZED;
                with_app(|a| {
                    if let Some(s) = &a.sampler {
                        s.set_active(!minimized);
                    }
                    if minimized {
                        // Minimizado: libera o buffer de desenho (alguns MB) e para a coleta.
                        a.buf = None;
                    } else {
                        a.w = lo(lp.0);
                        a.h = hi(lp.0);
                        a.layout_edit();
                    }
                });
                invalidate(hwnd);
                LRESULT(0)
            }
            WM_GETMINMAXINFO => {
                let mmi = &mut *(lp.0 as *mut MINMAXINFO);
                let s = GetDpiForWindow(hwnd).max(96) as f32 / 96.0;
                mmi.ptMinTrackSize = POINT { x: (880.0 * s) as i32, y: (580.0 * s) as i32 };
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let dpi = (wp.0 & 0xFFFF) as u32;
                with_app(|a| a.set_dpi(dpi));
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = (lo(lp.0), hi(lp.0));
                let track = with_app(|a| a.on_mouse_move(x, y)).unwrap_or(false);
                if track {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with_app(|a| {
                    a.tracking = false;
                    if a.hover.take().is_some() {
                        invalidate(a.hwnd);
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                if GetFocus() == edit_hwnd() {
                    let _ = SetFocus(Some(hwnd));
                }
                let (x, y) = (lo(lp.0), hi(lp.0));
                let capture = with_app(|a| a.on_down(x, y)).unwrap_or(false);
                if capture {
                    SetCapture(hwnd);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = (lo(lp.0), hi(lp.0));
                let (release, deferred) = with_app(|a| a.on_up(x, y)).unwrap_or((false, None));
                if release {
                    let _ = ReleaseCapture();
                }
                if let Some(d) = deferred {
                    run_deferred(hwnd, d);
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = hi(wp.0 as isize);
                with_app(|a| {
                    let step = a.px(ROW_H) * 3;
                    a.scroll_by(-delta * step / 120);
                });
                invalidate(hwnd);
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let over_link = (lp.0 & 0xFFFF) as u32 == HTCLIENT
                    && with_app(|a| a.hover.is_some_and(|h| h.clickable())).unwrap_or(false);
                if over_link {
                    if let Ok(c) = LoadCursorW(None, IDC_HAND) {
                        SetCursor(Some(c));
                    }
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_COMMAND => {
                let code = ((wp.0 >> 16) & 0xFFFF) as u32;
                if (wp.0 & 0xFFFF) == EDIT_ID && code == EN_CHANGE {
                    let text = edit_text();
                    with_app(|a| {
                        a.search = text;
                        a.list_scroll = 0;
                        a.compute_view();
                    });
                    invalidate(hwnd);
                }
                LRESULT(0)
            }
            WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as *mut _);
                SetTextColor(dc, cref(TEXT));
                SetBkColor(dc, cref(SURFACE));
                LRESULT(EDIT_BRUSH.load(Ordering::Relaxed))
            }
            WM_DROPFILES => {
                let drop = HDROP(wp.0 as *mut _);
                let n = DragQueryFileW(drop, u32::MAX, None);
                let mut files = Vec::new();
                for i in 0..n {
                    let mut buf = [0u16; 1024];
                    let len = DragQueryFileW(drop, i, Some(&mut buf));
                    files.push(String::from_utf16_lossy(&buf[..len as usize]));
                }
                DragFinish(drop);
                let results: Vec<Result<AppEntry, String>> = files.iter().map(|f| discovery::resolve_dropped(f)).collect();
                with_app(|a| a.add_dropped(results));
                invalidate(hwnd);
                LRESULT(0)
            }
            WM_DISCOVERED => {
                let apps = Box::from_raw(lp.0 as *mut Vec<AppEntry>);
                with_app(|a| a.on_discovered(wp.0, *apps));
                invalidate(hwnd);
                LRESULT(0)
            }
            WM_ICONS => {
                let mut list = Some(*Box::from_raw(lp.0 as *mut Vec<(String, isize)>));
                // Se o estado estiver ocupado, os ícones voltam para cá e são liberados (sem vazar HICON).
                let unused = with_app(|a| a.on_icons(wp.0, list.take().unwrap_or_default()))
                    .unwrap_or_else(|| list.take().unwrap_or_default());
                unused.into_iter().for_each(|(_, h)| icons::destroy(h));
                invalidate(hwnd);
                LRESULT(0)
            }
            WM_SAMPLE => {
                with_app(|a| a.on_sample());
                invalidate(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                // Para a coleta e libera ícones, fontes e buffer antes de sair.
                let app = APP.with(|c| c.borrow_mut().take());
                drop(app);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Envia um Box para a janela; se a janela já sumiu, devolve o Box para ser liberado.
fn post_box<T>(hwnd: isize, msg: u32, wparam: usize, value: T) {
    let ptr = Box::into_raw(Box::new(value));
    let ok = unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(wparam), LPARAM(ptr as isize)) };
    if ok.is_err() {
        drop(unsafe { Box::from_raw(ptr) });
    }
}

fn run_deferred(hwnd: HWND, d: Deferred) {
    match d {
        Deferred::Export => {
            let Some(file) = file_dialog(hwnd, true) else { return };
            let result = reg::export_backup(&file);
            with_app(|a| match result {
                Ok(n) => a.set_status(format!("Backup salvo com {n} entradas em {file}"), Tone::Ok),
                Err(e) => a.set_status(format!("Não foi possível salvar o backup: {e}"), Tone::Error),
            });
        }
        Deferred::Import => {
            let Some(file) = file_dialog(hwnd, false) else { return };
            let values = match reg::parse_backup(&file) {
                Ok(v) => v,
                Err(e) => {
                    with_app(|a| a.set_status(e, Tone::Error));
                    invalidate(hwnd);
                    return;
                }
            };
            let text = wide(&format!(
                "Restaurar {} preferências de GPU deste arquivo?\n\nEntradas com o mesmo caminho serão substituídas.",
                values.len()
            ));
            let r = unsafe {
                MessageBoxW(Some(hwnd), PCWSTR(text.as_ptr()), w!("Restaurar backup"), MB_YESNO | MB_ICONQUESTION)
            };
            if r != IDYES {
                return;
            }
            let n = reg::import_backup(&values);
            with_app(|a| {
                a.set_status(format!("{n} preferências restauradas."), Tone::Ok);
                a.start_discovery();
            });
        }
    }
    invalidate(hwnd);
}

fn file_dialog(hwnd: HWND, save: bool) -> Option<String> {
    let mut file = [0u16; 1024];
    if save {
        let name = wide("gpupicker-preferencias.reg");
        file[..name.len()].copy_from_slice(&name);
    }
    let mut filter: Vec<u16> = "Arquivo de registro (*.reg)".encode_utf16().collect();
    filter.push(0);
    filter.extend("*.reg".encode_utf16());
    filter.extend([0, 0]);
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(file.as_mut_ptr()),
        nMaxFile: file.len() as u32,
        lpstrDefExt: w!("reg"),
        Flags: OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | if save { OFN_OVERWRITEPROMPT } else { OFN_FILEMUSTEXIST },
        ..Default::default()
    };
    let ok = unsafe {
        if save { GetSaveFileNameW(&mut ofn) } else { GetOpenFileNameW(&mut ofn) }
    };
    ok.as_bool().then(|| from_wide(&file))
}

fn pref_label(p: Pref, env: &GpuEnv) -> String {
    match p {
        Pref::Auto => "Automático".into(),
        Pref::PowerSaving if !env.is_single_gpu() => {
            env.power_saving.and_then(|i| env.adapters.get(i)).map(|a| a.short_name.clone()).unwrap_or("Economia".into())
        }
        Pref::HighPerformance if !env.is_single_gpu() => {
            env.high_perf.and_then(|i| env.adapters.get(i)).map(|a| a.short_name.clone()).unwrap_or("Alto desempenho".into())
        }
        Pref::PowerSaving => "Economia".into(),
        Pref::HighPerformance => "Alto desempenho".into(),
    }
}

fn engine_label(t: &str) -> String {
    let l = t.to_lowercase();
    if l == "3d" {
        "3D".into()
    } else if l.starts_with("copy") {
        "Cópia".into()
    } else if l.contains("decode") {
        "Decodificação de vídeo".into()
    } else if l.contains("encode") {
        "Codificação de vídeo".into()
    } else if l.contains("codec") {
        "Codec de vídeo".into()
    } else if let Some(n) = t.strip_prefix("Compute") {
        format!("Computação{n}")
    } else {
        t.to_string()
    }
}

fn vram_color(pct: f32) -> u32 {
    if pct >= 97.0 {
        DANGER
    } else if pct >= 90.0 {
        WARN
    } else {
        TEXT
    }
}

impl App {
    fn new(hwnd: HWND) -> Self {
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let scale = dpi as f32 / 96.0;
        let fonts = Fonts::new(scale);
        unsafe {
            let dark = windows::core::BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
            // DWMWA_CAPTION_COLOR (Windows 11): barra de título na cor do cabeçalho.
            let cap = cref(SURFACE);
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(35), &cap as *const _ as _, 4);
            DragAcceptFiles(hwnd, true);
        }
        let edit = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                w!(""),
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(0x80), // ES_AUTOHSCROLL
                0,
                0,
                0,
                0,
                Some(hwnd),
                Some(HMENU(EDIT_ID as *mut _)),
                None,
                None,
            )
            .unwrap_or_default()
        };
        EDIT_HWND.store(edit.0 as isize, Ordering::Relaxed);
        unsafe {
            SendMessageW(edit, WM_SETFONT, Some(WPARAM(fonts.body.0 as usize)), Some(LPARAM(1)));
            let cue = wide("Buscar por nome ou caminho  (Ctrl+F)");
            SendMessageW(edit, 0x1501, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize))); // EM_SETCUEBANNER
        }

        let env = crate::gpu::detect();
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut rect);
        }
        let mut app = Self {
            hwnd,
            edit,
            scale,
            w: rect.right,
            h: rect.bottom,
            fonts,
            buf: None,
            env,
            tab: Tab::Apps,
            filter: Filter::All,
            search: String::new(),
            entries: Vec::new(),
            by_key: HashMap::new(),
            view: Vec::new(),
            icons: HashMap::new(),
            loading: true,
            generation: 0,
            list_scroll: 0,
            mon_scroll: 0,
            max_scroll: 0,
            thumb_travel: 0,
            hits: Vec::new(),
            clip: None,
            hover: None,
            pressed: None,
            drag: None,
            tracking: false,
            sampler: None,
            snap: None,
            hist: HashMap::new(),
            usage: HashMap::new(),
            procs: Vec::new(),
            mon_gpu: 0,
            status: (String::new(), Tone::Info),
        };
        app.layout_edit();
        if std::env::args().any(|a| a == "--monitor") {
            app.set_tab(Tab::Monitor);
        }
        app
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    fn set_dpi(&mut self, dpi: u32) {
        self.scale = dpi.max(96) as f32 / 96.0;
        // Entrega a fonte nova ao campo de busca antes de apagar a antiga.
        let fonts = Fonts::new(self.scale);
        unsafe {
            SendMessageW(self.edit, WM_SETFONT, Some(WPARAM(fonts.body.0 as usize)), Some(LPARAM(1)));
        }
        self.fonts = fonts;
        self.buf = None;
        self.layout_edit();
    }

    fn set_status(&mut self, s: String, tone: Tone) {
        self.status = (s, tone);
        invalidate(self.hwnd);
    }

    fn set_tab(&mut self, t: Tab) {
        self.tab = t;
        self.hover = None;
        unsafe {
            let _ = ShowWindow(self.edit, if t == Tab::Apps { SW_SHOW } else { SW_HIDE });
        }
        invalidate(self.hwnd);
    }

    fn search_box(&self) -> RECT {
        let top = self.px(HEADER_H + 14.0);
        let buttons: f32 = BTN_W.iter().sum::<f32>() + 16.0 + 12.0;
        rc(self.px(PAD), top, self.w - self.px(PAD + buttons), top + self.px(34.0))
    }

    fn layout_edit(&self) {
        let b = self.search_box();
        let eh = self.px(20.0);
        unsafe {
            let _ = MoveWindow(
                self.edit,
                b.left + self.px(34.0),
                b.top + (b.bottom - b.top - eh) / 2,
                (b.right - b.left - self.px(44.0)).max(10),
                eh,
                true,
            );
        }
    }

    // ---------------------------------------------------------------- dados

    fn start_discovery(&mut self) {
        self.loading = true;
        self.generation += 1;
        let generation = self.generation;
        let hwnd = self.hwnd.0 as isize;
        let known: HashSet<String> = self.icons.keys().cloned().collect();
        let size = self.px(ICON);
        let _ = std::thread::Builder::new().name("discovery".into()).spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let prefs = reg::read_all_prefs();
            let apps = discovery::discover_all(&prefs);
            let todo: Vec<(String, String)> = apps
                .iter()
                .filter(|a| a.file_exists && !known.contains(&a.key))
                .map(|a| (a.key.clone(), a.exe_path.clone()))
                .collect();
            post_box(hwnd, WM_DISCOVERED, generation, apps);
            for chunk in todo.chunks(24) {
                let list: Vec<(String, isize)> = chunk.iter().map(|(k, p)| (k.clone(), icons::load(p, size))).collect();
                post_box(hwnd, WM_ICONS, generation, list);
            }
            CoUninitialize();
        });
        invalidate(self.hwnd);
    }

    fn start_sampler(&mut self) {
        let ids = self.env.adapters.iter().map(|a| (a.luid, a.vendor_id, a.device_id)).collect();
        self.sampler = Some(Sampler::start(self.hwnd.0 as isize, WM_SAMPLE, ids));
    }

    fn on_discovered(&mut self, generation: usize, apps: Vec<AppEntry>) {
        if generation != self.generation {
            return;
        }
        // Mantém os que foram arrastados nesta sessão.
        let dropped: Vec<AppEntry> = self.entries.iter().filter(|e| e.source == "Adicionado").cloned().collect();
        self.entries = apps;
        for d in dropped {
            if !self.entries.iter().any(|e| e.key == d.key) {
                self.entries.push(d);
            }
        }
        self.reindex();
        self.forget_hits();
        self.loading = false;
        self.compute_view();
    }

    /// Devolve ícones que não serão usados (geração antiga ou repetidos) para liberar.
    fn on_icons(&mut self, generation: usize, list: Vec<(String, isize)>) -> Vec<(String, isize)> {
        if generation != self.generation {
            return list;
        }
        let mut extra = Vec::new();
        for (k, h) in list {
            if h == 0 {
                continue;
            }
            if self.icons.contains_key(&k) {
                extra.push((k, h));
            } else {
                self.icons.insert(k, h);
            }
        }
        extra
    }

    fn reindex(&mut self) {
        self.by_key = self.entries.iter().enumerate().map(|(i, e)| (e.key.clone(), i)).collect();
    }

    fn on_sample(&mut self) {
        let Some(snap) = self.sampler.as_ref().and_then(|s| s.latest.lock().ok().and_then(|g| g.clone())) else {
            return;
        };
        for g in &snap.gpus {
            let Some(a) = self.env.by_luid(g.luid) else { continue };
            let h = self.hist.entry(g.luid).or_default();
            push(&mut h.util, g.util);
            let pct = if a.vram_bytes > 0 { g.ded_used as f32 * 100.0 / a.vram_bytes as f32 } else { 0.0 };
            push(&mut h.vram, pct);
            for (name, v) in &g.engines {
                match h.engines.iter_mut().find(|(n, _)| n == name) {
                    Some((_, list)) => push(list, *v),
                    None => h.engines.push((name.clone(), vec![*v])),
                }
            }
        }

        let mut usage: HashMap<String, Usage> = HashMap::new();
        for p in &snap.procs {
            let key = if p.key.is_empty() { format!("pid:{}", p.stat.pid) } else { p.key.clone() };
            let u = usage.entry(key.clone()).or_insert_with(|| Usage {
                key,
                path: p.path.clone(),
                luid: p.stat.luid,
                ..Default::default()
            });
            u.util += p.stat.util;
            if p.stat.ded >= u.ded {
                u.luid = p.stat.luid;
            }
            u.ded += p.stat.ded;
            u.shared += p.stat.shared;
            u.count += 1;
        }
        for u in usage.values_mut() {
            u.util = u.util.min(100.0);
        }
        let mut procs: Vec<Usage> = usage.values().cloned().collect();
        procs.sort_by(|a, b| b.ded.cmp(&a.ded).then(b.util.total_cmp(&a.util)));
        self.procs = procs;
        self.usage = usage;
        self.snap = Some(snap);
        if matches!(self.filter, Filter::UsingGpu | Filter::Running) {
            self.compute_view();
        }
    }

    fn is_running(&self, e: &AppEntry) -> bool {
        e.running || self.usage.contains_key(&e.key)
    }

    fn uses_gpu(&self, e: &AppEntry) -> bool {
        self.usage.get(&e.key).is_some_and(|u| u.ded > 0 || u.util >= 0.5)
    }

    fn matches(&self, e: &AppEntry, f: Filter) -> bool {
        match f {
            Filter::All => true,
            Filter::Running => self.is_running(e),
            Filter::UsingGpu => self.uses_gpu(e),
            Filter::Configured => e.pref != Pref::Auto,
            Filter::HighPerf => e.pref == Pref::HighPerformance,
            Filter::PowerSaving => e.pref == Pref::PowerSaving,
            Filter::Auto => e.pref == Pref::Auto,
        }
    }

    fn compute_view(&mut self) {
        let q = self.search.trim().to_lowercase();
        let mut view: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                self.matches(e, self.filter) && (q.is_empty() || e.name.to_lowercase().contains(&q) || e.key.contains(&q))
            })
            .collect();
        if self.filter == Filter::UsingGpu {
            view.sort_by_key(|&i| std::cmp::Reverse(self.usage.get(&self.entries[i].key).map(|u| u.ded).unwrap_or(0)));
        }
        self.view = view;
    }

    fn set_pref(&mut self, idx: usize, pref: Pref) {
        let Some(e) = self.entries.get(idx) else { return };
        if e.pref == pref {
            return;
        }
        let (name, path, running) = (e.name.clone(), e.exe_path.clone(), self.is_running(e));
        if reg::set_pref(&path, pref) {
            self.entries[idx].pref = pref;
            let when = if running {
                "Feche e abra o app de novo para aplicar."
            } else {
                "Vale na próxima vez que ele abrir."
            };
            let label = pref_label(pref, &self.env);
            self.set_status(format!("{name} → {label}. {when}"), Tone::Ok);
            if !matches!(self.filter, Filter::All | Filter::Running | Filter::UsingGpu) {
                self.compute_view();
            }
        } else {
            self.set_status("Não foi possível gravar no registro do Windows.".into(), Tone::Error);
        }
    }

    fn add_dropped(&mut self, results: Vec<Result<AppEntry, String>>) {
        let prefs = reg::read_all_prefs();
        let mut last = None;
        for r in results {
            match r {
                Ok(mut e) => {
                    if let Some(i) = self.by_key.get(&e.key) {
                        last = Some(*i);
                        continue;
                    }
                    if let Some((_, p)) = prefs.get(&e.key) {
                        e.pref = *p;
                    }
                    let h = icons::load(&e.exe_path, self.px(ICON));
                    if h != 0 {
                        if let Some(old) = self.icons.insert(e.key.clone(), h) {
                            icons::destroy(old);
                        }
                    }
                    self.entries.push(e);
                    last = Some(self.entries.len() - 1);
                    self.reindex();
                    self.forget_hits();
                }
                Err(msg) => self.set_status(msg, Tone::Error),
            }
        }
        if let Some(i) = last {
            self.set_tab(Tab::Apps);
            self.filter = Filter::All;
            self.compute_view();
            if let Some(pos) = self.view.iter().position(|&v| v == i) {
                self.list_scroll = pos as i32 * self.px(ROW_H);
            }
            let name = self.entries[i].name.clone();
            self.set_status(format!("{name} está na lista. Escolha a GPU dele."), Tone::Ok);
        }
    }

    // ---------------------------------------------------------------- mouse

    /// Registra uma área clicável, cortada pela faixa visível da lista (clip).
    fn add_hit(&mut self, mut r: RECT, h: Hit) {
        if let Some((top, bottom)) = self.clip {
            r.top = r.top.max(top);
            r.bottom = r.bottom.min(bottom);
        }
        if r.top < r.bottom {
            self.hits.push((r, h));
        }
    }

    /// Os índices das áreas antigas deixam de valer quando a lista muda.
    fn forget_hits(&mut self) {
        self.hits.clear();
        self.hover = None;
        self.pressed = None;
    }

    fn hit_at(&self, x: i32, y: i32) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| contains(r, x, y)).map(|(_, h)| *h)
    }

    fn scroll_mut(&mut self) -> &mut i32 {
        if self.tab == Tab::Apps { &mut self.list_scroll } else { &mut self.mon_scroll }
    }

    fn scroll_by(&mut self, d: i32) {
        let max = self.max_scroll;
        let s = self.scroll_mut();
        *s = (*s + d).clamp(0, max.max(0));
    }

    fn on_mouse_move(&mut self, x: i32, y: i32) -> bool {
        if let Some((start_y, start_scroll)) = self.drag {
            if self.thumb_travel > 0 {
                let v = start_scroll + ((y - start_y) as i64 * self.max_scroll as i64 / self.thumb_travel as i64) as i32;
                let max = self.max_scroll;
                *self.scroll_mut() = v.clamp(0, max);
                invalidate(self.hwnd);
            }
            return false;
        }
        let h = self.hit_at(x, y);
        if h != self.hover {
            self.hover = h;
            invalidate(self.hwnd);
        }
        let need_track = !self.tracking;
        self.tracking = true;
        need_track
    }

    fn on_down(&mut self, x: i32, y: i32) -> bool {
        let h = self.hit_at(x, y);
        self.pressed = h;
        if h == Some(Hit::Thumb) {
            self.drag = Some((y, if self.tab == Tab::Apps { self.list_scroll } else { self.mon_scroll }));
            return true;
        }
        false
    }

    fn on_up(&mut self, x: i32, y: i32) -> (bool, Option<Deferred>) {
        if self.drag.take().is_some() {
            return (true, None);
        }
        let pressed = self.pressed.take();
        let h = self.hit_at(x, y);
        if pressed.is_none() || pressed != h {
            return (false, None);
        }
        let mut deferred = None;
        match h.unwrap() {
            Hit::Tab(t) => self.set_tab(t),
            Hit::Filter(f) => {
                self.filter = f;
                self.list_scroll = 0;
                self.compute_view();
            }
            Hit::Seg(i, p) => self.set_pref(i, p),
            Hit::Refresh => {
                self.start_discovery();
                self.set_status("Procurando aplicativos de novo…".into(), Tone::Info);
            }
            Hit::Export => deferred = Some(Deferred::Export),
            Hit::Import => deferred = Some(Deferred::Import),
            Hit::Banner => self.set_tab(Tab::Monitor),
            Hit::GpuSel(i) => {
                self.mon_gpu = i;
                self.mon_scroll = 0;
            }
            Hit::Row(_) | Hit::Thumb => {}
        }
        invalidate(self.hwnd);
        (false, deferred)
    }

    // ---------------------------------------------------------------- desenho

    fn paint(&mut self, hdc: HDC) {
        let (w, h) = (self.w.max(1), self.h.max(1));
        if self.buf.as_ref().is_none_or(|b| b.w != w || b.h != h) {
            self.buf = Some(BackBuffer::new(hdc, w, h));
        }
        let dc = self.buf.as_ref().unwrap().dc;
        let p = Painter { dc, scale: self.scale };
        self.hits.clear();

        p.fill(rc(0, 0, w, h), BG);
        match self.tab {
            Tab::Apps => self.paint_apps(&p),
            Tab::Monitor => self.paint_monitor(&p),
        }
        self.paint_header(&p);
        self.paint_footer(&p);

        unsafe {
            let _ = BitBlt(hdc, 0, 0, w, h, Some(dc), 0, 0, SRCCOPY);
        }
    }

    fn is_hover(&self, h: Hit) -> bool {
        self.hover == Some(h)
    }

    fn gpu_vram_pct(&self, luid: i64) -> Option<f32> {
        let a = self.env.by_luid(luid)?;
        let g = self.snap.as_ref()?.gpus.iter().find(|g| g.luid == luid)?;
        (a.vram_bytes > 0).then(|| g.ded_used as f32 * 100.0 / a.vram_bytes as f32)
    }

    fn paint_header(&mut self, p: &Painter) {
        let hh = p.s(HEADER_H);
        let pad = p.s(PAD);
        p.fill(rc(0, 0, self.w, hh), SURFACE);
        p.hline(0, self.w, hh - 1, BORDER);

        let x = p.text_at("GPU Picker", pad, 0, hh, self.fonts.title, TEXT) + p.s(24.0);
        let mut tx = x;
        for (t, label) in [(Tab::Apps, "Aplicativos"), (Tab::Monitor, "Monitor")] {
            let tw = p.text_w(label, self.fonts.tab) + p.s(28.0);
            let r = rc(tx, (hh - p.s(30.0)) / 2, tx + tw, (hh + p.s(30.0)) / 2);
            let active = self.tab == t;
            if active {
                p.rrect(r, 7.0, Some(HOVER), Some(BORDER_STRONG));
            } else if self.is_hover(Hit::Tab(t)) {
                p.rrect(r, 7.0, Some(HOVER), None);
            }
            p.text(label, r, self.fonts.tab, if active { TEXT } else { TEXT2 }, CENTER);
            self.hits.push((r, Hit::Tab(t)));
            tx += tw + p.s(6.0);
        }

        // Resumo à direita: "RX 7600  2% · 1,4/7,9 GB · 35 °C"
        let mut right = self.w - pad;
        for a in self.env.adapters.iter().rev() {
            let g = self.snap.as_ref().and_then(|s| s.gpus.iter().find(|g| g.luid == a.luid));
            let temp = self.snap.as_ref().and_then(|s| s.sensors.get(&a.luid)).and_then(|s| s.temp_edge_c);
            let mut parts: Vec<(String, HFONT, u32)> = vec![(a.short_name.clone(), self.fonts.body_bold, TEXT)];
            if let Some(g) = g {
                let pct = self.gpu_vram_pct(a.luid).unwrap_or(0.0);
                parts.push((format!("   {:.0}%", g.util), self.fonts.body, TEXT2));
                parts.push(("  ·  ".into(), self.fonts.body, MUTED));
                parts.push((
                    format!("{}/{} GB", fmt_gb(g.ded_used), fmt_gb(a.vram_bytes)),
                    self.fonts.body,
                    if vram_color(pct) == TEXT { TEXT2 } else { vram_color(pct) },
                ));
                if let Some(t) = temp {
                    parts.push(("  ·  ".into(), self.fonts.body, MUTED));
                    parts.push((format!("{t} °C"), self.fonts.body, TEXT2));
                }
            }
            let total: i32 = parts.iter().map(|(s, f, _)| p.text_w(s, *f)).sum();
            let mut x = right - total;
            if x < tx + p.s(20.0) {
                break;
            }
            for (s, f, c) in &parts {
                x = p.text_at(s, x, 0, hh, *f, *c);
            }
            right -= total + p.s(28.0);
        }
    }

    fn paint_footer(&self, p: &Painter) {
        let fh = p.s(FOOTER_H);
        let top = self.h - fh;
        p.fill(rc(0, top, self.w, self.h), SURFACE);
        p.hline(0, self.w, top, BORDER);
        let pad = p.s(PAD);
        let right_text = match self.tab {
            Tab::Apps => {
                let configured = self.entries.iter().filter(|e| e.pref != Pref::Auto).count();
                format!("{} aplicativos · {} configurados", self.entries.len(), configured)
            }
            Tab::Monitor => "Atualiza a cada 1 s · pausa quando minimizado".into(),
        };
        let rw = p.text_w(&right_text, self.fonts.small);
        p.text(&right_text, rc(self.w - pad - rw, top, self.w - pad, self.h), self.fonts.small, MUTED, RIGHT);
        let (msg, tone) = &self.status;
        let color = match tone {
            Tone::Info => TEXT2,
            Tone::Ok => PS,
            Tone::Error => DANGER,
        };
        let msg = if msg.is_empty() {
            "Arraste um .exe ou atalho para a janela para incluir um programa que não apareceu."
        } else {
            msg.as_str()
        };
        p.text(msg, rc(pad, top, self.w - pad * 2 - rw, self.h), self.fonts.small, if self.status.0.is_empty() { MUTED } else { color }, LEFT);
    }

    fn button(&mut self, p: &Painter, r: RECT, glyph: &str, label: &str, hit: Hit) {
        let hover = self.is_hover(hit);
        p.rrect(r, 7.0, Some(if hover { HOVER } else { SURFACE }), Some(if hover { BORDER_STRONG } else { BORDER }));
        let gw = p.text_w(glyph, self.fonts.icons);
        let lw = p.text_w(label, self.fonts.body);
        let gap = p.s(8.0);
        let x = r.left + ((r.right - r.left) - gw - gap - lw) / 2;
        p.text_at(glyph, x, r.top, r.bottom, self.fonts.icons, TEXT2);
        p.text_at(label, x + gw + gap, r.top, r.bottom, self.fonts.body, TEXT);
        self.hits.push((r, hit));
    }

    fn vram_alert(&self) -> Option<(String, f32)> {
        self.env
            .adapters
            .iter()
            .filter_map(|a| self.gpu_vram_pct(a.luid).map(|p| (a.short_name.clone(), p)))
            .find(|(_, p)| *p >= 90.0)
    }

    fn paint_apps(&mut self, p: &Painter) {
        let pad = p.s(PAD);
        let sb = self.search_box();
        p.rrect(sb, 8.0, Some(SURFACE), Some(BORDER_STRONG));
        p.text("\u{E721}", rc(sb.left + p.s(10.0), sb.top, sb.left + p.s(30.0), sb.bottom), self.fonts.icons, MUTED, LEFT);

        let mut bx = sb.right + p.s(12.0);
        let items = [("\u{E72C}", "Atualizar", Hit::Refresh), ("\u{E74E}", "Exportar", Hit::Export), ("\u{E8E5}", "Importar", Hit::Import)];
        for (i, (g, l, hit)) in items.into_iter().enumerate() {
            let bw = p.s(BTN_W[i]);
            self.button(p, rc(bx, sb.top, bx + bw, sb.bottom), g, l, hit);
            bx += bw + p.s(8.0);
        }

        // Filtros
        let cy = sb.bottom + p.s(12.0);
        let ch = p.s(28.0);
        let mut cx = pad;
        let filters = [
            (Filter::All, "Todos".to_string()),
            (Filter::Running, "Em execução".into()),
            (Filter::UsingGpu, "Usando GPU".into()),
            (Filter::Configured, "Configurados".into()),
            (Filter::HighPerf, pref_label(Pref::HighPerformance, &self.env)),
            (Filter::PowerSaving, pref_label(Pref::PowerSaving, &self.env)),
            (Filter::Auto, "Automático".into()),
        ];
        for (f, label) in filters {
            let count = self.entries.iter().filter(|e| self.matches(e, f)).count();
            let count_s = count.to_string();
            let lw = p.text_w(&label, self.fonts.body);
            let nw = p.text_w(&count_s, self.fonts.small);
            let r = rc(cx, cy, cx + lw + nw + p.s(30.0), cy + ch);
            let active = self.filter == f;
            if active {
                p.rrect(r, 14.0, Some(HP_BG), Some(HP_BORDER));
            } else {
                p.rrect(r, 14.0, Some(if self.is_hover(Hit::Filter(f)) { HOVER } else { BG }), Some(BORDER));
            }
            let x = p.text_at(&label, r.left + p.s(12.0), r.top, r.bottom, self.fonts.body, if active { HP } else { TEXT2 });
            p.text_at(&count_s, x + p.s(6.0), r.top, r.bottom, self.fonts.small, if active { HP } else { MUTED });
            self.hits.push((r, Hit::Filter(f)));
            cx = r.right + p.s(6.0);
        }
        if self.env.is_single_gpu() {
            let note = "1 GPU detectada: as escolhas ficam salvas para quando a 2ª placa entrar";
            let nw = p.text_w(note, self.fonts.small);
            if self.w - pad - nw > cx + p.s(16.0) {
                p.text(note, rc(self.w - pad - nw, cy, self.w - pad, cy + ch), self.fonts.small, MUTED, RIGHT);
            }
        }

        let mut top = cy + ch + p.s(14.0);
        if let Some((gpu, pct)) = self.vram_alert() {
            let r = rc(pad, top, self.w - pad, top + p.s(34.0));
            let hover = self.is_hover(Hit::Banner);
            p.rrect(r, 8.0, Some(if hover { blend(WARN, WARN_BG, 0.08) } else { WARN_BG }), Some(WARN_BORDER));
            p.text("\u{E7BA}", rc(r.left + p.s(12.0), r.top, r.left + p.s(32.0), r.bottom), self.fonts.icons, WARN, LEFT);
            let msg = format!("VRAM da {gpu} em {pct:.0}%: jogos podem travar. Clique para ver quem está usando.");
            p.text(&msg, rc(r.left + p.s(38.0), r.top, r.right - p.s(12.0), r.bottom), self.fonts.body, WARN, LEFT);
            self.hits.push((r, Hit::Banner));
            top = r.bottom + p.s(10.0);
        }
        p.hline(0, self.w, top - 1, BORDER);

        let bottom = self.h - p.s(FOOTER_H);
        let row_h = p.s(ROW_H);
        let view_h = bottom - top;
        let content = self.view.len() as i32 * row_h;
        self.max_scroll = (content - view_h).max(0);
        self.list_scroll = self.list_scroll.clamp(0, self.max_scroll);

        if self.view.is_empty() {
            let msg = if self.loading {
                "Procurando aplicativos…"
            } else if !self.search.trim().is_empty() {
                "Nenhum aplicativo com esse nome. Arraste o .exe para a janela para incluir."
            } else {
                "Nenhum aplicativo neste filtro."
            };
            p.text(msg, rc(0, top, self.w, bottom), self.fonts.body, TEXT2, CENTER);
            return;
        }

        unsafe {
            IntersectClipRect(p.dc, 0, top, self.w, bottom);
        }
        self.clip = Some((top, bottom));
        let first = (self.list_scroll / row_h).max(0) as usize;
        let mut i = first;
        while i < self.view.len() {
            let y = top + i as i32 * row_h - self.list_scroll;
            if y >= bottom {
                break;
            }
            let idx = self.view[i];
            self.paint_row(p, idx, y, row_h);
            i += 1;
        }
        self.clip = None;
        unsafe {
            SelectClipRgn(p.dc, None);
        }
        self.paint_scrollbar(p, top, bottom, content);
    }

    fn paint_row(&mut self, p: &Painter, idx: usize, y: i32, row_h: i32) {
        let pad = p.s(PAD);
        let e = self.entries[idx].clone();
        let row = rc(0, y, self.w - p.s(12.0), y + row_h);
        let hovered = matches!(self.hover, Some(Hit::Row(i)) | Some(Hit::Seg(i, _)) if i == idx);
        if hovered {
            p.fill(row, HOVER);
        }
        p.hline(pad, self.w - pad, y + row_h - 1, BORDER);
        self.add_hit(row, Hit::Row(idx));

        // Ícone
        let isz = p.s(ICON);
        let iy = y + (row_h - isz) / 2;
        match self.icons.get(&e.key) {
            Some(&h) => p.icon(h, pad, iy, isz),
            None => {
                let r = rc(pad, iy, pad + isz, iy + isz);
                p.rrect(r, 6.0, Some(SURFACE), Some(BORDER));
                p.text("\u{ECAA}", r, self.fonts.icons_small, MUTED, CENTER);
            }
        }

        // Controle segmentado (direita)
        let labels: Vec<(Pref, String)> = [Pref::Auto, Pref::PowerSaving, Pref::HighPerformance]
            .into_iter()
            .map(|pr| (pr, pref_label(pr, &self.env)))
            .collect();
        let widths: Vec<i32> = labels.iter().map(|(_, l)| p.text_w(l, self.fonts.body) + p.s(24.0)).collect();
        let total: i32 = widths.iter().sum::<i32>() + p.s(2.0) * 4;
        let sh = p.s(32.0);
        let seg = rc(self.w - pad - p.s(8.0) - total, y + (row_h - sh) / 2, self.w - pad - p.s(8.0), y + (row_h + sh) / 2);
        p.rrect(seg, 8.0, Some(SURFACE), Some(BORDER));
        let mut sx = seg.left + p.s(2.0);
        for ((pr, label), bw) in labels.iter().zip(&widths) {
            let r = rc(sx, seg.top + p.s(2.0), sx + bw, seg.bottom - p.s(2.0));
            let active = e.pref == *pr;
            let hover = self.is_hover(Hit::Seg(idx, *pr));
            let (bg, border, fg) = match (active, pr) {
                (true, Pref::Auto) => (HOVER, BORDER_STRONG, TEXT),
                (true, Pref::PowerSaving) => (PS_BG, PS_BORDER, PS),
                (true, Pref::HighPerformance) => (HP_BG, HP_BORDER, HP),
                (false, _) if hover => (HOVER, HOVER, TEXT),
                _ => (SURFACE, SURFACE, TEXT2),
            };
            if active || hover {
                p.rrect(r, 6.0, Some(bg), Some(border));
            }
            p.text(label, r, self.fonts.body, fg, CENTER);
            self.add_hit(r, Hit::Seg(idx, *pr));
            sx += bw + p.s(2.0);
        }

        // Uso de GPU do app (à esquerda do controle)
        let uw = p.s(200.0);
        let ux2 = seg.left - p.s(16.0);
        let ux1 = ux2 - uw;
        if let Some(u) = self.usage.get(&e.key) {
            let line1 = format!("VRAM {}  ·  GPU {:.0}%", fmt_bytes(u.ded), u.util);
            p.text(&line1, rc(ux1, y + p.s(10.0), ux2, y + p.s(29.0)), self.fonts.small, TEXT2, RIGHT);
            if let Some(a) = self.env.by_luid(u.luid) {
                let expected = self.env.expected_luid(e.pref);
                let (msg, color) = match expected {
                    Some(l) if l != u.luid => (format!("Rodando na {} · reabra o app", a.short_name), WARN),
                    _ => (format!("Rodando na {}", a.short_name), MUTED),
                };
                p.text(&msg, rc(ux1, y + p.s(29.0), ux2, y + p.s(48.0)), self.fonts.small, color, RIGHT);
            }
        }

        // Nome, selos e caminho
        let tx = pad + isz + p.s(12.0);
        let max_x = ux1 - p.s(12.0);
        let name_w = p.text_w(&e.name, self.fonts.name).min(max_x - tx);
        p.text(&e.name, rc(tx, y + p.s(9.0), tx + name_w, y + p.s(31.0)), self.fonts.name, TEXT, LEFT);
        let mut bx = tx + name_w + p.s(10.0);
        if self.is_running(&e) && bx < max_x {
            let dot = p.s(6.0);
            let cy = y + p.s(20.0);
            p.rrect(rc(bx, cy - dot / 2, bx + dot, cy + dot / 2), 3.0, Some(PS), None);
            bx = p.text_at("Em execução", bx + dot + p.s(5.0), y + p.s(9.0), y + p.s(31.0), self.fonts.small_bold, PS) + p.s(10.0);
        }
        if !e.file_exists && bx < max_x {
            p.text_at("Arquivo não encontrado", bx, y + p.s(9.0), y + p.s(31.0), self.fonts.small_bold, DANGER);
        }
        p.text(&e.exe_path, rc(tx, y + p.s(31.0), max_x, y + p.s(49.0)), self.fonts.mono, MUTED, PATH);
    }

    fn paint_scrollbar(&mut self, p: &Painter, top: i32, bottom: i32, content: i32) {
        if self.max_scroll <= 0 {
            self.thumb_travel = 0;
            return;
        }
        let track = rc(self.w - p.s(10.0), top + p.s(4.0), self.w - p.s(4.0), bottom - p.s(4.0));
        let th = track.bottom - track.top;
        let thumb_h = ((th as i64 * (bottom - top) as i64 / content.max(1) as i64) as i32).max(p.s(32.0)).min(th);
        self.thumb_travel = th - thumb_h;
        let scroll = if self.tab == Tab::Apps { self.list_scroll } else { self.mon_scroll };
        let ty = track.top + (self.thumb_travel as i64 * scroll as i64 / self.max_scroll as i64) as i32;
        let r = rc(track.left, ty, track.right, ty + thumb_h);
        let active = self.is_hover(Hit::Thumb) || self.drag.is_some();
        p.rrect(r, 3.0, Some(if active { MUTED } else { BORDER_STRONG }), None);
        self.hits.push((rc(track.left - p.s(4.0), ty, self.w, ty + thumb_h), Hit::Thumb));
    }

    // ---------------------------------------------------------------- monitor

    fn card(&self, p: &Painter, r: RECT, title: &str, value: &str, value_color: u32, sub: &str) -> RECT {
        p.rrect(r, 10.0, Some(SURFACE), Some(BORDER));
        let ix = r.left + p.s(16.0);
        let ir = r.right - p.s(16.0);
        p.text(title, rc(ix, r.top + p.s(12.0), ir, r.top + p.s(32.0)), self.fonts.body_bold, TEXT2, LEFT);
        p.text(value, rc(ix, r.top + p.s(8.0), ir, r.top + p.s(38.0)), self.fonts.value, value_color, RIGHT);
        if !sub.is_empty() {
            p.text(sub, rc(ix, r.top + p.s(34.0), ir, r.top + p.s(52.0)), self.fonts.small, MUTED, LEFT);
        }
        rc(ix, r.top + p.s(if sub.is_empty() { 44.0 } else { 58.0 }), ir, r.bottom - p.s(14.0))
    }

    fn paint_monitor(&mut self, p: &Painter) {
        let top = p.s(HEADER_H);
        let bottom = self.h - p.s(FOOTER_H);
        let pad = p.s(PAD);
        let x0 = pad;
        let x1 = self.w - pad - p.s(8.0);
        let gap = p.s(12.0);
        unsafe {
            IntersectClipRect(p.dc, 0, top, self.w, bottom);
        }
        let mut y = top + p.s(18.0) - self.mon_scroll;
        self.clip = Some((top, bottom));

        if self.env.adapters.is_empty() {
            p.text("Nenhuma GPU detectada pelo DXGI.", rc(0, top, self.w, bottom), self.fonts.body, TEXT2, CENTER);
            self.clip = None;
            unsafe {
                SelectClipRgn(p.dc, None);
            }
            return;
        }
        self.mon_gpu = self.mon_gpu.min(self.env.adapters.len() - 1);
        let a = self.env.adapters[self.mon_gpu].clone();

        // Seletor de placa (só com 2+ GPUs)
        if self.env.adapters.len() > 1 {
            let mut cx = x0;
            for (i, ad) in self.env.adapters.clone().iter().enumerate() {
                let tw = p.text_w(&ad.short_name, self.fonts.body) + p.s(28.0);
                let r = rc(cx, y, cx + tw, y + p.s(28.0));
                let active = i == self.mon_gpu;
                p.rrect(
                    r,
                    14.0,
                    Some(if active { HP_BG } else if self.is_hover(Hit::GpuSel(i)) { HOVER } else { BG }),
                    Some(if active { HP_BORDER } else { BORDER }),
                );
                p.text(&ad.short_name, r, self.fonts.body, if active { HP } else { TEXT2 }, CENTER);
                self.add_hit(r, Hit::GpuSel(i));
                cx = r.right + p.s(6.0);
            }
            y += p.s(40.0);
        }

        let tw = p.text_w(&a.name, self.fonts.title);
        p.text(&a.name, rc(x0, y, x0 + tw + 2, y + p.s(26.0)), self.fonts.title, TEXT, LEFT);
        p.text(
            &format!("{} GB de VRAM dedicada", fmt_gb(a.vram_bytes)),
            rc(x0 + tw + p.s(14.0), y, x1, y + p.s(26.0)),
            self.fonts.body,
            MUTED,
            LEFT,
        );
        y += p.s(38.0);

        let stat = self.snap.as_ref().and_then(|s| s.gpus.iter().find(|g| g.luid == a.luid)).cloned();
        let empty = Hist::default();
        let hist = self.hist.get(&a.luid).unwrap_or(&empty);

        // Utilização e memória (gráficos grandes)
        let cw = (x1 - x0 - gap) / 2;
        let ch = p.s(220.0);
        let util = stat.as_ref().map(|s| s.util).unwrap_or(0.0);
        let r = rc(x0, y, x0 + cw, y + ch);
        let plot = self.card(p, r, "Utilização", &format!("{util:.0}%"), TEXT, "Engine mais carregada, últimos 60 s");
        p.chart(plot, &hist.util, 100.0, HISTORY, HP);

        let ded = stat.as_ref().map(|s| s.ded_used).unwrap_or(0);
        let shared = stat.as_ref().map(|s| s.shared_used).unwrap_or(0);
        let pct = if a.vram_bytes > 0 { ded as f32 * 100.0 / a.vram_bytes as f32 } else { 0.0 };
        let r = rc(x0 + cw + gap, y, x1, y + ch);
        let plot = self.card(
            p,
            r,
            "Memória dedicada",
            &format!("{}/{} GB", fmt_gb(ded), fmt_gb(a.vram_bytes)),
            vram_color(pct),
            &format!("{pct:.0}% em uso · compartilhada: {}", fmt_bytes(shared)),
        );
        p.chart(plot, &hist.vram, 100.0, HISTORY, if pct >= 90.0 { WARN } else { PS });
        y += ch + gap;

        // Engines (como no Gerenciador de Tarefas)
        let engines: Vec<(String, f32)> = stat.as_ref().map(|s| s.engines.iter().take(4).cloned().collect()).unwrap_or_default();
        if !engines.is_empty() {
            let n = engines.len() as i32;
            let ew = (x1 - x0 - gap * (n - 1)) / n;
            let eh = p.s(124.0);
            for (i, (name, v)) in engines.iter().enumerate() {
                let ex = x0 + i as i32 * (ew + gap);
                let r = rc(ex, y, if i as i32 == n - 1 { x1 } else { ex + ew }, y + eh);
                let plot = self.card(p, r, &engine_label(name), &format!("{v:.0}%"), TEXT, "");
                let data = hist.engines.iter().find(|(n, _)| n == name).map(|(_, d)| d.as_slice()).unwrap_or(&[]);
                p.chart(plot, data, 100.0, HISTORY, HP);
            }
            y += eh + p.s(26.0);
        }

        // Sensores
        p.text("SENSORES", rc(x0, y, x1, y + p.s(18.0)), self.fonts.small_bold, MUTED, LEFT);
        y += p.s(26.0);
        let sensors = self.snap.as_ref().and_then(|s| s.sensors.get(&a.luid)).cloned();
        match sensors {
            Some(s) => {
                let dash = || "—".to_string();
                let num = |v: Option<i32>| v.map(|v| fmt_int(v as i64)).unwrap_or_else(dash);
                let temp_color = |v: Option<i32>| match v {
                    Some(t) if t >= 95 => DANGER,
                    Some(t) if t >= 85 => WARN,
                    _ => TEXT,
                };
                let fan_extra = match (s.fan_rpm, s.fan_pct) {
                    (Some(0), _) => "parada (modo silencioso)".to_string(),
                    (_, Some(p)) => format!("{p}% da rotação máxima"),
                    _ => String::new(),
                };
                let cards: Vec<(&str, String, &str, String, u32)> = vec![
                    (
                        "Clock da GPU",
                        num(s.gfx_clock_mhz),
                        "MHz",
                        s.gfx_clock_max_mhz.map(|m| format!("limite {} MHz", fmt_int(m as i64))).unwrap_or_default(),
                        TEXT,
                    ),
                    ("Clock da VRAM", num(s.mem_clock_mhz), "MHz", String::new(), TEXT),
                    ("Voltagem", num(s.gfx_voltage_mv), "mV", String::new(), TEXT),
                    ("Potência da placa", num(s.board_power_w), "W", String::new(), TEXT),
                    ("Ventoinha", num(s.fan_rpm), "RPM", fan_extra, TEXT),
                    (
                        "Temperatura",
                        num(s.temp_edge_c),
                        "°C",
                        s.temp_hotspot_c.map(|h| format!("hotspot {h} °C")).unwrap_or_default(),
                        temp_color(s.temp_hotspot_c.or(s.temp_edge_c)),
                    ),
                    ("Temperatura da VRAM", num(s.temp_mem_c), "°C", String::new(), temp_color(s.temp_mem_c)),
                    ("Memória compartilhada", fmt_bytes(shared).replace(" MB", "").replace(" GB", ""), if shared >= 1000 * 1024 * 1024 { "GB" } else { "MB" }, "RAM usada pela GPU".into(), TEXT),
                ];
                let cols = 4;
                let sw = (x1 - x0 - gap * (cols - 1)) / cols;
                let sh = p.s(84.0);
                for (i, (label, value, unit, extra, color)) in cards.iter().enumerate() {
                    let col = i as i32 % cols;
                    let row = i as i32 / cols;
                    let cx = x0 + col * (sw + gap);
                    let cy = y + row * (sh + gap);
                    let r = rc(cx, cy, if col == cols - 1 { x1 } else { cx + sw }, cy + sh);
                    p.rrect(r, 10.0, Some(SURFACE), Some(BORDER));
                    let ix = r.left + p.s(16.0);
                    p.text(label, rc(ix, r.top + p.s(12.0), r.right - p.s(12.0), r.top + p.s(30.0)), self.fonts.body, TEXT2, LEFT);
                    let vx = p.text_at(value, ix, r.top + p.s(32.0), r.top + p.s(62.0), self.fonts.value, *color);
                    p.text_at(unit, vx + p.s(5.0), r.top + p.s(38.0), r.top + p.s(60.0), self.fonts.body, TEXT2);
                    if !extra.is_empty() {
                        p.text(extra, rc(ix, r.top + p.s(60.0), r.right - p.s(12.0), r.bottom - p.s(6.0)), self.fonts.small, MUTED, LEFT);
                    }
                }
                let rows = (cards.len() as i32 + cols - 1) / cols;
                y += rows * (sh + gap) + p.s(14.0);
            }
            None => {
                let r = rc(x0, y, x1, y + p.s(56.0));
                p.rrect(r, 10.0, Some(SURFACE), Some(BORDER));
                let msg = if a.vendor_id == 0x1002 {
                    "Lendo sensores do driver da AMD…"
                } else {
                    "Clock, temperatura, voltagem e ventoinha por enquanto só aparecem em placas AMD."
                };
                p.text(msg, rc(r.left + p.s(16.0), r.top, r.right - p.s(16.0), r.bottom), self.fonts.body, TEXT2, LEFT);
                y += p.s(56.0) + p.s(26.0);
            }
        }

        // Processos
        p.text("PROCESSOS USANDO A GPU", rc(x0, y, x1, y + p.s(18.0)), self.fonts.small_bold, MUTED, LEFT);
        y += p.s(26.0);
        let rows: Vec<Usage> = self
            .procs
            .iter()
            .filter(|u| u.luid == a.luid || self.env.adapters.len() == 1)
            .take(40)
            .cloned()
            .collect();
        let rh = p.s(32.0);
        let table = rc(x0, y, x1, y + rh * (rows.len() as i32 + 1) + p.s(4.0));
        p.rrect(table, 10.0, Some(SURFACE), Some(BORDER));
        let col_gpu = x1 - p.s(380.0);
        let col_ded = x1 - p.s(300.0);
        let col_sh = x1 - p.s(170.0);
        let cols = [
            (col_gpu, col_ded - p.s(16.0), "GPU"),
            (col_ded, col_sh - p.s(16.0), "VRAM dedicada"),
            (col_sh, x1 - p.s(16.0), "Compartilhada"),
        ];
        let hy = y + p.s(2.0);
        p.text("Aplicativo", rc(x0 + p.s(16.0), hy, col_gpu, hy + rh), self.fonts.small_bold, TEXT2, LEFT);
        for (l, r, t) in cols {
            p.text(t, rc(l, hy, r, hy + rh), self.fonts.small_bold, TEXT2, RIGHT);
        }
        let mut ry = hy + rh;
        for u in &rows {
            p.hline(x0 + p.s(12.0), x1 - p.s(12.0), ry, BORDER);
            let isz = p.s(18.0);
            let ix = x0 + p.s(16.0);
            match self.icons.get(&u.key) {
                Some(&h) => p.icon(h, ix, ry + (rh - isz) / 2, isz),
                None => p.text("\u{ECAA}", rc(ix, ry, ix + isz, ry + rh), self.fonts.icons_small, MUTED, CENTER),
            }
            let mut name = match self.by_key.get(&u.key) {
                Some(&i) => self.entries[i].name.clone(),
                None if u.path.is_empty() => format!("Processo protegido ({})", u.key.trim_start_matches("pid:")),
                None => file_stem(&u.path),
            };
            if u.count > 1 {
                name = format!("{name}  ({} processos)", u.count);
            }
            p.text(&name, rc(ix + isz + p.s(10.0), ry, col_gpu - p.s(12.0), ry + rh), self.fonts.body, TEXT, LEFT);
            let vals = [format!("{:.0}%", u.util), fmt_bytes(u.ded), fmt_bytes(u.shared)];
            for ((l, r, _), v) in cols.iter().zip(vals) {
                p.text(&v, rc(*l, ry, *r, ry + rh), self.fonts.body, TEXT2, RIGHT);
            }
            ry += rh;
        }
        if rows.is_empty() {
            p.text("Aguardando a primeira leitura…", rc(x0, ry, x1, ry + rh), self.fonts.body, MUTED, CENTER);
        }
        y = table.bottom + p.s(24.0);
        self.clip = None;

        unsafe {
            SelectClipRgn(p.dc, None);
        }
        let content = y + self.mon_scroll - top;
        self.max_scroll = (content - (bottom - top)).max(0);
        self.mon_scroll = self.mon_scroll.clamp(0, self.max_scroll);
        self.paint_scrollbar(p, top, bottom, content);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.sampler = None; // encerra a thread de coleta
        for (_, h) in self.icons.drain() {
            icons::destroy(h);
        }
    }
}
