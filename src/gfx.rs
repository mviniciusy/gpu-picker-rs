//! Tema escuro e desenho em GDI (CPU): retângulos, texto, linhas, gráficos.
//! Usa DC_BRUSH/DC_PEN para não criar um objeto GDI a cada chamada.

use crate::util::wide;
use windows::Win32::Foundation::{COLORREF, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx, HICON};
use windows::core::PCWSTR;

// Paleta (mesma da versão WPF), em 0xRRGGBB.
pub const BG: u32 = 0x07080B;
pub const SURFACE: u32 = 0x0E1015;
pub const HOVER: u32 = 0x151821;
pub const BORDER: u32 = 0x1E222D;
pub const BORDER_STRONG: u32 = 0x2A3040;
pub const TEXT: u32 = 0xECEFF4;
pub const TEXT2: u32 = 0x8B93A7;
pub const MUTED: u32 = 0x5C6478;
pub const HP: u32 = 0x7C93FF;
pub const HP_BG: u32 = 0x171C2E;
pub const HP_BORDER: u32 = 0x3D4C8A;
pub const PS: u32 = 0x64C5B1;
pub const PS_BG: u32 = 0x10221F;
pub const PS_BORDER: u32 = 0x285B52;
pub const DANGER: u32 = 0xE07A7A;
pub const WARN: u32 = 0xE0B05C;
pub const WARN_BG: u32 = 0x221C10;
pub const WARN_BORDER: u32 = 0x5A4A28;

pub fn cref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

/// Mistura `a` sobre `b` (t = 0..1 de `a`): substitui transparência, que o GDI não tem.
pub fn blend(a: u32, b: u32, t: f32) -> u32 {
    let ch = |c: u32, s: u32| -> u32 {
        let x = ((c >> s) & 0xFF) as f32;
        x as u32
    };
    let mut out = 0;
    for s in [16, 8, 0] {
        let v = ch(a, s) as f32 * t + ch(b, s) as f32 * (1.0 - t);
        out |= (v.round().clamp(0.0, 255.0) as u32) << s;
    }
    out
}

pub fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

pub fn contains(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub struct Fonts {
    pub title: HFONT,
    pub tab: HFONT,
    pub body: HFONT,
    pub body_bold: HFONT,
    pub name: HFONT,
    pub small: HFONT,
    pub small_bold: HFONT,
    pub mono: HFONT,
    pub value: HFONT,
    pub value_big: HFONT,
    pub icons: HFONT,
    pub icons_small: HFONT,
}

fn font(px: f32, weight: i32, face: &str, scale: f32) -> HFONT {
    let f = wide(face);
    unsafe {
        CreateFontW(
            -((px * scale).round() as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            PCWSTR(f.as_ptr()),
        )
    }
}

impl Fonts {
    pub fn new(scale: f32) -> Self {
        const UI: &str = "Segoe UI";
        const ICONS: &str = "Segoe MDL2 Assets";
        Self {
            title: font(15.0, 600, UI, scale),
            tab: font(13.0, 600, UI, scale),
            body: font(12.5, 400, UI, scale),
            body_bold: font(12.5, 600, UI, scale),
            name: font(13.5, 600, UI, scale),
            small: font(11.5, 400, UI, scale),
            small_bold: font(11.5, 600, UI, scale),
            mono: font(11.5, 400, "Consolas", scale),
            value: font(21.0, 350, "Segoe UI Semilight", scale),
            value_big: font(26.0, 300, "Segoe UI Light", scale),
            icons: font(14.0, 400, ICONS, scale),
            icons_small: font(11.0, 400, ICONS, scale),
        }
    }

    fn all(&self) -> [HFONT; 12] {
        [
            self.title,
            self.tab,
            self.body,
            self.body_bold,
            self.name,
            self.small,
            self.small_bold,
            self.mono,
            self.value,
            self.value_big,
            self.icons,
            self.icons_small,
        ]
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in self.all() {
            unsafe {
                let _ = DeleteObject(f.into());
            }
        }
    }
}

/// Alinhamentos usados por `text`.
pub const LEFT: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_LEFT.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0);
pub const RIGHT: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_RIGHT.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0);
pub const CENTER: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_CENTER.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0);
pub const PATH: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_LEFT.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_PATH_ELLIPSIS.0 | DT_NOPREFIX.0);

pub struct Painter {
    pub dc: HDC,
    pub scale: f32,
}

impl Painter {
    /// Converte medida lógica (96 DPI) para pixels.
    pub fn s(&self, v: f32) -> i32 {
        (v * self.scale).round() as i32
    }

    pub fn fill(&self, r: RECT, color: u32) {
        unsafe {
            SetDCBrushColor(self.dc, cref(color));
            FillRect(self.dc, &r, HBRUSH(GetStockObject(DC_BRUSH).0));
        }
    }

