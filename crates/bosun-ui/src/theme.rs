//! 颜色与尺寸常量。
//!
//! 数值直接取自旧线 QML（`#1b1b1b` / `#151515` 等），目的是 M0 截图与旧基线能直接对比；
//! 等 M5 做设置窗口时再抽成主题表。

use gpui::{px, rgb, rgba, Pixels, Rgba};

/// 标题栏高度（逻辑像素）。旧线 QML 的 captionRow 也是 48。
pub const TITLEBAR_HEIGHT: f32 = 48.0;
/// 标题栏按钮宽度：48 高配 46 宽，和 Win11 原生 caption 按钮的比例一致。
pub const CAPTION_BUTTON_WIDTH: f32 = 46.0;
/// 状态栏高度。
pub const STATUS_BAR_HEIGHT: f32 = 26.0;

pub fn titlebar_height() -> Pixels {
    px(TITLEBAR_HEIGHT)
}

pub fn caption_button_width() -> Pixels {
    px(CAPTION_BUTTON_WIDTH)
}

pub fn status_bar_height() -> Pixels {
    px(STATUS_BAR_HEIGHT)
}

/// 标题栏底色：开着 Mica 时必须透明，否则系统 backdrop 被盖住。
pub fn titlebar_background(mica: bool) -> Rgba {
    if mica {
        rgba(0x00000000)
    } else {
        rgb(0x1b1b1b)
    }
}

/// 内容区底色：Mica 下用半透明深色（~80%），让材质透出来但文字仍然可读。
///
/// 这里**不能**用 `rgb()` 不透明色：整个窗口的 D3D11 表面已按 alpha 预乘合成，
/// 只要任何一层铺满不透明色，Mica 就被彻底盖住（M0 第一次验收就是这么失败的）。
/// 0xcc ≈ 80%：壁纸细节能透出，正文对比度还能接受。
pub fn panel_background(mica: bool) -> Rgba {
    if mica {
        rgba(0x1b1b1bcc)
    } else {
        rgb(0x1b1b1b)
    }
}

/// 状态栏底色。Mica 下同样必须半透明，否则窗口底部会形成一条"实心"横带。
pub fn status_bar_background(mica: bool) -> Rgba {
    if mica {
        rgba(0x1b1b1bdc)
    } else {
        rgb(0x151515)
    }
}

/// 主文字色。
pub fn text_primary() -> Rgba {
    rgb(0xe8e8e8)
}

/// 次要文字色（状态栏、占位提示）。
pub fn text_secondary() -> Rgba {
    rgb(0x9a9a9a)
}

/// 悬停高亮（caption 按钮）。
pub fn hover_background() -> Rgba {
    rgba(0xffffff14)
}

/// 关闭按钮的悬停色，与系统 caption 一致。
pub fn close_hover_background() -> Rgba {
    rgb(0xc42b1c)
}