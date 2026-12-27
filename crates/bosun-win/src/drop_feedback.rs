use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::drag_drop::DropEffect;

use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Dwm::{DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, ClientToScreen, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreatePen, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, GdiFlush, HBITMAP, HDC, HFONT, HGDIOBJ,
    OUT_DEFAULT_PRECIS, PS_SOLID, Polyline, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetAncestor, GetCursorPos, GetWindowThreadProcessId, IsWindowVisible, KillTimer,
    GA_ROOT, HWND_TOPMOST, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOMOVE,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetTimer, SetWindowPos, ShowWindow, ULW_ALPHA,
    UpdateLayeredWindow, WS_DISABLED, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP, WindowFromPoint,
};
use windows::core::{Result, w};

/// Colors are RGBA. Bounds are in physical pixels relative to the main client area.
pub struct DropFeedback {
    pub target: [i32; 4],
    pub caption: [i32; 4],
    pub border_width: i32,
    pub font_size: i32,
    pub accent: [u8; 4],
    pub fill: [u8; 4],
    pub surface: [u8; 4],
    pub text_color: [u8; 4],
    pub effect: Option<DropEffect>,
    pub text: String,
}

pub struct DropFeedbackWindows {
    owner: HWND,
    scroll_timer: Option<ScrollTimer>,
    target: Layer,
    caption: Layer,
}

impl DropFeedbackWindows {
    pub fn new(owner: isize) -> Result<Self> {
        let owner = HWND(owner as *mut c_void);
        Ok(Self {
            owner,
            target: Layer::new(owner)?,
            caption: Layer::new(owner)?,
            scroll_timer: None,
        })
    }

    pub fn on_autoscroll(&mut self, interval_ms: u32, callback: impl Fn(Duration) + 'static) {
        self.scroll_timer = Some(ScrollTimer {
            hwnd: self.target.hwnd,
            interval_ms,
            callback: Rc::new(callback),
            active: false,
        });
    }

    pub fn set_autoscroll(&mut self, enabled: bool) {
        if let Some(timer) = &mut self.scroll_timer {
            timer.set_active(enabled);
        }
    }

    pub fn show(&mut self, feedback: DropFeedback) -> Result<()> {
        let mut origin = POINT::default();
        unsafe { ClientToScreen(self.owner, &mut origin).ok()? };
        let DropFeedback {
            target,
            caption,
            border_width,
            font_size,
            accent,
            fill,
            surface,
            text_color,
            effect,
            text,
        } = feedback;
        self.target.show(
            origin,
            target,
            Paint {
                border_width,
                accent,
                fill,
                caption: None,
            },
        )?;
        self.caption.show(
            origin,
            caption,
            Paint {
                border_width: 1,
                accent,
                fill: surface,
                caption: Some(Caption {
                    font_size,
                    text_color,
                    effect,
                    text,
                }),
            },
        )
    }

    pub fn hide(&mut self) {
        self.target.hide();
        self.caption.hide();
    }

    pub fn visible(&self) -> bool {
        unsafe {
            IsWindowVisible(self.target.hwnd).as_bool()
                && IsWindowVisible(self.caption.hwnd).as_bool()
        }
    }

    pub fn intercepts_point(&self, [x, y]: [i32; 2]) -> bool {
        let mut point = POINT { x, y };
        unsafe {
            if !ClientToScreen(self.owner, &mut point).as_bool() {
                return false;
            }
            let hit = WindowFromPoint(point);
            hit == self.target.hwnd || hit == self.caption.hwnd
        }
    }
}

// Layered windows and their GDI surfaces stay on the thread running DoDragDrop.
thread_local! {
    static SOURCE_CAPTION: RefCell<Option<DragSourceCaption>> = const { RefCell::new(None) };
}

pub(crate) fn with_drag_source_caption<T>(owner: isize, dark: bool, drag: impl FnOnce() -> T) -> T {
    let previous = SOURCE_CAPTION.with(|slot| slot.replace(DragSourceCaption::new(owner, dark).ok()));
    let result = drag();
    SOURCE_CAPTION.with(|slot| slot.replace(previous));
    result
}

pub(crate) fn update_drag_source_caption(effect: Option<DropEffect>) {
    SOURCE_CAPTION.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut() {
            if let Some(caption) = slot.as_mut() {
                caption.update(effect);
            }
        }
    });
}

struct DragSourceCaption {
    owner: HWND,
    dark: bool,
    layer: Layer,
}

