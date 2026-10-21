# 应用内图标字体与图标按钮（Fluent System Icons / IconButton）

- 状态：组件与字体已就绪，并在等价的 Qt 资源布局下验证通过（临时工程截图见第 9 节）
- 日期：2026-10-21
- 关联：ADR 0001（技术栈：Qt 6.8.3 + QML + FluentWinUI3 控件风格）
- 代码：`components/Icons.qml`、`components/IconButton.qml`
- 资源：`assets/fonts/FluentSystemIcons-Resizable.{ttf,json}`、
  `assets/fonts/LICENSE-FluentSystemIcons.txt`、`assets/fonts/README.md`

## 1. 交付物

| 文件 | 作用 |
| --- | --- |
| `assets/fonts/FluentSystemIcons-Resizable.ttf` | 运行时字体（QML `FontLoader` 加载） |
| `assets/fonts/FluentSystemIcons-Resizable.json` | 上游名字 → 码位映射，查表与升级时用（不参与构建） |
| `assets/fonts/LICENSE-FluentSystemIcons.txt` | 上游 MIT 许可证原文 |
| `assets/fonts/README.md` | 来源快照、文件清单、升级步骤 |
| `components/Icons.qml` | 字体注册 + 语义名 → 码位的唯一映射表 |
| `components/IconButton.qml` | 图标按钮（图标 + 可选文字 + hover/down/checked/disabled/focus） |

**还没有接进 `Main.qml` / `FilePane.qml`**（那两个文件在别人手里重构），接入只需给
`CMakeLists.txt` 的 `qt_add_qml_module` 加三行，见第 4 节。

## 2. 字体来源与许可

- 上游：<https://github.com/microsoft/fluentui-system-icons>（微软官方，**MIT**）
- 文件：`fonts/FluentSystemIcons-Resizable.ttf`、`fonts/FluentSystemIcons-Resizable.json`、
  仓库根 `LICENSE`
- 快照：`main` @ `83b26348c811f072429427ff48362238656524fe`（2026-10-19），下载于 2026-10-21
- 体积：TTF 1,585,940 B；JSON 276,234 B；LICENSE 1,078 B
- 字体族名：`FluentSystemIcons-Resizable`（TTF `name` 表 nameID 1）

实测校对（读 TTF 的 `cmap`/`name` 表，和 JSON 逐条比）：

| 项 | 值 |
| --- | --- |
| JSON 条目数 | 5,706 |
| TTF `cmap` 码位数 | 5,706 |
| JSON 里有、`cmap` 里没有的码位 | 0 |
| `_20_regular` 名字数 | 2,833（另有同等数量的 `_20_filled`，两个码位成对相邻） |

为什么选它：与项目已经使用的 FluentWinUI3 控件风格同源，字形粗细、圆角、视觉重心和
现有多数按钮一致；MIT 允许随二进制分发，许可证原文一起入库。

为什么用 **Resizable** 版而不是 `FluentSystemIcons-Regular.ttf`：Regular 版里 20/24/32px
是**三套不同码位**，同一个图标换个字号就要换码位；Resizable 版一套字形按字号缩放，
JSON 里只有 `_20_regular` / `_20_filled` 两档名字，码位表与字号彻底解耦，改图标大小
不需要动映射。

## 3. 为什么用 QML `FontLoader` 而不是 `QFontDatabase`

- `QFontDatabase::addApplicationFont()` 只能在 C++ 里调，族名、是否加载成功都得再
  传回 QML（多一个上下文属性或单例）；`FontLoader` 是纯 QML 的：`source` 是 URL
  （可以直接指 qrc），加载完 `name` 就是族名，`status` 就是成败，闭环全在 QML 里。
- 字体**必须随程序走**：Fluent 图标字体不在 Windows 系统字体里，机器上就算装过别的
  版本也可能被系统族名抢占，所以 TTF 进 Qt 资源（qrc），不依赖系统字体。
- 重复实例化不会重复把字体数据拷进内存：引擎按字体文件维护字体库，每个 `Icons` 实例
  的额外成本只是一个空 QObject 和一次按 URL 的查找。

## 4. 资源布局与接入（`CMakeLists.txt` 三行）

