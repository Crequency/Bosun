//! PDF 元数据与封面：WinRT `Windows.Data.Pdf`。
//!
//! 为什么不用第三方 PDF 库：页数/首页尺寸/封面位图这三件事系统已经有一个
//! 和 Edge 阅读器同源的实现（`Windows.Data.Pdf`），第三方库要多背一个解析器与字体依赖，
//! 还不能保证与 Chromium 阅读器看到的是同一页。
//!
//! 线程模型：所有调用都在**本模块新起的 MTA 线程**上做。
//! 原因：`IAsyncOperation::get()` 会阻塞等待完成，如果在 WebView2 的 STA 线程上调用、
//! 而完成回调又要回到同一个消息泵，就会死锁（spike 踩坑 3 的同类问题）。MTA 线程不需要泵消息，
//! 调用方（WebView2 的资源回调 / 探针）只是同步等结果，且带超时兜底。

use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::core::{HSTRING, Interface};
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::StorageFile;
use windows::Storage::Streams::{DataReader, IInputStream, InMemoryRandomAccessStream};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

/// 注意：**不要**显式设置 `PdfPageRenderOptions.BitmapEncoderId`。
///
/// 本机实测（Windows 11 26200 + WinRT）：把 PngEncoderId 写进去，
/// `RenderWithOptionsToStreamAsync` 会以 E_FAIL（"未指定的错误"）失败；
/// 不设置时默认编码器就是 PNG（输出以 `89 50 4E 47` 开头，见 `png_dimensions` 的断言）。
/// 这是 WinRT 侧的行为差异，不是我们传错了接口——所以这里靠"默认 PNG + 校验 IHDR"，
/// 不靠 GUID。

/// 单次 PDF 操作的超时。实测 360KB 的 3 页 PDF 首页渲染 60–200ms，
/// 3s 已经很宽松；超时宁可让页面显示"封面不可用"的兜底，也不能卡住宿主线程。
const PDF_TIMEOUT: Duration = Duration::from_secs(5);

/// PDF 基本信息。
#[derive(Clone, Debug, PartialEq)]
pub struct PdfInfo {
    pub pages: u32,
    /// 首页尺寸（PDF 单位，1/96 英寸；与 WinRT `PdfPage.Size` 同口径）。
    pub page_width: f32,
    pub page_height: f32,
}

/// 首页封面位图（PNG）。
#[derive(Clone, Debug)]
pub struct PdfThumb {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub info: PdfInfo,
}

/// 读页数与首页尺寸。
pub fn info(path: &str) -> Result<PdfInfo, String> {
    let path = path.to_string();
    run_mta(move || {
        let doc = open(&path)?;
        read_info(&doc)
    })
}

/// 渲染某一页为 PNG，目标宽度为 `dest_width`（高度按页面比例）。
///
/// `page` 是 0 基序号；越界按最后一页处理（封面请求永远只用 0）。
pub fn render_thumb(path: &str, page: u32, dest_width: u32) -> Result<PdfThumb, String> {
    let path = path.to_string();
    run_mta(move || render(&path, page, dest_width.max(32)))
}

/// 在一个新的 MTA 线程里跑一段 WinRT 代码，带超时。
///
/// 超时后线程被 detach（不再 join），它自己会随着 `get()` 返回而退出；
/// 这里不能 kill 线程，但泄露一个等待中的线程远比卡住宿主便宜。
fn run_mta<T: Send + 'static>(job: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("bosun-pdf".to_string())
        .spawn(move || {
            let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let ok = init.is_ok();
            let result = job();
            if ok {
                unsafe { CoUninitialize() };
            }
            let _ = tx.send(result);
        });
    if spawned.is_err() {
        return Err("pdf: 无法启动工作线程".to_string());
    }
    match rx.recv_timeout(PDF_TIMEOUT) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(format!(
            "pdf: WinRT 调用超过 {}ms 未返回",
            PDF_TIMEOUT.as_millis()
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("pdf: 工作线程异常退出".to_string()),
    }
}

/// 把路径规范成 WinRT `StorageFile` 接受的形式。
///
/// 实测（Windows 11 26200，同一份 PDF 的三种写法）：
/// - `D:Temp...a.pdf` → OK；
/// - `D:/Temp/.../a.pdf` → E_INVALIDARG（"指定的路径…过长"，其实是 WinRT 不认正斜杠）；
/// - `\?D:Temp...a.pdf` → 同样失败（StorageFile 不接受 verbatim 前缀）。
///
/// 所以只做两件事：统一成反斜杠、剥掉 verbatim 前缀（含 `\?UNC\` → `\`）。
/// **不要**在这里加长路径前缀——加了反而打不开。
pub fn winrt_path(path: &str) -> String {
    let mut text = path.trim().replace('/', "\\");
    let lower = text.to_ascii_lowercase();
    if lower.starts_with(r"\\?\unc\") {
        // \?UNCservershare → \servershare
        text = format!(r"\\{}", &text[8..]);
    } else if lower.starts_with(r"\\?\") {
        text = text[4..].to_string();
    } else if lower.starts_with(r"\\.\") {
        text = text[4..].to_string();
    }
    text
}