impl DragSourceCaption {
    fn new(owner: isize, dark: bool) -> Result<Self> {
        let owner = HWND(owner as *mut c_void);
        let layer = Layer::new(owner)?;
        unsafe {
            SetWindowPos(layer.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE)?;
        }
        Ok(Self { owner, dark, layer })
    }

    fn update(&mut self, effect: Option<DropEffect>) {
        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) }.is_err() {
            self.layer.hide();
            return;
        }
        let mut pid = 0;
        unsafe {
            let target = GetAncestor(WindowFromPoint(cursor), GA_ROOT);
            GetWindowThreadProcessId(target, Some(&mut pid));
        }
        let Some(effect) = effect.filter(|_| pid != std::process::id()) else {
            self.layer.hide();
            return;
        };
        let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(self.owner) }.max(96);
        let scale = |dip: i32| (dip * dpi as i32 + 48) / 96;
        let (surface, text_color, accent) = if self.dark {
            ([35, 37, 42, 246], [250, 250, 250, 255], [107, 195, 243, 255])
        } else {
            ([249, 250, 252, 246], [24, 26, 31, 255], [0, 102, 181, 255])
        };
        let text = match effect { DropEffect::Copy => "复制", DropEffect::Move => "移动" };
        let _ = self.layer.show(cursor, [scale(18), scale(22), scale(78), scale(27)], Paint {
            border_width: 1,
            accent,
            fill: surface,
            caption: Some(Caption {
                font_size: scale(12),
                text_color,
                effect: Some(effect),
                text: text.to_owned(),
            }),
        });
    }
}

// HWND timers continue to receive messages during OLE's modal drag loop, even
// when the mouse is still. Only one timer is active for a window's current target.
type ScrollCallback = Rc<dyn Fn(Duration)>;

struct ScrollTimer {
    hwnd: HWND,
    interval_ms: u32,
    callback: ScrollCallback,
    active: bool,
}

struct ScrollTick {
    callback: ScrollCallback,
    previous: Instant,
}

thread_local! {
    static SCROLL_TICKS: RefCell<HashMap<usize, ScrollTick>> = RefCell::new(HashMap::new());
}

impl ScrollTimer {
    const ID: usize = 1;

    fn set_active(&mut self, enabled: bool) {
        if self.active == enabled {
            return;
        }
        let key = self.hwnd.0 as usize;
        if enabled {
            self.active = unsafe {
                SetTimer(
                    Some(self.hwnd),
                    Self::ID,
                    self.interval_ms,
                    Some(scroll_timer_proc),
                ) != 0
            };
            if self.active {
                SCROLL_TICKS.with(|ticks| {
                    ticks.borrow_mut().insert(
                        key,
                        ScrollTick {
                            callback: self.callback.clone(),
                            previous: Instant::now(),
                        },
                    )
                });
            }
        } else {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), Self::ID);
            }
            SCROLL_TICKS.with(|ticks| ticks.borrow_mut().remove(&key));
            self.active = false;
        }
    }
}

impl Drop for ScrollTimer {
    fn drop(&mut self) {
        self.set_active(false);
    }
}

unsafe extern "system" fn scroll_timer_proc(hwnd: HWND, _: u32, _: usize, _: u32) {
    let tick = SCROLL_TICKS.with(|ticks| {
        let mut ticks = ticks.borrow_mut();
        let tick = ticks.get_mut(&(hwnd.0 as usize))?;
        let now = Instant::now();
        let previous = std::mem::replace(&mut tick.previous, now);
        let elapsed = now.checked_duration_since(previous).unwrap_or_default();
        Some((tick.callback.clone(), elapsed))
    });
    if let Some((callback, elapsed)) = tick {
        callback(elapsed);
    }
}

#[derive(PartialEq, Eq)]
struct Paint {
    border_width: i32,
    accent: [u8; 4],
    fill: [u8; 4],
    caption: Option<Caption>,
}

#[derive(PartialEq, Eq)]
struct Caption {
    font_size: i32,
    text_color: [u8; 4],
    effect: Option<DropEffect>,
    text: String,
}

struct Layer {
    hwnd: HWND,
    visible: bool,
    position: Option<[i32; 2]>,
    surface: Option<([i32; 2], Paint)>,
    bitmap: Option<Dib>,
}

