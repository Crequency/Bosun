//! 控件图标沿用原来的语义名。窗口按当前设备像素生成 SVG 掩码，绘制时再染主题色。
//! 文件类型图标有自己的配色，仍由 file_icons 负责。

use gpui::{
    canvas, div, px, AnyElement, DevicePixels, IntoElement, Rgba, Size, Styled, SvgRenderer,
    SvgSize,
};
use std::sync::Arc;

pub const SIZE_CAPTION: f32 = 13.0;
pub const SIZE_TOOLBAR: f32 = 16.0;
pub const SIZE_TAB_CLOSE: f32 = 12.0;
pub const SIZE_NAV: f32 = 14.0;
pub const SIZE_RAIL: f32 = 18.0;

struct Shape {
    key: &'static str,
    data: &'static str,
}

struct Control {
    name: &'static str,
    regular: Shape,
    filled: Shape,
}

// 16 × 16 设计网格。闭合图形有实心轮廓及镂空细节，箭头等开放图形靠加粗表达激活态。
macro_rules! line {
    ($path:literal, $weight:literal) => {
        concat!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16' width='16' height='16'>",
            "<path fill='none' stroke='black' stroke-linecap='round' stroke-linejoin='round' stroke-width='",
            $weight, "' d='", $path, "'/></svg>"
        )
    };
}

macro_rules! control {
    ($name:literal, $path:literal) => {
        control!(@pair $name, $path, line!($path, "2.15"))
    };
    ($name:literal, $path:literal, $solid:literal) => {
        control!(@pair $name, $path, concat!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16' width='16' height='16'>",
            "<path fill-rule='evenodd' d='", $solid, "'/></svg>"
        ))
    };
    (@pair $name:literal, $path:literal, $filled:expr) => {
        Control {
            name: $name,
            regular: Shape {
                key: concat!("bosun/controls/", $name, "/regular.svg"),
                data: line!($path, "1.4"),
            },
            filled: Shape {
                key: concat!("bosun/controls/", $name, "/filled.svg"),
                data: $filled,
            },
        }
    };
}

