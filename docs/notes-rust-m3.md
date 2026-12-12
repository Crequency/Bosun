# M3a 笔记：VSCode 式工作区外壳（ADR 0015）

- 里程碑：M3a（外壳 + 页签 + 命令面板 + 布局持久化 + 探针）
- 日期：2026-12-12
- 关联：[ADR 0015](adr/0015-vscode-shell-layout.md)、[notes-rust-m1.md](notes-rust-m1.md)、[notes-rust-m2.md](notes-rust-m2.md)

> 只写实测结论：哪个 API/字段真的存在、哪个数字是真的、哪个坑真的踩了。
> 本文件同时是 M3a 探针命令名的**事实来源**，脚本与文档都以这里为准。

## 1. 落地范围

| 层 | 文件 | 内容 |
|---|---|---|
| core | `crates/bosun-core/src/layout.rs`（新） | `LayoutNode` 分栏树、`MAX_PANES=4`、split/close/leaves/set_ratio、`ShellLayout`（左右栏宽度 + 下栏高度 + 可见性 + 左侧视图 + 下栏页签）、`clamp_left/right/panel` |
| core | `crates/bosun-core/src/session.rs` | `TabState`（每页签 location/视图/滚动/选中/排序/历史）、`PaneState.tabs/activeTab`、`Session.layout/shell`；旧 schema 逐字段回落 |
| ui | `crates/bosun-ui/src/shell.rs`（新） | 左侧栏（导航树/此电脑/回收站三个占位视图）、右侧栏（预览占位）、下栏（输出/队列）、左右/下三个分隔条 |
| ui | `crates/bosun-ui/src/palette.rs`（新） | `Palette`、18 条 `COMMANDS`、子序列模糊匹配、`render()`、键盘处理 |
| ui | `crates/bosun-ui/src/file_panel.rs` | 页签栏 + 工具栏 + 窗格渲染改为按 `pid` 操作；`FilePanel.tabs/active_tab`；每窗格独立历史 |
| ui | `crates/bosun-ui/src/root.rs` | 外壳装配：`BTreeMap<PaneId, FilePanel>` + `LayoutNode` + `ShellLayout`；分隔条拖动/双击复位；全局快捷键；命令面板 |
| ui | `crates/bosun-ui/src/status_bar.rs` | 追加窗格数/页签数/队列数/侧栏与下栏开合状态 |
| app | `crates/bosun-app/src/bridge.rs` | 新探针 `layout` / `palette` |
| app | `crates/bosun-app/src/runtime.rs` | `state.layoutSummary`，`paneCount` 与它同源 |
| app | `crates/bosun-app/src/selftest.rs` | 36 → **38** 项（布局往返、命令模糊匹配） |

## 2. 布局与几何

固定纵向顺序：标题栏（48）→ 内容区（flex-1）→ 状态栏（26）。

内容区横向：`[左侧栏(180–480)] [分隔条 6] [中央区 flex-1] [分隔条 6] [右侧栏(240–600)]`；
中央区纵向：`[窗格区 flex-1] [分隔条 6] [下栏(120–480)]`。

- 分隔条统一 `SPLITTER_SIZE = 6` DIP（沿用 ADR 0006 的取舍：1–2 DIP 鼠标抓不住）。
- 拖拽的换算用**指针绝对位置**而不是增量：`新尺寸 = 起始尺寸 ± (当前指针 - 按下时指针)`；
  左栏取 `+`、右栏与下栏取 `-`（分隔条在它们左侧/上侧）。夹取走 `ShellLayout::set_width`，
  因此探针改尺寸与手拖永远走同一段钳制逻辑。
- 双击分隔条 = `reset_shell_size`：回到 `LEFT_WIDTH_DEFAULT(260) / RIGHT_WIDTH_DEFAULT(300) / PANEL_HEIGHT_DEFAULT(220)`。
- 默认：左栏可见 260、右栏收起、下栏收起（ADR 0015 的"首次启动不被挤压"）。

中央区内部仍由 `LayoutNode` 自算矩形（保留 ADR 0006 的四窗格语义）：
每个窗格 `render_pane` 绝对定位到 `LayoutNode::geometry()` 给出的 rect；最多 4 个。
M3a 只做了"按树渲染 + 工具栏切分/关闭"，**中央区内部的分隔条还不能拖**（见 §8）。

## 3. 页签

每个窗格一条页签栏：`[目录名 ×] … [+]`。点击切换、中键或 × 关闭、`+` 新建。

真值设计：`FilePanel` 自己持有 `tabs: Vec<TabState>` 与 `active_tab`。
**活动页签的实时状态（location/view/scroll/selection/sort）以 FilePanel 的字段为准，
非活动页签只在 `tabs` 里保存快照**；保存会话、切页签、关页签之前先 `sync_active_tab()` 回写，
所以同一份状态不会出现两个真值。

