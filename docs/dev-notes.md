# 开发笔记（接手前必读）

给继任者的操作手册：怎么构建、怎么验证、哪些坑已经踩过、并行开发时谁改哪些文件。

### 导航、预览与异常退出回归

- `Ctrl+Alt+T` 复制文件夹页签，`Ctrl+Alt+P` 切换固定，`Ctrl+Shift+T` 恢复最近关闭的文件夹页签。固定状态随会话保存，关闭记录仅在当前工作区内保留 20 条。返回父目录应选中刚离开的子目录并滚到可见位置；选择历史按窗格缓存最近 32 个目录，每个最多 128 项。
- F2 默认选中文件主名，文件夹选中全名。Tab / Shift+Tab 提交后切换相邻项目；Ctrl+A 可编辑扩展名。拖入文件时，在允许放置的子目录上停留 900 ms 会进入该目录。拖到边缘自动滚动时检查目标是否仍匹配。
- 多选超过 200 项时，右侧预览的总数与抽样数量分开显示；包内多选只读索引，`webProbe.allowedRootsFromUi` 应为空。图片放大后可按住拖动，双击复位。测试中央预览的 `viewerStartup.pageContent` 和右侧的 `webProbe.previewPainted` 时需等宿主完成绘制。
- 验证传输中断要另加 `--session-dir D:\Temp\Bosun-Test\_tmp\recovery-session`，单独使用 `--path` 时没有会话目录。向同一目标提交一个冲突文件和一个新文件，`collision:"ask"`，在弹窗出现后强制结束该测试进程。以相同参数重启，从任务中心点「仅补复制缺失文件」，检查两个源文件和目标冲突文件均保留、新文件内容一致。核对后点「移除记录」。
- `interrupted-transfers` 记录执行中的复制和移动，包含路径、文件身份和时间戳。只对不超过 4096 个顶层源的任务记录可校验的普通文件。已存在的目标（包括可能不完整的文件）一律跳过。恢复按文件重新复制，不续写字节，不自动删除移动源，也不重放目录、删除、覆盖或撤销。
- 明文回收测试将进程 `TEMP` 和 `TMP` 指到 `D:\Temp\Bosun-Test\_tmp`。在包内预览打开时强制结束测试实例，重启后检查带有效标记的 `bosun-member-*` 暂存目录被清理。其他实例仍持锁的目录必须保留。旧版匿名临时目录无所有权标记，不能批量清除。

### 材质、冲突和归档回归

- 用 `--path D:\Temp\Bosun-Test --debug-pipe bosun-dev` 隔离布局。切换外观前保存 `settings get` 的 `appearance.theme`、`appearance.mica`、`appearance.backdrop`，测试结束复原。`state.backdrop` 是实际生效值；窗口截图只能验证 GPUI 绘制的图层，DWM 材质需人眼确认。
- 任务中心「同名：询问」用于复制、移动的顶层冲突。调试管道 `fileOp` 传 `collision:"ask"`，等待 UI 显示后用 `clickProbe` 操作，再调用 `fileOpWait`。提前阻塞等待会占住当前管道，无法发送选择。目录、重解析点和相同路径禁止直接覆盖。保留较新按每对文件的修改时间判断，时间相等时跳过。
- 文件拖入压缩页需测 Windows 原生 `clickProbe.fileDrop` 的 `enter`、`drop`；从归档拖出则从条目图标发起 GPUI `clickProbe.drag`。两条路径均需核对源文件、目标文件内容及同名副本。包内添加遇重名时整棵新增目录一起编号；显式替换走独立命令。
- 归档条目复用右侧预览窗格，空格开关，单击 PDF 封面进入窗格内阅读器。用 `webProbe` 核对 `selection` 与 `allowedRootsFromUi`：只授权当前解出的单个文件；切换选择、标签或收起预览后释放临时目录。命名方案存于数据目录 `archive-presets.json`，不写密码。
- 修改可编辑的单卷加密包会在用户临时目录解出明文，重建 ZIP（Deflate、AES-256）或 7z（LZMA2、加密文件名），回读后备份并替换。预留解包、新包和备份空间。临时目录随任务退出清理；硬终止进程可能留下明文，不能承诺安全擦除。嵌套归档和分卷包保持只读。

## 1. 现状

里程碑 M1–M11 已完成（目录枚举 / 图标 / 缩略图 / 多标签 / 多窗格 / 文件操作 / 剪贴板 /
OLE 拖放 / 会话持久化 / 预览面板 / 原生 Shell 上下文菜单）。目标与验收标准始终以
`README.md` 的「当前状态」为准，本文件只记录**怎么做事**和**为什么这么做**。

## 2. 构建与运行

```powershell
.\scripts\env.ps1            # 必须用点号 source：只注入当前进程，不写系统环境
cmake --preset debug
cmake --build --preset debug
.\build\debug\bin\Bosun.exe
```

- 工具链全部在 `.toolchain/`（Qt 6.8.3 mingw_64 + MinGW 13.1），不入版本库，删除即回滚。
- `CMakeLists.txt` 用 `file(GLOB_RECURSE ... CONFIGURE_DEPENDS)` 收集 `src/**/*.cpp|h`：
  **新增源文件不用改 CMake**，ninja 会自动重新 glob。QML 里的 `QML_ELEMENT` 类被 glob 到
  `SOURCES` 后自动注册，所以新文件只要有 `QML_ELEMENT` 就能直接在 QML 里用。
- Windows 会锁住运行中的 exe：**重新链接前必须先关掉 Bosun**，否则报
  `ld: cannot open output file bin\Bosun.exe: Permission denied`。

## 3. 测试隔离（硬规则）

**任何自动化 UI 操作（点击、拖拽、删除、重命名、截图）只允许在 D:\Temp\Bosun-Test 下进行。**

- 该目录已经建好夹具：子目录 / 空目录 / 深层嵌套 / 隐藏文件 / 12 个 txt / png / bin / 15MB 大文件，
  共 25 项，可以随意删改。
- 启动测试一律带 --path D:\Temp\Bosun-Test：Bosun 会直接导航到该目录，
  **既不读也不写用户会话**，不会污染真实布局，也不会跑到工作区去。
- 工作区 D:\Projects\Crequency\Bosun 只用于构建和读代码，**绝不允许**在它上面跑
  会改文件系统的自动化流程。历史上一次误点就可能删掉源码。
- 屏幕抓取：scripts\capture.ps1 -Preset debug -AppArgs '--path','D:\Temp\Bosun-Test'

## 4. 验证手段（三种，别混用）

| 手段 | 命令 | 能验证什么 |
|---|---|---|
| 逻辑自测 | `Bosun.exe --self-test` | 文件操作（复制/移动/重命名/删除/冲突改名），不依赖窗口 |
| 场景快照 | `Bosun.exe --screenshot build\x.png` | QML 场景图，1500ms 后 `grabWindow()` 存盘即退出 |
| 屏幕抓取 | `.\scripts\capture.ps1 -Preset debug` | 真实窗口像素，**包含原生子窗口/HWND** |

关键区别：`grabWindow()` 只抓 Qt 场景图，**抓不到任何原生子 HWND**（IPreviewHandler 预览、
原生菜单）。验证这类东西必须用屏幕抓取。

程序是 WIN32 子系统（`-mwindows`），控制台默认吞掉 stdout/stderr。命令行验证要这样取日志：

```powershell
$env:QT_ASSUME_STDERR_HAS_CONSOLE='1'
$p = Start-Process -FilePath ".\build\debug\bin\Bosun.exe" -ArgumentList @('--search','readme') `
     -PassThru -Wait -RedirectStandardError "$env:TEMP\o.log"