#[rustfmt::skip]
const CONTROLS: &[Control] = &[
    control!("copy", "M5 5H14V14H5ZM2 11V2H11"),
    control!("cut", "M6 12A2.25 2.25 0 1 1 1.5 12A2.25 2.25 0 1 1 6 12ZM14.5 12A2.25 2.25 0 1 1 10 12A2.25 2.25 0 1 1 14.5 12ZM5.5 10.5L13 1.5M10.5 10.5L3 1.5"),
    control!("rename", "M6 1.5H10M8 1.5V14.5M6 14.5H10M5 4H1.5V12H5M11 4H14.5V12H11"),
    control!("share", "M8 10V1.5M4.5 5L8 1.5L11.5 5M4 7.5H2V14H14V7.5H12"),
    control!("paste", "M5 3H3V14H13V3H11M5 1.5H11V5H5ZM6 8H10M6 11H9"),
    control!("more", "M2.5 8H3M7.75 8H8.25M13 8H13.5"),
    control!("git-branch", "M4.5 5.5V10.5M4.5 12A1.75 1.75 0 1 1 4.5 15.5A1.75 1.75 0 1 1 4.5 12ZM4.5 1A1.75 1.75 0 1 1 4.5 4.5A1.75 1.75 0 1 1 4.5 1ZM11.5 1A1.75 1.75 0 1 1 11.5 4.5A1.75 1.75 0 1 1 11.5 1ZM11.5 5.5V6.5Q11.5 9 8.5 9H4.5"),
    control!("link", "M6 10L10 6M5 11L4 12A2.8 2.8 0 0 1 0 8L4 4A2.8 2.8 0 0 1 8 4M11 5L12 4A2.8 2.8 0 0 1 16 8L12 12A2.8 2.8 0 0 1 8 12"),
    control!("magnet", "M2 3H5V9A3 3 0 0 0 11 9V3H14V9A6 6 0 0 1 2 9ZM2 6H5M11 6H14"),
    control!("theme-auto", "M14.5 8A6.5 6.5 0 1 1 1.5 8A6.5 6.5 0 1 1 14.5 8ZM8 1.5V14.5",
        "M8 1A7 7 0 1 0 8 15A7 7 0 1 0 8 1ZM8 2.4A5.6 5.6 0 0 1 8 13.6Z"),
    control!("sun", "M11 8A3 3 0 1 1 5 8A3 3 0 1 1 11 8ZM8 1V3M8 13V15M1 8H3M13 8H15M3 3L4.4 4.4M11.6 11.6L13 13M3 13L4.4 11.6M11.6 4.4L13 3"),
    control!("moon", "M13.8 10.3A6.2 6.2 0 0 1 5.7 2.2A6 6 0 1 0 13.8 10.3Z"),
    control!("refresh", "M14 6A6 6 0 1 0 13.5 11M14 2V6H10"),
    control!("info", "M14.5 8A6.5 6.5 0 1 1 1.5 8A6.5 6.5 0 1 1 14.5 8ZM8 7V11M8 4.5V4.8"),
    control!("min", "M2 8H14"),
    control!("max", "M2 2H14V14H2Z", "M1.5 1.5H14.5V14.5H1.5Z"),
    control!("restore", "M2 5H11V14H2ZM5 3V2H14V11H13",
        "M1.5 4.5H11.5V14.5H1.5ZM4.5 1.5H14.5V11.5H13V3H4.5Z"),
    control!("close", "M2.5 2.5L13.5 13.5M13.5 2.5L2.5 13.5"),

    control!("back", "M14 8H2M7 3L2 8L7 13"),
    control!("forward", "M2 8H14M9 3L14 8L9 13"),
    control!("up", "M8 14V2M3 7L8 2L13 7"),
    control!("chevron-down", "M3.5 5.75L8 10.25L12.5 5.75"),
    control!("language", "M14.5 8A6.5 6.5 0 1 1 1.5 8A6.5 6.5 0 1 1 14.5 8ZM1.5 8H14.5M8 1.5C4.2 4.5 4.2 11.5 8 14.5C11.8 11.5 11.8 4.5 8 1.5Z"),
    control!("chevron-up", "M3.5 10.25L8 5.75L12.5 10.25"),
    control!("chevron-left", "M10.25 3.5L5.75 8L10.25 12.5"),
    control!("chevron-right", "M5.75 3.5L10.25 8L5.75 12.5"),
    control!("download", "M8 1.5V10.75M4.5 7.25L8 10.75L11.5 7.25M2 10.5V14.5H14V10.5"),
    control!("add", "M2.5 8H13.5M8 2.5V13.5"),
    control!("check", "M2 8L6 12L14 4"),
    control!("search", "M11.5 6.75A4.75 4.75 0 1 1 2 6.75A4.75 4.75 0 1 1 11.5 6.75ZM10.25 10.25L14 14"),
    control!("filter", "M1.5 2.5H14.5L9.5 8.5V12L6.5 14V8.5Z",
        "M1 2H15L10 8.5V12.5L6 15V8.5Z"),
    control!("view-details", "M2 3.5H3M6 3.5H14M2 8H3M6 8H14M2 12.5H3M6 12.5H14"),
    control!("view-columns", "M1.5 2H14.5V14H1.5ZM5 2V14M9 2V14"),
    control!("view-combined", "M1.5 2H14.5V14H1.5ZM1.5 8H14.5M6 2V8M10 2V8M4 11H12"),
    control!("view-grid", "M2 2H6.5V6.5H2ZM9.5 2H14V6.5H9.5ZM2 9.5H6.5V14H2ZM9.5 9.5H14V14H9.5Z",
        "M1.5 1.5H7V7H1.5ZM9 1.5H14.5V7H9ZM1.5 9H7V14.5H1.5ZM9 9H14.5V14.5H9Z"),
    control!("split-side-by-side", "M3 2H13Q14.5 2 14.5 3.5V12.5Q14.5 14 13 14H3Q1.5 14 1.5 12.5V3.5Q1.5 2 3 2ZM8 2V14",
        "M1 1.5H7.25V14.5H1ZM8.75 1.5H15V14.5H8.75Z"),
    control!("split-stacked", "M3 2H13Q14.5 2 14.5 3.5V12.5Q14.5 14 13 14H3Q1.5 14 1.5 12.5V3.5Q1.5 2 3 2ZM1.5 8H14.5",
        "M1 1.5H15V7.25H1ZM1 8.75H15V14.5H1Z"),

    control!("folder", "M1.5 4Q1.5 2.5 3 2.5H6L8 4.5H13Q14.5 4.5 14.5 6V12Q14.5 13.5 13 13.5H3Q1.5 13.5 1.5 12ZM1.5 6.5H14.5",
        "M1 3Q1 2 2 2H6L8 4H14Q15 4 15 5V13Q15 14 14 14H2Q1 14 1 13Z"),
    control!("folder-open", "M1.5 12V4Q1.5 2.5 3 2.5H6L8 4.5H12Q13 4.5 13 5.5M1.5 13L3.5 7H14.75L12.75 13Z",
        "M1 3Q1 2 2 2H6L8 4H13Q14 4 14 5V5.5H2.5L1 10ZM1 14L3.5 7H15L12.5 14Z"),
    control!("clock", "M14.25 8A6.25 6.25 0 1 1 1.75 8A6.25 6.25 0 1 1 14.25 8ZM8 4V8L11 9.75",
        "M15 8A7 7 0 1 1 1 8A7 7 0 1 1 15 8ZM7.25 3.5V8.5L11 10.75L11.75 9.5L8.75 7.75V3.5Z"),
    control!("desktop", "M3 2.5H13Q14.5 2.5 14.5 4V10Q14.5 11.5 13 11.5H3Q1.5 11.5 1.5 10V4Q1.5 2.5 3 2.5ZM8 11.5V14M5 14H11",
        "M2 2H14Q15 2 15 3V11Q15 12 14 12H9V13.5H11.5V15H4.5V13.5H7V12H2Q1 12 1 11V3Q1 2 2 2Z"),
    control!("hard-drive", "M1.5 9L3.5 3H12.5L14.5 9V13H1.5ZM1.5 9H14.5M11 11H12",
        "M1 8L3 2.5H13L15 8ZM1 9.5H15V14H1ZM10 11H13V12.5H10Z"),
    control!("delete", "M2 4H14M6 4V2H10V4M3.5 4L4.25 14H11.75L12.5 4M6.5 7V11M9.5 7V11",
        "M1.5 3H5V1.5H11V3H14.5V4.5H1.5ZM3 5.5H13L12 14.5H4ZM6 7V12.5H7V7ZM9 7V12.5H10V7Z"),
    control!("eye", "M1 8Q8 -2 15 8Q8 18 1 8ZM10.25 8A2.25 2.25 0 1 1 5.75 8A2.25 2.25 0 1 1 10.25 8Z",
        "M.5 8Q8 -3 15.5 8Q8 19 .5 8ZM11 8A3 3 0 1 1 5 8A3 3 0 1 1 11 8ZM9.5 8A1.5 1.5 0 1 1 6.5 8A1.5 1.5 0 1 1 9.5 8Z"),
    control!("panel-right", "M1.5 2.5H14.5V13.5H1.5ZM10 2.5V13.5",
        "M1 2H15V14H1ZM2.5 3.5H9.5V12.5H2.5Z"),
    control!("panel-left", "M1.5 2.5H14.5V13.5H1.5ZM6 2.5V13.5",
        "M1 2H15V14H1ZM6.5 3.5H13.5V12.5H6.5Z"),
    control!("panel-bottom", "M1.5 2.5H14.5V13.5H1.5ZM1.5 9.5H14.5",
        "M1 2H15V14H1ZM2.5 3.5H13.5V9H2.5Z"),
    control!("history", "M2 2.5V6H5.5M2 6A6.2 6.2 0 1 1 2.5 11M8 4.75V8L10.75 9.75"),
    control!("document", "M3 1.5H9L13 5.5V14.5H3ZM9 1.5V5.5H13M5.75 8.25H10.25M5.75 11H9",
        "M2.5 1H8.5V6H13.5V15H2.5ZM10 1.5L13 4.5H10ZM5 8V9.25H11V8ZM5 11V12.25H9V11Z"),
    control!("settings", "M6.5 1.5H9.5L10 3.25L11.5 4.1L13.25 3.75L14.75 6.25L13.5 7.5V8.5L14.75 9.75L13.25 12.25L11.5 11.9L10 12.75L9.5 14.5H6.5L6 12.75L4.5 11.9L2.75 12.25L1.25 9.75L2.5 8.5V7.5L1.25 6.25L2.75 3.75L4.5 4.1L6 3.25ZM10.5 8A2.5 2.5 0 1 1 5.5 8A2.5 2.5 0 1 1 10.5 8Z",
        "M6 1H10L10.5 3L12 4L14 3.5L15.5 6.5L14 8L15.5 9.5L14 12.5L12 12L10.5 13L10 15H6L5.5 13L4 12L2 12.5L.5 9.5L2 8L.5 6.5L2 3.5L4 4L5.5 3ZM11 8A3 3 0 1 1 5 8A3 3 0 1 1 11 8Z"),
    control!("open-with", "M8.5 2H14V7.5M14 2L7 9M5.5 3H2V14H13V10"),
    control!("shield", "M8 1.5L13.5 3.5V7.5C13.5 10.5 11.5 13 8 14.5C4.5 13 2.5 10.5 2.5 7.5V3.5ZM8 4V11M5.25 7.5H10.75"),
    control!("print", "M4 5V1.75H12V5M4 11H2V5H14V11H12M4 9H12V14H4ZM11.5 7H12"),
    control!("sort", "M3.5 2V14M1 11.5L3.5 14L6 11.5M8 3H15M8 6.5H13M8 10H11"),
    control!("terminal", "M2 2.5H14V13.5H2ZM4.5 5.5L7 8L4.5 10.5M8.5 10.5H11.5"),
    control!("pin", "M7 2L14 9L11.5 9.5L9 12L7 10L3 14M7 2L6.5 4.5L4 7L7 10"),
    control!("archive", "M2 2.5H14V5.5H2ZM3 5.5H13V13.5H3ZM6 8H10"),
    control!("archive-zip", "M3 1.5H10L13.5 5V14.5H3ZM10 1.5V5H13.5M6 2H7M7 4H8M6 6H7M7 8H8M6 10H8V12H6Z"),
    control!("extract", "M8 1.5V10M4.5 6.5L8 10L11.5 6.5M2 10V13.5H14V10"),
    control!("compress", "M1.5 2H6V6.5M6 2L1.5 6.5M14.5 14H10V9.5M10 14L14.5 9.5"),
    control!("file-add", "M7 14H2.5V1.5H9L13 5.5V7M9 1.5V5.5H13M9 11.5H15M12 8.5V14.5"),
    control!("folder-add", "M7 13.5H1.5V3H6L8 5H14V7M1.5 7H9M9 11.5H15M12 8.5V14.5"),
    control!("lock", "M3 7H13V14H3ZM5 7V5A3 3 0 0 1 11 5V7M8 10V11.5"),
    control!("replace", "M2 5H14L11 2M14 11H2L5 14"),
    control!("star", "M8 1.75L10 5.8L14.5 6.5L11.25 9.7L12 14.15L8 12.05L4 14.15L4.75 9.7L1.5 6.5L6 5.8Z"),
    control!("edit", "M3 10.5L10.75 2.75L13.25 5.25L5.5 13H3ZM9.5 4L12 6.5"),
    control!("cloud", "M5 12.5H12A2.7 2.7 0 0 0 12.6 7.2A4 4 0 0 0 5 6.1A3.2 3.2 0 0 0 5 12.5Z"),
    control!("warning", "M8 1.75L15 14H1ZM8 6V9M8 11.5V11.6",
        "M8 1L15.75 14.75H.25ZM7.25 5.5H8.75V10H7.25ZM7.25 11.25H8.75V12.75H7.25Z"),
];