fn open(path: &str) -> Result<PdfDocument, String> {
    if !std::path::Path::new(path).is_file() {
        return Err(format!("pdf: 文件不存在 {path}"));
    }
    // WinRT 只接受反斜杠路径（见 winrt_path 的实测记录）。
    let native = winrt_path(path);
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(native.as_str()))
        .map_err(|err| format!("pdf: GetFileFromPathAsync: {}", err.message()))?
        .join()
        .map_err(|err| format!("pdf: 打开文件失败: {}", err.message()))?;
    PdfDocument::LoadFromFileAsync(&file)
        .map_err(|err| format!("pdf: LoadFromFileAsync: {}", err.message()))?
        .join()
        .map_err(|err| format!("pdf: 解析 PDF 失败: {}", err.message()))
}

fn read_info(doc: &PdfDocument) -> Result<PdfInfo, String> {
    let pages = doc
        .PageCount()
        .map_err(|err| format!("pdf: PageCount: {}", err.message()))?;
    if pages == 0 {
        return Err("pdf: 文档没有页面".to_string());
    }
    let page = doc
        .GetPage(0)
        .map_err(|err| format!("pdf: GetPage: {}", err.message()))?;
    let size = page
        .Size()
        .map_err(|err| format!("pdf: PdfPage.Size: {}", err.message()))?;
    Ok(PdfInfo {
        pages,
        page_width: size.Width,
        page_height: size.Height,
    })
}

fn render(path: &str, page_index: u32, dest_width: u32) -> Result<PdfThumb, String> {
    let started = Instant::now();
    let doc = open(path)?;
    let info = read_info(&doc)?;
    let index = page_index.min(info.pages - 1);
    let page = doc
        .GetPage(index)
        .map_err(|err| format!("pdf: GetPage({index}): {}", err.message()))?;

    let options = PdfPageRenderOptions::new()
        .map_err(|err| format!("pdf: PdfPageRenderOptions: {}", err.message()))?;
    options
        .SetDestinationWidth(dest_width)
        .map_err(|err| format!("pdf: SetDestinationWidth: {}", err.message()))?;

    let stream = InMemoryRandomAccessStream::new()
        .map_err(|err| format!("pdf: InMemoryRandomAccessStream: {}", err.message()))?;
    page.RenderWithOptionsToStreamAsync(&stream, &options)
        .map_err(|err| format!("pdf: RenderWithOptionsToStreamAsync: {}", err.message()))?
        .join()
        .map_err(|err| format!("pdf: 渲染失败: {}", err.message()))?;

    let length = stream
        .Size()
        .map_err(|err| format!("pdf: stream.Size: {}", err.message()))?;
    if length == 0 {
        return Err("pdf: 渲染结果是空流".to_string());
    }
    stream
        .Seek(0)
        .map_err(|err| format!("pdf: stream.Seek: {}", err.message()))?;
    let input: IInputStream = stream
        .cast()
        .map_err(|err| format!("pdf: IRandomAccessStream → IInputStream: {}", err.message()))?;
    let reader = DataReader::CreateDataReader(&input)
        .map_err(|err| format!("pdf: CreateDataReader: {}", err.message()))?;
    reader
        .LoadAsync(length as u32)
        .map_err(|err| format!("pdf: DataReader.LoadAsync: {}", err.message()))?
        .join()
        .map_err(|err| format!("pdf: 读取渲染结果失败: {}", err.message()))?;
    let mut png = vec![0u8; length as usize];
    reader
        .ReadBytes(&mut png)
        .map_err(|err| format!("pdf: DataReader.ReadBytes: {}", err.message()))?;

    // PNG 的 IHDR 就在固定偏移上：拿它当"位图真的生成了"的校验，同时省掉一次解码。
    let (width, height) = png_dimensions(&png).unwrap_or((dest_width, 0));
    if width == 0 || height == 0 {
        return Err(format!(
            "pdf: 渲染结果不是有效 PNG（{} 字节, {}ms）",
            png.len(),
            started.elapsed().as_millis()
        ));
    }
    Ok(PdfThumb {
        png,
        width,
        height,
        info,
    })
}

/// 从 PNG 字节里读宽高（IHDR：8 字节签名 + 4 长度 + 4 类型 + 4 宽 + 4 高）。
pub fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || &png[1..4] != b"PNG" || &png[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    Some((width, height))
}
