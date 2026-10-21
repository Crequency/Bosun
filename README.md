# Bosun

高性能 Windows 文件资源管理器，对标 OneCommander：多工作区、多视图、文件预览，
以及更深的 Windows 原生集成（拖拽 / Ctrl C-V / Shell 菜单 / 预览处理器）。

技术栈：**Qt 6.8 LTS + C++20 + MinGW-w64 13.1**（决策见 [docs/adr/](docs/adr/)）。

![UI snapshot](docs/images/ui-snapshot.png)

## 目录结构

```
Bosun/
├─ .toolchain/          # 项目内工具链（Qt 6.8.3 + MinGW，约 1.76 GB，不入版本库）
├─ build/               # 构建产物（不入版本库）
├─ docs/
│  ├─ adr/              # 架构决策记录
│  ├─ images/           # UI 快照
│  └─ dev-notes.md      # 开发笔记：构建/验证/测试隔离/踩坑（接手必读）
├─ scripts/
│  ├─ bootstrap.ps1     # 首次引导：建 venv + 下载 Qt / MinGW（多镜像回退）
│  ├─ env.ps1           # 进入开发环境（仅当前进程）
│  ├─ build.ps1         # 一键配置 + 构建
│  ├─ run.ps1           # 一键运行
│  └─ capture.ps1       # 启动并截取窗口（开发期验证）
├─ src/
│  ├─ main.cpp          # 入口（含 --screenshot 快照参数）
│  ├─ core/             # 纯 C++ 逻辑（索引 / 排序 / 操作队列）
│  └─ platform/         # Windows 集成层（OLE 拖放 / 剪贴板 / Shell COM）
├─ Main.qml             # 主窗口
├─ FilePane.qml         # 文件窗格
└─ tests/
```

## 环境

工具链**完全落在项目目录内**，不修改系统 PATH、注册表或用户环境变量。
删除 `.toolchain/` 即可完全回滚。

当前机器已就绪：

| 组件 | 版本 | 位置 |
|---|---|---|
| Qt | 6.8.3 (win64_mingw) | `.toolchain/qt/6.8.3/mingw_64` |
| MinGW-w64 | 13.1.0 | `.toolchain/qt/Tools/mingw1310_64` |
| CMake | 4.4.4（系统） | — |
| Ninja | 1.13.2（系统） | — |

### 重新引导（换机器 / 换版本）

```powershell
.\scripts\bootstrap.ps1          # 首次，约 1.2 GB 下载
.\scripts\bootstrap.ps1 -Force   # 强制重装
```

## 构建与运行

```powershell
.\scripts\build.ps1              # 配置 + 构建（debug）
.\scripts\run.ps1                # 运行

# 或者手动：
. .\scripts\env.ps1
cmake --preset debug
cmake --build --preset debug
.\build\debug\bin\Bosun.exe
```

### UI 快照（无干扰验证）

程序内置 `--screenshot` 参数，直接把窗口内容渲染成 PNG 后退出，
不依赖桌面置顶，可用于 develop 期对比和将来的 UI 回归测试：

```powershell
.\build\debug\bin\Bosun.exe --screenshot build\ui.png
```

## 当前状态

### 已完成

- [x] 项目内自包含工具链（Qt 6.8.3 LTS + MinGW 13.1）
- [x] 三栏布局：导航侧栏 / 双窗格 / 预览面板，FluentWinUI3 样式
- [x] 目录枚举（`FindFirstFileExW` + `FIND_FIRST_EX_LARGE_FETCH`，工作线程 + 分批插入）
- [x] 多标签（每标签独立模型与历史）、多窗格、会话持久化
- [x] 详细信息视图（名称/大小/修改时间/类型 + 列头排序）与图标网格视图（`--view icons`）
- [x] 面包屑导航、地址栏跳转、前进/后退/上一级历史
- [x] 快速访问（主目录/桌面/文档/下载/图片/音乐/视频）与驱动器列表（带卷标）
- [x] Shell 类型图标（`SHGetFileInfoW` + `QQuickImageProvider`，按扩展名缓存）
- [x] 图片缩略图（`IShellItemImageFactory::GetImage`，异步 + 磁盘缓存 + 失败回退图标）
- [x] 实时名称过滤
- [x] 文件操作：复制 / 移动 / 回收站删除 / 重命名 / 新建文件夹 / 新建文件（冲突自动改名）
- [x] 剪贴板：`CF_HDROP` + `Preferred DropEffect`
- [x] OLE 拖放：拖入（`DropArea`）与拖出（`QDrag`）
- [x] 预览面板：文本（含 dotfile）/ 图片 / 文件属性
- [x] `IPreviewHandler` 原生预览宿主：PDF（Edge 处理器）/ DOCX（Office 预览器）在面板内真实渲染，
      几何跟随窗口缩放；没有处理器的格式（如 mp4）或初始化失败时自动降级为面板自带预览，不留空子窗口
