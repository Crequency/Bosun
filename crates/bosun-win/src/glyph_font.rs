//! 图标字形的 GDI 光栅化。
//!
//! 为什么不用 GPUI 的文本元素画图标（这是本轮实测出来的硬约束）：
//! GPUI 0.3 的 DirectWrite 后端在 `layout_line` 里**先用首个 font run 的空格字形**算 tab 步长
//! （`glyph_for_char(font_id, ' ')` → `SetIncrementalTabStop`）。Fluent System Icons 是纯图标字体，
//! 没有 U+0020，取到的是 .notdef、advance = 0 → `SetIncrementalTabStop(0)` 返回 E_INVALIDARG →
//! 整行布局失败 → 平台层 `unwrap_or(LineLayout::default())` 吞掉错误 → **文本元素什么都不画**
//! （宽度也是 0）。这一条用探针实测过：`state.iconFont.advanceSpacePx = 0`。
//!
//! 所以图标字形改走 GDI：同一份 TTF、同一张码位表，只是光栅化器换成 `DrawTextW` 那条线，
//! 结果是 BGRA 位图（`icons::icon_element` 的 img 路径本来就吃位图）。
//! 代价与取舍写进 docs/notes-rust-chrome.md：位图按 (字形, 像素尺寸, 颜色) 缓存，
//! 每个尺寸只光栅化一次，换 DPI/换主题色才重做。
//!
//! 字体注册用 `AddFontMemResourceExW`（内存版，不需要磁盘文件）：TTF 是 `include_bytes!`
//! 编进二进制的，进程私有、不污染系统字体表。**字节必须活到进程结束**——传的是
//! `&'static [u8]`，这也是为什么要签名里写死 'static。

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    AddFontMemResourceEx, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    GdiFlush, GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextColor, TextOutW, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, FF_DONTCARE, HGDIOBJ, OUT_TT_PRECIS, TRANSPARENT,
};
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::ANTIALIASED_QUALITY;

/// 一次注册的结果：true = GDI 认得这个字体族。
static REGISTERED: AtomicBool = AtomicBool::new(false);
/// 注册用的内存块（诊断用：AddFontMemResourceEx 失败时它是空句柄）。
static FONT_HANDLE: AtomicBool = AtomicBool::new(false);

/// 把字体注册进 GDI（进程私有）。重复调用无副作用。
///
/// `bytes` 必须 'static：GDI 不拷贝字体数据，只在画字时按指针读。
pub fn register(font_bytes: &'static [u8]) -> bool {
    if REGISTERED.load(Ordering::Relaxed) {
        return true;
    }
    let mut count = 0u32;
    let handle = unsafe {
        AddFontMemResourceEx(
            font_bytes.as_ptr() as *const core::ffi::c_void,
            font_bytes.len() as u32,
            None,
            &mut count,
        )
    };
    // AddFontMemResourceEx 失败返回 NULL 句柄、且 pNumFonts 为 0。
    let ok = handle.0 != std::ptr::null_mut() && count > 0;
    FONT_HANDLE.store(ok, Ordering::Relaxed);
    REGISTERED.store(ok, Ordering::Relaxed);
    ok
}

/// 字体是否注册成功（`state.iconFont.ready` 读它）。
pub fn registered() -> bool {
    REGISTERED.load(Ordering::Relaxed)
}

/// 一张光栅化后的字形：RGBA（直通 alpha），尺寸为物理像素。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlyphBitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl GlyphBitmap {
    /// 有没有真的画出东西（自检与探针用它判断"豆腐块/空白"）。
    pub fn has_ink(&self) -> bool {
        self.rgba.chunks_exact(4).any(|pixel| pixel[3] > 8)
    }
}

/// 把单个字形画成位图。
///
/// - `pixel_height`：字形盒子边长（物理像素）。GDI 的 `-height` 是字符单元高度，
///   图标字体的字形正好按 em 框铺满，所以 box = 单元高。
/// - `rgb`：染色。先画白色再乘色，比直接画彩色更稳（GDI 的 ClearType 会在不同通道
///   写不同覆盖率，用白色的时候就只剩"亮度 = 覆盖率"这一条语义）。
pub fn rasterize(
    family: &str,
    glyph: char,
    pixel_height: i32,
    rgb: (u8, u8, u8),
) -> Option<GlyphBitmap> {
    if !registered() {
        return None;
    }
    let size = pixel_height.clamp(4, 256);
    let mem = unsafe { CreateCompatibleDC(None) };
    if mem.0.is_null() {
        return None;
    }

    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = size;
    // 负高度 = 自上而下：省掉一次整行翻转（见 gdi.rs 里另一种写法）。
    info.bmiHeader.biHeight = -size;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB.0;

    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let bitmap = match unsafe {
        CreateDIBSection(Some(mem), &info, DIB_RGB_COLORS, &mut bits, None, 0)
    } {
        Ok(bitmap) => bitmap,
        Err(_) => {
            unsafe {
                let _ = DeleteDC(mem);
            }
            return None;
        }
    };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(mem);
        }
        return None;
    }

    let family_wide: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
    let font = unsafe {
        CreateFontW(
            -size,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(family_wide.as_ptr()),
        )
    };
    let previous_bitmap = unsafe { SelectObject(mem, HGDIOBJ(bitmap.0)) };
    let previous_font = unsafe { SelectObject(mem, HGDIOBJ(font.0)) };

    // 白字 + 透明背景：像素亮度就是覆盖率。
    unsafe {
        let _ = SetBkMode(mem, TRANSPARENT);
        let _ = SetTextColor(mem, COLORREF(0x00ff_ffff));
    }
    let unit: [u16; 1] = [glyph as u16];
    // 居中：GDI 的 origin 是字符单元左上角，图标字形有时比单元窄（例如箭头）。
    let mut extent = SIZE::default();
    let measured = unsafe { GetTextExtentPoint32W(mem, &unit, &mut extent) }.as_bool();
    let x = if measured { ((size - extent.cx).max(0)) / 2 } else { 0 };
    let y = if measured { ((size - extent.cy).max(0)) / 2 } else { 0 };
    let drew = unsafe { TextOutW(mem, x, y, &unit) }.as_bool();
    // GDI 是批处理绘制的：不 flush 读到的可能是旧像素。
    unsafe {
        let _ = GdiFlush();
        SelectObject(mem, previous_font);
        SelectObject(mem, previous_bitmap);
    }
    if !drew {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            let _ = DeleteDC(mem);
        }
        return None;
    }

    // 位内存归 HBITMAP 所有：必须**先**拷出来再 DeleteObject。
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let source = bits as *const u8;
    for index in 0..(size * size) as usize {
        let pixel = unsafe { std::slice::from_raw_parts(source.add(index * 4), 4) };
        // DIB 是 BGRA；白字的三通道数值相同，取任一通道即覆盖率。
        let coverage = pixel[0] as u32;
        let offset = index * 4;
        rgba[offset] = (rgb.0 as u32 * coverage / 255) as u8;
        rgba[offset + 1] = (rgb.1 as u32 * coverage / 255) as u8;
        rgba[offset + 2] = (rgb.2 as u32 * coverage / 255) as u8;
        rgba[offset + 3] = coverage as u8;
    }

    unsafe {
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(mem);
    }

    Some(GlyphBitmap {
        width: size as u32,
        height: size as u32,
        rgba,
    })
}
