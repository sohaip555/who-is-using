//! Draws the window in the Windows 11 style (Direct2D + DirectWrite): it follows the system's
//! dark or light mode, lays out right to left, and shows each program's own icon.

use std::cell::OnceCell;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::SHDefExtractIconW;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

use crate::scan::Kind;
use crate::ui::Report;
use crate::util::{file_name, wide};

pub const WIDTH: f32 = 480.0;
const PAD: f32 = 24.0;

pub const ID_ALL: usize = 1;
pub const ID_CANCEL: usize = 2;
pub const ID_HOLDER: usize = 100;

#[derive(Clone, Copy)]
pub struct Col(f32, f32, f32, f32);

fn hex(v: u32) -> Col {
    Col(((v >> 16) & 0xFF) as f32 / 255.0, ((v >> 8) & 0xFF) as f32 / 255.0, (v & 0xFF) as f32 / 255.0, 1.0)
}
fn hexa(v: u32, a: f32) -> Col {
    let c = hex(v);
    Col(c.0, c.1, c.2, a)
}
impl Col {
    fn faded(self, on: bool) -> Col {
        if on { Col(self.0, self.1, self.2, self.3 * 0.45) } else { self }
    }
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0, g: self.1, b: self.2, a: self.3 }
    }
}

/// Windows 11 colours for dark and light mode.
struct Palette {
    bg: Col,
    card: Col,
    card_border: Col,
    text: Col,
    text2: Col,
    text3: Col,
    footer: Col,
    footer_border: Col,
    accent: [Col; 3],
    on_accent: Col,
    button: [Col; 3],
    button_border: Col,
    danger_bg: Col,
    danger: Col,
    success_bg: Col,
    success: Col,
    neutral_bg: Col,
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: hex(0x202020),
            card: hex(0x2B2B2B),
            card_border: hexa(0xFFFFFF, 0.07),
            text: hex(0xFFFFFF),
            text2: hexa(0xFFFFFF, 0.79),
            text3: hexa(0xFFFFFF, 0.55),
            footer: hex(0x1C1C1C),
            footer_border: hexa(0xFFFFFF, 0.06),
            accent: [hex(0x4CC2FF), hex(0x48B1E8), hex(0x42A1D2)],
            on_accent: hex(0x000000),
            button: [hexa(0xFFFFFF, 0.06), hexa(0xFFFFFF, 0.09), hexa(0xFFFFFF, 0.03)],
            button_border: hexa(0xFFFFFF, 0.09),
            danger_bg: hexa(0xFF99A4, 0.14),
            danger: hex(0xFF99A4),
            success_bg: hexa(0x6CCB5F, 0.15),
            success: hex(0x6CCB5F),
            neutral_bg: hexa(0xFFFFFF, 0.08),
        }
    } else {
        Palette {
            bg: hex(0xF3F3F3),
            card: hex(0xFFFFFF),
            card_border: hexa(0x000000, 0.07),
            text: hexa(0x000000, 0.9),
            text2: hexa(0x000000, 0.62),
            text3: hexa(0x000000, 0.45),
            footer: hex(0xEBEBEB),
            footer_border: hexa(0x000000, 0.06),
            accent: [hex(0x005FB8), hex(0x196EBF), hex(0x3183CA)],
            on_accent: hex(0xFFFFFF),
            button: [hex(0xFBFBFB), hex(0xF6F6F6), hex(0xF0F0F0)],
            button_border: hexa(0x000000, 0.12),
            danger_bg: hex(0xFDE7E9),
            danger: hex(0xC42B1C),
            success_bg: hex(0xDFF6DD),
            success: hex(0x0F7B0F),
            neutral_bg: hexa(0x000000, 0.05),
        }
    }
}

pub fn bg_color(dark: bool) -> u32 {
    // As a Windows COLORREF (0x00BBGGRR), for the title bar.
    if dark { 0x0020_2020 } else { 0x00F3_F3F3 }
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Primary,
    Secondary,
}

pub struct Button {
    pub id: usize,
    pub rect: D2D_RECT_F,
}

impl Button {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.rect.left && x <= self.rect.right && y >= self.rect.top && y <= self.rect.bottom
    }
}