fn lookup(name: &str, filled: bool) -> Option<&'static Shape> {
    let control = CONTROLS.iter().find(|c| c.name == name)?;
    Some(if filled {
        &control.filled
    } else {
        &control.regular
    })
}

pub fn names() -> Vec<&'static str> {
    CONTROLS.iter().map(|c| c.name).collect()
}

pub fn has(name: &str) -> bool {
    lookup(name, false).is_some()
}

pub fn caption_glyph(slot: &str, maximized: bool) -> &'static str {
    match slot {
        "min" => "min",
        "max" if maximized => "restore",
        "close" => "close",
        _ => "max",
    }
}

pub fn icon(name: &str, size: f32, color: Rgba) -> AnyElement {
    icon_inner(name, size, Some(color), false)
}

pub fn icon_filled(name: &str, size: f32, color: Rgba) -> AnyElement {
    icon_inner(name, size, Some(color), true)
}

pub(crate) fn text_icon(name: &str, size: f32) -> AnyElement {
    icon_inner(name, size, None, false)
}

fn icon_inner(name: &str, size: f32, color: Option<Rgba>, filled: bool) -> AnyElement {
    let Some(shape) = lookup(name, filled) else {
        return div().size(px(size)).flex_shrink_0().into_any_element();
    };
    // GPUI 的图集以路径和设备像素尺寸为键。两种状态必须分键，颜色和透明度则可共享掩码。
    // 直接交给窗口绘制静态字节，免去每帧 Svg::data() 为每个控件复制、哈希 SVG。
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let color = color.map_or_else(|| window.text_style().color, Into::into);
            let _ = window.paint_svg(
                bounds,
                shape.key.into(),
                Some(shape.data.as_bytes()),
                Default::default(),
                color,
                cx,
            );
        },
    )
    .size(px(size))
    .flex_shrink_0()
    .into_any_element()
}

