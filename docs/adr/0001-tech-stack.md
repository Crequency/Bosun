# ADR 0001 — 技术栈：Qt 6.8 LTS + C++20 + MinGW-w64（项目内自包含）

- 状态：已接受
- 日期：2026-10-20

## 背景

Bosun 要实现对 OneCommander 的对标：多工作区、多视图、文件预览，以及更深的 Windows
原生集成（OLE 拖放、CF_HDROP 剪贴板、系统右键菜单、IPreviewHandler 预览）。跨平台被确认为
一等需求，最终选定 Qt。

## 备选方案与结论

| 方案 | 跨平台 | Windows Shell 集成 | 性能 | 结论 |
|---|---|---|---|---|
| WPF (.NET) | 否 | 强 | 强 | 放弃：不满足跨平台 |
| WinUI 3 | 否 | 弱（DataPackage 受限、ItemsRepeater 无拖放） | 中 | 放弃 |
| Avalonia | 是 | 弱（需与框架抢 OLE target） | 强 | 放弃：Shell 层代价过高 |
| **Qt 6** | 是 | 强（原生 IDropTarget/IDropSource） | 强 | **采纳** |
| egui / iced / slint | 是 | 极弱（拖入有、拖出无、无系统菜单） | 极强 | 放弃 |
| ImGui | 部分 | 无 | 极强 | 放弃：不适合消费级桌面应用 |

Qt 的 Windows 拖放由 QWindowsOleDropTarget（IDropTarget）与 QWindowsOleDropSource
（IDropSource）原生实现，CF_HDROP 双向转换为手写 DROPFILES 结构；任意 Windows 剪贴板
格式可通过 application/x-qt-windows-mime;value="..." 读写。

## 决策

1. 框架：Qt 6.8 LTS（Quick/QML 前端 + C++20 内核）。
2. 编译器：MinGW-w64 13.1（Qt 官方配套工具链，msvcrt 运行时）。
3. 工具链位置：全部落在 <repo>/.toolchain/，不写注册表、不改系统/用户环境变量；
   删除该目录即完全回滚。
4. 不使用容器：目标平台是 Windows，容器无桌面会话、无 Win32 Shell COM，无法验证
   核心集成能力（详见 ADR 0002）。

## 后果

- 优点：可移植、可回滚、无全局污染；换机器只需重跑 bootstrap。
- 优点：MinGW 免安装、免 VS 依赖，调试用 gdb / Qt Creator。
- 代价：Qt 官方 MinGW 包使用 msvcrt 运行时，不能混用 UCRT 版 MinGW。
- 代价：Windows 上的最终验收（拖放、菜单、预览、Mica）必须在宿主执行，CI 只能覆盖逻辑层。

## 备注

Qt 6.10+ 的在线仓库目录结构变更为 qt6_XXXX/qt6_XXXX_mingw/，当前 aqtinstall 3.3.0
尚不支持（仍按两层同名目录拼接）；升级 Qt 前需先确认 aqt 兼容性，或手动解析 Updates.xml。
