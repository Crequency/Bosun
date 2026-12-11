# M1 笔记：文件列表（M1a）

- 里程碑：M1a（数据层 + 详情/大图标列表 + 选中/框选 + 会话）
- 日期：2026-12-11
- 关联：[notes-rust-m0.md](notes-rust-m0.md)、[ADR 0014](adr/0014-rust-gpui-rewrite.md)

> 只写**实测结论**：哪一行 API 真的存在、哪个数是真的、哪个坑真的踩了。
> 计划里"应该怎样"不重复抄。

## 1. 落地范围

| 层 | 文件 | 内容 |
|---|---|---|
| 数据层 | `crates/bosun-core/src/entry.rs`（新） | `Entry` / `EntrySource` / `FsSource`（Win32 `FindFirstFileExW` + `FIND_FIRST_EX_LARGE_FETCH`）、长路径、错误分类、大小/时间/类型格式化 |
| 数据层 | `crates/bosun-core/src/sort.rs`（新） | 自然序比较、大小写不敏感过滤、`compute_order`（过滤 + 目录优先 + 四列排序） |
| 数据层 | `crates/bosun-core/src/model.rs`（新） | `DirModel`：可见行、选中集（按条目下标）、键盘、Shift 连选、框选差集 |
| 数据层 | `crates/bosun-core/src/session.rs` | 新字段 + **Qt 旧 schema 兼容读取**、原子保存 |
| 视图 | `crates/bosun-ui/src/file_panel.rs`（重写） | 工具条/过滤框/列标题、`uniform_list` 详情视图、大图标网格、框选层、键盘 |
| 视图 | `crates/bosun-ui/src/{root,status_bar,theme}.rs` | 面板挂载、项目数/选中数/选中总大小、颜色与行高 |
| 应用 | `crates/bosun-app/src/{args,bridge,runtime,main,selftest}.rs` | `--session-dir`、8 条对齐 Qt 的探针命令 + 2 条附加（sort/filter）、`state` 新字段、会话恢复、自检 20 项 |
| 构建 | `Cargo.toml` / `crates/bosun-core/Cargo.toml` / `crates/bosun-ui/Cargo.toml` | `Win32_System_Time` 特性；core 加 `windows`，ui 加 `bosun-core` + `serde_json` |

没有改 `crates/bosun-win/` 与 `web/`。没有引入任何新第三方 crate。

## 2. 实测性能（D:\Temp\Bosun-Test\big10w，100000 个文件）

最终构建、单实例、管道客户端在同一个连接里连续发命令：

| 指标 | 本机实测 | Qt 基线 | 结论 |
|---|---|---|---|
| `navigate` 管道往返 | **2.0–6.5 ms** | 32 ms | 快一个量级；navigate 只做解析 + 起枚举线程 |
| 首块到达（`firstBatchMs`） | **41–95 ms** | 319 ms | 首块 512 项；主要成本是起线程 + 第一次 FindFirstFileEx |
| 全量 100000 项（`loadMs`） | **196–266 ms** | 基线未报全量 | `entryCount == 100000`、`modelCount == 100000` |
| 收尾排序（`sortMs`，主线程） | **3–5 ms** | — | 10 万项自然序排序不需要后台线程 |
| `band`（几何 → 选中集） | **0.015 ms / 12 行** | 20 ms | 框选只是模型区间运算，不遍历委托 |
| 内存：空窗口 → 10 万项 | 66.4 → 82.4 MB（工作集）；104 → 121.6 MB（私有） | — | **+16 MB / +17.7 MB**，10 万项约 160 B/项 |

说明：
- `firstBatchMs` 从 `navigate` 进入面板开始计时，到主线程第一次把批次写进模型为止；
  含 15 ms 的轮询粒度，所以报 41–95 ms。
- 全量耗时 `loadMs` 是内部计时；脚本侧从 navigate 到"轮询看到 100000"的墙上时间约
  300–500 ms，差值主要是每次 `state` 往返要等一帧（GPUI 空闲帧约 33 ms）。
- 首块 512 项、之后每块 2048 项，一帧最多搬 8 块（约 1.6 万项），避免单帧卡顿；
  与旧线 `FsSource` 的 flush 口径一致。

## 3. 数据层

### 3.1 Win32 枚举

`FindFirstFileExW("<path>\\*", FindExInfoBasic, ..., FIND_FIRST_EX_LARGE_FETCH)`：