Get-Content "$env:TEMP\o.log" -Encoding utf8
```

直接 `& .\Bosun.exe --search x 2>&1` 是**看不到输出**的，别浪费时间在重定向上试错。

## 5. 已踩过的坑

- **QML `ListView` 没有 `background` 属性**。`Flickable` 子类都没有；想给空白区域加右键菜单
  必须外层包一个 `Item`，先声明 `MouseArea` 再声明 `ListView`（后声明的在上层），否则运行期
  报 `Cannot assign to non-existent property "background"` 并直接崩。
- **QML 运行期错误会静默退出**（无控制台时看不到）。排查顺序：先 `--screenshot`，
  失败说明场景加载失败；再把 stderr 重定向到文件看第一条 `Cannot assign`。
- **文件夹图标曾显示成磁盘图标**：`SHGetFileInfoW` 传 `SHGFI_USEFILEATTRIBUTES` 时，目录要同时
  给 `FILE_ATTRIBUTE_DIRECTORY`，只给路径不会识别。修复在 `src/platform/shell_icons.cpp`。
- **原生 Shell 菜单的 command id 从 1 开始**，回调里要 `command - 1` 才能得到 `lpVerb` 偏移。
- Qt 官方 MinGW 包是 **msvcrt** 运行时，不能混 UCRT 版 MinGW；Qt 6.10+ 仓库结构与 aqtinstall
  3.3.0 不兼容，先别升级。
- 中文输出在 PowerShell 里按 GBK 解释会乱码，`Get-Content` 加 `-Encoding utf8`。

## 6. 并行开发约定（Team）

多个 agent 共享同一份工作区文件系统时：

- 每个工作流用自己的 **CMake preset + 构建目录**，互不抢 exe 锁：
  `debug`（Lead）、`agent-search`（索引）、`agent-preview`（预览）。
- 写作用域必须互斥，写进 Team 任务里。共享文件（`CMakeLists.txt`、`CMakePresets.json`、
  `src/main.cpp`、`Main.qml`、`FilePane.qml`、`README.md`）只由 Lead 改。
- 接口先行：Lead 先写好头文件契约（`src/core/search_index.h`、
  `src/platform/preview_host.h`）和 CLI 验证入口，队友只填实现。
- `git` 只由 Lead 提交，避免 index.lock 争用；每个里程碑一个 commit 当检查点。

## 7. 上下文纪律（上一任就是死在这里）

上一个会话（CommandCode 渠道）在 turn 15 被 **Cloudflare 1102 Worker exceeded resource limits**
打断：请求体太大，网关直接把整个 turn 打死，5 次重试全灭，会话报废。教训：

- **上下文到 70% 就必须 compact**，不要指望"再撑一轮"。
- 大文件永远用 `grep` 定位 + `read` 的 offset/limit 读片段；不要把几万行整文件灌进上下文。
- 结论写进文档，不要留在对话里靠记忆。
- 截图、日志这类大块输出只取需要的部分（`Select-Object -Last N`、`Select-String`）。

## 8. 里程碑验收清单

每个里程碑收尾都过一遍：

1. `cmake --build --preset debug` 零错误零新增 warning；
2. `Bosun.exe --self-test` 全 PASS；
3. `Bosun.exe --screenshot` 能出图，肉眼确认没有布局崩坏；
4. 涉及原生窗口/菜单的，用 `capture.ps1` 抓真实像素；
5. `README.md` 的「已完成 / 待办」同步；
6. `git commit`（中文提交信息，说清做了什么、怎么验证的）。
## 10. 2026-10-21 这一轮补上的东西（M12–M15）

| 里程碑 | 内容 | 验证证据 |
| --- | --- | --- |
| M12 | 原生 Shell 右键菜单（条目 + 空白背景）、多选（Ctrl/Shift/框选/Ctrl+A/Esc） | 屏幕抓图带出 BowPad/Git/Everything/PowerRename；合成输入实测 Ctrl+A=17 项、框选=10 项 |
| M13 | 全盘索引与搜索（USN 优先 + 16 线程回退）、工具栏搜索框与结果浮层 | 6.1M 条目 12.5 s 建索引、query 164 ms；20 万条目 4–8 ms；`--search` CLI 有命中 |
| M14 | 搜索命中直接定位：回车/点击结果跳目录并选中文件 | 实测搜索 note-05 → 回车 → 左窗格选中 index=19 的 note-05.txt |
| M15 | IPreviewHandler 原生预览宿主（PDF/DOCX）+ 自动降级 | PDF 在面板内真实渲染（Qt 线截图已随重写移除）；MP4 无处理器干净降级 |

### 这一轮踩到、且容易复发的坑

1. **选择态必须单一来源**。曾经 `selectedPath()` 读选择集合、`selectedIsDir()` 读 `currentIndex`，
   模型异步分批插入 + 排序后两者指向不同行，导致「回车把文件当目录打开」。现在两个查询都基于选择集合，
   并且 `selectedIsDir()` 要求恰好选中一项。
2. **窗口级 Shortcut 会抢走文本框的按键**。`Shortcut { sequences: ["Return"] }` 让搜索框/重命名框的
   回车失效、`Ctrl+A` 变成全选文件。统一用 `textInputFocused()` 判据把快捷键让路。
3. **`Popup.open()` 在组件初始化阶段可能不生效**（窗口还没 show）。启动即触发弹层的验证钩子要延迟一拍。
4. **`ListView` 加 `interactive: false` 才能让空白区域的 MouseArea 收到左键**（Flickable 默认吃掉左键拖拽），
   滚轮改用 `WheelHandler` 补上；行内拖出仍由 delegate 的 MouseArea 处理，不受影响。
5. **搜索结果路径与模型路径必须同源**：索引层用 `QDir::toNativeSeparators`，`indexOfPath` 用大小写不敏感比较，
   否则「定位到文件」永远找不到行。

### 仍未做

- USN 路线需要在管理员终端复验；USN 增量重放与索引持久化未做（冷启动全量重建）。
- 视频预览走 `IPreviewHandler` 不通（系统无处理器），下一步用 QML `Video` + Media Foundation。
- `IPreviewHandlerFrame` 未实现，PDF 键盘翻页不转发。
- 方向键与多选联动、多显示器 DPI 切换实机验证。
## 9. 自动化 UI 验证配方（已被第 11 节的调试接口取代，仅作历史参考）

Bosun 是普通窗口程序，没有测试钩子，交互类功能只能靠合成输入验证。踩过的坑：

1. **先把窗口变成前台**：`SetForegroundWindow` 在跨进程时经常静默失败，
   标准做法是先发一次 Alt（`keybd_event(0x12)` 按下抬起）解锁前台限制，
   再 `BringWindowToTop` + `SetForegroundWindow`，最后用 `GetForegroundWindow()` 断言。
   更省事的是 `[Microsoft.VisualBasic.Interaction]::AppActivate($pid)`。
2. **合成鼠标**：`SetCursorPos` + `mouse_event(0x0002/0x0004)`；坐标是**屏幕**坐标，
   要加上窗口 rect 的 left/top。Ctrl/Shift 用 `keybd_event(0x11/0x10)` 按住再点击。
   注意 PowerShell 里别把函数命名成 `Mv`/`Cp` 这类别名（`Mv` 是 Move-Item）。
3. **抓图**：窗口被别的窗口压住时，`CopyFromScreen` 抓到的是压在上面的窗口。
   此时用 `PrintWindow(hwnd, hdc, 2)` 直接让窗口自己绘制（PW_RENDERFULLCONTENT），
   与 z 序无关；但它和 `grabWindow` 一样**抓不到原生子 HWND**（预览宿主），
   那种情况仍要 `capture.ps1` 的屏幕抓取，并且必须确保窗口真的在前台。
4. **验证时读日志比读图省上下文**：临时在 QML 里 `console.log` 断言状态，
   验证完立刻删掉（提交前 grep 一次确认没有残留）。
## 11. 应用内调试接口（自动化验证首选，别再抢鼠标）

旧办法（SetCursorPos + mouse_event）有三个硬伤：抢用户的鼠标、必须把窗口抢到前台、
被别的窗口挡住就失效。现在改成**应用内注入**：

```powershell
$p = Start-Process .\build\debug\bin\Bosun.exe -ArgumentList @("--path","D:\Temp\Bosun-Test","--debug-pipe","bosun-dev") -PassThru
.\scripts\ui.ps1 -Pipe bosun-dev -Command @('{"cmd":"state"}','{"cmd":"click","x":420,"y":380}','{"cmd":"shot","path":"D:/Temp/Bosun-Test/x.png"}')
```

- 实现：`src/dev/debug_bridge.cpp`。命名管道 + 一行一个 JSON；鼠标事件用 `QMouseEvent` +
  `QCoreApplication::sendEvent(window, ...)` 直接投递，键盘用 `QTest::keyClick`，
  所以窗口不需要前台、不碰系统光标。
- 坐标是**窗口内逻辑像素**；`shot` 走 `grabWindow`，抓不到原生子窗口（预览宿主）。
- `state` 返回当前窗格路径、选中集合、视图、搜索词等，断言用它比截图省上下文。
- 拖拽要分步：`press` → 多次 `move` → `release`（`drag` 是封装好的一步到位版本）。
- 注意 `QTest` 的键盘事件是排队投递的，发完立刻 `state` 可能还没生效，中间留 100~200ms。

## 12. 启动后窗口最外一圈的"灰圈"（DWM 框架不跟着首帧之后的几何变化刷新）

现象：刚启动时窗口四周有一条浅灰色带，用户最先注意到的是上边缘；拖拽一次窗口
调整尺寸就消失。

排查结论（都是实测，别再重复走一遍）：

- **不是 QML 没铺满**：`--path` 实例用 `grabWindow` 抓的图，最外一像素就是
  `#1B1B1B`（alpha 204），`ApplicationWindow.background` 已经覆盖整窗。
- **不是客户区留了边框**：`GetWindowRect` 与 `GetClientRect`（同一进程内先
  `SetProcessDPIAware`，150% 缩放）四边差值都是 0，`WM_NCCALCSIZE` 生效。
- **不是 DWM 边框色没生效**：`DwmGetWindowAttribute(34, DWMWA_BORDER_COLOR)`
  返回 `E_INVALIDARG`（该属性在部分构建上不可读），但 `updateFrameState` 在
  激活/尺寸变化时都会重新下发圆角与边框色。
- **与是否走会话恢复无关**：`--path` 启动与"恢复上次宽高"两条路径，从启动后
  20ms 起逐帧采样，四边最外像素都是 `#1B1B1B`。

真正可控的那条链路是"首帧之后几何才定下来"：会话恢复会在 `Component.onCompleted`
里改 `width/height`，DWM 不会自动为这次尺寸变化补画窗口框架（圆角/边框/阴影）；
用户拖拽 resize 恰好走 `WM_EXITSIZEMOVE → scheduleRepaint(true)`，所以"拖一下就没了"。

修复：`WindowChrome.requestRepaint()`（QML 可调用）＝ 清掉帧状态缓存 →
`updateFrameState` 重算圆角/边框 → `scheduleRepaint(true)` 下发 `SWP_FRAMECHANGED`。
`Main.qml` 在 `sessionReady` 之后 260ms 调一次。

**不要在 QML 里"改一下宽度再改回来"来强制重绘**（`ad96f0d`）：在
`Component.onCompleted` 期间改窗口几何会让进程直接退出，已回滚（`f54160e`）。

排查时的两个操作陷阱：

- 用 `Start-Process` 启动实例前必须 `. .\scripts\env.ps1`，否则 PATH 里没有
  Qt 的 bin，进程以 `0xC0000135`（STATUS_DLL_NOT_FOUND）立即退出——`Get-Process`
  看它会显示"活着但 4 线程 6MB、0 CPU"，很容易误判成卡死。
- 抓窗口边缘像素前先 `SetWindowPos(HWND_TOPMOST, SWP_NOACTIVATE | SWP_NOMOVE |
  SWP_NOSIZE)` 把它提到最上面：只改 z 序不改几何、不激活，不会触发会掩盖问题的
  那次刷新；直接 `CopyFromScreen` 很可能抓到压在它上面的窗口（同样大小的实例会
  完全重叠在同一个默认位置）。

## 13. Mica 边缘发亮 与 ToolBar 隐式高度（同一天踩到的两件事）