- 新页签沿用当前页签的位置/视图/排序，但不继承历史与选中（与 Explorer 的"新标签页"一致）。
- 关闭最后一个页签被拒：窗格恒有内容，关掉它等于关窗格。
- 历史按页签独立（`TabState.history/history_index`，最多 64 条，Location URI）。
  M3a 已实现后退/前进（工具栏按钮与 `go_back/go_forward`），不是只留 location。
- 切页签会重新枚举目标位置（`begin_load`），并从快照恢复选中与滚动：
  滚动仍然走 M1 的"下一帧 apply"路径，不强行在同一帧 set_offset。

## 4. 命令面板（命令名的事实来源）

`Ctrl+Shift+P` 命令模式、`Ctrl+P` 跳转模式；`Esc` 关闭、`↑/↓` 选择、`Enter` 执行。
打开时把焦点抢到面板输入框，并 `stop_propagation` —— 否则列表的 `key_down`
会把字母当成"首字母跳转"吃掉。

18 条命令与 id（顺序就是空查询的展示顺序）：

| id | 标签 | 快捷键提示 | 行为 |
|---|---|---|---|
| `view.details` | 视图：详情 | | 活动窗格切详情 |
| `view.icons` | 视图：大图标 | | 活动窗格切大图标 |
| `split.horizontal` | 分栏：左右切分 | Alt+Shift+H | 活动窗格右切 |
| `split.vertical` | 分栏：上下切分 | Alt+Shift+V | 活动窗格下切 |
| `pane.close` | 关闭当前窗格 | Ctrl+Shift+W | 留下至少一个 |
| `tab.new` | 新建页签 | Ctrl+T | 同位置新页签 |
| `tab.close` | 关闭当前页签 | Ctrl+W | 最后一页签不关 |
| `tab.next` | 下一个页签 | Ctrl+Tab | 循环切换 |
| `sidebar.left` | 切换左侧栏 | Ctrl+B | 开合 |
| `sidebar.right` | 切换右侧栏 | Ctrl+Alt+B | 开合 |
| `panel.bottom` | 切换下栏 | Ctrl+J | 开合 |
| `panel.output` | 下栏：输出 | | 显示输出页签 |
| `panel.queue` | 下栏：操作队列 | | 显示队列页签 |
| `nav.goto` | 导航到路径… | Ctrl+P | 同一面板切到 goto 模式 |
| `file.refresh` | 刷新 | F5 | 重新枚举当前目录 |
| `edit.undo` | 撤销 | Ctrl+Z | 复用 `FilePanel::handle_key` |
| `settings.open` | 打开设置（占位） | | 输出一行"设置窗口：M5 接入" |
| `help.about` | 关于 Bosun（占位） | | 输出一行版本 |

模糊匹配是**子序列**：连续命中 +8、命中词首 +6、间隔每 4 字符 -1；空查询给 0 分并按命令表顺序。
`视图` 恰好命中 `view.details` 与 `view.icons` 两条（自检断言 2 条）。

## 5. 探针命令

```json
{"cmd":"layout","action":"toggle","target":"left|right|panel"}
{"cmd":"layout","action":"size","target":"left|right|panel","value":320}
{"cmd":"layout","action":"reset","target":"panel"}
{"cmd":"palette","action":"open","mode":"command|goto","text":"视图"}
{"cmd":"palette","action":"close"}
{"cmd":"palette","action":"run","index":0,"mode":"command","text":"视图"}
```

- `layout` 的返回就是 `layoutSummary`（见下），脚本不必再补一条 `state`。
- `palette open` 返回 `{open,mode,text,selected,count,entries[0..10]}`，`entries` 里带 id/label/shortcut。
- `palette run` 先按 `mode/text`（可选）更新查询，再执行第 `index` 项（默认 0）；
  返回里带 `command/label/index/entryCount` 与命令自己的字段（例如 `viewMode`）。
- 尺寸夹取与真 UI 一致：`layout size left 10` 会得到 180，`9999` 会得到 480。
- `{"cmd":"key","key":"Key_B","modifier":"ctrl"}` 这类带 Ctrl/Alt 的组合会先走外壳快捷键
  （与真实按键同一段 `handle_shortcut_keys`），返回值多出 `shortcut:true` 与 `layoutSummary`；
  因此 Ctrl+B / Ctrl+J / Ctrl+Alt+B / Ctrl+T / Ctrl+W / Ctrl+Tab 可以被自动断言。
- `state` 追加：

