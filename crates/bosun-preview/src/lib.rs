//! 预览子系统占位 crate。
//!
//! 职责（M4 实现，plan-rust-rewrite §4）：
//! - WebView2 宿主：`web/preview/`（1009 行前端原样复用）挂到 GPUI 的 D3D11 表面上，
//!   几何/遮挡/焦点由宿主算，页面侧零改动；
//! - 路径白名单与 `bosun.local` 虚拟主机（含 Range 请求）——旧线在 `web_surface.cpp`，
//!   属于必须照抄的安全边界，不要在新实现里"顺手简化"；
//! - PDF：WinRT `Windows.Data.Pdf` 光栅化 + 页缓存，封面失败兜底逻辑照搬；
//! - 视频：`ffmpeg` CLI 抽帧 + D3D11 纹理自绘，工具栈（旋转/镜像/展开）状态机。
//!
//! M0 不落地任何代码：先让整个 workspace 编译、运行、探针连通，
//! 预览的合成风险（GPUI issue #14）按计划在 M0 结束前做 spike，不阻塞其余里程碑。
//!
//! 为什么单独成 crate：它是唯一需要 WebView2 运行时与 COM apartment 的模块，
//! 隔离出来才能保证 `bosun-ui` 的单元测试不依赖 WebView2 安装。

// M4 spike：WebView2 宿主。验证目标是「子窗口能否稳定叠在 GPUI 的 DComp 表面上」，
// 不是完整预览；完整实现的入口会在这条结论之后才排期。
pub mod webview;
