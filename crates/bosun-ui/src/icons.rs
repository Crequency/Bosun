//! 文件列表的图标/缩略图状态。
//!
//! 分工：Win32 与缓存都在 `bosun_win::shell_icons`（背景线程也在那边），这里只做三件事：
//! 1. **请求去重与额度控制**：一帧里同一行只会投一次任务，排队由缓存的在途集合兜住；
//! 2. **GPUI 侧的对象**：把 RGBA 位图转成 `RenderImage`（按 BGRA 存），并按 LRU 留住，
//!    否则每帧新建 RenderImage 会让渲染器的图集无限增长；
//! 3. **只画视口内的行**：请求点在行/格子的渲染函数里，uniform_list 只会为可见行调用它们。
//!
//! 降级策略：线程池起不来、Shell 拒绝、没有缩略图处理器 —— 一律返回 `None`，
//! 由调用方继续画占位方块。图标永远不是"列表能不能用"的前提。

use std::sync::Arc;

use bosun_core::Entry;

use crate::{file_icons, icon_font, theme};
use bosun_win::shell_icons::{
    key_for, CacheStats, IconBitmap, IconCache, IconJob, IconKey, IconVariant, IconWorkers,
    LruCache, WORKER_THREADS,
};
use gpui::{
    div, img, px, AnyElement, ImageSource, IntoElement, ObjectFit, ParentElement, RenderImage, Styled,
    StyledImage,
};

/// 已解码图标的额度：每项 ≤ 96×96×4 ≈ 36 KB，512 项约 18 MB 显存。
const IMAGE_CACHE_CAPACITY: usize = 512;

/// 一条目录项里"算图标键"要用的字段。
///
/// 抄出来而不是持借用：渲染时 root.panel 要可变借用去发请求，
/// 而 Entry 还借在 root.panel.model 上。
#[derive(Debug, Clone)]
pub struct IconSpec {
    pub path: String,
    pub extension: String,
    pub is_dir: bool,
    pub modified: u64,
    pub size: u64,
}

impl IconSpec {
    pub fn from_entry(entry: &Entry) -> Self {
        Self {
            path: entry.path.to_string(),
            extension: entry.extension.to_string(),
            is_dir: entry.is_dir(),
            modified: entry.modified,
            size: entry.size,
        }
    }
}

/// Shared 16 DIP icon for a file row, including custom folder and Shell icons.
pub(crate) fn small_file_icon(
    material: &mut file_icons::MaterialIcons,
    shell: &mut IconState,
    renderer: &gpui::SvgRenderer,
    spec: &IconSpec,
    name: &str,
    is_dir: bool,
    scale: f32,
) -> AnyElement {
    let image = is_dir.then(|| shell.custom_folder(&spec.path, IconVariant::Small.pixels(scale), spec.modified))
        .flatten()
        .map(|image| icon_element(image, 16.))
        .or_else(|| {
            let choice = file_icons::match_icon(name, &spec.extension, is_dir, false);
            if choice.source == file_icons::MatchSource::Shell {
                return None;
            }
            material.image(renderer, choice.icon, 16., scale)
                .map(|image| file_icons::icon_element(image, 16.))
        })
        .or_else(|| shell.request(IconVariant::Small, spec, scale).map(|image| icon_element(image, 16.)));
    match image {
        Some(image) => div().size(px(16.)).flex_shrink_0().mx(px(4.)).child(image).into_any_element(),
        None => icon_block(is_dir, 16.),
    }
}

pub(crate) fn icon_block(is_dir: bool, size: f32) -> AnyElement {
    let (glyph, color) = if is_dir {
        ("folder", theme::folder_icon())
    } else {
        ("document", theme::file_icon())
    };
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .mx(px(4.0))
        .child(icon_font::icon(glyph, size, color))
        .into_any_element()
}

pub struct IconState {
    cache: Arc<IconCache>,
    missing: LruCache<IconKey, ()>,
    images: LruCache<IconKey, Arc<RenderImage>>,
    workers: Option<IconWorkers>,
    thumbs_enabled: bool,
}

impl Default for IconState {
    fn default() -> Self {
        Self::new()
    }
}
impl IconState {
    pub fn new() -> Self {
        Self {
            cache: Arc::new(IconCache::with_defaults()),
            missing: LruCache::new(IMAGE_CACHE_CAPACITY),
            images: LruCache::new(IMAGE_CACHE_CAPACITY),
            // 线程池起不来（极端资源耗尽）时降级成"永远画占位方块"，列表本身照常可用。
            workers: IconWorkers::new(WORKER_THREADS).ok(),
            thumbs_enabled: thumbs_enabled_from_env(),
        }
    }

    /// 取一张可绘制的图标；没命中就投后台任务并返回 `None`（本帧画占位方块）。
    pub fn request(
        &mut self,
        variant: IconVariant,
        spec: &IconSpec,
        scale: f32,
    ) -> Option<Arc<RenderImage>> {
        let pixels = variant.pixels(scale);
        let key = key_for(
            variant,
            &spec.path,
            spec.is_dir,
            &spec.extension,
            spec.modified,
            spec.size,
            pixels,
        );
        self.request_icon(key, pixels, spec.is_dir, self.thumbs_enabled && variant == IconVariant::Thumb, false)
    }

    pub(crate) fn folder_icon(&mut self, path: &str, scale: f32) -> Option<Arc<RenderImage>> {
        self.custom_folder(path, IconVariant::Small.pixels(scale), 0)
    }