impl Layer {
    fn new(owner: HWND) -> Result<Self> {
        // The overlay never takes focus or becomes a new drop target under the cursor.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                w!("STATIC"),
                w!(""),
                WS_POPUP | WS_DISABLED,
                0,
                0,
                0,
                0,
                Some(owner),
                None,
                None,
                None,
            )?
        };
        let disable_transitions = 1i32;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TRANSITIONS_FORCEDISABLED,
                (&disable_transitions as *const i32).cast(),
                size_of::<i32>() as u32,
            );
        }
        Ok(Self {
            hwnd,
            visible: false,
            position: None,
            surface: None,
            bitmap: None,
        })
    }

    fn show(&mut self, origin: POINT, [x, y, width, height]: [i32; 4], paint: Paint) -> Result<()> {
        if width <= 0 || height <= 0 {
            self.hide();
            return Ok(());
        }
        let position = [x + origin.x, y + origin.y];
        let [x, y] = position;
        let dimensions = [width, height];
        if self
            .surface
            .as_ref()
            .is_some_and(|(size, previous)| *size == dimensions && *previous == paint)
        {
            if self.position != Some(position) {
                // Successive rows generally only move the already-composited surface.
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        None,
                        x,
                        y,
                        0,
                        0,
                        SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                    )?
                };
            }
        } else {
            if self
                .bitmap
                .as_ref()
                .is_none_or(|bitmap| bitmap.size != dimensions)
            {
                self.bitmap = Some(Dib::new(width, height)?);
            }
            let bitmap = self
                .bitmap
                .as_mut()
                .expect("the backing bitmap was just allocated");
            bitmap.paint(&paint);
            let dest = POINT { x, y };
            let size = SIZE {
                cx: width,
                cy: height,
            };
            let blend = BLENDFUNCTION {
                BlendOp: 0,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            unsafe {
                UpdateLayeredWindow(
                    self.hwnd,
                    None,
                    Some(&dest),
                    Some(&size),
                    Some(bitmap.dc),
                    Some(&POINT::default()),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )?;
            }
            self.surface = Some((dimensions, paint));
        }
        self.position = Some(position);
        if !self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.visible = true;
        }
        Ok(())
    }

    fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

struct Dib {
    dc: HDC,
    handle: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut u32,
    size: [i32; 2],
    font: Option<(i32, HFONT)>,
}

