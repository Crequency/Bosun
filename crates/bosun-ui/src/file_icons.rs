//! 文件类型图标：Material Icon Theme 的常用子集（MIT，见 assets/icons/material/LICENSE）。
//!
//! 为什么不用 GPUI 的 svg() 元素：0.3.0 的 Svg 元素只把 SVG 光栅化成**单色 alpha 掩码**，
//! 再用 text_color 染一次色（gpui/src/window.rs paint_animated_svg → render_alpha_mask）。
//! Material 图标靠自身颜色区分类别（pdf 红、word 蓝、video 橙…），染色会把这条信息抹掉。
//! 所以这里走 SvgRenderer::parse_svg + render_parsed：按目标**设备像素**光栅化、保留原色，
//! 结果当成普通图片画。每个 (图标, 像素尺寸) 只光栅化一次——换档/换 DPI 才重新生成，
//! 因此在 16px 与 88px 两档都清晰（矢量重采样，不是位图放大）。
//!
//! 与 Shell 图标的分工（任务书边界）：
//! - **类型图标**（详情行、网格）用 Material：这就是本模块；
//! - **内容预览**（图片/视频首帧，Shell 的 IShellItemImageFactory）继续走
//!   icons::IconState 的 Thumb 路径——那是内容而不是类型；
//! - **只有 Shell 知道真实图标的类型**（.exe/.lnk/.msi/.scr/.cpl/.url 的自带图标）保留 Shell，
//!   白名单写进 mapping.json 的 shellWhitelist，避免这里按扩展名把它们全画成同一个图标。

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use gpui::{
    AnyElement, DevicePixels, ParsedSvg, RenderImage, Size, SvgRenderer, SvgSize,
};
use serde::Deserialize;

/// 图标目录：assets/icons/material/（从上游 npm 包的 icons/ 取子集，34 个 SVG，约 15 KB）。
const MAPPING_JSON: &str = include_str!("../../../assets/icons/material/mapping.json");

/// 命中来源。探针与自检要能区分"按完整文件名命中"和"按扩展名命中"。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchSource {
    FileName,
    Extension,
    Folder,
    FolderOpen,
    /// 未知扩展名 → 通用 file.svg。
    Default,
    /// 交给 Shell（白名单里的可执行/快捷方式）。
    Shell,
}

impl MatchSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FileName => "fileName",
            Self::Extension => "extension",
            Self::Folder => "folder",
            Self::FolderOpen => "folderOpen",
            Self::Default => "default",
            Self::Shell => "shell",
        }
    }
}

/// 一次匹配的结果：icon 是 assets/icons/material/<icon>.svg 的基名。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconMatch {
    pub icon: &'static str,
    pub source: MatchSource,
}

impl IconMatch {
    pub fn svg_name(&self) -> String {
        format!("{}.svg", self.icon)
    }
}

/// 本模块认得的图标名（= 已收录的 SVG 文件名）。
/// 这是一张静态表而不是字符串拼接：mapping.json 里出现表外的名字时按"未收录"处理，
/// 落到默认 file，而不是渲染一个 404 图片。
const ICON_NAMES: &[&str] = &[
    "file",
    "folder",
    "folder-open",
    "pdf",
    "word",
    "table",
    "powerpoint",
    "document",
    "markdown",
    "log",
    "image",
    "svg",
    "video",
    "audio",
    "zip",
    "json",
    "javascript",
    "typescript",
    "rust",
    "python",
    "html",
    "css",
    "sass",
    "xml",
    "yaml",
    "toml",
    "settings",
    "database",
    "font",
    "console",
    "powershell",
    "git",
    "nodejs",
    "tsconfig",
];

fn icon_static(name: &str) -> Option<&'static str> {
    ICON_NAMES.iter().find(|known| **known == name).copied()
}