fn raster(renderer: &SvgRenderer, shape: &Shape, side: i32) -> Option<Arc<gpui::RenderImage>> {
    let parsed = renderer.parse_svg(shape.data.as_bytes()).ok()?;
    let size = Size::new(DevicePixels(side), DevicePixels(side));
    renderer
        .render_parsed(&parsed, SvgSize::ExactSize(size))
        .ok()
}

fn has_ink(renderer: &SvgRenderer, shape: &Shape, side: i32) -> bool {
    raster(renderer, shape, side).is_some_and(|image| {
        image
            .as_bytes(0)
            .is_some_and(|data| data.chunks_exact(4).any(|p| p[3] != 0))
    })
}

/// 自检实际栅格化每条轮廓。即使 XML 能解析，截断的路径也可能完全透明。
pub fn invalid_shapes() -> Vec<&'static str> {
    let renderer = SvgRenderer::new(Arc::new(()));
    CONTROLS
        .iter()
        .flat_map(|c| [&c.regular, &c.filled])
        .filter(|shape| !has_ink(&renderer, shape, 12))
        .map(|shape| shape.key)
        .collect()
}

/// 继续提供旧探针名 iconFont。图标由当前窗口绘制，scale 只用于探针样本。
pub fn state_json(scale: f32) -> serde_json::Value {
    let side = (SIZE_CAPTION * scale).round().clamp(1., 128.) as i32;
    let renderer = SvgRenderer::new(Arc::new(()));
    let ready = lookup("close", false).is_some_and(|shape| has_ink(&renderer, shape, side));
    let entries: Vec<_> = CONTROLS
        .iter()
        .map(|c| {
            serde_json::json!({
                "name": c.name, "regular": c.regular.key, "filled": c.filled.key
            })
        })
        .collect();
    serde_json::json!({
        "backend": "gpui-svg", "ready": ready, "ok": ready, "ink": ready,
        "size": side, "scale": scale, "glyphs": entries.len(), "map": entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlas_keys_are_distinct_and_every_name_resolves_to_both_shapes() {
        let mut keys = std::collections::HashSet::new();
        for c in CONTROLS {
            for filled in [false, true] {
                let shape = lookup(c.name, filled).unwrap();
                assert!(keys.insert(shape.key), "duplicate key {}", shape.key);
                assert!(!shape.data.contains("<text"));
            }
        }
        assert!(lookup("missing", false).is_none());
    }

    #[test]
    fn masks_have_ink_and_distinct_states_at_small_and_high_dpi_sizes() {
        let renderer = SvgRenderer::new(Arc::new(()));
        for c in CONTROLS {
            for side in [11, 12, 16, 21, 24, 32, 48] {
                let normal = raster(&renderer, &c.regular, side).unwrap();
                let active = raster(&renderer, &c.filled, side).unwrap();
                for image in [&normal, &active] {
                    let data = image.as_bytes(0).unwrap();
                    assert_eq!(data.len(), (side * side * 4) as usize);
                    assert!(
                        data.chunks_exact(4).any(|p| p[3] > 64),
                        "{} at {side}",
                        c.name
                    );
                    assert!(
                        data.chunks_exact(4).any(|p| p[3] == 0),
                        "{} at {side}",
                        c.name
                    );
                }
                assert_ne!(
                    normal.as_bytes(0),
                    active.as_bytes(0),
                    "{} at {side}",
                    c.name
                );
            }
        }
    }
}
