//! Bosun 的 Win32 / COM 层。
//!
//! 约束（plan-rust-rewrite §3 + ADR 0014）：
//! - 只用 `windows` crate，不混用 `winapi`；
//! - 所有 `unsafe` 与句柄转换集中在本 crate，`bosun-ui` / `bosun-core` 不出现裸 HWND；
//! - 这里传 `isize` 而不是 HWND，是为了让上层（UI、app）不依赖 `windows` 类型，
//!   句柄仍然只在 Win32 边界内被解释成 HWND。
//!
//! 现有这些块：DPI 查询、Mica 设置、窗口截屏（WGC + PrintWindow 降级）、PrintWindow 用的
//! GDI 位图、M2a 的 `shell_icons`（Shell 图标 / 缩略图 + LRU 缓存 + 后台线程池）、
//! M2b1 的 `context_menu`（原生 IContextMenu：查询 / 弹出 / 执行）、M2b2 的
//! `drag_drop`（CF_HDROP 出站数据对象 / IDropSource / 入站落盘）、M2b2b1 的
//! `file_ops`（IFileOperation 串行队列 + 进度水槽 + 取消），以及 M2c 的三块 ——
//! `clipboard`（系统剪贴板的 CF_HDROP + Preferred DropEffect）、`undo_ops`
//! （撤销栈的执行侧）、`recycle`（从回收站还原：回收站命名空间 + 还原动词）。

pub mod capture;
pub mod clipboard;
pub mod context_menu;
pub mod context_menu_manager;
pub mod dpi;
pub mod drag_drop;
pub mod drop_feedback;
// M3b：卷枚举（左侧栏"此电脑"的数据源：快速层 + 后台卷层）。
pub mod drives;
// 环境变量：HKCU\Environment / HKLM\...\Environment 的注册表读写、校验与变更通知。
pub mod env_vars;
pub mod file_ops;
// W3：按需文件夹大小（共享线程池 / 每卷 lane / 暂定缓存）。
pub mod folder_size;
pub mod gdi;
// i18n “跟随系统”：只读当前 Windows 用户默认 locale。
pub mod locale;
// M4 spike：WebView2 的父窗口句柄（GPUI 顶层 HWND 的唯一转换点）。
pub mod host_window;
pub mod mica;
// M3b：已知文件夹（左侧栏"快速访问"六个标准目录，走 SHGetKnownFolderPath）。
pub mod places;
// M2c：从回收站还原（撤销"删除到回收站"的逆操作，走 Shell 回收站命名空间的还原动词）。
pub mod recycle;
// W2：Restart Manager 占用者诊断（只读；失败时明确 unavailable）。
pub mod restart_manager;
// M4：预览页 webCommand 的 open/reveal（ShellExecuteW / explorer /select）。
pub mod shell_open;
pub mod shell_icons;
mod thumb_disk_cache;
// M2c：撤销的执行侧（把 bosun-core::undo 的逆操作描述变成队列动作）。
pub mod undo_ops;
// P3：壁纸亮度采样（SPI_GETDESKWALLPAPER → 平均亮度 → surfaceAlpha）。
pub mod wallpaper;
// P3：无边框窗口的 NC 语义（caption 悬停采样 + 8 DIP 缩放边框）。
pub mod window_chrome;
pub mod wgc;
pub mod share;

pub mod everything;
pub mod git_workspace;
pub mod batch_rename;
pub mod archive_credentials;
