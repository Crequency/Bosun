//! Bosun 崩溃看门狗与崩溃记录（纯 Win32，不依赖 GPUI / WebView2）。
//!
//! 目录职责：
//! - `protocol` / `state`：可单测的最小协议与判定/限流状态机（不碰 Win32）；
//! - `report` / `sanitize` / `logging`：有上限的崩溃 JSON、脱敏、滚动日志；
//! - `crash`：主进程的 panic hook 与 Windows unhandled exception filter；
//! - `client`：主进程侧 —— 当前用户 ACL 的命名管道服务端、拉起看门狗、发心跳/退出信号；
//! - `win`：看门狗进程侧的 Win32 封装（等进程、TaskDialog、打开日志、重启）。
//!
//! 看门狗二进制（`bosun-watchdog.exe`）只依赖本 crate 与 windows，不链接 GPUI；
//! 主进程崩溃后它仍能弹原生 TaskDialog。详细设计见 `docs/notes-crash-watchdog.md`。

#![cfg(windows)]

pub mod client;
pub mod crash;
pub mod logging;
pub mod protocol;
pub mod report;
pub mod sanitize;
pub mod state;
pub mod util;
pub mod win;