### 13.1 那圈灰来自"没被面板盖住的半透明窗口底"

不用靠屏幕：`--path` 实例 + `shot`（`grabWindow`）抓 QML 层，逐像素看 **alpha** 就能定位。

- 窗口顶部整条标题栏（48 DIP）、底部状态栏：alpha = **204**（只有 `#CC1B1B1B` 窗口底）；
- 左右面板：alpha = **245~255**（基本不透明）。

Mica 的亮色就从这两条半透明带透出来，表现成窗口上下沿一圈浅灰。修法：`header` /
`footer` 各给自己一条底，窗口底 204 → 230；改完同一位置抓图 alpha 253、rgb 26,26,26。

**代价**：窗口底透明度 20% → 7%，Mica 可见度明显变淡。要更明显的 Mica 就得接受边缘发亮，
这是同一件事，不要指望两全。

### 13.2 给 `ToolBar` 换 `background` 会让它塌高

Fluent 的 `ToolBar` 隐式高度来自样式自己的 `background`。把它换成自定义 `Rectangle` 后，
`implicitHeight` 退回 `contentItem.implicitHeight`（我们的 contentItem 是裸 `Item`，= 0），
header 直接塌掉，Tab 条与列表顶到标题栏上。

修法：显式写回 `implicitHeight`。header 必须是 **48**（等于 `WindowChrome` 的
`kTitleBarHeightDip`，否则三个自绘 caption 按钮的命中区错位），footer 30；`background`
里也各带一个 `implicitHeight` 兜底。

判断是否塌了：抓整窗图，量 Tab 条顶部到窗口顶的距离，正常是 48 DIP（150% 下 72 物理像素）。

## 14. 原生窗口动画的前提：保留 WS_CAPTION / WS_SYSMENU

症状：最小化 / 最大化 / 还原全是瞬切，无论用 `ShowWindow` 还是 `WM_SYSCOMMAND`。

**一度误判成「Mica 的分层窗口吃掉了动画」**——这个结论是错的，记在这里免得再走一遍：
改成不透明窗口（`exstyle & WS_EX_LAYERED == 0`）之后仍然瞬切。真正的原因是样式位：
之前为了不让 DWM 画重复的 caption 按钮，把 `WS_CAPTION | WS_SYSMENU` 一起清掉了，
系统就不再把这个窗口当**标准窗口**，三种状态切换一律原地瞬切。

修法：只清 `WS_POPUP`，保留 `WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MAXIMIZEBOX |
WS_MINIMIZEBOX`；客户区仍由 `WM_NCCALCSIZE` 扩回整窗，DWM 不会画出真标题栏。
分层窗口（Mica）是否另外影响动画，没有单独验证过——如果要再确认，就拿 `--mica` 与
默认模式各点一次三键对比。

顺带的两个结论：

- 三键走 `WM_SYSCOMMAND`（`SC_MINIMIZE / SC_MAXIMIZE / SC_RESTORE`）比直接 `ShowWindow`
  更接近「用户点 caption 按钮」的那条路径，保留这个写法。
- 判断是不是分层窗口：`GetWindowLongPtr(hwnd, GWL_EXSTYLE) & WS_EX_LAYERED`。Mica 模式为真，
  默认（不透明）为假。

**教训**：frameless 窗口最容易踩的不是「怎么去掉标题栏」，而是「去掉之后系统还认不认它是
标准窗口」——动画、Snap Layouts、任务栏行为都挂在那些样式位上。每次拿掉一个样式位，
都要把这几件事重新验一遍。

<!-- 2026-10-22 的错误结论，留一行存档：当时以为「分层窗口吃掉了动画」，
     后来实测非分层窗口同样瞬切，真正的缺口是 WS_CAPTION / WS_SYSMENU。 -->

## 15. Mica 可见性、caption 按钮归属、关闭过渡（2026-10-22 晚）

### 15.1 Mica 被两层不透明叠死了

一度以为「Mica 开了但看不出来」，原因不是 backdrop 没生效，而是**两层半透明叠在一起**：
窗口 `background` 是 `#E6`（90%），面板是 `#CC`（80%），合成后 ≈ 98%，backdrop 全被挡住。

正解：

- 窗口 `background` 在 Mica 模式下必须**完全透明**（它会垫在所有面板下面，任何不透明都会被放大）；
- 面板自己决定透明度，全部走同一个 `surfaceAlpha`。

### 15.2 面板透明度按壁纸亮度自适应

`src/platform/wallpaper_tone.cpp`：`SPI_GETDESKWALLPAPER` 拿壁纸路径 → 加载 → 缩到 16×16 →
Rec.601 加权平均亮度 `L`（0..1，读不到返回 -1）。启动时算一次，渲染路径零成本。

`surfaceAlpha = 0.35 + 0.30 × L`（未知 0.50）：亮壁纸更实（保文字对比度），暗壁纸更透
（Mica 是壁纸的模糊镜像，暗壁纸下不透根本看不出来）。本机壁纸 L=0.161 → alpha 0.398。

**注意物理上限**：暗壁纸下 Mica 本身就是暗的，透到 60% 也只是“更暗的磨砂”，不是发光。
想验证 Mica 是否工作，换一张亮色壁纸最快。

### 15.3 画重复 caption 按钮的是 WS_SYSMENU，不是 WS_CAPTION

为了恢复窗口过渡动画加回 `WS_CAPTION` 后，DWM 又画了一套模糊的 `− □ ×`。实测：

- `WS_CAPTION | WS_SYSMENU` → DWM 画字形；
- **只留 `WS_CAPTION`、去掉 `WS_SYSMENU`** → DWM 不画字形，**而最小化/最大化/还原动画照常**。

所以现在样式是 `WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX | WS_CAPTION`，
客户区仍由 `WM_NCCALCSIZE` 扩回整窗。

### 15.4 关闭过渡只能自己做

`QWindow::close()` 直接销毁窗口，DWM 的关闭过渡来不及播（`SC_CLOSE` 也一样）。
现在 `Main.qml` 里 `onClosing` 先拒绝这次关闭、跑 130ms 的 `opacity` 动画（分层窗口上
走 `SetLayeredWindowAttributes`，是整窗真淡出），`onFinished` 再置 `closingFadeDone` 并
二次 `close()` 放行。实测 `WM_CLOSE` 后 326ms 内正常退出，会话保存不受影响。

### 15.5 排查时最容易骗过自己的一步：抓屏抓到的是别人的窗口

中途我两次判定「Mica 模式下窗口全透明、只有 PrintWindow 能看到界面」，全是假的——
屏幕上压着一个全屏视频窗口，`SetForegroundWindow` 静默失败，`CopyFromScreen` 抓的一直是它。

- 判断窗口是否真的在前台：`GetForegroundWindow() == hwnd`，别信 `SetForegroundWindow` 的返回值；
- 成功率最高的置前写法：`AttachThreadInput(当前线程, 前台窗口线程, true)` → `BringWindowToTop`
  → `SetForegroundWindow` → 解绑；
- 窗口自绘内容用 `PrintWindow(hwnd, hdc, PW_RENDERFULLCONTENT)` 抓，与 z 序无关。

## 16. 选择态、列表左侧留白、关于面板背景（2026-10-26）

### 16.1 预览跟的是 currentIndex，不是选择表

`FilePane.qml` 里 `selectionPath` 由 `updateSelection()` 从 `currentIndex()` 推出，
`clearSelection()` 原来只清 `privateState.selection`，不动 currentIndex——于是点空白看似
“取消选中”（列表高亮没了），右侧预览却还停在上一个文件上。

修法：`clearSelection()` 一并 `setCurrentIndex(-1)`，由既有的
`Connections { target: list; onCurrentIndexChanged }` 把 `selectionPath` 置空。
另外框选结束但一个都没框到时也要走这条路径，否则同样会留着预览。

**Ctrl 语义**：按下时记 `ctrlAtPress`，松开时才决定是否清空——不能只看松开那一刻的
modifiers（用户可能中途松开 Ctrl）。

### 16.2 左侧留白必须让“命中区”一起让

只给行内容加左缩进不够：行的 `MouseArea` 仍从 x=0 铺满，贴着左边缘按下会先落到行上。
要让出的是**命中区**：

- `rowMouse.anchors.leftMargin = gutter`（14 DIP）；
- 行的底色 / 选中高亮矩形同样从 gutter 起画（视觉与命中区一致，左侧空白不会有 hover 色）；
- 列头 RowLayout 的 `leftMargin` 加同样的 gutter，列才对得齐。

命中区让开之后，空白处的按下会继续传给底下那个铺满视图的 `detailsEmpty`
（ListView 的 `interactive: false` 不接鼠标），框选手势天然可用。

### 16.3 自绘卡片的 Dialog 必须显式给 background

`qml/AboutDialog.qml` 只写了 `contentItem: Rectangle { ... }`，没写 `background`。
Fluent 的 `Dialog` 自带一层 Popup 背景，卡片后面又画了一个圆角矩形——
用户看到的就是“奇怪的背景/双层边框”。

修法：`background: Item {}`（给一个什么都不画的 component，比 `background: null` 稳妥，
Component 类型属性赋 null 在不同版本行为不一致）。同时 `Overlay.modal` 调到
`#55000000`，遮罩轻一点。

**验证陷阱**：Fluent 的 Popup 有入场动画，点开后立刻 `shot` 会抓到半透明中间帧
（卡片像“透底”、遮罩像“没生效”）。等 900ms 再抓，或直接比像素：遮罩生效时
背景从 `#1C1C1C` 变 `#0C0C0C`（0x55/0xFF ≈ 33%）。

### 16.4 标题栏内容区上下各内缩 8 DIP

`ToolBar` 的 contentItem 不贴边：三个自绘 caption 按钮要靠 `anchors.topMargin: -8`
配 `height: 48` 才能盖满整条标题栏。同理，把 Brand 热区从 24 高放大到整条 48 高，
写法是 `Layout.fillHeight: true` 配 `Layout.topMargin/bottomMargin: -8`——
不要直接写 `Layout.preferredHeight: 48`（会被布局挤掉，或者压到内容区去）。

