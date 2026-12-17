//! 26H2 的进程内材质：把系统壁纸按窗口在屏幕上的位置裁切，画在自己的客户区里。
//!
//! 为什么不是系统控制器 + 承载窗口：26H2 的 DWM 不再给 GPUI 这种无重定向位图的
//! DirectComposition 窗口画 backdrop，而 `MicaController` 只能画进另一个合成窗口，
//! 于是那版实现给每个窗口垫了一个承载窗口。用户实测的结论是"拖拽极其不跟手"——
//! 拖动宿主时承载窗口要逐帧 `SetWindowPos` 追赶，且跨窗口的系统模糊拿不到宿主背后的
//! 内容，亚克力退化成与云母同级的壁纸模糊。进程内绘制没有这两个结构性问题：
//! 材质与内容在同一个窗口里同帧更新，拖动时不会错位。
//!
//! 代价写清楚：**不会模糊"窗口背后的其他窗口"**，只模糊壁纸。这是系统不向进程暴露
//! 跨窗口内容的必然结果，也是这条路线的已知边界（`docs/adr/0016`）。
//!
//! 性能：壁纸只在启动时解一次、模糊一次（`bosun_win::wallpaper::frosted`），每帧只改
//! 图片元素的偏移量，拖动/resize 期间零重算。底图按虚拟桌面整张保存，窗口移动时
//! "透出"的是同一张图的不同区域，所以拖动时画面不会重糊、也不会闪烁。

use std::sync::{Arc, OnceLock};

use gpui::{
    AnyElement, ImageSource, IntoElement, ObjectFit, ParentElement, RenderImage, Styled,
    StyledImage, Window, div, img, px,
};

/// 一张已经模糊好、覆盖整个虚拟桌面的壁纸底图。
struct Frost {
    image: Arc<RenderImage>,
    /// 底图覆盖的虚拟桌面物理像素矩形，与 `wallpaper::Frosted::screen` 同源。
    screen: (i32, i32, i32, i32),
}

/// 壁纸底图能不能用。用不了（纯色背景 / 解码失败）时调用方必须退回纯色，
/// 否则半透明的面板色会直接铺在窗口的清屏色上。
pub fn available() -> bool {
    get().is_some()
}

fn get() -> Option<&'static Frost> {
    static FROST: OnceLock<Option<Frost>> = OnceLock::new();
    FROST
        .get_or_init(|| {
            let frosted = bosun_win::wallpaper::frosted()?;
            // GPUI 的 RenderImage 存 BGRA（它的 PNG 解码器也是先换序再存），
            // 与 `icons::render_image` 保持同一口径。
            let mut bytes = frosted.rgba.clone();
            for pixel in bytes.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            let buffer = image::RgbaImage::from_raw(frosted.width, frosted.height, bytes)?;
            Some(Frost {
                image: Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])),
                screen: frosted.screen,
            })
        })
        .as_ref()
}

/// 铺满窗口的模糊壁纸层。
///
/// GPUI 的 `Window::bounds()` 给出窗口客户区左上角的**屏幕逻辑坐标**（Windows 平台的
/// `WM_MOVE` 语义就是客户区原点），乘 DPI 缩放得到物理像素；减去虚拟桌面原点后就是
/// "这块窗口应该透出底图的哪一段"。图片元素按整张虚拟桌面大小绘制、用负偏移对齐，
/// 因此拖动时只有 `left/top` 变化，不需要重新解码或模糊。
///
/// `origin` 是这层元素所在的容器在窗口内的逻辑偏移（主窗口为 0；菜单卡带阴影内边距、
/// 还在展开动画里会被整体上移，所以要把它算进去，否则底图会跟着卡片一起漂）。
pub fn layer(window: &Window, origin: (f32, f32)) -> Option<AnyElement> {
    let frost = get()?;
    let (vx, vy, vw, vh) = frost.screen;
    if vw <= 0 || vh <= 0 {
        return None;
    }
    let scale = window.scale_factor().max(0.1);
    let bounds = window.bounds();
    let left = -((bounds.origin.x.as_f32() * scale - vx as f32) / scale) - origin.0;
    let top = -((bounds.origin.y.as_f32() * scale - vy as f32) / scale) - origin.1;
    Some(
        div()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .size_full()
            // 窗口本身会裁掉越界内容，但显式裁切能让场景里少留一张超大的可见四边形。
            .overflow_hidden()
            .child(
                img(ImageSource::Render(frost.image.clone()))
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(vw as f32 / scale))
                    .h(px(vh as f32 / scale))
                    .flex_shrink_0()
                    .object_fit(ObjectFit::Fill),
            )
            .into_any_element(),
    )
}