/// SVG 字节。用 include_bytes! 编进二进制：没有运行时资源目录查找，
/// 便携包/安装包也不会因为漏拷 assets 而丢图标。
pub fn svg_bytes(icon: &str) -> Option<&'static [u8]> {
    Some(match icon {
        "file" => include_bytes!("../../../assets/icons/material/file.svg"),
        "folder" => include_bytes!("../../../assets/icons/material/folder.svg"),
        "folder-open" => include_bytes!("../../../assets/icons/material/folder-open.svg"),
        "pdf" => include_bytes!("../../../assets/icons/material/pdf.svg"),
        "word" => include_bytes!("../../../assets/icons/material/word.svg"),
        "table" => include_bytes!("../../../assets/icons/material/table.svg"),
        "powerpoint" => include_bytes!("../../../assets/icons/material/powerpoint.svg"),
        "document" => include_bytes!("../../../assets/icons/material/document.svg"),
        "markdown" => include_bytes!("../../../assets/icons/material/markdown.svg"),
        "log" => include_bytes!("../../../assets/icons/material/log.svg"),
        "image" => include_bytes!("../../../assets/icons/material/image.svg"),
        "svg" => include_bytes!("../../../assets/icons/material/svg.svg"),
        "video" => include_bytes!("../../../assets/icons/material/video.svg"),
        "audio" => include_bytes!("../../../assets/icons/material/audio.svg"),
        "zip" => include_bytes!("../../../assets/icons/material/zip.svg"),
        "json" => include_bytes!("../../../assets/icons/material/json.svg"),
        "javascript" => include_bytes!("../../../assets/icons/material/javascript.svg"),
        "typescript" => include_bytes!("../../../assets/icons/material/typescript.svg"),
        "rust" => include_bytes!("../../../assets/icons/material/rust.svg"),
        "python" => include_bytes!("../../../assets/icons/material/python.svg"),
        "html" => include_bytes!("../../../assets/icons/material/html.svg"),
        "css" => include_bytes!("../../../assets/icons/material/css.svg"),
        "sass" => include_bytes!("../../../assets/icons/material/sass.svg"),
        "xml" => include_bytes!("../../../assets/icons/material/xml.svg"),
        "yaml" => include_bytes!("../../../assets/icons/material/yaml.svg"),
        "toml" => include_bytes!("../../../assets/icons/material/toml.svg"),
        "settings" => include_bytes!("../../../assets/icons/material/settings.svg"),
        "database" => include_bytes!("../../../assets/icons/material/database.svg"),
        "font" => include_bytes!("../../../assets/icons/material/font.svg"),
        "console" => include_bytes!("../../../assets/icons/material/console.svg"),
        "powershell" => include_bytes!("../../../assets/icons/material/powershell.svg"),
        "git" => include_bytes!("../../../assets/icons/material/git.svg"),
        "nodejs" => include_bytes!("../../../assets/icons/material/nodejs.svg"),
        "tsconfig" => include_bytes!("../../../assets/icons/material/tsconfig.svg"),
        _ => return None,
    })
}

#[derive(Debug, Deserialize)]
struct MappingFile {
    version: String,
    defaults: MappingDefaults,
    #[serde(rename = "shellWhitelist", default)]
    shell_whitelist: Vec<String>,
    #[serde(rename = "fileNames", default)]
    file_names: HashMap<String, String>,
    #[serde(rename = "fileExtensions", default)]
    extensions: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct MappingDefaults {
    file: String,
    folder: String,
    #[serde(rename = "folderExpanded")]
    folder_expanded: String,
}

struct Mapping {
    version: String,
    default_file: &'static str,
    folder: &'static str,
    folder_open: &'static str,
    shell_whitelist: Vec<String>,
    /// 键一律小写：Windows 的文件名不区分大小写，README.MD 与 readme.md 必须同图。
    file_names: HashMap<String, &'static str>,
    extensions: HashMap<String, &'static str>,
}

impl Mapping {
    fn parse(text: &str) -> Self {
        let raw: MappingFile = serde_json::from_str(text).unwrap_or_else(|err| {
            // 映射表是编进二进制的常量：解析失败只能是打包时漏了文件。
            // 退回"全部通用图标"也要能开界面，不能为此 panic。
            eprintln!("[bosun] material mapping 解析失败：{err}");
            MappingFile {
                version: "unknown".to_string(),
                defaults: MappingDefaults {
                    file: "file".to_string(),
                    folder: "folder".to_string(),
                    folder_expanded: "folder-open".to_string(),
                },
                shell_whitelist: Vec::new(),
                file_names: HashMap::new(),
                extensions: HashMap::new(),
            }
        });
        let keep = |value: &str, fallback: &'static str| icon_static(value).unwrap_or(fallback);
        Self {
            version: raw.version,
            default_file: keep(&raw.defaults.file, "file"),
            folder: keep(&raw.defaults.folder, "folder"),
            folder_open: keep(&raw.defaults.folder_expanded, "folder-open"),
            shell_whitelist: raw
                .shell_whitelist
                .into_iter()
                .map(|ext| ext.to_ascii_lowercase())
                .collect(),
            file_names: raw
                .file_names
                .into_iter()
                .filter_map(|(name, icon)| {
                    icon_static(&icon).map(|icon| (name.to_ascii_lowercase(), icon))
                })
                .collect(),
            extensions: raw
                .extensions
                .into_iter()
                .filter_map(|(ext, icon)| {
                    icon_static(&icon).map(|icon| (ext.to_ascii_lowercase(), icon))
                })
                .collect(),
        }
    }
}

static MAPPING: LazyLock<Mapping> = LazyLock::new(|| Mapping::parse(MAPPING_JSON));

/// 主题名与版本（state.iconTheme 与自检共用）。
pub fn theme_name() -> &'static str {
    "material"
}