pub struct View<'a> {
    pub report: &'a Report,
    pub dark: bool,
    pub hover: Option<usize>,
    pub pressed: Option<usize>,
    pub busy: bool,
    pub test_mode: bool,
}

/// One icon per program: not looked up yet, looked up and missing, or found.
pub type Icons = Vec<Option<Option<ID2D1Bitmap>>>;

thread_local! {
    static D2D: OnceCell<ID2D1Factory> = const { OnceCell::new() };
    static DWRITE: OnceCell<IDWriteFactory> = const { OnceCell::new() };
    static WIC: OnceCell<Option<IWICImagingFactory>> = const { OnceCell::new() };
}

pub fn d2d() -> ID2D1Factory {
    D2D.with(|f| {
        f.get_or_init(|| unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).expect("Direct2D") })
            .clone()
    })
}

fn dwrite() -> IDWriteFactory {
    DWRITE.with(|f| f.get_or_init(|| unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).expect("DirectWrite") }).clone())
}

fn wic() -> Option<IWICImagingFactory> {
    WIC.with(|f| {
        f.get_or_init(|| unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok() })
            .clone()
    })
}

#[derive(Clone, Copy)]
struct Font {
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    /// Right to left (Arabic). Paths are written left to right.
    rtl: bool,
    wrap: bool,
    icon: bool,
    center: bool,
}

const TITLE: Font = Font { size: 20.0, weight: DWRITE_FONT_WEIGHT_SEMI_BOLD, rtl: true, wrap: false, icon: false, center: false };
const BODY: Font = Font { size: 14.0, weight: DWRITE_FONT_WEIGHT_NORMAL, rtl: true, wrap: false, icon: false, center: false };
const STRONG: Font = Font { weight: DWRITE_FONT_WEIGHT_SEMI_BOLD, ..BODY };
const CAPTION: Font = Font { size: 12.0, ..BODY };
const PATH: Font = Font { rtl: false, ..CAPTION };
const WRAPPED: Font = Font { size: 13.0, wrap: true, ..BODY };
const LABEL: Font = Font { center: true, ..STRONG };

fn format(f: Font) -> Option<IDWriteTextFormat> {
    unsafe {
        let dw = dwrite();
        let family = if f.icon { icon_family() } else { w!("Segoe UI") };
        let fmt = dw
            .CreateTextFormat(family, None, f.weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, f.size, w!("ar-LY"))
            .ok()?;
        let _ = fmt.SetReadingDirection(if f.rtl { DWRITE_READING_DIRECTION_RIGHT_TO_LEFT } else { DWRITE_READING_DIRECTION_LEFT_TO_RIGHT });
        // Leading is the right edge for Arabic; paths are pinned to the right edge too.
        let align = if f.center || f.icon {
            DWRITE_TEXT_ALIGNMENT_CENTER
        } else if f.rtl {
            DWRITE_TEXT_ALIGNMENT_LEADING
        } else {
            DWRITE_TEXT_ALIGNMENT_TRAILING
        };
        let _ = fmt.SetTextAlignment(align);
        let _ = fmt.SetParagraphAlignment(if f.wrap { DWRITE_PARAGRAPH_ALIGNMENT_NEAR } else { DWRITE_PARAGRAPH_ALIGNMENT_CENTER });
        if !f.wrap {
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Ok(sign) = dw.CreateEllipsisTrimmingSign(&fmt) {
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                let _ = fmt.SetTrimming(&trim, &sign);
            }
        }
        Some(fmt)
    }
}

/// Windows 11's icon font, or the Windows 10 one (same icons, same codes) where it is missing.
fn icon_family() -> PCWSTR {
    thread_local! {
        static FLUENT: OnceCell<bool> = const { OnceCell::new() };
    }
    let fluent = FLUENT.with(|f| {
        *f.get_or_init(|| unsafe {
            let mut fonts = None;
            if dwrite().GetSystemFontCollection(&mut fonts, false).is_err() {
                return false;
            }
            let Some(fonts) = fonts else { return false };
            let mut index = 0u32;
            let mut found = BOOL(0);
            fonts.FindFamilyName(w!("Segoe Fluent Icons"), &mut index, &mut found).is_ok() && found.as_bool()
        })
    });
    if fluent { w!("Segoe Fluent Icons") } else { w!("Segoe MDL2 Assets") }
}

