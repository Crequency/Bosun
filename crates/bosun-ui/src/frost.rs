//! 26H2 的进程内材质：把系统壁纸按窗口所在显示器的位置 cover 映射后，画在自己的客户区里。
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
//! 性能：每个显示器只解一次、模糊一次（`bosun_win::wallpaper::frosted_for_monitor`），
//! 每帧只改图片元素的偏移量，拖动/resize 期间零重算。缓存记录显示器拓扑签名，热插拔或
//! 分辨率变化时整批失效重建；窗口所在显示器变化时按新的显示器矩形取对应纹理。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use bosun_win::wallpaper::{self, ScreenRect};
use gpui::{
    AnyElement, Bounds, IntoElement, ParentElement, RenderImage, Styled, Window, canvas, div, point,
    px, size,
};

/// 一张已经模糊好、覆盖单个显示器的壁纸底图。
struct Frost {
    image: Arc<RenderImage>,
    /// 底图覆盖的显示器物理像素矩形，与 `wallpaper::Frosted::screen` 同源。
    monitor: ScreenRect,
}

/// 按显示器矩形缓存纹理，并用显示器拓扑签名整体失效。
///
/// 拓扑变化（热插拔、分辨率/排列变化）后旧显示器矩形可能已经不存在，缓存必须整批
/// 清掉；同拓扑下移动窗口只需按新显示器矩形查找，不会重复模糊。
struct FrostCache<V> {
    topology: Vec<ScreenRect>,
    entries: HashMap<ScreenRect, V>,
}

impl<V> FrostCache<V> {
    fn new() -> Self {
        Self { topology: Vec::new(), entries: HashMap::new() }
    }

    /// 拓扑没变返回 false；变了就清空缓存并返回 true。
    fn sync_topology(&mut self, topology: &[ScreenRect]) -> bool {
        if self.topology.as_slice() == topology {
            return false;
        }
        self.topology = topology.to_vec();
        self.entries.clear();
        true
    }

    fn get(&self, monitor: ScreenRect) -> Option<&V> {
        self.entries.get(&monitor)
    }

    fn insert(&mut self, monitor: ScreenRect, value: V) {
        self.entries.insert(monitor, value);
    }
}

type Cache = FrostCache<Option<Frost>>;

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(FrostCache::new()))
}

fn build_frost(monitor: ScreenRect) -> Option<Frost> {
    let frosted = wallpaper::frosted_for_monitor(monitor)?;
    // GPUI 的 RenderImage 存 BGRA（它的 PNG 解码器也是先换序再存），
    // 与 `icons::render_image` 保持同一口径。
    let mut bytes = frosted.rgba;
    for pixel in bytes.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(frosted.width, frosted.height, bytes)?;
    Some(Frost {
        image: Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])),
        monitor,
    })
}

/// 取指定显示器的底图；失败结果也缓存，避免壁纸解不开时每帧重复解码。
fn texture_for(monitor: ScreenRect) -> Option<(Arc<RenderImage>, ScreenRect)> {
    let topology = wallpaper::monitor_rects();
    let mut cache = cache().lock().ok()?;
    cache.sync_topology(&topology);
    if let Some(entry) = cache.get(monitor) {
        return entry.as_ref().map(|frost| (frost.image.clone(), frost.monitor));
    }
    let built = build_frost(monitor);
    let result = built.as_ref().map(|frost| (frost.image.clone(), frost.monitor));
    cache.insert(monitor, built);
    result
}

/// 壁纸底图能不能用。用不了（纯色背景 / 解码失败）时调用方必须退回纯色，
/// 否则半透明的面板色会直接铺在窗口的清屏色上。
pub fn available() -> bool {
    texture_for(wallpaper::primary_monitor_rect()).is_some()
}

/// 铺满窗口的模糊壁纸层，按窗口所在显示器做 cover 映射并用圆角裁切。
///
/// GPUI 的 `Window::bounds()` 给出窗口客户区左上角的**屏幕逻辑坐标**（Windows 平台的
/// `WM_MOVE` 语义就是客户区原点），乘 DPI 缩放得到物理像素；减去显示器原点后就是
/// "这块窗口应该透出底图的哪一段"。底图按显示器矩形大小绘制、用负偏移对齐，因此拖动时
/// 只有偏移量变化，不需要重新解码或模糊。`radius` 是卡片/窗口的圆角（逻辑像素），
/// `overflow_hidden` 只能按矩形裁切，圆角内的壁纸层必须交给 `paint_image` 裁。
pub fn layer(window: &Window, radius: f32) -> Option<AnyElement> {
    let hwnd = bosun_win::host_window::hwnd_of(window);
    let monitor = hwnd
        .and_then(wallpaper::monitor_rect_for_window)
        .unwrap_or_else(wallpaper::primary_monitor_rect);
    let (texture, monitor) = texture_for(monitor)?;
    if monitor.2 <= 0 || monitor.3 <= 0 {
        return None;
    }
    let scale = window.scale_factor().max(0.1);
    let bounds = window.bounds();
    let left = (monitor.0 as f32 - bounds.origin.x.as_f32() * scale) / scale;
    let top = (monitor.1 as f32 - bounds.origin.y.as_f32() * scale) / scale;
    let width = monitor.2 as f32 / scale;
    let height = monitor.3 as f32 / scale;
    let corner = px(radius.max(0.0));
    Some(
        div()
            .absolute()
            .left(px(0.0))
            .top(px(0.0))
            .size_full()
            .child(
                canvas(|_, _, _| (), move |bounds, _, window, _| {
                    let image_bounds = Bounds::new(point(px(left), px(top)), size(px(width), px(height)));
                    let _ = window.paint_image(bounds, image_bounds, corner.into(), texture.clone(), 0, false);
                })
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .size_full(),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_change_invalidates_cached_textures() {
        let monitor = (0, 0, 1920, 1080);
        let topology = vec![monitor, (1920, 0, 1920, 1080)];
        let mut cache: FrostCache<u32> = FrostCache::new();
        assert!(cache.sync_topology(&topology));
        cache.insert(monitor, 7);
        assert!(!cache.sync_topology(&topology));
        assert_eq!(cache.get(monitor), Some(&7));

        // 热插拔/排列变化：旧显示器的缓存必须失效。
        let changed = vec![monitor];
        assert!(cache.sync_topology(&changed));
        assert_eq!(cache.get(monitor), None);
    }

    #[test]
    fn a_monitor_without_a_cached_texture_is_built_on_demand() {
        let left = (0, 0, 1920, 1080);
        let right = (1920, 0, 2560, 1440);
        let mut cache: FrostCache<u32> = FrostCache::new();
        cache.sync_topology(&[left, right]);
        cache.insert(left, 1);
        assert_eq!(cache.get(left), Some(&1));
        assert_eq!(cache.get(right), None);
        cache.insert(right, 2);
        assert_eq!(cache.get(right), Some(&2));
    }
}