- [x] 右键菜单：条目上弹 **Windows 原生 Shell 菜单**（`IContextMenu`，带出 7-Zip / Git 等扩展项），
      空白区域弹自绘菜单（打开 / 复制 / 剪切 / 粘贴 / 重命名 / 删除 / 新建 / 刷新 / 资源管理器定位）
- [x] 多选：Ctrl 点击切换、Shift 点击范围、Ctrl+A 全选、Esc 取消、空白区域拖拽框选
      （拖动过程中实时高亮被框住的项）；复制 / 剪切 / 删除 / 拖出全部走多选路径（重命名限单选）
- [x] 全盘索引与搜索：NTFS USN 日志优先（需管理员），无权限时 16 线程 `FindFirstFileExW` 回退；
      工具栏搜索框 + 结果浮层（Ctrl+F），百万级条目内存过滤 ≈27 ns/条；
      回车/点击结果直接跳到所在目录并选中该文件（滚动到可见）
- [x] 界面：Tab 内全宽地址栏（前进/后退/上级/刷新 + 面包屑↔输入态），
      Fluent System Icons（MIT）图标按钮（`components/Icons.qml`、`components/IconButton.qml`）
- [x] **应用内调试接口**：`--debug-pipe <名字>` + `scripts/ui.ps1`，用命名管道投递
      state / click / press / release / move / drag / key / type / resize / shot / quit，
      事件直接注入窗口事件链，自动化验证不抢系统鼠标、也不需要窗口在前台
- [x] 自测入口 `--self-test`、快照入口 `--screenshot`、视图参数 `--view`、
      测试隔离参数 `--path <dir>`、搜索验证入口 `--search <q> --search-root <dir>`、
      UI 验证钩子 `--demo-menu` / `--demo-search <text>` / `--demo-preview <file>`

### 待办

- [ ] USN 路线在管理员环境复验（当前机器是普通令牌，只验证了「判定 → 回退」）
- [ ] USN 增量重放（JournalID + NextUsn）与索引持久化（现在冷启动要重建全盘，
      冷缓存 ~70 s / 热缓存 12.5 s，索引池 1.1 GB @6.5M 条目）
- [ ] 视频预览：`IPreviewHandler` 走不通（本机没有视频预览处理器），改用 QML `Video` + Media Foundation
- [ ] `IPreviewHandlerFrame`：PDF 的键盘翻页快捷键目前不转发（鼠标/滚轮正常）
- [ ] 键盘上下键与多选联动（当前方向键只移动 currentIndex，不改变选择）
- [ ] 多显示器 DPI 切换（100% ↔ 150%）下原生预览宿主未实机验证

## 开发文档

- [docs/dev-notes.md](docs/dev-notes.md)：构建/运行/三种验证手段、**测试隔离硬规则**、
  已踩过的坑、并行开发约定、上下文纪律、里程碑验收清单。
- [docs/notes-search.md](docs/notes-search.md)：索引与搜索的路线取舍、实测数字、已知缺口。
- [docs/notes-preview.md](docs/notes-preview.md)：原生预览宿主的 COM / DPI / z-order 细节与降级策略。
- [docs/notes-iconfont.md](docs/notes-iconfont.md)：图标字体来源与许可、码位表、加图标流程。
- [docs/adr/](docs/adr/)：架构决策记录（技术栈 / 开发环境 / 原生右键菜单 / 原生预览宿主）。

## 已知事项

- Qt 官方 MinGW 包使用 **msvcrt** 运行时，不能混用 UCRT 版 MinGW。
- Qt 6.10+ 的在线仓库目录结构变更，aqtinstall 3.3.0 尚不支持；当前锁定 6.8 LTS。
- Windows 原生集成（拖放、菜单、预览）只能在宿主验证，容器内不可测（见 ADR 0002）。