/// Height of wrapped text in a box `width` wide.
fn measure(text: &str, f: Font, width: f32) -> f32 {
    unsafe {
        let Some(fmt) = format(f) else { return f.size * 1.4 };
        let t: Vec<u16> = text.encode_utf16().collect();
        let Ok(layout) = dwrite().CreateTextLayout(&t, &fmt, width, 10_000.0) else { return f.size * 1.4 };
        let mut m = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut m).is_ok() { m.height.ceil() } else { f.size * 1.4 }
    }
}

/// A box measured from the right edge, as the layout reads right to left.
fn rr(from_right: f32, top: f32, width: f32, height: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: WIDTH - from_right - width, top, right: WIDTH - from_right, bottom: top + height }
}

pub struct Painter<'a> {
    pub rt: &'a ID2D1HwndRenderTarget,
}

impl Painter<'_> {
    fn brush(&self, c: Col) -> Option<ID2D1SolidColorBrush> {
        unsafe { self.rt.CreateSolidColorBrush(&c.d2d(), None).ok() }
    }
    fn round(&self, r: D2D_RECT_F, radius: f32, fill: Col, border: Option<Col>) {
        let shape = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
        unsafe {
            if let Some(b) = self.brush(fill) {
                self.rt.FillRoundedRectangle(&shape, &b);
            }
            if let Some(b) = border.and_then(|c| self.brush(c)) {
                let inner = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F { left: r.left + 0.5, top: r.top + 0.5, right: r.right - 0.5, bottom: r.bottom - 0.5 },
                    radiusX: radius,
                    radiusY: radius,
                };
                self.rt.DrawRoundedRectangle(&inner, &b, 1.0, None);
            }
        }
    }
    fn rect(&self, r: D2D_RECT_F, fill: Col) {
        unsafe {
            if let Some(b) = self.brush(fill) {
                self.rt.FillRectangle(&r, &b);
            }
        }
    }
    fn circle(&self, cx: f32, cy: f32, radius: f32, fill: Col) {
        let e = D2D1_ELLIPSE { point: D2D_POINT_2F { x: cx, y: cy }, radiusX: radius, radiusY: radius };
        unsafe {
            if let Some(b) = self.brush(fill) {
                self.rt.FillEllipse(&e, &b);
            }
        }
    }
    fn text(&self, s: &str, r: D2D_RECT_F, f: Font, c: Col) {
        let Some(fmt) = format(f) else { return };
        let t: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            if let Some(b) = self.brush(c) {
                self.rt.DrawText(&t, &fmt, &r, &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
    }
    fn glyph(&self, g: char, cx: f32, cy: f32, size: f32, c: Col) {
        let f = Font { size, weight: DWRITE_FONT_WEIGHT_NORMAL, rtl: false, wrap: false, icon: true, center: true };
        let r = D2D_RECT_F { left: cx - size, top: cy - size, right: cx + size, bottom: cy + size };
        self.text(&g.to_string(), r, f, c);
    }
    fn bitmap(&self, b: &ID2D1Bitmap, r: D2D_RECT_F) {
        unsafe { self.rt.DrawBitmap(b, Some(&r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None) };
    }
}

/// The program's own icon from its file, ready to draw.
fn load_icon(rt: &ID2D1HwndRenderTarget, image: &str, px: u32) -> Option<ID2D1Bitmap> {
    unsafe {
        let path = wide(image);
        let mut icon = HICON::default();
        SHDefExtractIconW(PCWSTR(path.as_ptr()), 0, 0, Some(&mut icon), None, px).ok().ok()?;
        if icon.is_invalid() {
            return None;
        }
        let result = (|| {
            let wic = wic()?;
            let bmp = wic.CreateBitmapFromHICON(icon).ok()?;
            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(&bmp, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut)
                .ok()?;
            rt.CreateBitmapFromWicBitmap(&conv, None).ok()
        })();
        let _ = DestroyIcon(icon);
        result
    }
}

fn kind_glyph(k: &Kind) -> char {
    match k {
        Kind::Console => '\u{E756}',
        Kind::Service(_) => '\u{E713}',
        Kind::Explorer => '\u{EC50}',
        Kind::System => '\u{E770}',
        Kind::Window => '\u{E737}',
    }
}

/// Lays the window out and, when given a painter, draws it. Returns the content height and the buttons.
pub fn scene(v: &View, icons: &mut Icons, dpi: f32, mut p: Option<&mut Painter>) -> (f32, Vec<Button>) {
    let pal = palette(v.dark);
    let r = v.report;
    let mut buttons = Vec::new();
    if let Some(p) = p.as_mut() {
        unsafe { p.rt.Clear(Some(&pal.bg.d2d())) };
    }

    // Header: a round badge, the headline, the item's name and where it lives.
    let mut y = PAD;
    let (tint, colour, badge) = if r.cleared {
        (pal.success_bg, pal.success, '\u{E73E}')
    } else if r.holders.is_empty() {
        (pal.neutral_bg, pal.text2, '\u{E946}')
    } else {
        (pal.danger_bg, pal.danger, '\u{E72E}')
    };
    let what = if r.folder { "المجلد" } else { "الملف" };
    let title = if r.cleared {
        "خلاص، ما عاد حد فاتحه".to_string()
    } else if r.holders.is_empty() {
        "ما لقيتش البرنامج اللي فاتحه".to_string()
    } else {
        format!("{what} ما يقدرش يتمسح توا")
    };
    let first = r.targets.first().map(String::as_str).unwrap_or("");
    let name = match r.targets.len() {
        0 => String::new(),
        1 => file_name(first).to_string(),
        n => format!("{} و{} حاجات تانية", file_name(first), n - 1),
    };
    let parent = std::path::Path::new(first).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let text_x = PAD + 48.0 + 14.0;
    let text_w = WIDTH - text_x - PAD;
    if let Some(p) = p.as_mut() {
        p.circle(WIDTH - PAD - 24.0, y + 24.0, 24.0, tint);
        p.glyph(badge, WIDTH - PAD - 24.0, y + 24.0, 20.0, colour);
        p.text(&title, rr(text_x, y - 2.0, text_w, 28.0), TITLE, pal.text);
        p.text(&name, rr(text_x, y + 27.0, text_w, 20.0), BODY, pal.text2);
        p.text(&parent, rr(text_x, y + 47.0, text_w, 18.0), PATH, pal.text3);
    }
    y += 66.0 + 20.0;

    let inner = WIDTH - 2.0 * PAD;
    if !r.cleared {
        if r.holders.is_empty() {
            let msg = "يمكن برنامج شغّال كمسؤول. شغّل «مين فاتحه؟» كمسؤول وعاود.";
            let h = measure(msg, WRAPPED, inner - 32.0) + 28.0;
            if let Some(p) = p.as_mut() {
                p.round(rr(PAD, y, inner, h), 8.0, pal.card, Some(pal.card_border));
                p.text(msg, rr(PAD + 16.0, y + 14.0, inner - 32.0, h - 28.0), WRAPPED, pal.text2);
            }
            y += h + 16.0;
        } else {
            if let Some(p) = p.as_mut() {
                p.text("سكّر البرامج هذي باش يكمّل المسح", rr(PAD, y, inner, 20.0), CAPTION, pal.text2);
            }
            y += 28.0;
            for (i, h) in r.holders.iter().enumerate() {
                let card = rr(PAD, y, inner, 64.0);
                let id = ID_HOLDER + i;
                let button = rr(PAD + inner - 16.0 - 84.0, y + 16.0, 84.0, 32.0);
                let label_w = inner - 16.0 - 32.0 - 12.0 - 16.0 - if h.closable() { 84.0 + 12.0 } else { 110.0 };
                let mut sub = h.detail.clone();
                if let Some(o) = &h.origin {
                    sub = format!("{sub} · مفتوح من {o}");
                }
                if let Some(p) = p.as_mut() {
                    p.round(card, 8.0, pal.card, Some(pal.card_border));
                    while icons.len() <= i {
                        icons.push(None);
                    }
                    if icons[i].is_none() {
                        let px = (32.0 * dpi / 96.0).round() as u32;
                        icons[i] = Some(h.image.as_deref().and_then(|img| load_icon(p.rt, img, px)));
                    }
                    let icon_r = rr(PAD + 16.0, y + 16.0, 32.0, 32.0);
                    match icons[i].as_ref().and_then(|b| b.as_ref()) {
                        Some(b) if matches!(h.kind, Kind::Window | Kind::Console) => p.bitmap(b, icon_r),
                        _ => {
                            p.circle(icon_r.left + 16.0, icon_r.top + 16.0, 16.0, pal.neutral_bg);
                            p.glyph(kind_glyph(&h.kind), icon_r.left + 16.0, icon_r.top + 16.0, 16.0, pal.text2);
                        }
                    }
                    let tx = PAD + 16.0 + 32.0 + 12.0;
                    p.text(&h.name, rr(tx, y + 11.0, label_w, 22.0), STRONG, pal.text);
                    p.text(&sub, rr(tx, y + 33.0, label_w, 18.0), CAPTION, pal.text2);
                    if h.closable() {
                        let label = if matches!(h.kind, Kind::Service(_)) { "وقّفها" } else { "سكّره" };
                        draw_button(p, &pal, v, button, id, label, Style::Secondary);
                    } else {
                        p.text("ما ينسكرش من هنا", rr(PAD + inner - 16.0 - 110.0, y, 110.0, 64.0), CAPTION, pal.text3);
                    }
                }
                if h.closable() {
                    buttons.push(Button { id, rect: button });
                }
                y += 64.0 + 8.0;
            }
            y += 8.0;
        }
    }

    if !r.status.is_empty() || v.busy {
        let msg = if v.busy { "نسكّر فيهم…" } else { r.status.as_str() };
        let h = measure(msg, WRAPPED, inner);
        if let Some(p) = p.as_mut() {
            let c = if v.busy { pal.text2 } else if r.cleared { pal.success } else { pal.danger };
            p.text(msg, rr(PAD, y, inner, h), WRAPPED, c);
        }
        y += h + 16.0;
    }

    // Footer with the main buttons, Windows 11 dialog style.
    let footer_top = y + 4.0;
    let half = (inner - 8.0) / 2.0;
    let closable = r.holders.iter().any(|h| h.closable());
    let pair: Vec<(usize, &str, Style)> = if r.cleared || !closable {
        vec![(ID_CANCEL, "تمام", Style::Primary)]
    } else {
        let all = if r.dialog != 0 && !v.test_mode { "سكّرهم وكمّل المسح" } else { "سكّرهم كلهم" };
        vec![(ID_ALL, all, Style::Primary), (ID_CANCEL, "إلغاء", Style::Secondary)]
    };
    if let Some(p) = p.as_mut() {
        p.rect(D2D_RECT_F { left: 0.0, top: footer_top, right: WIDTH, bottom: footer_top + 80.0 }, pal.footer);
        p.rect(D2D_RECT_F { left: 0.0, top: footer_top, right: WIDTH, bottom: footer_top + 1.0 }, pal.footer_border);
    }
    for (n, (id, label, style)) in pair.into_iter().enumerate() {
        let rect = rr(PAD + n as f32 * (half + 8.0), footer_top + 24.0, half, 32.0);
        if let Some(p) = p.as_mut() {
            draw_button(p, &pal, v, rect, id, label, style);
        }
        buttons.push(Button { id, rect });
    }
    (footer_top + 80.0, buttons)
}

fn draw_button(p: &Painter, pal: &Palette, v: &View, r: D2D_RECT_F, id: usize, label: &str, style: Style) {
    let state = if v.busy {
        0
    } else if v.pressed == Some(id) && v.hover == Some(id) {
        2
    } else if v.hover == Some(id) {
        1
    } else {
        0
    };
    match style {
        Style::Primary => {
            p.round(r, 4.0, pal.accent[state].faded(v.busy), None);
            p.text(label, r, LABEL, pal.on_accent.faded(v.busy));
        }
        Style::Secondary => {
            p.round(r, 4.0, pal.button[state], Some(pal.button_border));
            p.text(label, r, LABEL, pal.text.faded(v.busy));
        }
    }
}