## 17. 右侧工具边栏（2026-10-26）

### 17.1 子目录里的 QML 引用不到父目录的类型（2026-10-28 已整并，见 §24）

当时 `RightSidebar.qml` 放在 `components/` 子目录里，里面写 `PreviewPanel { }`，启动直接是：

```
qrc:/qt/qml/Bosun/Main.qml:595:9: Type RightSidebar unavailable
qrc:/qt/qml/Bosun/components/RightSidebar.qml:40:13: PreviewPanel is not a type
```

反过来（父目录的文件用子目录里的组件，比如 `FilePane` 用 `IconButton`）是通的——**只有子靠父会断**。

**规则**：Qt 的 QML 模块是「目录即 URI」，子目录会被当成子模块（URI 变成 `Bosun.components`），
所以子目录里的文件看不见父目录的类型；同一目录内的文件才互为隐式 import。

2026-10-28 起所有 QML 都拍平到 `qml/` 一个目录，这条限制自然消失（见 §24）。

### 17.2 首帧布局会把子项先摆到最小宽度

边栏的 `SplitView.preferredWidth` 绑定在 `root.sidebarWidth` 上、又在 `onWidthChanged` 里写回
`root.sidebarWidth` 时，首帧布局会先把子项摆到 `minimumWidth`（200）再摆到 preferredWidth（280），
那次 200 被当成“用户拖动结果”写回，绑定随即把 preferredWidth 锁成 200——边栏一起步就是最窄。

修法：加一个 700ms 后才置位的 `sidebarWidthReady`，在此之前不写回。别试图用
“值 == 最小值就跳过”这类启发式，用户真的拖到最窄时它就失效了。

### 17.3 关掉边栏不要只改 `visible`

`SplitView` 不会因为子项 `visible: false` 就把它从布局里摘掉（它也收不到零宽），
只改可见性会在右侧留一条空的分隔条。现在同时把 `preferredWidth / minimumWidth /
maximumWidth` 收成 0：抓图逐像素确认，关掉后 x=2130..2159 与面板同色 `#1C1C1C`，没有残留列。

另外注意 Fluent 的 `SplitView` 手柄只有 **1~2 DIP 宽**（`sidebar.x = 1160` 时，1159 能拖、1156 拖到的是窗格）。
要测拖拽就按几何从 `state` 里拿 `sidebarGeometry`，别猜坐标。

## 18. 分栏布局（2026-10-26）

### 18.1 QML 不能写递归组件

先试了 `SplitNode.qml` 里直接实例化自己：

```
qrc:/qt/qml/Bosun/SplitNode.qml:68:13: SplitNode is instantiated recursively
```

拆成 `SplitNode.qml` + `SplitBranch.qml` 互相引用也不行，编译器看得更远：

```
qt.qml.typeresolution.cycle: Cyclic dependency detected between
  "qrc:/qt/qml/Bosun/SplitNode.qml" and "qrc:/qt/qml/Bosun/SplitBranch.qml"
```

**结论：树的递归不要放在 QML 类型层。** 现在的做法是 `PaneArea.qml` 里用 JS 递归算出所有矩形
（`computeRects`），再用 `Repeater` + 绝对定位摆放窗格与分隔条。

### 18.2 分栏比例不要用“宽度变化”来记

首帧布局会先把子项摆成极小尺寸再摆到目标尺寸；监听 `onWidthChanged` 写 `ratio` 就是在那一帧
把比例写成 0.15（或更极端）。现在只在三个时机按**实际几何**量：拖动结束、结构变化前、保存会话时。
量法是与渲染方式无关的那一种：`paneHost.mapToItem(paneArea, 0, 0)` 求并集。

### 18.3 分隔条要自己画才抓得住

`SplitView` 的默认手柄只有 **1~2 DIP**（`sidebar.x = 1160` 时 1159 能拖、1156 拖到的是窗格）。
既然布局已经自己算矩形，就直接画 6 DIP 的分隔条，每条自带 `MouseArea`。

**不要用“铺满工作区的透明 MouseArea + 命中测试”那套**（第一版就是）：它虽然只在 6 DIP 的空隙里
才算命中，但只要它 `hoverEnabled`，在窗格里 hover 时事件也会落到它身上，
`cursorShape` 一旦被设成分割光标，文件列表上就一直是拖拽指针。
改成每条分隔条自己的 `MouseArea` 之后，窗格区域没有任何覆盖层，光标回归箭头。

分隔条的 delegate 数量写死为 3（4 格上限 = 3 条），拖动过程中 `relayout()` 只是换一份
`splitterRects` 数组、让几何重新绑定，正在拖的那个 `MouseArea` 不会被销毁。

### 18.4 结构变化会重建窗格，状态要提前抄走

`Repeater` 的 model 一变就重建全部 `PaneHost`（连同 `FilePane`）。所以任何结构变化前先
`capturePaneStates()` 把每格的页签/路径写进 `layout.panes`，重建时 `PaneHost` 从那里恢复。
同时给 `unregisterPaneHost(id, host)` 加了身份校验——重建时新旧宿主可能交替注册/销毁，
只按键删除会把刚注册的新宿主一起摘掉。

### 18.5 自动化测试的两处边界

- `{"cmd":"key"}` 的 `key` 必须是 `Qt::Key` 的**枚举名**（`Key_Escape` / `Key_Backslash`），
  写 `"Escape"` 会得到 `unknown key`；
- 合成鼠标事件造不出 `MouseArea.onDoubleClicked`：把“第二次按下”翻译成 `MouseButtonDblClick`
  是平台层的职责，`QCoreApplication::sendEvent` 直接塞进去不会触发。试过在调试接口里补一个
  `dblclick` 命令（Press→Release→DblClick→Release），行双击与分隔条双击都不响应，已回退。
  双击相关的行为只能人工验证。

## 19. 残影、边栏开关与关于面板的背景虚化（2026-10-27）

### 19.1 分层窗口会留下“上一帧的残影”

用户看到的现象：拖过分隔条之后，侧边栏里有一块颜色不同的矩形，边界笔直，不随布局移动。
不是原生子窗口（用 EnumChildWindows 对比过：预览宿主的子窗口 rect 会跟着边栏一起移动），
而是分层窗口（Mica）下半透明面板**没被重画**：Qt 认为那块区域没变，系统就保留了上一帧的合成结果。

修法：布局变化之后让窗口重取一帧——`root.requestRepaint()` → 80ms 去抖 → `titleChrome.requestRepaint()`。
挂在：边栏宽度变化、边栏收起/展开、分隔条拖动结束、分栏/关格之后。

### 19.2 关于面板的 backdrop-blur：GPU 实时做，没有 GPU 就不透明

试过四条路，只有最后一条成立：

| 方案 | 结果 |
| --- | --- |
| `MultiEffect { source: 主界面 }`（QtQuick.Effects） | 加载正常、无报错，**画面上毫无变化** |
| `ShaderEffectSource` + `visible: false` 再交给 `MultiEffect` | 同理，纹理是空的 |
| `grabToImage()` 的结果 URL 给 `Image.source` | 抓图成功（`saveToFile` 写出 422KB PNG），Image 一片空白 |
| **`ShaderEffectSource { hideSource: true; live: true }` + `MultiEffect { source: 它 }`** | **成立**：主界面被吃掉，模糊画面盖上来 |

关键就是 `ShaderEffectSource` 必须**真的绘制**（`hideSource: true` 让它接管源画面），`visible: false` 时
它既不画也不出纹理，`MultiEffect` 拿到空纹理，于是什么都不显示——早先三次“不生效”都是这个原因。

现在是两条路：

- **有 GPU**：`gpu_info.cpp` 在 `sceneGraphInitialized` 后读 `QSGRendererInterface::graphicsApi()`，
  不是 `Software / Null / Unknown` 就算有 GPU；`globalContext` 里挂一个可通知的 `graphicsInfo`，
  QML 侧 `AboutDialog.gpuBlur: graphicsInfo.accelerated`。成立时走 ShaderEffectSource + MultiEffect 实时模糊 + 一层暗色。
- **没有 GPU**：效果模块在软件后端下不生效，与其给一块说不清颜色的半透明，不如直接铺不透明底
  （overlay `#f21b1b1e`，卡片 `#FF1E1E20`）。

判断后端时点：`sceneGraphInitialized` 之前一律按“有 GPU”处理，避免首帧闪一下不透明。

### 19.3 边栏的开关就是工具图标本身

图标栏**常驻**（收起时整条边栏只剩右侧 36 DIP 的图标栏），点已激活的工具图标收起、点别的工具图标切换并展开。
这样不需要额外的开关按钮，收起后也还有地方点回来。标题栏那个按钮因此删掉了。
宽度语义变成“图标栏 + 内容宽”，会话里只存内容宽。

### 19.4 取坐标时别忘了 SplitView 的起点在 header 下面

`sidebarGeometry` 里的 x/y 是 SplitView 坐标系（SplitView 从窗口 y=48 开始）。
想点边栏图标栏里的按钮，窗口坐标要 `48 + 8 + 15`，直接拿 23 去点是点在标题栏上。

### 19.5 框选要跨 split，就不能留在 FilePane 里

原来每个 `FilePane` 自己在 `detailsEmpty` 里画框、自己算选中。要支持"按住 Alt 跨 split 框选"之后
这条路走不通了：矩形要能盖出窗格之外，选中要按各窗格被覆盖的比例分发。

现在：手势识别留在 `FilePane`（它知道自己点在哪），**状态与视觉搬到 `PaneArea`**——

- `bandPress / bandMove / bandRelease` 传到工作区，坐标统一用工作区坐标；
- 每帧从"框选开始时的基线"重算：矩形裁剪到起始窗格，或者（按住 Alt）裁剪到整个工作区；
  逐窗格求交集，交给该窗格 `selectRowsInPaneRect()`（内部再换算到列表坐标）；