当前 `qt_add_qml_module` 的 `QML_FILES` 是显式清单，所以**组件和字体现在都还不在
qrc 里**。接入就是：

```cmake
qt_add_qml_module(Bosun
    URI Bosun
    VERSION 1.0
    RESOURCE_PREFIX /qt/qml
    QML_FILES
        Main.qml
        FilePane.qml
        NavigationSidebar.qml
        PreviewPanel.qml
        components/Icons.qml          # 新增：没有它 IconButton 加载不了
        components/IconButton.qml     # 新增
    RESOURCES
        assets/fonts/FluentSystemIcons-Resizable.ttf   # 新增
    SOURCES
        ${BOSUN_HEADERS}
)
```

- **两个 QML 文件都要加**：`IconButton.qml` 依赖同目录的 `Icons.qml`，只加一个会在
  运行时报 `Icons is not a type`。
- 资源落点实测（临时工程里 `QDir(":/qt/qml/Bosun")`）：目录项是
  `assets, components, qmldir, …`，字体在
  `:/qt/qml/Bosun/assets/fonts/FluentSystemIcons-Resizable.ttf`，
  `QFile::exists()` 为 true。
- `IconButton.qml` 里的字体路径写成 `"../assets/fonts/FluentSystemIcons-Resizable.ttf"`，
  相对 QML 文件自身解析：源码树里是 `components/../assets/fonts/…`，进 qrc 后是
  `:/qt/qml/Bosun/components/../assets/fonts/…`，**同一份路径两边都成立**，不需要
  为 qrc 再写一套路径，也不需要 `Qt.resolvedUrl` 之类的运行时探测。
- 体积代价：1.5 MB 的 TTF 进 qrc，rcc 用 zlib 压到约 0.55 MB，对 27 MB 的 debug exe
  可以忽略。

## 5. 组件 API

### 5.1 `components/Icons.qml`（`QtObject`）

| 成员 | 说明 |
| --- | --- |
| `fontFamily` | 字体族名，取自 `FontLoader.name`（不硬编码） |
| `ready` | 字体是否注册成功（`FontLoader.Ready`） |
| `map` | 语义名 → `[regular 码位, filled 码位]` |
| `names` | 已登记的语义名列表（顺序同表） |
| `has(name)` | 名字是否登记 |
| `codepoint(name, filled)` | 码位，未登记返回 0 |
| `glyph(name, filled)` | 可直接塞进 `Label.text` 的字符，未登记返回空串 |

不适合（也不想）做成 singleton 的原因见第 10 节。

```qml
Icons { id: icons }
Label {
    text: icons.glyph("refresh")
    font.family: icons.fontFamily
    font.pixelSize: 16
    color: "#d8dbde"
}
```

### 5.2 `components/IconButton.qml`（继承 `AbstractButton`）

| 属性 | 默认 | 说明 |
| --- | --- | --- |
| `iconName` | `""` | 语义图标名（必须是 `Icons.map` 的键）；空串表示只显示文字 |
| `iconFilled` | `false` | 用实心字形（选中/激活时），纯视觉 |
| `toolTip` | `""` | 悬停提示，纯图标按钮的可读性靠它；同时兜底屏幕阅读器 |
| `size` | `30` | 按钮最小边长（对齐现有工具栏高度） |
| `iconSize` | `16` | 图标字号（像素） |
| `textSize` | `12` | 文字字号（像素） |
| `contentSpacing` | `6` | 图标与文字间距 |
| `radius` | `4` | 圆角 |

继承而来的 `text` / `checkable` / `checked` / `enabled` / `down` / `onClicked` /
`onToggled` 直接用；键盘空格回车、无障碍 role 由 `AbstractButton` 保证。键盘焦点默认
参与 Tab 链（获得焦点时画 1 px 强调色边框），如果某个按钮不想被 Tab 到，显式写
`focusPolicy: Qt.NoFocus`；想把它做成工具栏的 Tab 停靠点时再配合 `Keys.onLeftPressed` 之类。

状态配色（暗色面板）：

