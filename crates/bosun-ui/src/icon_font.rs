//! 图标字体：Fluent System Icons（Resizable 版）+ 语义名 → 码位。
//!
//! 为什么要有这一层：界面上的"小图标"以前是字符（\u{2190} / \u{00d7} / \u{25b8} / "详情" 文字）。
//! 字符不是图标——它跟正文字体走，笔画粗细/字宽/基线全看系统装了什么字体；
//! 而 Material 文件图标（`file_icons`）是**按类型着色**的位图，两者语义不同，
//! 不能互相顶替。这里补的是"单色、跟主题色走"的那一类：caption 三键、工具栏、页签关闭。
//!
//! ## 字体怎么进程序
//!
//! TTF 用 `include_bytes!` 编进二进制（1.58 MB，便携包不会漏拷），启动时用
//! `AddFontMemResourceExW` 注册成**进程私有内存字体**（不需要磁盘文件，不污染系统字体表），
//! 随后用 GDI 按码位把字形光栅化成位图（`bosun-win::glyph_font`）。
//!
//! 为什么不是"给元素设 font_family 让 GPUI 画文本"——本轮实测的硬约束，写在
//! docs/notes-rust-chrome.md §2.3：GPUI 0.3 的 DirectWrite 后端在 `layout_line` 里先用
//! **首个 font run 的空格字形**算 tab 步长，图标字体没有 U+0020 → .notdef 的 advance = 0 →
//! `SetIncrementalTabStop(0)` 失败 → 整行布局失败 → 平台层吞掉错误 → 文本元素**什么都不画**。
//! 探针实测 `state.iconFont.advanceSpacePx = 0`（同一个字形 `advanceClosePx = 12`），
//! 换成不带字体族的默认字体就会画成豆腐块——三条证据合起来锁定了这条路径不可用。
//!
//! ## 为什么用 Resizable 版
//!
//! Regular 版里 20/24/32px 是三套**不同码位**，改字号就要改映射；Resizable 版一套字形按字号
//! 缩放，码位与字号彻底解耦（见 assets/fonts/README.md）。所以这里的表只有
//! `_20_regular` / `_20_filled` 两档。
//!
//! ## 单色约束
//!
//! 字形是单色填充路径，颜色完全由 `.text_color()` 决定——这正是与 Material 文件图标的分工：
//! 文件类型靠自带颜色区分，控件图标只染主题色。加 `.font_weight()` 会让引擎合成粗体、
//! 小字号下糊，所以本模块不给字重入口。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use gpui::{
    div, img, px, AnyElement, ImageSource, IntoElement, ObjectFit, Rgba, SharedString, Styled,
    StyledImage,
};

/// 字体族名：TTF `name` 表 nameID 1（实测 `FluentSystemIcons-Resizable`）。
///
/// 只在这里写一次：码位表、渲染、自检都读它，升级字体时只改这一行 + 码位表。
pub const FAMILY: &str = "FluentSystemIcons-Resizable";

/// 字体二进制。嵌进 exe 的原因见模块头：没有运行时资源目录查找，也就没有"漏拷 assets"。
const FONT_BYTES: &[u8] = include_bytes!("../../../assets/fonts/FluentSystemIcons-Resizable.ttf");

/// 字号档位（逻辑像素）。Fluent 的原始设计基准是 20px，这几个值都是缩到界面尺寸后
/// 仍然"笔画不断、字形不糊"的档：caption 按钮 46×48 配 12；工具条 22×22 配 14；
/// 页签关闭 15×15 配 11。
pub const SIZE_CAPTION: f32 = 11.0;
pub const SIZE_TOOLBAR: f32 = 14.0;
pub const SIZE_TAB_CLOSE: f32 = 11.0;
pub const SIZE_NAV: f32 = 13.0;
pub const SIZE_RAIL: f32 = 15.0;