- `FindExInfoBasic` 不取 8.3 短名；`LARGE_FETCH` 让内核一次多返回条目。
- 属性、大小、`ftLastWriteTime` 全在 `WIN32_FIND_DATAW` 里，**不额外调 `metadata()`**
  （后者每项一次 syscall，10 万项就是多 10 万次）。
- 枚举前先用 `GetFileAttributesW` 判一次：Win32 对"空目录"和"不存在的目录"都回
  `ERROR_FILE_NOT_FOUND`，不预判就分不出"空目录（成功）"与"不存在（失败）"。

### 3.2 长路径与 UNC

- 所有传给 Win32 的路径都先转扩展形式：`C:\a` → `\\?\C:\a`；
  `\\server\share\a` → `\\?\UNC\server\share\a`；已经是 `\\?\` 的原样保留。
- `Entry.path` 存的是**显示形态**（无前缀）：要写会话、要回给探针，必须对人可读；
  真正打开/枚举时再转换。
- 自检里真的创建了 283 字符的目录并枚举成功（`%TEMP%` 下，Drop 时清理），不是只测函数。

### 3.3 错误分类

`EntryError` 区分 `AccessDenied / NotFound / NotDirectory / Unsupported / TooLong / Win32(code)`，
自检断言"不存在的 D:\__... 返回 NotFound、文件当目录打开返回 NotDirectory"。

## 4. 排序 / 过滤

- **自然序**：数字段按数值比较（`file2 < file10`），前导零少的在前（`file1 < file01`），
  字母大小写不敏感、大小写只差的名字返回相等并由稳定排序保留到达顺序。
- **目录优先**是分组，不参与升降序翻转：降序时目录仍在最前（与旧线
  `computeOrder` 一致）。
- **过滤**：名称大小写不敏感包含；ASCII 走字节滑窗（UTF-8 续字节都 ≥0x80，不会误命中），
  非 ASCII 才分配小写副本。
- 排序/过滤都作用在已加载的 `entries` 上，`visible: Vec<u32>` 只重算一次，**不重新枚举**。

## 5. GPUI 0.3.0 实测：`uniform_list` 与交互

### 5.1 列表

```rust
uniform_list("file-rows", row_count, cx.processor(|root, range, _window, cx| { ... }))
    .track_scroll(&scroll_handle)
    .h_full()
```

- 每个条目必须自己有确定高度（行 `.h(px(28.))`，网格行 `.h(px(92.))`）；
  `uniform_list` 用第 0 项测高，之后按等差数列布局。
- 大图标网格复用同一个 `uniform_list`：**一行 = 一个条目**，条目内再横排 `cols` 个格子；
  10 万个格子只渲染可视的十几行。
- `UniformListScrollHandle` 的 `0.borrow().base_handle` 是公开的 `ScrollHandle`，
  `set_offset(point(0, -offset))` / `offset()` 可直接读写，滚动位置持久化靠它。

### 5.2 坑

1. **deferred scroll 会晚一帧生效**。`scroll_to_item` / `scroll_to_item_strict` 只是把
   目标记在 handle 里，下一次 prepaint 才应用。探针连续发"切视图 → 滚轮"时，
   切视图的 deferred 会在滚轮之后落地，把偏移顶回 0。
   解决：切视图/排序/过滤/探针定位都直接 `set_offset`，并在 `set_scroll_offset` 里
   清掉 `deferred_scroll_to_item`（该字段是 `pub`）。
2. **`on_click` 不在 `InteractiveElement` 上**。`.id(...)` 之后返回 `Stateful<Div>`，
   `on_click` 来自 `StatefulInteractiveElement`，必须显式 `use gpui::StatefulInteractiveElement`。
3. **要给"空白区"绑定鼠标事件**：行自己有 hitbox，父容器的 `on_mouse_down` 仍会在冒泡阶段
   收到同一事件；用几何判断（y→行号）区分"点在行上"与"点在空白"，否则点行会顺带清空选中。
4. **需要容器的像素 bounds**（框选/命中测试）时没有"on_bounds"回调，用
   `canvas(|bounds, ..| store(bounds), ..)` 放在 `.absolute().size_full()` 的覆盖层里，
   prepaint 时把 bounds 存进 `Rc<Cell<Option<Bounds<Pixels>>>>`；canvas 没有 hitbox，不挡鼠标。
5. **颜色类型不能混**：主题里的 `rgb()/rgba()` 是 `Rgba`，`transparent_black()` 是 `Hsla`，
   写 `if selected { rgb } else { transparent_black() }` 编译不过，用 `rgba(0x00000000)`。
6. `.border_1()` / `.rounded_md()` / `.p_2()` / `.gap_1()` / `.min_w()` 都是
   `gpui_macros::style_helpers!` 生成的，不是 `Styled` trait 的手写方法；
   查 API 要搜 `gpui-macros/src/styles.rs` 里的前缀表。
7. 焦点：面板容器 `.track_focus(&list_focus)` + `.on_key_down(...)`；过滤框单独一个
   focus handle，在它的 key listener 里 `cx.stop_propagation()`，否则 Backspace 会同时
   被列表当成"返回上级"。

## 6. 选中与框选

- 选中集是 `HashSet<u32>`（`entries` 下标，不是可见行号），排序/过滤后选中不丢；
  会话里按完整路径保存。
- 单击/Shift/Ctrl 的语义：`select_only` / `select_range_to(anchor..row, additive)` /
  `toggle_row`；锚点随最后一次非 Shift 选择更新。
- 框选：
  - 起手必须在空白处（命中测试没有行/格子才进入框选），Ctrl 起手是"保留原选中"。
  - 拖动时只处理两帧矩形覆盖区间的差集：离开区间的行只有不在基线里才移除，
    O(Δ) 而不是 O(已选数)。
  - **详情视图的行命中只看 y**，矩形的宽度完全不参与——纯垂直拖动（width == 0）
    也能选中整行；这直接对着 Qt 版 `selectRect.width == 0` 的坑。
  - 图标网格：矩形覆盖的格子逐个落成下标（一行 12 个格子，矩形只覆盖中间几列时
    不能按连续行号区间选）；宽度为 0 时按整行宽处理。
  - 空白处单击（没拖动）= 清空选中；这一路径用 `clearRegion` 探针走的是同一个
    `clear_selection`。
- 左侧 3px 强调条：行内一个 `.w(px(3.))` 的子元素，选中时用 `#4c9aff`（Qt 版同色）。