| 状态 | 背景 | 图标/文字 |
| --- | --- | --- |
| 常态 | 透明 | `#d8dbde` |
| 悬停 | `#2a2a2a`（90 ms 渐变） | `#f2f3f4` |
| 按下 | `#343434` | `#ffffff` |
| 选中（`checked`） | `#2b3a4d` | `#8ec0ff` |
| 禁用 | 透明（选中时 `#242424`） | `#5a5f64` |
| 键盘焦点 | 1 px `#4c9aff` 边框 | 同上 |

用法（把 `Main.qml` 工具栏的三个文字按钮换成图标的等价写法，仅作示例）：

```qml
IconButton {
    iconName: "back"
    toolTip: qsTr("后退")
    enabled: root.activePane ? root.activePane.canGoBack : false
    onClicked: root.activePane.goBack()
}
IconButton {
    iconName: "refresh"
    toolTip: qsTr("刷新")
    onClicked: if (root.activePane) root.activePane.reload()
}
IconButton {
    iconName: "hidden"
    iconFilled: checked
    toolTip: qsTr("隐藏项")
    checkable: true
    checked: root.showHidden
    onToggled: root.showHidden = checked
}
```

## 6. 图标名字 → 码位对照表

`regular` 是常态字形，`filled` 是选中/激活用的实心字形（等宽替换，不改变布局）。

| 语义名 | 上游名（`ic_fluent_*_20_*`） | regular | filled | 用途 |
| --- | --- | --- | --- | --- |
| `back` | `arrow_left` | `0xE115` | `0xE114` | 后退 |
| `forward` | `arrow_right` | `0xE141` | `0xE140` | 前进 |
| `up` | `arrow_up` | `0xE1A7` | `0xE1A6` | 上一级 |
| `refresh` | `arrow_clockwise` | `0xE0BF` | `0xE0BE` | 刷新 |
| `new-folder` | `folder_add` | `0xE8ED` | `0xE8EC` | 新建文件夹 |
| `hidden` | `eye_off` | `0xE889` | `0xE888` | 隐藏项（隐藏项当前不可见） |
| `visible` | `eye` | `0xE883` | `0xE882` | 隐藏项另一态（正在显示隐藏项） |
| `view-list` | `text_bullet_list` | `0xF30C` | `0xF30B` | 列表/详情视图 |
| `view-grid` | `grid` | `0xE9C1` | `0xE9C0` | 图标视图 |
| `search` | `search` | `0xEFD7` | `0xEFD6` | 搜索 |
| `settings` | `settings` | `0xF00F` | `0xF00E` | 设置 |
| `add` | `add` | `0xE00D` | `0xE00C` | 新建/加号 |
| `dismiss` | `dismiss` | `0xE6D3` | `0xE6D2` | 关闭/清除 |
| `filter` | `filter` | `0xE8A7` | `0xE8A6` | 筛选（FilePane 筛选框） |
| `more` | `more_vertical` | `0xEC74` | `0xEC73` | 更多菜单 |
| `chevron-down` | `chevron_down` | `0xE488` | `0xE487` | 展开 |
| `chevron-up` | `chevron_up` | `0xE490` | `0xE48F` | 收起 |
| `chevron-right` | `chevron_right` | `0xE48E` | `0xE48D` | 面包屑分隔/进入 |
| `sort` | `arrow_sort` | `0xE14F` | `0xE14E` | 排序 |
| `folder` | `folder` | `0xE8EB` | `0xE8EA` | 目录 |
| `document` | `document` | `0xE6E9` | `0xE6E8` | 文件 |
| `sync` | `arrow_sync` | `0xE171` | `0xE170` | 索引重建/同步 |
| `apps` | `apps_list` | `0xE07D` | `0xE07C` | 视图切换的另一种样式 |

表里 23 个都是当前 UI 会用到或马上要用到的；没用的不提前加——码位表越长，升级时
核对成本越高。

## 7. 加一个新图标

1. 在上游仓库的 `FluentSystemIcons-Resizable.json`（本仓库 `assets/fonts/` 里那份就是）
   搜 `ic_fluent_<上游名>_20_regular`，记下十进制值；再搜 `_20_filled` 记下第二个值。
   没有 filled 版本（该图标只有 regular）时两个位置都写 regular。