/// 语义名 → (regular 码位, filled 码位)。
///
/// 语义名用连字符小写，**不直接用上游 `ic_fluent_*` 名字**：上游改名/重排时，
/// 替换范围从一个文件收敛到这张表。码位全部从 assets/fonts/FluentSystemIcons-Resizable.json
/// 逐条查得（该文件与 TTF cmap 一致，5706 条），不是按"filled = regular - 1"算的——
/// 上游当前恰好成对相邻，但没有这个约定。
///
/// filled 只给"选中/激活"用（等宽替换，不改变布局）。
const GLYPHS: &[(&str, u32, u32)] = &[
    // ---- caption 三键（Win11 布局：min / max(restore) / close）----
    // min = subtract（一条横线）；max = square（方框）；restore = square_multiple（两个错位方框）
    ("min", 0xF1A3, 0xF1A2),
    ("max", 0xF133, 0xF132),
    ("restore", 0xF149, 0xF148),
    ("close", 0xE6D3, 0xE6D2),
    // ---- 工具条 ----
    ("back", 0xE115, 0xE114),
    ("forward", 0xE141, 0xE140),
    ("up", 0xE1A7, 0xE1A6),
    ("view-details", 0xF30C, 0xF30B),
    ("view-grid", 0xE9C1, 0xE9C0),
    // 语义按"分隔线的方向"取：左右分栏 = 一条竖线（split_vertical），上下分栏 = 一条横线。
    ("split-side-by-side", 0xF121, 0xF120),
    ("split-stacked", 0xF11F, 0xF11E),
    ("filter", 0xE8A7, 0xE8A6),
    ("search", 0xEFD7, 0xEFD6),
    ("add", 0xE00D, 0xE00C),
    // ---- 侧栏 ----
    ("folder", 0xE8EB, 0xE8EA),
    ("folder-open", 0xE90B, 0xE90A),
    ("clock", 0xE508, 0xE507),
    ("desktop", 0xE685, 0xE684),
    ("hard-drive", 0xE9EF, 0xE9EE),
    ("delete", 0xE66D, 0xE66C),
    ("eye", 0xE883, 0xE882),
    ("panel-right", 0xED3F, 0xED3E),
    ("history", 0xEA2E, 0xEA2D),
    ("chevron-down", 0xE488, 0xE487),
    ("chevron-right", 0xE48E, 0xE48D),
];

/// 语义名是否登记过。
pub fn has(name: &str) -> bool {
    GLYPHS.iter().any(|(known, _, _)| *known == name)
}

/// 语义名的码位（filled = 实心档）。
pub fn codepoint(name: &str, filled: bool) -> Option<u32> {
    GLYPHS
        .iter()
        .find(|(known, _, _)| *known == name)
        .map(|(_, regular, solid)| if filled { *solid } else { *regular })
}

/// 直接把字形塞进 `.child()` 的字符。
///
/// 图标字符是 Unicode 私用区码位：**只能进元素文本**，不要拼进会被复制/搜索/写日志的字符串
/// （拷到别处就是豆腐块）。
pub fn glyph(name: &str) -> Option<SharedString> {
    let code = codepoint(name, false)?;
    char::from_u32(code).map(|ch| SharedString::from(ch.to_string()))
}

/// caption 槽位 → 当前该画的图标名。
///
/// 只有最大化/还原这一格随窗口状态变；min 与 close 恒定。**标题栏与 `state.captionGlyph`
/// 必须从这里取**——各写一份三元表达式，迟早出现"按钮画着 restore、state 报 max"。
pub fn caption_glyph(slot: &str, maximized: bool) -> &'static str {
    match slot {
        "min" => "min",
        "max" => {
            if maximized {
                "restore"
            } else {
                "max"
            }
        }
        "close" => "close",
        _ => "max",
    }
}

/// 已登记的语义名（自检与 state 用）。
pub fn names() -> Vec<&'static str> {
    GLYPHS.iter().map(|(known, _, _)| *known).collect()
}

