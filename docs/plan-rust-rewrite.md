# Rust + GPUI 重写实施计划（v1.0.0-alpha）

- 状态：**M0 已完成**（提交 `5ff76ee`）；M1 待启动
- 基线：旧线 `v0.3.1`（`560a9c9`）；新线 `v1.0.0-alpha.N`
- 决策：[ADR 0014](adr/0014-rust-gpui-rewrite.md)、[ADR 0015](adr/0015-vscode-shell-layout.md)（工作区外壳）
- 评估与数据：[plan-rust-gpui-eval.md](plan-rust-gpui-eval.md)

## 0. 硬约束（先读这个）

1. **产品决策不重来**。ADR 0003 / 0005 / 0006 / 0011 / 0013 的结论照做，只是换语言。
2. **用户数据不能丢**。`settings.json` 与 `session.json` 的 **schema 必须原样兼容**（旧文件能被新程序直接读），
   否则升级即丢布局与 24 项设置。Rust 侧用 `serde` 结构体 1:1 对应，读取后写回保持字段顺序与默认值语义。
3. **验收协议原样复刻**：`--debug-pipe <name>` 命名管道 + 每行一个 JSON 命令；`--self-test` 输出
   `SELF-TEST: ALL PASSED` 且退出码 0；`--path` 隔离；`--no-crash-helper`。旧脚本 `scripts/ui.ps1` 不改就能用。
4. **测试隔离**：自动化只碰 `D:\Temp\Bosun-Test\`；不模拟真实键鼠。
5. **每轮交付留一个运行中的实例并给 PID**（保留旧约定）。

## 1. 开工前必须完成（M-1，1 天）

| # | 事项 | 为什么 |
|---|---|---|
| P1 | 用旧线构建一次 **release**，把 setup / zip / `--self-test` 输出 / `state` 输出存档到 `.meta` | 对拍基准；代码删了以后重建不出来 |
| P2 | 截 15 张基线图（主界面、3 种视图、预览各类型、设置窗口、右键菜单、150% DPI） | 观感验收唯一依据 |
| P3 | 记录 3 条性能基线：10 万项目录打开耗时、框选 30 步耗时、进程树 RSS | 新实现必须"不劣于" |
| P4 | 装工具链：`rustup` + VS Build Tools（MSVC）+ Win11 SDK（含 `fxc.exe`） | GPUI 强制 D3D11，release 需编 shader |
| P5 | 确认 `fxc` 可用（`GPUI_FXC_PATH`），跑通 GPUI 官方 hello world | 构建链路不通谈不了任何里程碑 |

## 2. 仓库结构

```
Cargo.toml                 # [workspace]
crates/
  bosun-core/              # 纯逻辑，可单测：Location / EntrySource / 排序 / 会话与设置 / URI 解析
  bosun-win/               # 全部 Win32/COM：窗口 chrome、Mica、IContextMenu、拖放、缩略图、
                           #   Shell 图标、Everything IPC、IFileOperation 队列、剪贴板
  bosun-preview/           # WebView2 宿主（webview2-com）、PDF、视频、工具栈状态
  bosun-ui/                # GPUI views：文件面板、分栏、侧栏、设置窗口、对话框、预览工具
  bosun-app/               # bin：入口、参数、debug bridge、self-test