pub fn theme_version() -> &'static str {
    MAPPING.version.as_str()
}

/// 已收录的图标个数（不是上游的全量 1261 个）。
pub fn icon_count() -> usize {
    ICON_NAMES.len()
}

/// 匹配优先级：目录 → 完整文件名 → 扩展名 → 默认 file。
///
/// dir_expanded 只对目录有意义（folder / folder-open）。文件列表本身不就地展开目录，
/// 所以调用方传 false；树视图若要复用，把展开集合传进来即可。
pub fn match_icon(name: &str, extension: &str, is_dir: bool, dir_expanded: bool) -> IconMatch {
    if is_dir {
        return IconMatch {
            icon: if dir_expanded {
                MAPPING.folder_open
            } else {
                MAPPING.folder
            },
            source: if dir_expanded {
                MatchSource::FolderOpen
            } else {
                MatchSource::Folder
            },
        };
    }
    let lower_name = name.to_ascii_lowercase();
    if let Some(icon) = MAPPING.file_names.get(&lower_name) {
        return IconMatch {
            icon,
            source: MatchSource::FileName,
        };
    }
    let lower_ext = extension.to_ascii_lowercase();
    if !lower_ext.is_empty() && MAPPING.shell_whitelist.iter().any(|ext| *ext == lower_ext) {
        return IconMatch {
            icon: MAPPING.default_file,
            source: MatchSource::Shell,
        };
    }
    if let Some(icon) = MAPPING.extensions.get(&lower_ext) {
        return IconMatch {
            icon,
            source: MatchSource::Extension,
        };
    }
    IconMatch {
        icon: MAPPING.default_file,
        source: MatchSource::Default,
    }
}

/// 该扩展名在网格里是否继续走 Shell 的**内容预览**（缩略图）。
///
/// 只收图片与视频：任务书里"内容预览不换"点名的就是这两类。
/// PDF/Office 也挂在 Shell 的 THUMBNAIL_EXTS 上，但本机实测 GetImage 只回报 kind=icon
/// （没有装 PDF/Office 缩略图处理器时 Shell 给的是类型图标）——那正好是 Material 该接管的部分。
/// 名单比 bosun_win::shell_icons::THUMBNAIL_EXTS 窄是**有意**的：这里决定"网格画什么"，
/// 那边决定"Shell 值不值得试一次缩略图"。
pub fn has_content_preview(extension: &str) -> bool {
    const PREVIEW_EXTS: &[&str] = &[
        "png", "jpg", "jpeg", "jfif", "gif", "bmp", "webp", "tif", "tiff", "heic", "heif", "avif",
        "svg", "dds", "qoi", "mp4", "m4v", "mkv", "mov", "avi", "wmv", "webm", "mpg", "mpeg",
        "flv", "ts", "3gp",
    ];
    PREVIEW_EXTS.contains(&extension.to_ascii_lowercase().as_str())
}

/// 已光栅化的图标缓存。
///
/// 两项容量都很小：34 个图标最多 7 个尺寸（16px 详情 + 32..88 网格），
/// 超过上限就整表清空——重光栅化一个小 SVG 是微秒级，比维护 LRU 顺序更划算。
pub struct MaterialIcons {
    parsed: HashMap<&'static str, Option<Arc<ParsedSvg>>>,
    images: HashMap<(&'static str, u32), Arc<RenderImage>>,
}

/// 光栅化的像素上限：88 DIP 乘高 DPI 也就 200 出头，留余量防止异常缩放撑爆纹理。
const MAX_ICON_PIXELS: u32 = 512;
const MAX_CACHED_IMAGES: usize = 256;

impl Default for MaterialIcons {
    fn default() -> Self {
        Self::new()
    }
}

impl MaterialIcons {
    pub fn new() -> Self {
        Self {
            parsed: HashMap::new(),
            images: HashMap::new(),
        }
    }