/// 编进二进制的字体长度（自检用：证明"字体真的在 exe 里"，而不是只留了一句注释）。
pub fn font_len() -> usize {
    FONT_BYTES.len()
}

/// TTF 头部魔数是否为 `00 01 00 00`（TrueType outlines）。文件被截断/替换错时返回 false。
pub fn font_magic_ok() -> bool {
    FONT_BYTES.starts_with(&[0x00, 0x01, 0x00, 0x00])
}

/// 把字体注册进 GDI（进程私有内存字体）。启动时调用一次，重复调用无副作用。
///
/// 失败（字体损坏 / GDI 拒绝）不 panic：图标位图画不出来，界面只是少几个字形，
/// 而 `state.iconFont.ready=false` 让自动化能直接断言"字体没装上"，不用靠看图。
pub fn register() -> Result<(), String> {
    if bosun_win::glyph_font::register(FONT_BYTES) {
        Ok(())
    } else {
        Err("AddFontMemResourceExW 拒绝了这份字体（内嵌 TTF 损坏？）".to_string())
    }
}

// ---- DPI ----

/// 当前 UI 缩放比（f32 位模式）。
///
/// 为什么要有全局：图标在位图里按**设备像素**光栅化，而 caption 标题栏的渲染路径
/// （`titlebar::render`）拿不到 `Window`。把缩放比在 `refresh_metrics` 里写一次，
/// 全应用读同一个值——换 DPI 会重新光栅化（缓存键含像素尺寸）。
static SCALE_BITS: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// 写入 UI 缩放比（bridge 每轮 state 从 `window.scale_factor()` 抄一份）。
pub fn set_scale_factor(scale: f32) {
    let scale = if scale.is_finite() && scale > 0.1 { scale } else { 1.0 };
    SCALE_BITS.store(scale.to_bits(), Ordering::Relaxed);
}

/// 读当前 UI 缩放比。
pub fn scale_factor() -> f32 {
    f32::from_bits(SCALE_BITS.load(Ordering::Relaxed))
}