web/preview/               # 原样复用（1009 行）
docs/                      # ADR 与笔记原样保留，新增 notes-rust-*.md
scripts/                   # bootstrap.ps1（改）、ui.ps1（不改）、package.ps1（改）
packaging/bosun.iss        # 保留，改源路径
third_party/webview2/      # 保留 WebView2Loader.dll
```

删除：`src/` 全部、`qml/` 全部、`CMakeLists.txt`、`.toolchain/`、CMakePresets。

## 3. 依赖选型

| 用途 | 选择 | 备注 |
|---|---|---|
| UI | `gpui` + `gpui_platform` **=0.3.0**（锁定） | 0.3.0 刚 @2026-12-09 发布；pre-1.0，升级单独评估 |
| Win32/COM | `windows` crate | 不要混用 `winapi` |
| WebView2 | `webview2-com`（0.39.x） | 微软前端绑定，替代手写 `webview2_abi.h`（1268 行） |
| 序列化 | `serde` + `serde_json` | 必须兼容旧 schema |
| 异步/线程池 | GPUI 自带 + `std::thread` | 不引入 tokio 全量，除非需要 named pipe |
| 命名管道 | `windows` 原生 API 或 `tokio::net::windows::named_pipe` | 只做 debug bridge |
| PDF 光栅化 | WinRT `Windows.Data.Pdf`（`windows` crate） | 保留旧路径；封面失败兜底逻辑照搬 |
| 视频抽帧 | 继续 `std::process::Command` 调 `ffmpeg` | 旧实现就是 CLI，无需 ffmpeg-next |
| 视频播放 | `ffmpeg` 解码 + D3D11 纹理自绘 | 或用社区 `alhazen-gpui`，M4 评估 |
| PDF 阅读器 | WebView2（Chromium） | 同 ADR 0013，不变 |

## 4. 里程碑

| 里程碑 | 内容 | 协作日 | 验收 |
|---|---|---|---|
| **M0 清场与骨架** ✅ | 归档基线（见 §1）、删旧代码一个 commit、workspace 五个 crate、GPUI 窗口 + Mica + 无边框标题栏、`--self-test` 空壳、`--debug-pipe` 协议 + 12 条命令（state/shot/resize/click/press/key/quit…） | 4–5 | `ui.ps1` 能对空窗口跑通 `state` 与 `shot`；截图与旧版窗口几何一致 |
| **M1 文件列表** | `Location` / `EntrySource` / `FsSource` 移植、`uniform_list` 十万行、框选与竖条、5 种视图、排序分组、会话持久化 | 9–11 | 10 万项打开耗时 ≤ 旧基线；框选 30 步 ≤ 旧基线；state 断言与旧版字段一致 |
| **M2 Shell 交互** | `IShellItemImageFactory` 缩略图 + `SHGetFileInfo` 图标（含异步池与缓存）、`IContextMenu` 原生右键、双向拖放、`IFileOperation` 队列 + 撤销栈、快捷键 | 9–11 | 与 Explorer 逐项对照；右键第三方扩展可见；Explorer 拖入拖出往返正常 |
| **M3 外壳与导航** | VSCode 式外壳（ADR 0015）：左侧栏/右侧栏/中央区/下栏/状态栏/命令面板；中央区保留分栏树 + 页签；导航树、此电脑、回收站 | 8–10 | 布局持久化与旧版 JSON 双向兼容；命令面板可执行核心命令 |
| **M4 预览子系统** | WebView2 child HWND 叠 D3D11 表面、路径白名单 + `bosun.local` 虚拟主机 + Range、PDF 封面/单击全屏、视频、图片旋转镜像、工具栈拖拽调高/临时展开、空闲销毁 | 9–11 | `http://bosun.local/app/` 页面零改动可跑；`webProbe` 断言全过；RSS 回收 ≥ 旧版 |
| **M5 设置与打磨** | 设置窗口 24 项、对话框、toast、空/错状态、高 DPI 多屏 | 4–5 | 24 项与旧版逐项对照，改动实时生效 |
| **M6 发版** | 性能基线、8h 挂机、`package.ps1` 出 Inno Setup + zip、CI `cargo` 化、README/文档 | 4–5 | `v1.0.0-alpha` 可装可卸；手测清单通过 |

合计 **45–55 协作日**（比评估的 39–56 略收窄，因为探针与前端可复用）。

## 5. 迁移顺序（照抄清单）

这些逻辑**可以直接对照旧文件移植**，不需要重新设计：

| 旧文件 | 行数 | 迁移到 | 注意 |
|---|---|---|---|
| `src/core/navigation_tree_model.cpp` | 903 | `bosun-core` | 懒加载逻辑 |
| `src/platform/shell_context_menu.cpp` | 1857 | `bosun-win` | 菜单项构造与图标提取，最值钱的一块 |
| `src/platform/web_surface.cpp` | 1592 | `bosun-preview` | 宿主侧逻辑（几何、白名单、命令），页面不动 |
| `src/core/everything_index.cpp` | 665 | `bosun-win` | IPC 结构体照抄，别改成 SDK 链接方式 |
| `src/platform/pdf_render.cpp` | 689 | `bosun-preview` | 页缓存与异步 |
| `src/core/this_pc_source.cpp` | 623 | `bosun-core` | 容量/卷标枚举 |
| `src/core/file_operations.cpp` | 424 | `bosun-win` | 换 `IFileOperation` 时保留现有语义 |
| `src/dev/debug_bridge.cpp` | 911 | `bosun-app` | 命令表 1:1，字段名不改 |

## 6. 风险

| 风险 | 触发条件 | 对策 |
|---|---|---|
| **WebView2 合成**（GPUI #14） | M4 时几何/遮挡/焦点不对 | **M0 就做 spike**；不行则预览宿主退回独立顶层窗口（牺牲内嵌观感），不阻塞其余里程碑 |
| GPUI 破坏性变更 | `cargo update` 后编译炸 | 锁 0.3.0，升级单独开任务；不追 main |
| `IContextMenu` unsafe COM | 第三方扩展或属性页崩 | 全部调用收在 `bosun-win::shell_menu` 一处，不散落；panic 边界包一层 |
| 中文输入法 | 设置/重命名输入框 | M0 就测；有 `ImmSetCompositionWindow` 但需实测 |
| 观感回退 | 无边框/Mica/阴影 | P2 基线图逐张对照，每里程碑出图 |
| 范围膨胀 | 顺手补功能 | 范围以本文件为准，加需求走新里程碑 |

## 7. 明确不做（本线）

- 托盘图标、原生菜单栏（自绘菜单已够）
- 跨平台（Windows x64 专用不变）
- Office 预览真落地（M4 保持"用系统程序打开"或状态提示，不阻塞）
- 无障碍等级（GPUI 有 accesskit，但不作为验收项）