    /// Retângulo arredondado com preenchimento e/ou borda opcionais.
    pub fn rrect(&self, r: RECT, radius: f32, fill: Option<u32>, border: Option<u32>) {
        unsafe {
            let brush = match fill {
                Some(c) => {
                    SetDCBrushColor(self.dc, cref(c));
                    GetStockObject(DC_BRUSH)
                }
                None => GetStockObject(NULL_BRUSH),
            };
            let pen = match border {
                Some(c) => {
                    SetDCPenColor(self.dc, cref(c));
                    GetStockObject(DC_PEN)
                }
                None => GetStockObject(NULL_PEN),
            };
            let ob = SelectObject(self.dc, brush);
            let op = SelectObject(self.dc, pen);
            let d = self.s(radius * 2.0);
            // Sem borda, o RoundRect desenha 1px menor: compensa.
            let extra = if border.is_none() { 1 } else { 0 };
            let _ = RoundRect(self.dc, r.left, r.top, r.right + extra, r.bottom + extra, d, d);
            SelectObject(self.dc, ob);
            SelectObject(self.dc, op);
        }
    }

    pub fn hline(&self, x1: i32, x2: i32, y: i32, color: u32) {
        self.fill(rc(x1, y, x2, y + 1), color);
    }

    pub fn text(&self, s: &str, r: RECT, f: HFONT, color: u32, fmt: DRAW_TEXT_FORMAT) {
        if s.is_empty() {
            return;
        }
        let mut w: Vec<u16> = s.encode_utf16().collect();
        let mut r = r;
        unsafe {
            let old = SelectObject(self.dc, f.into());
            SetTextColor(self.dc, cref(color));
            DrawTextW(self.dc, &mut w, &mut r, fmt);
            SelectObject(self.dc, old);
        }
    }

    pub fn text_w(&self, s: &str, f: HFONT) -> i32 {
        if s.is_empty() {
            return 0;
        }
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut size = SIZE::default();
        unsafe {
            let old = SelectObject(self.dc, f.into());
            let _ = GetTextExtentPoint32W(self.dc, &w, &mut size);
            SelectObject(self.dc, old);
        }
        size.cx
    }

    /// Texto a partir de x, centralizado verticalmente em [top, bottom]. Devolve o x final.
    pub fn text_at(&self, s: &str, x: i32, top: i32, bottom: i32, f: HFONT, color: u32) -> i32 {
        let w = self.text_w(s, f);
        self.text(s, rc(x, top, x + w + 2, bottom), f, color, LEFT);
        x + w
    }

    pub fn icon(&self, h: isize, x: i32, y: i32, size: i32) {
        if h == 0 {
            return;
        }
        unsafe {
            let _ = DrawIconEx(self.dc, x, y, HICON(h as *mut _), size, size, 0, None, DI_NORMAL);
        }
    }

    /// Gráfico de linha com área preenchida, no estilo do Gerenciador de Tarefas.
    /// `data` em 0..=max, mais recente no fim; `slots` = largura da janela de tempo.
    pub fn chart(&self, r: RECT, data: &[f32], max: f32, slots: usize, color: u32) {
        let bg = blend(color, SURFACE, 0.04);
        self.fill(r, bg);
        let grid = blend(color, SURFACE, 0.12);
        let h = r.bottom - r.top;
        let w = r.right - r.left;
        for i in 1..4 {
            self.hline(r.left, r.right, r.top + h * i / 4, grid);
        }
        for i in 1..6 {
            let x = r.left + w * i / 6;
            self.fill(rc(x, r.top, x + 1, r.bottom), grid);
        }
        if data.len() >= 2 && max > 0.0 {
            let step = (w - 1) as f32 / (slots.max(2) - 1) as f32;
            let offset = slots.saturating_sub(data.len());
            let pts: Vec<POINT> = data
                .iter()
                .enumerate()
                .map(|(i, v)| POINT {
                    x: r.left + (((offset + i) as f32) * step).round() as i32,
                    y: r.bottom - 1 - ((v / max).clamp(0.0, 1.0) * (h - 2) as f32).round() as i32,
                })
                .collect();
            let mut poly = pts.clone();
            poly.push(POINT { x: pts[pts.len() - 1].x, y: r.bottom });
            poly.push(POINT { x: pts[0].x, y: r.bottom });
            unsafe {
                SetDCBrushColor(self.dc, cref(blend(color, SURFACE, 0.22)));
                let ob = SelectObject(self.dc, GetStockObject(DC_BRUSH));
                let op = SelectObject(self.dc, GetStockObject(NULL_PEN));
                let _ = Polygon(self.dc, &poly);
                let pen = CreatePen(PS_SOLID, self.s(1.4).max(1), cref(color));
                SelectObject(self.dc, pen.into());
                let _ = Polyline(self.dc, &pts);
                SelectObject(self.dc, op);
                SelectObject(self.dc, ob);
                let _ = DeleteObject(pen.into());
            }
        }
        self.rrect(r, 0.0, None, Some(blend(color, SURFACE, 0.35)));
    }
}

/// Buffer fora da tela: desenha tudo nele e copia de uma vez (sem piscar).
pub struct BackBuffer {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pub w: i32,
    pub h: i32,
}

impl BackBuffer {
    pub fn new(screen: HDC, w: i32, h: i32) -> Self {
        unsafe {
            let dc = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w.max(1), h.max(1));
            let old = SelectObject(dc, bmp.into());
            SetBkMode(dc, TRANSPARENT);
            Self { dc, bmp, old, w, h }
        }
    }
}

impl Drop for BackBuffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}
