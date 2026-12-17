//! 预览子系统（M4）。
//!
//! 职责（plan-rust-rewrite §4）：
//! - **WebView2 宿主**：`web/preview/`（1009 行前端原样复用）挂到 GPUI 的 D3D11/DComp 表面上，
//!   几何/遮挡/焦点由宿主算，页面侧零改动；生命周期见 `webview.rs` 的头注释。
//! - **虚拟主机**：`https://bosun.local` 上供 `/app/*`（嵌入前端）、
//!   `/file/<编码路径>`（带 Range）、`/pdfthumb`、`/pdfinfo`；
//!   磁盘访问受路径白名单约束，越权 403。
//! - **PDF**：WinRT `Windows.Data.Pdf` 光栅化（`pdf.rs`，MTA 工作线程 + 超时），
//!   封面失败由页面侧兜底。
//! - **选择集与空闲销毁**在 `bosun-ui` 的 RootView 里决策（它才知道面板可见性/最小化），
//!   这里只负责下发消息、重放选择集与干净销毁。
//!
//! 视频不再走 `ffmpeg` 抽帧：页面把 `/file/` 直接交给 `<video>`，
//! Chromium 自己解码与 seek（Range 就是为它做的）。
//!
//! 为什么单独成 crate：它是唯一需要 WebView2 运行时与 COM apartment 的模块，
//! 隔离出来才能保证 `bosun-ui` 的单元测试不依赖 WebView2 安装。
//! `route.rs` 是纯逻辑（无 COM），所以 `--self-test` 能直接覆盖白名单与 Range。

// M4：WebView2 宿主（虚拟主机 / 选择集 / 空闲销毁）。
mod file_response;
pub mod webview;
// M4：虚拟主机的纯逻辑（URL 解码 / Range / 路径白名单 / MIME）。
// 独立成模块是为了让安全边界能被 --self-test 直接覆盖，而不是只能手测。
pub mod route;
// M4：PDF 封面与页数（WinRT Windows.Data.Pdf，MTA 工作线程）。
pub mod pdf;
#[cfg(target_os = "windows")]
mod viewer;
#[cfg(target_os = "windows")]
pub use viewer::warms_editor;
