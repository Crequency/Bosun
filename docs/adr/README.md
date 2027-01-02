# 架构决策记录 (ADR)

| 编号 | 标题 | 状态 |
|---|---|---|
| [0001](0001-tech-stack.md) | 技术栈：Qt 6.8 LTS + C++20 + MinGW-w64 | 已接受 |
| [0002](0002-dev-environment.md) | 开发环境：宿主原生 + 项目内自包含工具链 | 已接受 |
| [0003](0003-shell-context-menu.md) | 右键菜单走 Windows 原生 IContextMenu | 已接受 |
| [0004](0004-native-preview-host.md) | 预览面板用 IPreviewHandler 承载原生预览 | 已接受 |
| [0005](0005-mica-backdrop.md) | 系统 Mica backdrop + frameless 自绘标题栏 | 已接受 |
| [0006](0006-workspace-layout.md) | 工作区布局：分栏树 + 自算矩形 + 右侧工具边栏 | 已接受 |
| [0007](0007-search-backends.md) | 全盘搜索优先对接 Everything，缺失时回退本地索引 | 已接受 |
| [0008](0008-context-menu.md) | 右键菜单：Win11 风格自绘 + Shift 走系统原生 | 已接受 |
| [0009](0009-everything-only-search.md) | 搜索强依赖 Everything，移除本地索引（取代 0007） | 已接受 |
| [0011](0011-location-abstraction.md) | Location 抽象：fs / thispc / recycle / search 统一为 URI | 已接受 |
| [0013](0013-webview2-preview-surface.md) | 预览窗格改用单一 WebView2 渲染面（取代 QML 原生工具栈渲染） | 已接受 |
| [0014](0014-rust-gpui-rewrite.md) | 技术栈切换到 Rust + GPUI，重写全部代码（取代 0001） | 已接受 |
| [0015](0015-vscode-shell-layout.md) | 工作区外壳改为 VSCode 式布局（部分取代 0006） | 已接受 |
| [0016](0016-backdrop-composition-fallback.md) | Windows 26H2 的材质 fallback：进程内模糊壁纸（不影响 25H2 默认路径） | 已接受 |
| [0017](0017-content-views.md) | 内容视图共用当前目录与选择模型 | 已接受 |
| [0018](0018-workspace-i18n.md) | 工作区独立语言与编译期 UI 词典 | 已接受 |

记录格式：背景 / 备选方案 / 决策 / 后果。
