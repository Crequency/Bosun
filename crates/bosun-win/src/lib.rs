//! Bosun 的 Win32 / COM 层。
//!
//! 约束（plan-rust-rewrite §3 + ADR 0014）：
//! - 只用 `windows` crate，不混用 `winapi`；
//! - 所有 `unsafe` 与句柄转换集中在本 crate，`bosun-ui` / `bosun-core` 不出现裸 HWND；
//! - 这里传 `isize` 而不是 HWND，是为了让上层（UI、app）不依赖 `windows` 类型，
//!   句柄仍然只在 Win32 边界内被解释成 HWND。
//!
//! M0 只有四块：DPI 查询、Mica 设置、窗口截屏（WGC + PrintWindow 降级）、PrintWindow 用的
//! GDI 位图。缩略图、Shell 图标、IContextMenu、IFileOperation 按 M2 加在 `shell` / `thumbnails` 模块。

pub mod capture;
pub mod dpi;
pub mod gdi;
pub mod mica;
pub mod wgc;