    /// 取一张可绘制图标；SVG 缺失或解析失败返回 None，由调用方回退 Shell 图标/占位块。
    pub fn image(
        &mut self,
        renderer: &SvgRenderer,
        icon: &'static str,
        size: f32,
        scale: f32,
    ) -> Option<Arc<RenderImage>> {
        let pixels = ((size.max(1.0) * scale.max(1.0)).ceil() as u32).clamp(1, MAX_ICON_PIXELS);
        if let Some(image) = self.images.get(&(icon, pixels)) {
            return Some(image.clone());
        }
        let bytes = svg_bytes(icon)?;
        let parsed = self
            .parsed
            .entry(icon)
            .or_insert_with(|| renderer.parse_svg(bytes).ok().map(Arc::new));
        let parsed = parsed.as_ref()?;
        let side = Size::new(DevicePixels(pixels as i32), DevicePixels(pixels as i32));
        let image = renderer
            .render_parsed(parsed, SvgSize::ExactSize(side))
            .ok()?;
        if self.images.len() >= MAX_CACHED_IMAGES {
            self.images.clear();
        }
        self.images.insert((icon, pixels), image.clone());
        Some(image)
    }
}

/// 画成元素：size 是逻辑像素，图像按设备像素光栅化，1:1 贴到屏幕上。
pub fn icon_element(image: Arc<RenderImage>, size: f32) -> AnyElement {
    // 复用 icons.rs 的绘制方式（img + Contain），保证与 Shell 图标同一个像素网格。
    crate::icons::icon_element(image, size)
}

/// 探测用的纯查询：给定一个名字（可带扩展名），返回命中结果。
///
/// 与真实渲染走同一个 match_icon，所以探针报的 svg 就是屏幕上那张图。
pub fn probe_name(name: &str) -> IconMatch {
    let trimmed = name.trim();
    // 目录用尾部分隔符表达（"src/"）：这样探针不需要第二个参数。
    if trimmed.ends_with('/') || trimmed.ends_with('\\') {
        return match_icon(trimmed, "", true, false);
    }
    let extension = trimmed
        .rsplit_once('.')
        .map(|(_, ext)| ext)
        .filter(|ext| !ext.is_empty() && !ext.contains('/') && !ext.contains('\\'))
        .unwrap_or("");
    match_icon(trimmed, extension, false, false)
}

/// state.iconTheme：探针与界面读同一份映射表。
pub fn theme_json() -> serde_json::Value {
    serde_json::json!({
        "name": theme_name(),
        "version": theme_version(),
        "mapped": !MAPPING.file_names.is_empty() || !MAPPING.extensions.is_empty(),
        "icons": icon_count(),
        "fileNames": MAPPING.file_names.len(),
        "fileExtensions": MAPPING.extensions.len(),
        "shellWhitelist": MAPPING.shell_whitelist,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_priority_file_name_then_extension_then_default() {
        // 完整文件名优先于扩展名：package.json 不该落成 json 图标。
        assert_eq!(
            match_icon("package.json", "json", false, false).icon,
            "nodejs"
        );
        assert_eq!(match_icon("x.json", "json", false, false).icon, "json");
        assert_eq!(
            match_icon("x.unknownext", "unknownext", false, false).icon,
            "file"
        );
        assert_eq!(match_icon("src", "", true, false).icon, "folder");
        assert_eq!(match_icon("src", "", true, true).icon, "folder-open");
        // 白名单交给 Shell，不在这里猜图标。
        assert_eq!(
            match_icon("x.exe", "exe", false, false).source,
            MatchSource::Shell
        );
    }

    #[test]
    fn every_mapping_icon_has_svg_bytes() {
        for icon in ICON_NAMES {
            let bytes = svg_bytes(icon).unwrap_or_else(|| panic!("{icon} 缺少 svg"));
            assert!(bytes.starts_with(b"<svg"), "{icon}.svg 不是 <svg 开头");
        }
    }
}