- 所以**松开 Alt 立刻回退**：下一帧重算时没跨出去的窗格恢复成基线，
  只留起始窗格还带着框选结果。
- Alt 状态用 40ms 定时器轮询 `keyboard.altPressed()`（C++ `QGuiApplication::queryKeyboardModifiers()`）：
  QML 只在鼠标事件里拿得到修饰键，拖动中手不动、只松 Alt 的情况必须靠轮询。

**单击与拖拽的分界**：按下只记状态，位移超过 4 DIP 才进入框选；没超过就按单击处理
（空白处清空选择，Ctrl 按下时保留）。以前按下就 `clearSelection()`，轻点与拖框混在一起。

### 19.6 从行上也能起手框选（以及代价）

行的 `MouseArea` 原来只有两条路：按下选中、拖动 5 DIP 起文件拖放。要"从行上起手框选"，判定改成：

- 按下：先按老规矩选中这一行（保住单击手感），同时把这次按下挂到框选状态上，
  基线取"按下之前的选择"（非 Ctrl 时为空）——这样一旦转成框选，这一行的选中会被框结果覆盖，
  框外的行能正确落选；
- 位移过阈值（4 DIP）：进入框选，正常画框、按基线重算；
- 指针**拖出窗格边界**：这不是框选，改判为拖文件——先 `bandCancel()` 把选择还回基线，再起拖放；
- 没位移就松手：单击，`bandRelease()` 遇到 fromRow 直接返回，不去动已经设好的选择。

**最终按"按下点是否已选中"分流**（用户拍板）：

- 按下点**已选中** → 这次拖动是拖放（多选时拖整组）。按下时不改选择，
  否则多选会被立刻收缩成一个；单击（未拖动）留到松手时再执行收缩 / Ctrl 取消选中。
- 按下点**未选中** → 这一下先选中它，随后拖动就是框选（基线为空，框外的行自然落选）。

所以同窗格内拖文件要"先单击选中、再按住拖动"，这也是 OneCommander 那类管理器的习惯。

## 20. 预览选择集 / 视频帧 / Everything 搜索（2026-10-27，并行开发）

### 20.1 预览面板改成"按选择集工作"

原来预览只认 `filePath` 一个路径。多选时它只会显示"第一个"，也说不清一共选了多少。
现在输入是 `previewPaths` + `previewIndex`：

- **多选且不全是图片**：显示「已选 N 项 / 合计大小（前 200 项采样）/ 类型分布 / 前 8 项名称」，
  并且不挂原生预览处理器（没有"那一个文件"可以挂）。
- **全是图片**（≤64 项）：聚合成一个查看器，大图 + `1 / N` + 按钮/键盘 ←→ 翻页。
  翻页只改 `previewIndex`，**不动选中集**——这点必须守住，否则翻页会变成改选择。
- **眼睛标记**：`PreviewPanel.activePath` → `RightSidebar.activePreviewPath` → `Main.previewingPath`
  → `PaneHost` → `FilePane.previewingPath`，行委托在 gutter 里画 Fluent 的 `visible` 字形。
  取的是"预览项"而不是"选中项"，所以查看器翻到第 3 张时眼睛会跟着走到第 3 行。

顺带把 `gutter` 从 14 加宽到 28（眼睛有地方放）。列头与行内容本来就锚在 `pane.gutter` 上，
跟着自动对齐；行的命中区/高亮仍从 gutter 起，所以左侧整条空白依然可以起手框选。

### 20.2 视频预览：ffmpeg 抽帧 + `image://videoframe` provider

不用 QtMultimedia：它在本项目里只提供播放器，抽一帧静止画面反而更重（解复用 + 解码 + 音视频同步），
而"预览"要的只是一张代表帧。

- URL：`image://videoframe/` + `encodeURIComponent(绝对路径)`，与既有 `image://thumbnail/` 同构；
- `requestImage` 里同步跑 `QProcess` **不阻塞界面**：Qt 的 `QQuickPixmapReader` 有自己的线程；
- ffmpeg 参数 `-ss 1` 取第 1 秒（不足 1 秒的片段回退 `-ss 0`），`scale` 限宽 1280 且不放大，png 走 stdout；
- 等待时**同时**排空 stdout 与 stderr，只读一路会让另一路写满、ffmpeg 卡在 write 上；15 s 超时 kill；
- 缓存键 = 路径 + mtime + size，上限 24 帧（1280 宽约 3.5 MB/帧），失败也缓存，ffmpeg 缺失只探测一次。

### 20.3 Everything 接入的两个坑（都是实测出来的）

1. **窗口类名不是 `EVERYTHING_TASKBAR_NOTFOUND`**，Everything 1.4.1 实际是
   `EVERYTHING_TASKBAR_NOTIFICATION`（EnumWindows 与 SDK 头文件一致）。
2. **Everything 不用 `SendMessage` 同步回包**，而是 `PostMessage` 到 `reply_hwnd`——
   "发完就等返回值"什么都拿不到。又不能在自己的调用栈上泵消息（会重入 Qt 事件循环），
   所以在 GUI 线程上会卡出各种诡异重入。现在的做法：自带隐藏回复窗口 + 独立 IPC 线程 +
   `MsgWaitForMultipleObjectsEx` 消息泵，GUI 线程只在条件变量上等（800 ms 收尾 / 1.2 s 放弃）。


## 22. v0.2.0 的五件事（2026-10-28）

### 22.1 左侧那条空白区有名字了：gutter

代码里一直叫 `gutter`（石版印刷里指两栏之间的空白），中文语境下我们叫它「行号区」——
位置和作用都跟文本编辑器的行号栏一样：**永远是面板底色、不抢点击、可以从这里起手拖框**。
v0.2.0 把它的点击语义定死：

- **单击** gutter 空白 → 只清空**当前**窗格的选择；
- **双击** gutter 空白 → 清空**所有**窗格的选择；
- 双击必然先触发一次单击，所以单击动作延迟 250ms 执行，双击到达就取消（`blankClickConsumed` 防止再补一刀）。

根因值得记：以前单击会把**所有**窗格清空，不是"设计如此"，而是 `PaneArea.bandRelease` 的单击分支
对每个窗格都 `applySelection(基线)`，而非 Ctrl 时基线是空集合。为什么基线是空：框选要能替换选择，
所以非叠加模式把基线设成空——这个决定本身没错，错在把它套用到了"单击"上。

### 22.2 地址栏 = 面包屑 + 编辑态

- 面包屑放不下时折叠成「首段 › … › 末段」，**溢出判定用独立的隐形行去量完整宽度**，
  否则会出现"折叠→变窄→判定放得下→展开→又放不下"的自相矛盾；
- 点空白进编辑、点某一段直接跳转——注意"点空白进编辑"的 `MouseArea` 必须排在面包屑**之前**（z 序更低），
  否则它会盖住每一段，点哪都变成进编辑；
- 失焦 / Esc 恢复成当前路径（旧行为会把半截输入留在框里），回车用 `FileInspector` 校验存在且是目录，
  无效就静默回退，不弹窗。

### 22.3 按路径取图标：链接角标与 exe 大图标

按扩展名取图标（`image://shell-icon/<ext>`）认不出"快捷方式/符号链接"，而 Qt 这边有个坑：
**`QFileInfo::isSymLink()` 对 `.lnk` 也返回 true**，必须先问 `isShortcut()`。

所以新增按路径取的 provider：`image://shell-icon-path/<encodeURIComponent 路径>[?badge=1]`，
走 `IShellItemImageFactory(SIIGBF_ICONONLY)`，LRU 128（键含 mtime/size，失败也缓存）。
角标用 Fluent 字形画（快捷方式 `arrow_up_right`、链接 `link`）在左下近白底板，**不用系统 shell overlay**——
那是注册表里的 `IShellIconOverlayIdentifier`，会被网盘/版本控制之类的第三方改掉甚至关掉。

`DirectoryModel` 因此多了一个 `isLink` role（`isSymlink || 扩展名 lnk`）。预览面板对 exe/dll/ico/lnk/msi
显示 256 大图标，`.ico` 从图片查看器里排除，统一走图标预览。

### 22.4 侧栏磁盘容量

- `GetDiskFreeSpaceExW` 取 total/available，**已用 = total − 当前用户可用**（配额口径，和资源管理器一致）；
- `formatBytes` 用**截断**而不是四舍五入：1861.9 GiB 显示 1.81 TB（资源管理器也这么显示）；
- 进度条颜色：<85% 用系统强调色（读 `DWM\AccentColor`，按 HSL 抬到亮度 0.58，否则深色面板上 3px 细线太暗），
  ≥85% `#e9a23b`、≥95% `#e5484d`；阈值放在 C++ 的 `usageLevel()` 里才能被探针逐档验证；
- **查询必须异步**：网络盘离线时 `GetDiskFreeSpaceExW` 会卡到 SMB 超时（几十秒），同步查会把窗口冻住。
  现在走单线程 `QThreadPool`，并发请求合并；代价是退出时可能等线程池收尾。


### 22.6 网格视图为什么要"整组固定高"

图标 + 文件名在格子里居中，最直觉的写法是 `Column { anchors.centerIn: parent }`，但文件名有 1 行和 2 行两种，
整组高度会变 → 同一行的图标上下跳。现在的做法是：**文本块固定 30 DIP（两行 11px 的行高）并垂直居中，
文件名 1 行时只是内容少一行，块高不变**。于是格子几何恒定：48 图标 + 4 间距 + 30 文本 = 82，104 高的格子上下各余 11。




## 24. 目录规整：所有 QML 收进 qml/（2026-10-28）

原来 QML 分散在仓库根（7 个面板/布局类型）与 components/（5 个通用控件）。用户的疑问很合理：
Qt 项目的 UI 描述文件为什么散在根目录？

### 为什么原来在根目录