2. 转成十六进制：`57627 → 0xE11B`（PowerShell：`'0x{0:X4}' -f 57627`）。
3. 在 `components/Icons.qml` 的 `map` 里加一行，语义名用连字符小写，别直接用上游
   `ic_fluent_*` 名字（上游改名/重排时满仓替换更痛）。
4. 在本文件第 6 节的表格补一行（用途一栏写清楚用在哪，否则下一个人不知道该不该删）。
5. 跑第 9 节的验证工程看截图：字形对不上就是不认识该码位（会显示豆腐块或空白）。

不要用「filled = regular - 1」去算：上游当前恰好成对相邻，但没有这个约定。

## 8. 渲染、DPI 与回退字体

- **字号是逻辑像素**：`font.pixelSize: 16` 在 150% 缩放的屏幕上按 `16 × 1.5 = 24` 设备
  像素绘制。实测验证页窗口 860×600（逻辑）→ 截图 PNG 1290×900（dpr 1.5）。
- **图标字形是单色填充路径**，颜色完全由 `Label.color` 决定；不要加 `font.bold`（字体只有
  Regular 一个字重，粗体会被引擎合成，小字号会糊），也不要加 `letterSpacing`、`wrapMode`
  （图标是单字符）。
- **档位选择**：Fluent 的原始设计基准是 20 px，缩到 16 px 仍是清晰档位（本组件默认）；
  12 px（`IconButton { size: 24; iconSize: 12 }`）细笔画会偏淡但可辨；再小不建议。
  每档都用整数 `iconSize`，让字形边界落在整像素上。
- 图标不跟随系统字体缩放（项目现有 UI 也是固定 `pixelSize`）；如果以后要跟，只改
  `iconSize` 的默认值即可，码位不受影响。
- **回退字体风险**：`FontLoader` 失败（资源里没有 TTF、路径写错）时，字符会落到系统
  回退字体，界面上是一排豆腐块。`Icons.ready` 就是给这种情况用的；改资源布局后第一件事
  是看验证截图里 `ready` 和字形对不对。
- 图标字符是 Unicode 私用区字符：不要把它塞进会被复制、搜索、写进日志的文本里
  （复制到别处就变豆腐块）。图标只应出现在 `Label`/`IconButton` 里。
- 字形大小与字号线性相关，没有「固定图标盒」的概念：需要图标在按钮里精确居中时，
  调 `size` 和 `iconSize` 两个参数，不要用 `scale`。

## 9. 自验证

两套临时验证（都在 `build/` 下，不进仓库，也不影响 `src/`）：

### 9.1 文件模式（最快，`qml.exe` 直接跑）

```
qml.exe build/agent-icon/iconfont-verify.qml
```

渲染全状态按钮 + 全部 23 个图标的字形表，900 ms 后自己截图到
`D:/Temp/Bosun-Test/iconfont-verify-file.png` 并退出。它证明「源码树里的相对路径」
也能找到字体（`FontLoader.source = "../assets/fonts/…"`）。

### 9.2 qrc 模式（和接入后的布局完全一致，含真实鼠标注入）

`build/agent-icon/qrc-check/` 是一个临时独立 CMake 工程：`qt_add_qml_module` 用
**`URI Bosun` + `RESOURCE_PREFIX /qt/qml`**，`QML_FILES` 加两个组件、`RESOURCES`
加字体——就是第 4 节那三行的样子，只是把组件和字体换成本目录里的拷贝（`components/`、
`assets/fonts/`）。`main.cpp` 用 `QTest::mouseMove` 往窗口里注入事件（不用
`SetCursorPos`/`mouse_event`，不抢系统鼠标），`QQuickWindow::grabWindow()` 截图：

| 截图 | 内容 |
| --- | --- |
| `D:/Temp/Bosun-Test/iconfont-qrc-1-static.png` | 全状态：常态 / 选中（`checked`）/ 按下（`down: true`）/ 禁用 / 实心（`iconFilled`）/ 带文字 / 24·30·36 三种尺寸 / 23 个字形全表 |
| `D:/Temp/Bosun-Test/iconfont-qrc-2-hover.png` | 鼠标移到「后退」上（悬停态，真实事件注入） |

运行日志（实测）：