```json
"layoutSummary": {
  "left":  {"width": 260.0, "visible": true, "view": "nav"},
  "right": {"width": 300.0, "visible": false},
  "panel": {"height": 220.0, "visible": false, "activeTab": 0, "tab": "输出"},
  "paneCount": 1,
  "tabCount": 1,
  "totalTabCount": 1,
  "activePane": "p1",
  "layout": {"kind": "pane", "paneId": "p1"}
}
```

## 6. 会话持久化

`session.json` 新增/使用以下字段（`Session` 的 serde 全用 camelCase）：

```json
{
  "layout": {"kind":"split","orientation":"row","ratio":0.5,
             "first":{"kind":"pane","paneId":"p1"},
             "second":{"kind":"pane","paneId":"p2"}},
  "activePane": "p2",
  "shell": {
    "left":  {"visible": true, "width": 320.0, "view": "nav"},
    "right": {"visible": false, "width": 300.0, "view": "preview"},
    "panel": {"visible": true, "height": 260.0, "activeTab": 1}
  },
  "panes": [{"id":"p1","location":"fs:D:/Temp","tabs":[{"location":"fs:D:/Temp","history":["fs:D:/Temp"],"historyIndex":0}],"activeTab":0}]
}
```

兼容规则（实测）：

- **旧 schema 缺字段**：`Session` 的 `#[serde(default)]` + `normalized()` 回落默认值；
  只有 `panes` 的 M1a 会话读成 `layout=single(p1)`、`shell=默认`（左栏开、右栏与下栏关）。
- **Qt schema**：`layout.tree`、`layout.panes`、`sidebars.nav/tool`（0 = 收起）继续可读。
- **顶层字段 vs 页签**：M1a 的会话没有 `tabs`，用顶层字段补一个页签；
  反过来，如果 JSON 里同时有顶层字段和 `tabs`，**顶层字段覆盖活动页签** ——
  这是旧脚本/旧测试的写法（只改顶层），不覆盖就会读回页签里的陈旧值（M3a 自检第 19 项踩到）。
- **比例/宽度夹取**：`LayoutNode::normalized()` 与 `ShellLayout::sanitized()` 在读盘后统一夹取，
  手改坏的 `0`/`NaN` 不会让窗格或侧栏消失。
- `--path` 模式（不带 `--session-dir`）依然不读写会话；持久化验收必须带 `--session-dir`。

## 7. 自检与探针验收

自检 36 → **38**：

1. `layout: 分栏树 + 外壳布局会话往返（旧 schema 回落）`：3 窗格树 + 左右宽度 320/400 + 下栏 260/队列页签，
   JSON 往返后逐字段相等；同一断言里验证"只有 panes 的旧会话"落成单窗格 + 默认外壳。
2. `palette: 中文模糊匹配（视图 → 2 条命令）`：`command_entries("视图")` 恰好两条且 id 正确；
   空查询返回全部 18 条；`zzzz` 无匹配；`fuzzy_score("", "任意")` 有分。

（实测结果见 §9。）

## 8. 妥协与已知限制（如实）

1. **中央区内部的分隔条不能拖**：M3a 把"按 LayoutNode 渲染 + 工具栏切分/关闭 + 比例持久化"做完，
   但窗格间分隔条的拖拽命中区还没接。验收要求的三条拖拽（左/右/下）已实现。
2. **左侧栏三个视图是占位**：导航树/此电脑/回收站的内容在 M3b；M3a 只保证可切换、状态可持久化。
3. **右侧栏是占位**：预览面（WebView2）在 M4。
4. **切页签会重新枚举目录**：没有缓存非活动页签的 `DirModel`（十万项目录×N 会吃内存）；
   代价是切回旧页签要重读目录。位置/视图/选中/滚动都从快照恢复。
5. **页签不继承历史**（新建页签）：与 Explorer 一致；旧页签的历史原样保留。
6. **全局快捷键依赖 key 事件冒泡到 root**：列表/输入框会把处理过的键 `stop_propagation`；
   文件列表的单字母跳转已改成"带 Ctrl/Alt 时不吃"，否则 Ctrl+T/W/B/J/P 会在列表层被当跳转吞掉。
7. **命令面板的输入是"按键字符拼接"**，没有光标/选区/IME 组合（与 M2c 的重命名框同一期限制）。
8. **命令面板跳转模式的候选只来自页签位置与历史**，没有"常用路径/盘符"索引。
9. **状态栏输出流**：下栏"输出"页签读的是各窗格 `status_message` 的变化（最多 200 行），
   不是独立日志系统；文件操作队列另有"队列"页签直接读 `file_ops::snapshot()`。

## 9. 实测（2026-12-12）

构建与自检：

- `scripts/rust-build.ps1 -SelfTest`：`cargo build -j 4` 通过，**0 warning**；
  `--self-test` **38/38**、`SELF-TEST: ALL PASSED`、退出码 0。