## 7. 会话

### 7.1 写出的结构（schema v2）

```json
{
  "window": {"x": 1066.66, "y": 292.66, "width": 1280.0, "height": 800.0, "maximized": false},
  "panes": [{
    "id": "p1",
    "location": "fs:D:/Temp/Bosun-Test/big10w",
    "viewMode": "details",
    "scrollOffset": 252.0,
    "selected": ["D:\\Temp\\Bosun-Test\\big10w\\file-000005.txt"],
    "sortKey": "name",
    "sortDescending": false
  }],
  "activePane": "p1"
}
```

### 7.2 兼容旧 schema

读取顺序：`panes` 数组 → `layout.panes` 对象（Qt v0.3.1）→ `leftTabs/rightTabs`（更旧）。
Qt 的 `locationUri > location > tabs[0].location > path` 逐级回落；`viewMode`
（`icons/grid*` → icons，其余 details）、`zoomLevel` 之类未用字段忽略。
任何字段类型不对只回落到该字段默认值（单测覆盖 `window.width: "oops"` + `selected: "nope"`）。
端到端也验过：往测试 `session.json` 写 Qt 形状后启动，location / viewMode / 1200×760 窗口
都恢复。

### 7.3 隔离

- `--session-dir <dir>` → `<dir>\session.json`（测试用；本机实测全程没碰
  `C:\Users\<user>\.dev\bosun\session.json`，mtime 前后一致）。
- `--path`（无 `--session-dir`）→ 完全关闭会话读写，沿用 M0 约定。
- 两者都没有 → 默认数据目录**对齐旧线 `AppPaths`**：可执行文件在 `target\debug|release`
  下用 `~/.dev/bosun`，发布构建用 `~/.bosun`。注意：**不是** `%LOCALAPPDATA%\Bosun`
  ——本机那个目录是旧 Qt 版的安装目录（Bosun.exe + Qt DLL），M0 的推导是错的，M1 已改正。

### 7.4 已知偏差

- **窗口 y 每恢复一次会向上漂约 3.3 逻辑像素**：GPUI 的 `Window::bounds()` 是内容区原点，
  `WindowBounds::Windowed(bounds)` 建窗时按 outer rect 解释，两者差一条不可见边框。
  x/宽/高精确，只有 y 差这一条边；同一次运行内不漂，只有"保存→重启"会漂一次。
- **选中项超过 2048 条不持久化**（`SESSION_SELECTION_LIMIT`）：10 万行全选时按路径写盘是
  几 MB、每次选中变化都重写；位置/视图/滚动照常保存。旧线完全不存选中，所以不会比旧版差。

## 8. 探针命令（`--debug-pipe`，命令名与 Qt 版一致）