```
[qrc] /qt/qml/Bosun exists: true
[qrc] entries: assets, components, qmldir, Verify.qml
[qrc] font exists: true
[shot] .../iconfont-qrc-1-static.png QSize(1290, 960)
[shot] .../iconfont-qrc-2-hover.png QSize(1290, 960)
```

页面底部实时显示 `字体族=FluentSystemIcons-Resizable  已注册=true  图标=23`。
像素抽检（按钮内部，避开字形）——和设计值逐一对上：

| 状态 | 设计色 | 截图像素 |
| --- | --- | --- |
| 页面底色 | `#1b1b1b` | `(27, 27, 27)` |
| 悬停 | `#2a2a2a` | `(42, 42, 42)` |
| 按下 | `#343434` | `(52, 52, 52)` |
| 选中 | `#2b3a4d` | `(43, 58, 77)` |
| 禁用 | 透明 | 页面底色 |

三个坑，写在这里免得下次再踩：

- **按下态用 `down: true` 静态摆**，不要靠注入 press 卡帧：按钮背景有 90 ms 变色动画，
  `mousePress()` 之后 `qWait(150)` 再 `grabWindow()`，截到过只走了 7% 的中间色
  （`(25,25,25)`，比页面底色还暗）。静态摆 `down: true` 直接得到 `#343434`，稳定可复现。
- **`QTest` 的鼠标事件是排队投递的**：`mousePress()` 返回时按钮还没进入按下态，
  必须让事件派发一轮（`QTest::qWait`）再截图。
- **ToolTip 会吃掉注入的鼠标事件**：`IconButton` 的 `ToolTip` 是 `Popup`，弹出后
  （`delay` 600 ms）落在按钮上的注入事件被它接走，按钮不进按下态。验证页里给需要注入
  事件的按钮留空 `toolTip` 就是为了避这个。

### 9.3 构建

```
cmake --preset agent-icon && cmake --build --preset agent-icon
```

通过（本次没有改 `CMakeLists.txt`，所以 `Bosun.exe` 的产物与之前一致；组件要等
第 4 节三行加上后才进 qrc）。`qmllint` 对两个组件零告警。

## 10. 为什么不用 QML Singleton

QML 的 singleton 必须在模块的 `qmldir` 里声明 `singleton Icons 1.0 Icons.qml`，而
Bosun 的 `qmldir` 是 `qt_add_qml_module` 按 `QML_FILES` 生成的，声明 singleton 要么
手写 `qmldir`、要么加 `set_source_files_properties(... QT_QML_SINGLETON_TYPE TRUE)`，
两条路都要改 `CMakeLists.txt`。本次任务明确不允许改构建脚本，所以用**普通组件**：
谁用谁实例化一个 `Icons`，成本是一个空 QObject + 一次字体查找，语义和 singleton 完全
一致（都只是「一张表 + 一个字体族名」）。

如果以后允许改 CMake，切 singleton 只需要一步：

```cmake
set_source_files_properties(components/Icons.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)
```

组件代码不用动，调用点从 `Icons { id: icons }` + `icons.glyph(...)` 变成
`Icons.glyph(...)`。

## 11. 已知限制

- 组件还没接进 `Main.qml` / `FilePane.qml`（那两个文件正在重构），接入方式见第 4 节。
- 没有做图标图集/位图缓存：图标就是文字绘制，验证页 24 个按钮 + 23 个字形同屏渲染正常。
- 没有 RTL 镜像处理：方向类图标（`back`/`forward`/`chevron-*`）在 RTL 语言下应该
  左右互换，上游为此提供了 `_ltr`/`_rtl` 变体。项目当前无 RTL 需求，先不处理。
- `IconButton` 的图标宽度由字体度量决定，组件不提供 `iconWidth`/`iconHeight`：需要
  精确对齐时调 `iconSize`（字体是等宽图标盒设计，不会出现宽度参差）。
- 2026-10-21（mica 工作流）：`components/Icons.qml` 增补 `minimize` / `maximize` / `restore` /
  `close` 四个词条（自绘标题栏的窗口按钮用；码位取自上游 `subtract` / `square` /
  `square_multiple` / `dismiss` 的 `_20_` 版本）。只加词条，没有改 `IconButton.qml` 的 API。