- 自检跑完即退出，没有出现 M2 的"菜单对象不释放卡 45s"回归。

实例与截图（`target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-m3 --session-dir D:\Temp\Bosun-Test\m3-session`）：

| 截图 | 观察到的 |
|---|---|
| `D:\Temp\Bosun-Test\m3-shell-default.png` | 默认：左栏 260(导航树)、右栏收起、下栏收起；中央单窗格 1 页签；状态栏 `637 个项目 · 详情 · 窗格 1 · 页签 1 · 队列 0 · 侧栏 左开(导航树) 右关 下关` |
| `D:\Temp\Bosun-Test\m3-shell-left-collapsed.png` | `layout toggle left` 后左栏消失、中央区变宽；状态栏 `侧栏 左关` |
| `D:\Temp\Bosun-Test\m3-shell-bottom-queue.png` | 下栏展开（220）、页签"队列"高亮，正文 `待处理 0 · 完成 0 · 失败 0`（与 `fileOpState` 同源） |
| `D:\Temp\Bosun-Test\m3-shell-palette.png` | 命令面板输入"视图"后 **2 项**：`视图：详情` / `视图：大图标`，页脚 `2 项匹配 · ↑↓ 选择 · Enter 执行 · Esc 关闭` |
| `m3-shell-tabs.png`（附带） | `Ctrl+T` 路径后同一窗格两条页签、状态栏 `页签 2` |
| `m3-shell-split.png`（附带） | 左右切分后两窗格各一条页签栏，右窗格为活动窗格（accent 边框），`窗格 2` |
| `m3-shell-bottom-output.png`（附带） | 输出页签显示 `已刷新`（F5 的状态消息经轮询进入输出流），并保留外壳开关记录 |
| `m3-shell-right.png`（附带） | 右栏展开（300）显示"预览"占位；输出页签列出 `右侧栏：展开` / `下栏：展开/收起` / `左侧栏：展开/收起` |

探针断言（同一实例）：

1. `layout size left 320` → `state.layoutSummary.left.width = 320`；
   `layout size left 9999` → **480**（夹取生效），再设回 320。
2. `session.json` 落盘：`layout` 为 row split(p1,p2)、`shell.left.width=320`、
   `shell.panel {visible:true,activeTab:1}`、`p1` 两条页签、`activePane=p2`。
3. 重启（同 `--session-dir`）后 `state`：`left.width=320`、`panel.visible=true`、
   `panel.activeTab=1`、`paneCount=2`、`totalTabCount=3`、`activePane=p2`、
   `viewMode=icons`、`location=fs:D:/Temp/Bosun-Test` —— **全部恢复**。
4. `palette open mode=command text=视图` → `{count:2, entries:[view.details, view.icons]}`；
   `palette run text=大图标 index=0` → `{command:"view.icons", viewMode:"icons"}`，
   随后 `state.viewMode == "icons"`。
5. 快捷键（key 探针现在会把 Ctrl/Alt 组合交给与真实按键同一段
   `handle_shortcut_keys`）：
   - `ctrl+Key_B` → `left.visible false → true`；
   - `ctrl+Key_J` → `panel.visible false → true`；
   - `ctrl+alt+Key_B` → `right.visible true`；
   - `ctrl+Key_Tab` → `handled:true, shortcut:true`（活动页签循环）；
   - `ctrl+Key_W` → `p1.tabCount 2 → 1`。
   真实按键路径同样先把焦点放到活动窗格列表（首帧），保证 key 事件有派发起点。

> 注：截图时机要留至少一帧。命令面板 `run` 之后立刻 `shot` 可能抓到上一帧
> （本机实测：新建页签后的第一张截图里第二条页签还没上屏，延迟 600ms 后正常）。

## 10. 需要人眼/真键盘确认的部分

自动化（探针）覆盖不到的交互，留给人手验：

1. **拖分隔条**：左/右栏拖宽度、下栏拖高度；拖到极限时停在 180/480、240/600、120/480。
2. **双击分隔条**：左 260 / 右 300 / 下 220。
3. **真实键盘**：Ctrl+B（左栏）、Ctrl+J（下栏）、Ctrl+Alt+B（右栏）、Ctrl+Shift+P（命令）、
   Ctrl+P（跳转）、Ctrl+T / Ctrl+W / Ctrl+Tab（页签）、Ctrl+Shift+W（关窗格）。
   （探针已用同一段 `handle_shortcut_keys` 覆盖了匹配逻辑，真实按键只多一层 GPUI 事件派发。）
4. **左侧栏三个视图**点击切换（导航树/此电脑/回收站），切换后重开应用应保持。
5. Mica/acrylic 材质与圆角：窗口截屏拿不到 DWM 材质，只能人眼看（见 AGENTS §2）。