| 命令 | 说明 |
|---|---|
| `navigate {target}` | 接受 `fs:...` 或裸路径；返回 `location/navigateMs/entryCount` |
| `state` | 追加 `location / entryCount / modelCount / selectedCount / selectedBytes / viewMode / scrollOffset / scrollRow / loadMs / firstBatchMs / sortMs / loading / panelError / filter` |
| `select {index}` | 单选第 N 行（模型行号），滚动到可见 |
| `selectByExt {ext:"png,txt"}` | 按扩展名批量选中 |
| `viewMode {mode:"details\|icons"}` | 切视图，保留当前行 |
| `band {region:"top\|bottom"}` | 跑**真实框选路径**（零宽度矩形），返回 `hits/selectedRows/bandMs/bandRect` |
| `clearRegion {region}` | 清空选中（与点空白同一个函数） |
| `scroll {angle:-120}` | 滚轮刻度（一格 120 ≈ 3 行） |
| `scroll {angle:0, rows:50000}` | **额外参数**：直接定位到模型行。验收要滚到第 5 万行，滚轮刻度要发上千次命令；走同一个 scroll handle |
| `key {key:"Key_Return", modifier:""}` | 上/下/Home/End/PageUp/PageDown/回车/退格/Esc/Ctrl+A/字母跳转；`modifier` 支持 `ctrl`/`shift` |
| `sort {key, descending}` | 额外命令（Qt 没有）：排序列，便于无人值守验证排序 |
| `filter {text}` | 额外命令：与过滤框同一条 `set_filter` 路径 |

非法参数一律 `{"ok":false,"error":...}`，连接不断；每条命令 10s 响应超时（`dispatch`）。

## 9. 自检与单测

- `cargo test -p bosun-core`：10 项（自然序、过滤、长路径转换、框选差集、Shift/Ctrl 语义、
  Qt 会话兼容、坏字段回落、新旧 schema 往返、格式化）。
- `bosun.exe --self-test`：**20 项全过**（原 14 项 + 真实目录枚举/长路径/排序/模型/会话/错误分类 6 项）。
- `state` 快照在没有面板时也给出默认值，脚本不会拿到 `null`。

## 10. 没做到 / 妥协（如实）

1. 只支持 `fs:`；`thispc:`/`recycle:`/`search:` 解析后仍报"不支持"（M1b/M2）。
2. 没有滚动条控件：滚轮、键盘、探针都能滚，但界面上没有 Qt 那种自绘滚动条。
3. 图标是彩色方块占位（M2 才接 Shell 图标）；没有缩略图。
4. **鼠标路径的自动验收有边界**：用户全局约定禁止注入键鼠，所以"空白单击清空 / Ctrl 点选 /
   Shift 点选 / 拖框"的**鼠标事件**没有自动化；它们调用的模型函数被 `band`、`key`、
   `clearRegion` 探针和单测覆盖。框选探针走的是与鼠标完全相同的 `apply_band`（含零宽度），
   但"事件层"本身要人点一下确认。
5. 过滤框支持可打印字符（`key_char`）与 Backspace/Esc，没接 IME 组合输入；中文过滤目前
   只能经 `filter` 探针验证。
6. 视图切换以"当前行"为锚点，不是像素锚点；两个视图的像素偏移语义不同，这是有意的。
7. 窗口几何的 y 漂移见 7.4；窗口状态（最大化）恢复用 `WindowBounds::Maximized`，未在自动化里
   覆盖最大化切换（需要真实的 caption 命中）。
8. `state.scrollRow` 在图标视图里是"视觉网格行"，不是模型行；滚动恢复按像素，所以不受影响。

## 11. 手工验收（当前实例）

- 进程：`target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev`
- 界面：`D:\Temp\Bosun-Test\big10w`，100000 项；详情视图。
- 可点：滚轮滚到任意位置（第 5 万行也正常）、单击/Ctrl/Shift 点选、空白处拖框、
  顶部过滤框输入、点列标题排序、点右上角 `[详情]/[大图标]` 切视图。
- 会话：当前实例带 `--path`，**不读写真实会话**；要验恢复请用
  `--path D:\Temp\Bosun-Test --session-dir D:\Temp\Bosun-Test\m1-session`。

## 12. 下一里程碑

- M1b：其余三种视图（双栏/分组/紧凑），滚动条控件。
- M2：Shell 图标/缩略图、右键菜单、文件操作。
- 会话：多窗格/分栏树、每窗格多页签（结构已按 Qt 的 `layout` 兼容读取）。