Qt 的 QML 模块是「目录即 URI」：类型名 = 文件名，一个文件的隐式 import 就是它自己所在目录。
qt_add_qml_module(URI Bosun ...) 的模块目录是调用它的那个 CMake 目录（这里是仓库根），
所以根目录的文件是模块根类型，components/ 则变成子模块 Bosun.components——
子模块里的文件看不见父模块的类型（§17.1 记录的 PreviewPanel is not a type 就是这么来的）。

### 现在怎么做

12 个 QML 全部 git mv 进 qml/ 并拍平（components/ 删除）：

- 模块 URI 仍是 Bosun、模块目录仍是仓库根，所以 engine.loadFromModule(Bosun, Main) 不用改；
- qrc 里 QML 变成 qrc:/qt/qml/Bosun/qml/<文件名>.qml，assets 仍是 qrc:/qt/qml/Bosun/assets/*（没动），
  因此 qml/Main.qml、qml/AboutDialog.qml 里的 logo 绝对路径与 main.cpp 的图标路径全部照旧；
- qml/Icons.qml 的字体相对路径 ../assets/fonts/... 在源码树（qml/ → assets/）和 qrc 里都成立；
- CMakeLists.txt 的 QML_FILES 改成 qml/xxx.qml，并加 qt_policy(SET QTP0004 NEW)
  （它只会给子目录补一份内容为 prefer :/qt/qml/Bosun/ 的 qmldir，不会生成竞争子模块）。

**试过但不可行**：把模块声明搬进 qml/CMakeLists.txt + 根目录 add_subdirectory(qml)，让模块源目录变成 qml/。
构建挂在类型注册上：qt6bosun_debug_metatypes.json 是 0 字节，qmltyperegistrar 直接 Failed to parse JSON——
target 建在父目录、模块声明在子目录时，类型注册拿不到 AUTOMOC 生成 metatypes 的顺序依赖。
要救就得手写依赖去贴 Qt 内部细节，不值。

### 以后加 QML

新文件直接放 qml/（不要再建子目录，否则又回到子模块看不见父类型的坑），并加进 CMakeLists.txt 的 QML_FILES。

## 23. 搜索改成 Everything-only，以及"选择不能依赖委托实例化"（2026-10-28）

### 23.1 `*.pdf` 搜不出来的真正原因

不是 Everything 的语法问题。链路是：用户输入 → 拼 `path:"..."` → 交给 Everything → **拿回来再本地按子串筛一遍**
（为了收紧根边界和沿用本地排序）。那一步 `nameKey.indexOf("*.pdf")` 永远不成立，于是 Everything 返回的结果被全部丢掉。

结论（已落成 ADR 0009）：**不做本地索引，查询原样转发**。要收紧边界就用 Everything 自己的 `path:"..."`，
不要在本地对结果做语义二次加工——两个地方各有一套匹配语义，迟早打架。

### 23.2 框选的两个坐标 bug，根因完全不同

1. **起点漂移**：矩形算在屏幕坐标里，锚点 `bandOriginY` 固定不动，而自动滚动让内容上移，
   同一个屏幕 y 覆盖的行就变了。修法是把锚点钉在**内容坐标**：
   `originViewY = bandOriginY − (当前 contentY − 起始 contentY)`。
2. **滚出视口的行选不上**：`selectRowsInRect` 用 `view.itemAtIndex(i)` 取几何，而 ListView/GridView **只为可视区
   附近实例化委托**，屏幕外返回 null 就被跳过——选择结果退化成"当时哪几行可见"。
   修法是**纯几何算索引区间**：`top = rect.y + contentY`，行高由 `contentHeight / count` 反推，
   `first/last` 用 `floor` 夹到 `[0, count-1]`；网格再乘上 `cols = floor(width / cellWidth)`。
   顺带把复杂度从 O(全目录) 降到 O(矩形内行数)。


3. **滚出视口的行又丢了**（第三次修）：`applyBand` 把选择矩形先与窗格求交（裁到视口）再交给选择函数。
   起点被滚到视口上方后，矩形顶部被拉回可见区，选择范围只剩"当前可见的一段"，之前框过的行整片落选。
   修法是把两种矩形分开：**绘制**的矩形裁到窗格内（视觉上框只在面板里），**选择**用的矩形只在水平方向夹、
   垂直方向不裁——`selectRowsInRect` 里 `top = rect.y + contentY` 会自动把负的视口 y 还原成内容坐标。
   数学上很干净：`originViewY = originY − Δ`、`contentY = contentY₀ + Δ`，两者相加 Δ 抵消，所以选中范围与滚动无关。

**通用教训**：视图类控件的"某一项是否被选中"必须由数据/几何决定，不能由"它现在是否被实例化"决定。
凡是写 `itemAtIndex(i)` 再判断 null 的循环，都要先问一句"屏幕外的项呢"。

### 22.8 框选自动滚动：为什么不能用那个 180ms 动画

框选时指针拖出窗格要能继续选下面的行，所以加了自动滚动。参数：`speed = clamp(overflow × 12, ±1200) DIP/s`，
16ms 一帧、每帧位移 `speed × 0.016`（上限 19.2 DIP/帧）；移出 10 DIP 是 120 DIP/s，移出 100 DIP 就顶到上限。

关键取舍：**这里必须直接累加 `contentY`，不能用 `SmoothScrollBar` 那个 180ms 动画**。逐帧重启动画会被抹平，
表现为"一跳一跳"甚至几乎不滚；滚轮那种一次性输入才适合动画。所以 `FilePane.scrollBy(delta)` 是纯同步夹取，
到边界返回 false，`PaneArea` 只在它为 true 时才重算框选（避免到头后每帧白跑一次全量选择）。

定时器生命周期有四条结束路径，少一条就会留一个"还在滚"的孤儿定时器：松手、Esc、`bandCancel()`（行上拖出窗格
改判拖文件）、窗格销毁。其中 Esc 要额外加一个 `suppress` 标记——否则手还按着的时候再动一下，又会滚起来。

### 22.7 滚动条自己画，滚轮只走一个入口

`ScrollBar.vertical: ScrollBar {}` 在本项目的 Fluent 样式 + `interactive: false` 的视图上等于不存在，而原来的 `WheelHandler`
是直接改 `contentY`（硬跳、无动画）。现在的分工是：

- `qml/SmoothScrollBar.qml` 负责**所有**滚动入口（拖滑块、点轨道翻页、滚轮 `stepBy`），内部统一走一个
  180ms OutCubic 的 `NumberAnimation`，作用在 `contentY` 上；
- `FilePane` 的 WheelHandler 不再自己算 `contentY`，只把事件转给滚动条——**两处都写 `contentY` 必然打架**；
- 滑块几何 = 轨道长 × 视口/内容，下限 24 DIP；内容不超出时整个滚动条隐藏；静置 0.35 透明度、
  滚动/悬停升到 1.0、静置 1.2s 回落（刻意不归零，避免"找不到滚动条"）。

### 22.5 Qt 6.8 的 `String.arg()` 只接受一个参数

启动时那 4 条 `Error: String.arg(): Invalid arguments` 不是"参数数量对不上"，而是
**Qt 6.8 的 `String.arg()` 只有一个重载**，`"%1 %2".arg("a", "b")` 直接抛错。多占位符必须链式写：
`.arg(a).arg(b)`。

另外：只在本地按 roots 前缀过滤是不够的——Everything 按名字升序回前 N 条，根内命中会被别的目录挤出窗口，
GUI 里搜 `note` 只出 1 条（实际 13 条）。现在把 roots 拼成 Everything 的 `path:"..."` 过滤子句（多根用 `|`），
再在本地按前缀精筛兜底。

### 20.4 split 把手统一成"分界线中心的小把手"

原来外层 `SplitView` 用默认手柄（1~2 DIP，几乎抓不住），`PaneArea` 的窗格分隔条是整条 6 DIP 的色块。
现在统一成"透明轨道 + 中心长条圆角矩形"：竖分界线 4×28、横分界线 28×4、半径 2，
常态 `#3A3A3A` / hover `#5A5A5A` / 拖动 `#4C9AFF`；可拖轨道仍是 6 DIP。

两个实现细节：
- 外层 `SplitView` 的把手用 `handle` 组件，状态色必须在**handle 根项**上读
  `SplitHandle.pressed / SplitHandle.hovered`——放在子项里可能拿不到追踪对象。
- `PaneArea` 的拖动逻辑（press/move/relayout/双击均分）一行没动，只换了画法。

代价：分界线占位从 2 DIP 变成 6 DIP，工作区左边界 192→196 DIP。

### 20.5 右侧边栏宽度上限

内容宽上限从 420 改成 `min(720, 窗口宽 × 60%)`：窗口变小按比例回收，会话里仍只存内容宽。
放宽后要注意：窗口 1440 且边栏拉满 720 时，开两格后单格只剩 200 多 DIP——
外层 `SplitView` 不会替你夹窗格的最小宽度（`PaneArea.minimumPaneWidth` 只管拖分隔条），这是放宽上限的固有结果。

## 21. 右键菜单：Win11 风格自绘 + Shift 原生（2026-10-27）

Win11 的"新式右键菜单"是 Shell 自己合成的 UI，**没有公开接口**把 `IExplorerCommand` 列表渲染成
可交互菜单——自己解析等于重写 Shell 菜单宿主。所以走折中：

- **默认**：Win32 owner-draw 弹一个 Win11 风格的菜单，命令仍来自系统 `IContextMenu`
  （QueryContextMenu 后按 verb 枚举 open/openas/copy/cut/paste/delete/properties），第三方扩展不会漏；
  菜单项自绘（Segoe UI 9pt、34 DIP 行高、圆角 hover、分隔线也自绘——系统画的浅色分隔线在深色里会变白线）。
- **「显示更多选项」与 Shift+右键**：把系统原始 `IContextMenu` 整份弹出来，子菜单与第三方项都在那里。
- **深色**：读 `AppsUseLightTheme`，并在**静态初始化**（main 建窗之前）调 uxtheme 的
  `SetPreferredAppMode` + `FlushMenuThemes`——只在弹菜单前调的话，Shift 弹的原生菜单仍是浅色；
  系统外框用 `WH_CBT` 钩子补 DWM 深色边框/圆角。
- **位置**：QML 的 `mapToGlobal` 给的是逻辑坐标，`TrackPopupMenu` 要物理像素，按点击所在屏的 DPR 换算。
- **右键按下就调进来**：QML 在 press 时调用，直接弹会被紧随的 ButtonUp 取消（菜单一闪就没）。
  现在 `show()` 同步返回 true，真正弹出用 `QTimer::singleShot(80ms)` 延迟，上下文用 `shared_ptr` 活到弹出之后。

遗留：菜单项暂无图标/快捷键列；系统浅色模式未实测（本机深色）；跨屏负坐标只做了公式推导。

### 21.1 升级：从 verb 白名单到全量枚举（用户要求"就要那个菜单"）

探针实测（`IContextMenu` 直接查接口）：

| 探测 | 结果 |
| --- | --- |
| `IContextMenu → QI(IExplorerCommandProvider)` | `E_NOINTERFACE` |
| `IContextMenu → QI(IExplorerCommand)` | `E_NOINTERFACE` |
| `IShellFolder::CreateViewObject(IID_IExplorerCommandProvider)` | `E_NOINTERFACE` |
| SDK 里的 `IExplorerCommandProvider` | 只有 IID，没有 CLSID、没有导出函数 |

Explorer 的新式菜单是它进程内的 XAML 宿主，第三方没有入口——**结论：那个菜单弹不出来，只能自绘近似**。

但"自绘近似"的原料比预想的足：`CMF_NORMAL` 下 `IContextMenu` 能枚举到
**文件 54 项 / 文件夹 36 项 / 目录背景 14 项**，其中 **24 项带 16×16 `hbmpItem` 图标**、**9 个子菜单**。
用户截图里的 WinRAR / Bandizip / OneDrive / PowerRename / Sublime / ToDesk 一直都在里面，
之前只是被 verb 白名单挡掉了。经验：**别再用白名单猜"用户会用到哪些命令"**。

所以菜单改成自绘 `WS_POPUP`：全量递归枚举（文本 / 禁用 / 勾选 / 分隔线 / 子菜单 ≤3 层）、
`hbmpItem` 经 `GetDIBits` 转 `QImage`、顶部动作条（剪切/复制/删除 + 重命名走信号）、子菜单独立弹窗、
键盘导航、列表内滚动。`	` 快捷键在经典菜单里是 0 项，所以快捷键列只能按 verb 自映射。

**拿不到的**：重命名（DefView 提供，走应用自己的对话框）、Zip 压缩项（本机未暴露）、
现代命令（共享/收藏夹/压缩到——Explorer 内部合成，注册表里也没有 `ExplorerCommandHandler`），
以及 Win11 那套圆角动效与彩色动作图标。**「显示更多选项」/Shift 继续兜底原生菜单。**

### 21.2 菜单把主窗口的 Mica 弄没了：根因是"抢激活"

现象：右键菜单弹出时，主窗口的 Mica 看起来消失了（变成一片平的颜色）。

**根因不是 DWM 属性被改，而是菜单窗口抢了激活**：旧实现弹菜单时调了 `SetForegroundWindow(popup)`（后来还加了
`SetFocus`），主窗口因此失去激活。Win11 的 Mica 只在窗口**激活**时是"活"的——窗口一失活，DWM 把 backdrop
画成平的失活色，视觉上就是"Mica 关了"。证据：进程内弹窗收到 `WM_ACTIVATE(WA_ACTIVE)`、`GetActiveWindow()`
变成弹窗；进程外 `GetForegroundWindow()` 在弹出瞬间切到别的进程。

修法：菜单窗口 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST`，**不调 `SetForegroundWindow`/`SetFocus`**，
鼠标/键盘改由 `WH_MOUSE_LL` / `WH_KEYBOARD_LL` 钩子接管（菜单关心的键直接吞掉，不落到主窗口）。
修复后菜单打开期间 `fgPid` 一直等于本进程、主窗口 `DWMWA_SYSTEMBACKDROP_TYPE` 恒为 2(Mica)。
**没有改动主窗口任何 DWM 属性**——对照实验：只把弹窗改成 NOACTIVATE 就恢复了。

**教训**：在 Win11 上，"弹出浮层"和"保住主窗口的 Mica"是同一件事的两面。任何 `SetForegroundWindow`/`SetFocus`
都会让主窗口失活，从而让 Mica 变平。浮层要用 `WS_EX_NOACTIVATE` + 低层输入钩子，而不是抢焦点。

### 21.3 菜单材质：用 Transient(Acrylic) 不用 Mica

菜单窗口 `WS_EX_LAYERED` + `UpdateLayeredWindow`（逐像素 alpha，圆角靠画布透明像素）
+ `DwmExtendFrameIntoClientArea(-1,-1,-1,-1)` + `DWMWA_SYSTEMBACKDROP_TYPE = 3`（Transient/Acrylic）
+ `DWMWA_WINDOW_CORNER_PREFERENCE = 2`；自绘底色 alpha≈0.8。

为什么不是 Mica(2)：Mica 是为"长期驻留的主窗口"设计的壁纸采样，套在 24 DIP 行高的小菜单上几乎看不出材质，
还会跟主窗口的采样混在一起；瞬态浮层系统推荐的就是 Transient。

### 21.4 子菜单只能有一个，而且必须在热区外消失

第一版每个子菜单各跑一段模态消息循环，结果鼠标移开不关闭，屏幕上能同时挂出三个子菜单。
现在所有弹窗（根 + 子菜单）由一个 `MenuSession` 统一管理：每个父项最多一个子菜单，开新的先关旧的；
`WH_MOUSE_LL` 钩子做"父项矩形 ∪ 子菜单矩形"的热区判定，离开即关（另有 90ms 定时器兜底，
指针不动时不打扰键盘高亮）；关父菜单/根菜单时递归销毁所有子窗口。

## 22. v0.3.2 设置迁移：showHidden 与侧栏宽度改由 settings.json 控制

v0.3.2 起 `view.showHidden` 与 `sidebar.width` 以 `<dataDir>/settings.json` 为唯一权威：

- 旧 `session.json` 里的 `showHidden` / `sidebar.width` 字段升级后**不再生效**（字段保留但不再读写，
  避免会话与设置双写、也避免"设置窗口显示的值"和"实际生效的值"不一致）；
- 数据目录：安装版 `%USERPROFILE%\.bosun`，开发实例（`build/debug|release|agent-*` 下运行）
  `%USERPROFILE%\.dev\bosun`，可用 `--data-dir` 覆盖；旧 `%LOCALAPPDATA%\Crequency\Bosun`
  只复制不移动（旧目录保留，可回退）；
- 想让隐藏项恢复默认（false）之外的行为，改设置窗口「视图 → 显示隐藏文件」，所有窗格即时生效。

## 25. 视频预览：Qt Multimedia 的接线、两个 Qt6 陷阱与打包（2026-10-29）

用户第 6 条「视频预览不能播放」这一轮的结论。视频段现在不是抽一帧，而是真的播放：
`qml/VideoPreviewTool.qml`（自包含：MediaPlayer + VideoOutput + 播放/暂停、可拖动 seek、
时间、静音/音量、失败降级）。面板只负责把它塞进工具栈：

```qml
VideoPreviewTool { currentPath: <视频绝对路径> }
```

### 25.1 把 Qt Multimedia 装进项目工具链（不要污染系统 Qt）

Qt 6.8.3 的 aqt 安装包里**没有** Multimedia 模块，必须单独装。`scripts/bootstrap.ps1` 的
「3b. Qt Multimedia」就是这条：

```powershell
# 装到临时目录，再按「缺什么补什么」合并进 .toolchain/qt/6.8.3/mingw_64
aqt install-qt windows desktop 6.8.3 win64_mingw -m qtmultimedia -O .toolchain/qt/_multimedia_stage -b <mirror>
```

- **为什么不直接 `-O .toolchain/qt`**：那会把整个基础 Qt 一起再解一遍，一旦镜像给的是另一次
  构建，就会出现「一半 DLL 新、一半旧」。实测同版本基础模块 hash 一致，但把「按缺补」作为
  约束写进脚本，就不必依赖这个巧合；
- 装完关键文件：`lib/cmake/Qt6Multimedia`、`bin/Qt6Multimedia{Quick}.dll`、
  `plugins/multimedia/ffmpegmediaplugin.dll`、`qml/QtMultimedia/`、
  `bin/avcodec-61 / avformat-61 / avutil-59 / swresample-5 / swscale-8`（FFmpeg 后端随模块一起发）；
- `CMakeLists.txt` 里是 `find_package(... Multimedia)` + `target_link_libraries(... Qt6::Multimedia)`。

### 25.2 陷阱一：Qt6 的 `VideoOutput` 既没有 `source`，也不能写 `videoSink`

Qt5 的写法是 `VideoOutput { source: player }`；照抄到 Qt6 会直接让实例加载失败：
`Cannot assign to non-existent property "source"`。而另一种常见建议
`VideoOutput { videoSink: player.videoSink }` **同样不行**——查
`qml/QtMultimedia/plugins.qmltypes` 可以看到：

```
Property { name: "videoSink"; read: "videoSink"; isReadonly: true; isConstant: true }
```

正确方向是**播放器推给 VideoOutput**（`MediaPlayer.videoOutput` 是可写的）：

```qml
MediaPlayer { id: videoPlayer; videoOutput: videoOutput }
VideoOutput { id: videoOutput; fillMode: VideoOutput.PreserveAspectFit }
```

验证方式：`videoProbe` 会起播并采样 position；另外 `shot`/`--screenshot` **能抓到画面**——
VideoOutput 走 Qt Quick 场景图渲染，不是原生子窗口，所以 `grabWindow` 抓得到（原生预览宿主才抓不到）。

### 25.3 陷阱二：`QMediaPlayer.muted` 在 QML 里是 undefined，静音走 `AudioOutput.muted`

`readonly property bool muted: videoPlayer.muted` 会刷
`Unable to assign [undefined] to bool`（Qt6 里静音状态归 AudioOutput 管）。
整条链路统一用 `AudioOutput { id: videoAudio; volume: 0.8 }`：读写 `videoAudio.muted`、
用 `videoAudio.volume` 做音量滑块。

### 25.4 状态机要点（踩过的两个顺序坑）

- **`autoPlay: true` 会被自己的 `onCurrentPathChanged` 顶掉**：一开始写成「路径一变就 pause」，
  结果 source 刚设好就被 pause，自动播放永远不生效。正确做法是只在路径变**空**（取消选中）时 pause；
  切到另一个视频交给 source 变化 + autoPlay；
- **两个落点必须互斥**：单文件属性区与分组视频段各一个 `Loader { active: ... }`，同一时刻只实例化
  一份 VideoPreviewTool（也就只有一个 MediaPlayer / VideoOutput）。「同一时间只允许一个视频在播」
  因此是结构保证，不需要全局协调；组件 `visible == false` 时也会 pause（面板常驻侧栏，不这么做会后台出声）。

### 25.5 测试夹具（可复现）

`D:\Temp\Bosun-Test\preview-mix\clip-01.mp4`（5 s / 1280x720 / h264+aac）与 `clip-02.mp4`：

```powershell
ffmpeg -y -f lavfi -i testsrc=size=1280x720:rate=30 -f lavfi -i sine=frequency=440 -t 5 \
       -c:v libx264 -pix_fmt yuv420p -c:a aac D:\Temp\Bosun-Test\preview-mix\clip-01.mp4
ffmpeg -y -f lavfi -i testsrc2=size=640x360:rate=25 -f lavfi -i sine=frequency=660 -t 3 \
       -c:v libx264 -pix_fmt yuv420p -c:a aac D:\Temp\Bosun-Test\preview-mix\clip-02.mp4
```

没有 libx264 时装 `mpeg4`（`-c:v mpeg4`）也能被 FFmpeg 后端解码。

### 25.6 打包：windeployqt 的 multimedia 插件落在 dist 根下

`windeployqt` 会把多媒体插件放在 **`dist\Bosun\multimedia\`**，不是 `plugins\multimedia\`
（平台插件同理：`platforms\` 直接在根下）。`scripts/package.ps1` 的断言按实际路径写，并额外用通配
断言 FFmpeg 后端 DLL（`avcodec-*.dll` 等，文件名带版本号会随 Qt 升级变化）：

- `Qt6Multimedia.dll` / `Qt6MultimediaQuick.dll`
- `multimedia\ffmpegmediaplugin.dll`
- `qml\QtMultimedia\qmldir`
- `avcodec-*.dll` / `avformat-*.dll` / `avutil-*.dll` / `swresample-*.dll` / `swscale-*.dll`

多媒体的体积代价：dist 目录从 69.4 MB 涨到 **95.3 MB**（multimedia 相关 22.7 MB / 14 个文件，
其中 `avcodec-61.dll` 一个就 15.2 MB）。这是「自包含、不要求用户装 ffmpeg」的代价，接受。

### 25.7 静默验证：`videoProbe`

`{"cmd":"videoProbe"}` 会先让组件起播，再用**嵌套事件循环真等 1 秒**（播放位置靠解码线程 + 主线程
回调推进，不转事件循环永远是 0），最后采样返回 `mediaStatus / playbackState / duration / position`。
state 里同时带 `videoStatus / videoPlaybackState / videoDurationMs / videoPositionMs / videoPlaying /
videoPath / videoError`（由 debug_bridge 按 `objectName: "videoPreviewTool"` 从窗口树直接读，
面板与 Main.qml 不需要转发）。

## 26. 26H2 的材质：进程内模糊壁纸（2026-12-17）

背景、备选方案与取舍见 `docs/adr/0016-backdrop-composition-fallback.md`；这里只记操作方法与坑。

### 26.1 本机为什么必须换后端

本机 `10.0.26300.9974`（26H2）上，两条老路径都是"API 成功、画面上什么都没有"：

| 路径 | 读回/返回 | 实际画面 |
| --- | --- | --- |
| `DwmSetWindowAttribute(38, 2/3)` | 读回 `2` / `3` | 平底色：浅色 `#F2F2F2`、深色 `#202020` |
| `SetWindowCompositionAttribute(state=4)` | 返回 TRUE | 纯黑或均匀暗灰（`GradientColor` 当平涂） |
| `SetWindowCompositionAttribute(state=3)` | 返回 TRUE | 均匀暗灰块（亚克力菜单） |
| 自绘模糊壁纸（当前实现） | 无需 API | 正常：壁纸渐变可见，云母比亚克力更不透 |

**判断材质有没有真的画出来，不能只看返回值**。现在可以看截图：材质在窗口内容里，
`shot` 抓到的就是用户看到的；另外 `state.backdropBackend` 与 stderr 的 `[backdrop]` 行
能确认走的是哪条路径。

### 26.2 怎么切后端（A/B 用）

```powershell
$env:RUSTUP_TOOLCHAIN='1.100.1-x86_64-pc-windows-msvc'   # 本机 stable 是 1.98，仓库要求 1.100
$env:BOSUN_BACKDROP_BACKEND='dwm'          # 或 composition / auto（默认 auto = 按 build 判断）
 .\target\debug\bosun-dev.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev
.\scripts\ui.ps1 -Pipe bosun-dev -Command @('{"cmd":"state"}','{"cmd":"shell","action":"window"}')
```

- 26H2 上 `state.backdropBackend` 应为 `composition`；25H2 上是 `dwm`。
- 26H2 的启动日志没有 `[backdrop] … composition` 行（没有控制器可挂），能用的证据是
  `state.backdrop` 与截图；返回纯色的情形仍然打 `… in-process unavailable; using solid`。
- 强制 `dwm` 时日志会回到 `[backdrop] hwnd=… acrylic=dwm dwm=Some(3)`，画面与改动前一致。

### 26.3 解壁纸：文件名没有扩展名

`TranscodedWallpaper` 没有扩展名，`image::open` 只按扩展名选解码器 → 永远 `Unsupported`。
必须 `image::ImageReader::open(path)?.with_guessed_format()?.decode()`。
踩过的后果：壁纸亮度采样一直走 32px Shell 缩略图（`state.wallpaper.source = "thumb"`），
进程内材质也拿不到底图，`apply_frosted` 直接退回纯色。

### 26.4 底图与偏移：只算一次，之后只改偏移

- `wallpaper::frosted()` 全局只建一次：覆盖虚拟桌面缩放（≤1280 宽）→ 居中裁切 → 高斯模糊
  （σ = 短边 × 0.022）。用 1280 宽而不是屏幕全分辨率，是因为模糊之后高频信息已经没了，
  显存从 2560×1440×4 ≈ 14.7 MB 降到约 3.7 MB。
- `frost::layer(window, origin)`：`origin` 是"这层元素所在容器在窗口内的逻辑偏移"。
  主窗口/设置窗口是 0；菜单卡要加上阴影内边距与展开动画的位移，否则壁纸会跟着卡片漂。
- 偏移 = `-(窗口客户区屏幕物理原点 - 虚拟桌面原点) / scale`。**不要**按窗口大小重做模糊：
  那会在拖动时逐帧重算，直接掉帧。
- 验收方法：把窗口平移 N 像素前后各截一张，比较 `p(x + N) == q(x)`；本机实测平均绝对差 0。

### 26.5 菜单：卡片自己画，窗口保持透明

26H2 上菜单不再有承载窗口。GPUI 菜单窗口保持 `Transparent`（圆角外的阴影要透出桌面），
卡片 `rounded + overflow_hidden` 里铺底图 + tint。两个细节：

1. `Transparent` 会写 Accent Policy `state=2`，它与 DirectComposition 客户区冲突
   （`docs/notes-rust-m0.md` §3.8），所以紧接着必须 `mica::clear_accent(hwnd)`。
2. 菜单的底色比窗口更需要对比度，用 `theme::frost_popup_background`（同样多压一层），
   不要把窗口那份半透明度直接搬过来。

### 26.6 25H2 的云母菜单仍然走控制器

`micaMenuFocus=window`（材质跟随窗口）时，25H2 的菜单依旧用承载窗口 + `MicaController`
（`crates/bosun-win/src/mica/popup.rs`）；那条路径只在 `build < 26300` 且用户选了
"跟随窗口"时生效，26H2 不会走到。**不要**在 26H2 上恢复它：承载窗口永远不是前台窗口，
控制器只会画 fallback 平色（实测菜单内部恒为 `243,245,250`）。

## 27. Shell 的“显示名”会隐藏扩展名：Move 撤销在 CI 失配（2026-12-30）

- 现象：CI 的 Debug self-test 在 `44. redo: 移动` 失败，`undo error=Some("这些条目已经不在移动后的位置")`；本机同名自检一直通过。
- 根因：`ProgressSink::note_created` 用 `GetDisplayName(SIGDN_NORMALDISPLAY)` 记 `created`。这个名字受资源管理器的“隐藏已知文件类型的扩展名”影响：CI runner 默认隐藏时，`move.txt` 的显示名是 `move`；`record_undo` 随之把 `UndoMoveItem.now` 拼成 `dest\move`，撤销时 `Path::exists` 为 false。本机显示扩展名，所以复现不了。
- 修法：`created` 改用 `SIGDN_DESKTOPABSOLUTEPARSING` 的绝对解析名再取 `Path::file_name()`，只有取不到才回退显示名。副本指纹此前同样因为显示名问题改用了解析名，原因一致。
- 结论：**显示名只可用于界面进度文案，不能拿来构造文件系统路径或文件名**。遇到“本地过、CI 红”的路径失配，先查 Explorer 的扩展名显示设置与 8.3 短路径，不要当作时序 flake。