    pub(crate) fn custom_folder(&mut self, path: &str, pixels: u32, modified: u64) -> Option<Arc<RenderImage>> {
        let key = IconKey::File { variant: IconVariant::Small, path: path.replace('/', "\\"), modified, size: 0, pixels };
        self.request_icon(key, pixels, true, false, true)
    }

    pub(crate) fn drive_icon(&mut self, root: &str, pixels: u32, volume_serial: u64) -> Option<Arc<RenderImage>> {
        let key = IconKey::File {
            variant: IconVariant::Thumb,
            path: root.to_owned(),
            modified: volume_serial,
            size: 0,
            pixels,
        };
        // 真实盘根交给 Shell，才能拿到系统盘标识和用户自定义的卷图标。
        if self.missing.get(&key).is_some() {
            return None;
        }
        self.request_icon(key, pixels, true, false, false)
    }

    fn request_icon(&mut self, key: IconKey, pixels: u32, is_dir: bool, thumbnails: bool, custom_folder_only: bool) -> Option<Arc<RenderImage>> {
        if let Some(image) = self.images.get(&key).cloned() {
            // 已是可绘制对象：这是最快路径，但要计入命中，否则统计只跟到位图缓存这一层。
            self.cache.record_hit();
            return Some(image);
        }
        if let Some(bitmap) = self.cache.get(&key) {
            let image = render_image(&bitmap);
            self.images.insert(key, image.clone());
            return Some(image);
        }

        if custom_folder_only && self.missing.get(&key).is_some() { return None; }
        let Some(workers) = &self.workers else {
            return None;
        };
        // 在途集合同时做去重：同一个键在一帧里被多行请求时只投一次。
        if !self.cache.begin(&key) {
            return None;
        }
        let mut job = match &key {
            IconKey::Class { class, .. } => IconJob::for_class(key.clone(), class, pixels),
            IconKey::File { path, .. } => IconJob::for_file(
                key.clone(),
                path,
                is_dir,
                pixels,
                thumbnails,
            ),
        };
        job.custom_folder_only = custom_folder_only;
        if !workers.enqueue(job) {
            // 队列满（快速滚动刷过几百行）：撤销登记，下一帧还会再试；
            // 不撤销的话这个键会永远停在"在途"，再也发不出去。
            self.cache.cancel(&key);
        }
        None
    }

    /// 把后台结果收进缓存。返回本次落地的条数（>0 说明需要重绘）。
    ///
    /// 这里只搬位图、不建 `RenderImage`：等下一帧 `request` 命中时再建，
    /// 这样"滚过去但没停"的行不会白白解码成纹理对象。
    pub fn poll(&mut self) -> usize {
        let Some(workers) = &self.workers else {
            return 0;
        };
        let mut accepted = 0;
        while let Ok(result) = workers.results().try_recv() {
            if result.bitmap.is_none() {
                self.missing.insert(result.key.clone(), ());
            }
            if self.cache.complete(&result.key, result.bitmap) {
                accepted += 1;
            }
        }
        accepted
    }

    /// 还有图标在排队/加载中：主线程轮询据此决定下一帧多久来。
    pub fn is_busy(&self) -> bool {
        self.cache.stats().inflight > 0
    }

    pub fn stats(&self) -> CacheStats {
        self.cache.stats()
    }

    pub fn thumbs_enabled(&self) -> bool {
        self.thumbs_enabled
    }

    /// 切目录：旧目录的在途请求作废（键属于旧视图，结果回来也没人要）。
    pub fn abandon(&mut self) {
        self.cache.abandon_inflight();
    }
}

/// 缩略图开关：默认开。`BOSUN_THUMBS=0` 可在 Shell 缩略图处理器拖慢进程时整体关掉
/// —— 视频/PDF 处理器是第三方代码，设置界面（M5）之前先留这个运行期开关。
fn thumbs_enabled_from_env() -> bool {
    match std::env::var_os("BOSUN_THUMBS") {
        Some(value) => value != "0",
        None => true,
    }
}

/// `IconBitmap`（RGBA，直通 alpha）→ GPUI 的 `RenderImage`。
///
/// GPUI 的 RenderImage 存的是 **BGRA**（它的 PNG 解码器也是先 swap 再存），所以这里换序；
/// 用 image::Frame 包装只是容器类型要求，字节序由我们负责。
pub(crate) fn render_image(bitmap: &IconBitmap) -> Arc<RenderImage> {
    let mut bytes = bitmap.rgba.clone();
    for pixel in bytes.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(bitmap.width.max(1), bitmap.height.max(1), bytes)
        .unwrap_or_else(|| image::RgbaImage::new(1, 1));
    Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]))
}

/// 画成元素。`size` 是逻辑像素，GPUI 按 dpiScale 自己缩放到物理像素。
pub fn icon_element(image: Arc<RenderImage>, size: f32) -> AnyElement {
    let dimensions = image.size(0).map(|dimension| u32::from(dimension).max(1) as f32);
    let scale = size / dimensions.width.max(dimensions.height);
    // 用真实长宽比约束图片元素本身，避免高 DPI 下竖图的绘制范围超出正方形槽位。
    div().size(px(size)).flex().items_center().justify_center().flex_shrink_0()
        .child(
            img(ImageSource::Render(image))
                .w(px(dimensions.width * scale))
                .h(px(dimensions.height * scale))
                .flex_shrink_0()
                .object_fit(ObjectFit::Fill),
        )
        .into_any_element()
}