impl Dib {
    fn new(width: i32, height: i32) -> Result<Self> {
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;
        let mut pixels = std::ptr::null_mut();
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.0.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        let handle = match unsafe {
            CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut pixels, None, 0)
        } {
            Ok(handle) => handle,
            Err(error) => {
                unsafe {
                    let _ = DeleteDC(dc);
                }
                return Err(error);
            }
        };
        let previous = unsafe { SelectObject(dc, HGDIOBJ(handle.0)) };
        Ok(Self {
            dc,
            handle,
            previous,
            pixels: pixels.cast(),
            size: [width, height],
            font: None,
        })
    }

    fn paint(&mut self, style: &Paint) {
        let [width, height] = self.size.map(|dimension| dimension as usize);
        let accent = premultiplied(style.accent);
        let fill = premultiplied(style.fill);
        let edge = (style.border_width as usize).min(width / 2);
        {
            let pixels = unsafe { std::slice::from_raw_parts_mut(self.pixels, width * height) };
            for (y, row) in pixels.chunks_exact_mut(width).enumerate() {
                let inset = match y.min(height - 1 - y) {
                    0 => 2,
                    1 => 1,
                    _ => 0,
                }
                .min(width / 2);
                row.fill(0);
                let row = &mut row[inset..width - inset];
                row.fill(accent);
                if y >= edge && y < height.saturating_sub(edge) && row.len() > 2 * edge {
                    let end = row.len() - edge;
                    row[edge..end].fill(fill);
                }
            }
        }
        if let Some(caption) = &style.caption {
            self.draw_caption(width, height, caption);
        }
    }

    fn draw_caption(&mut self, width: usize, height: usize, caption: &Caption) {
        let [r, g, b, _] = caption.text_color;
        let color = COLORREF(u32::from_le_bytes([r, g, b, 0]));
        let mut text: Vec<u16> = caption.text.encode_utf16().collect();
        let padding = caption.font_size * 2 / 3;
        let mut rect = RECT {
            left: padding,
            top: 2,
            right: width as i32 - padding,
            bottom: height as i32 - 2,
        };
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return;
        }
        let content_left = rect.left;
        let icon_size = (caption.font_size * 7 / 6).min(rect.bottom - rect.top);
        if let Some(effect) = caption
            .effect
            .filter(|_| rect.right - rect.left > 2 * icon_size)
        {
            let center = (rect.top + rect.bottom - icon_size) / 2;
            draw_effect_icon(
                self.dc,
                effect,
                POINT {
                    x: rect.left,
                    y: center,
                },
                icon_size,
                color,
            );
            rect.left += icon_size + caption.font_size / 2;
        }
        unsafe {
            if self.font.is_none_or(|(size, _)| size != caption.font_size) {
                if let Some((_, font)) = self.font.take() {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
                let font = CreateFontW(
                    -caption.font_size,
                    0,
                    0,
                    0,
                    400,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    ANTIALIASED_QUALITY,
                    0,
                    w!("Segoe UI"),
                );
                if !font.0.is_null() {
                    self.font = Some((caption.font_size, font));
                }
            }
            let previous = self
                .font
                .map(|(_, font)| SelectObject(self.dc, HGDIOBJ(font.0)));
            let _ = SetBkMode(self.dc, TRANSPARENT);
            let _ = SetTextColor(self.dc, color);
            if !text.is_empty() {
                DrawTextW(
                    self.dc,
                    &mut text,
                    &mut rect,
                    DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
            let _ = GdiFlush();
            if let Some(previous) = previous {
                SelectObject(self.dc, previous);
            }

            // GDI drawing replaces the alpha byte. Keep both the symbol and text opaque.
            let pixels = std::slice::from_raw_parts_mut(self.pixels, width * height);
            for y in rect.top as usize..rect.bottom as usize {
                for pixel in
                    &mut pixels[y * width + content_left as usize..y * width + rect.right as usize]
                {
                    *pixel |= 0xff00_0000;
                }
            }
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            if let Some((_, font)) = self.font {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            let _ = DeleteObject(HGDIOBJ(self.handle.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

// Match the 16×16 copy and forward controls used by the GPUI caption.
fn draw_effect_icon(dc: HDC, effect: DropEffect, origin: POINT, size: i32, color: COLORREF) {
    const COPY: &[&[[i32; 2]]] = &[
        &[[5, 5], [14, 5], [14, 14], [5, 14], [5, 5]],
        &[[2, 11], [2, 2], [11, 2]],
    ];
    const MOVE: &[&[[i32; 2]]] = &[&[[2, 8], [14, 8]], &[[9, 3], [14, 8], [9, 13]]];
    let paths = match effect {
        DropEffect::Copy => COPY,
        DropEffect::Move => MOVE,
    };
    unsafe {
        let pen = CreatePen(PS_SOLID, ((size + 5) / 11).max(1), color);
        if pen.0.is_null() {
            return;
        }
        let previous = SelectObject(dc, HGDIOBJ(pen.0));
        for path in paths {
            let mut points = [POINT::default(); 5];
            for (&[x, y], point) in path.iter().zip(&mut points) {
                point.x = origin.x + (x * size + 8) / 16;
                point.y = origin.y + (y * size + 8) / 16;
            }
            let _ = Polyline(dc, &points[..path.len()]);
        }
        SelectObject(dc, previous);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

fn premultiplied([r, g, b, a]: [u8; 4]) -> u32 {
    let component = |value| (u16::from(value) * u16::from(a) / 255) as u8;
    u32::from_le_bytes([component(b), component(g), component(r), a])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_caption_renders_distinct_opaque_operation_icons() {
        let mut bitmap = Dib::new(150, 28).unwrap();
        let mut style = Paint {
            border_width: 1,
            accent: [130, 160, 200, 255],
            fill: [30, 32, 36, 255],
            caption: Some(Caption {
                font_size: 14,
                text_color: [240, 241, 242, 255],
                effect: None,
                text: String::new(),
            }),
        };
        let mut draw_icon = |effect| {
            style.caption.as_mut().unwrap().effect = effect;
            bitmap.paint(&style);
            let pixels = unsafe { std::slice::from_raw_parts(bitmap.pixels, 150 * 28) };
            pixels
                .chunks_exact(150)
                .skip(5)
                .take(18)
                .flat_map(|row| row[9..25].iter().copied())
                .collect::<Vec<_>>()
        };

        let blank = draw_icon(None);
        let copy = draw_icon(Some(DropEffect::Copy));
        let moved = draw_icon(Some(DropEffect::Move));
        assert_ne!(copy, blank);
        assert_ne!(moved, blank);
        assert_ne!(copy, moved);
        assert!(copy.iter().chain(&moved).all(|pixel| pixel >> 24 == 255));
    }
}