/// 已经光栅化的字形缓存。
///
/// 键 = (语义名, 像素边长, RGB)。上限 256 项：真实界面同时出现的图标不超过二十来种、
/// 三四种颜色、两三个尺寸；超过就整表清空（重新光栅化一张 16px 位图是微秒级），
/// 与 `file_icons::MaterialIcons` 同一套策略。
struct GlyphCache {
    images: HashMap<(&'static str, u32, u32), Arc<gpui::RenderImage>>,
}

static CACHE: LazyLock<Mutex<GlyphCache>> = LazyLock::new(|| {
    Mutex::new(GlyphCache {
        images: HashMap::new(),
    })
});

const MAX_CACHED_GLYPHS: usize = 256;

/// 一个单色图标元素：边长 `size`（逻辑像素）的方盒，字形在盒内居中。
///
/// 为什么要固定方盒：caption/工具条按钮的命中区与图标尺寸无关，图标自己撑开会让
/// 按钮内的对齐每换一个字形就漂一像素。
pub fn icon(name: &str, size: f32, color: Rgba) -> AnyElement {
    icon_inner(name, size, color, false)
}

/// 实心档（选中/激活态）。
pub fn icon_filled(name: &str, size: f32, color: Rgba) -> AnyElement {
    icon_inner(name, size, color, true)
}

/// 把一个字形光栅化成可绘制的位图（按缓存）。失败返回 None，调用方给空占位。
fn glyph_image(
    name: &'static str,
    ch: char,
    size: f32,
    rgb: (u8, u8, u8),
) -> Option<Arc<gpui::RenderImage>> {
    // 设备像素 = 逻辑尺寸 × 缩放比：位图按物理像素光栅化，1:1 贴到屏幕上才是锐的。
    let pixels = ((size * scale_factor()).round() as i32).clamp(4, 128) as u32;
    let packed = ((rgb.0 as u32) << 16) | ((rgb.1 as u32) << 8) | rgb.2 as u32;
    let key = (name, pixels, packed);
    {
        let cache = CACHE.lock().ok()?;
        if let Some(image) = cache.images.get(&key) {
            return Some(image.clone());
        }
    }
    let bitmap = bosun_win::glyph_font::rasterize(FAMILY, ch, pixels as i32, rgb)?;
    let image = Arc::new(render_image(&bitmap));
    let mut cache = CACHE.lock().ok()?;
    if cache.images.len() >= MAX_CACHED_GLYPHS {
        cache.images.clear();
    }
    cache.images.insert(key, image.clone());
    Some(image)
}

/// `GlyphBitmap`（RGBA，直通 alpha）→ GPUI 的 `RenderImage`。
///
/// GPUI 的 RenderImage 存的是 **BGRA**（它的 PNG 解码器也是先 swap 再存），所以要换序。
/// 与 `icons::render_image` 同一条转换；那个函数是私有的，这里只有 6 行，不值得为复用去动
/// 图标子系统的公开面。
fn render_image(bitmap: &bosun_win::glyph_font::GlyphBitmap) -> gpui::RenderImage {
    let mut bytes = bitmap.rgba.clone();
    for pixel in bytes.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(bitmap.width.max(1), bitmap.height.max(1), bytes)
        .unwrap_or_else(|| image::RgbaImage::new(1, 1));
    gpui::RenderImage::new(vec![image::Frame::new(buffer)])
}

fn icon_inner(name: &str, size: f32, color: Rgba, filled: bool) -> AnyElement {
    let key = match GLYPHS.iter().find(|(known, _, _)| *known == name) {
        Some((known, _, _)) => *known,
        None => {
            // 未登记的语义名：给同尺寸空盒，布局不塌，界面上不会出现一个错位的字。
            return div().w(px(size)).h(px(size)).flex_shrink_0().into_any_element();
        }
    };
    let ch = codepoint(name, filled)
        .and_then(char::from_u32)
        .unwrap_or('\u{FFFD}');
    let rgb = (
        (color.r * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.g * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.b * 255.0).round().clamp(0.0, 255.0) as u8,
    );
    match glyph_image(key, ch, size, rgb) {
        Some(image) => img(ImageSource::Render(image))
            .w(px(size))
            .h(px(size))
            .flex_shrink_0()
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        None => div().w(px(size)).h(px(size)).flex_shrink_0().into_any_element(),
    }
}

/// 一次真实的光栅化自检：样本字形真的画出了像素吗。
///
/// "字体注册成功"与"字形能画出来"是两件事，分开报——否则界面空白时无从定位。
pub fn render_probe() -> serde_json::Value {
    let sample = codepoint("close", false)
        .and_then(char::from_u32)
        .map(|ch| bosun_win::glyph_font::rasterize(FAMILY, ch, 16, (0xe8, 0xe8, 0xe8)));
    match sample {
        Some(Some(bitmap)) => serde_json::json!({
            "ok": true,
            "ink": bitmap.has_ink(),
            "size": bitmap.width,
            "scale": scale_factor() as f64,
        }),
        _ => serde_json::json!({
            "ok": false,
            "ink": false,
            "size": 0,
            "scale": scale_factor() as f64,
        }),
    }
}

/// `state.iconFont`：字体与码位表快照。
///
/// `ready` 由真正的注册结果决定（见 `RootView`/bridge 的启动路径），
/// 这里只报"表本身是否自洽"：每个语义名都有码位、码位都在私用区。
pub fn state_json(ready: bool) -> serde_json::Value {
    let entries: Vec<serde_json::Value> = GLYPHS
        .iter()
        .map(|(name, regular, solid)| {
            serde_json::json!({
                "name": name,
                "regular": format!("0x{regular:04X}"),
                "filled": format!("0x{solid:04X}"),
            })
        })
        .collect();
    serde_json::json!({
        "family": FAMILY,
        "ready": ready,
        "glyphs": entries.len(),
        "map": entries,
    })
}
