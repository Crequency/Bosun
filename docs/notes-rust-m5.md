# M5a 笔记：设置窗口（覆盖层 Dialog / 7 分类 24 项 / 写入即生效）

> 规格来源：`docs/notes-interaction-audit.md` §7、Qt `560a9c9:qml/SettingsWindow.qml`（627 行，逐项对照）、
> 任务书 M5a、以及 `crates/bosun-core/src/settings.rs` 里早已定好的 24 项扁平点号键。
> 本文记录：每一项落在哪个生效点、实测数字、没生效的项（占位）为什么没生效、以及踩到的坑。

## 0. 一句话结论

24 项里 **18 项真的接到了生效点**（窗口材质、面板通透度、视图/缩放、隐藏项、目录优先、滚动手感 8 项、侧栏宽度、删除的两个确认），
**6 项是占位**（`view.rememberZoomPerFolder` / `preview.videoFrames` / `preview.backend` / `search.resultLimit` / `advanced.logRetentionDays` / `advanced.crashHelper`）。
占位项在设置窗口里带「占位 · 仅保存」徽标，`state.settingsApplied` 也逐项标了 `applied:false`，不存在「能改却看不见效果还不知道」的项。
`--self-test` 从 53 条变 **56 条全过**。

> **后续（2026-12-24，M6 看门狗）**：`advanced.logRetentionDays` 与 `advanced.crashHelper` 已接入真实生效点（滚动日志/崩溃看门狗，见 [notes-crash-watchdog.md](notes-crash-watchdog.md)），定义表已改为 `applied:true`；当前是 **20 项生效 / 4 项占位**（`view.rememberZoomPerFolder` / `preview.videoFrames` / `preview.backend` / `search.resultLimit`）。下表保留 M5a 当时记录，仅上面两条按最新状态更新。

## 1. 结构

| 层 | 文件 | 职责 |
|---|---|---|
| 定义表 | `crates/bosun-core/src/settings.rs` | `SETTING_DEFS`：分类/标签/说明/控件类型/区间/单位/是否生效/关掉时的风险文案；`set_clamped` 做类型校验 + 步进吸附 + 夹紧；`load/save` 读写 `settings.json` |
| 对话框 | `crates/bosun-ui/src/settings_window.rs`（新） | **覆盖层 Dialog**：遮罩 + 左 208 分类列 + 右内容 + 底部「恢复默认 / 提示 / 关闭」；三种控件（开关 / 步进 / 下拉）；Esc 与 ←/→ |
| 作用点 | `root.rs` / `file_panel.rs` / `theme.rs` / `shell.rs` | RootView 持有 `Settings`，`set_setting` 把值推给窗格/外壳；滚动参数进 `ScrollTuning` |
| 窗口层 | `bosun-app/src/bridge.rs` 的 `apply_environment` | DWM backdrop（`bosun-win::mica`）与 `surfaceAlpha` 只能在这里落地（要 HWND / 壁纸采样） |

**为什么定义表放 core 而不是 UI**：设置窗口、探针、自检三处都要知道「这一项的区间/控件/是否生效」。
放 UI 里，自检就得依赖 `bosun-ui` 才能断言；放三份，区间迟早漂移。现在窗口只负责**画**，
`set_clamped` 负责**判**，自检负责**钉**，三处读同一张表。

**为什么是覆盖层不是独立窗口**（照 Qt）：设置要实时作用到当前界面（隐藏项、侧栏宽度、滚动手感），
独立窗口会多一层焦点/层级关系，主界面还被挡在后面看不到效果。遮罩只压暗 30%（`#4d000000`），
底下的文件列表仍然可见 —— 这才是「实时看效果」的前提。

## 2. 24 项：生效点与证据

实测环境：`--path D:\Temp\Bosun-Test --debug-pipe bosun-m5 --session-dir D:\Temp\Bosun-Test\m5`，150% DPI（1280×800 逻辑）。
「实测」一列全部是 `state` / `settings` 探针实读，不是推断。

| # | 键 | 控件 | 生效点 | 实测 |
|---|---|---|---|---|
| 1 | `appearance.mica` | 开关 | `bosun-win::mica`：开→`DWMSBT_MAINWINDOW`，关→`DWMSBT_NONE`（新增 `clear_system_backdrop`） | 关：`state.micaEnabled=false`；开：`true`（见 §6 坑 1） |
| 2 | `appearance.wallpaperTint` | 开关 | `surfaceAlpha` 是否跟随壁纸采样 | 关：`surfaceAlpha=0.5`、`wallpaperTint=false`；开回 `0.4003`（亮度 0.1677） |
| 3 | `view.mode` | 下拉 details/icons | 活动窗格 `set_view_mode` | icons → `viewMode=icons / zoom=3 / gridCell=140×128`；details → `zoom=-1` |
| 4 | `view.zoomLevel` | 步进 −2..5 | 活动窗格 `set_zoom_level`（与 Ctrl+滚轮同一入口） | 5 → `zoom=5 / gridCell=200×188`；−9 被钳到 −2 |
| 5 | `view.rememberZoomPerFolder` | 开关 | **占位**（只保存取值） | 如实标注：档位只按窗格记住 |
| 6 | `view.showHidden` | 开关 | 所有窗格 `DirModel::set_show_hidden`（不重新枚举） | `modelCount 705 → 706`（`.hidden-config` 进表）；`entryCount 706` 不变（见 §5-2） |
| 7 | `view.foldersFirst` | 开关 | 所有窗格 `DirModel::set_folders_first`（新增；目录优先是分组不是排序键） | 第 0 行：开=`_migrated`（目录）→ 关=`.hidden-config`（文件）→ 开回目录 |
| 8 | `scroll.smooth` | 开关 | `FilePanel::wheel`：关→直接落位不排动画 | 关：`durationMs=0`、`offset==target==60`；开：`offset=0 target=60`（动画中） |
| 9 | `scroll.wheelStep` | 步进 0.3–2.0 | 一格 = 120 × 该值 | 0.5 → `state.wheelStepPx=60`、单格 `basePx/stepPx/target=60` |
| 10 | `scroll.adaptive` | 开关 | EMA 速度 → 倍率/时长映射 | 开：倍率 `1.00/1.32/2.65/3.00/3.00`、时长 `200/182/109/90/90ms`；关：倍率恒 `1.00`、时长恒 `200ms` |
| 11 | `scroll.speedLow` | 步进 | 归一化下界 | 与 12 一起喂 `speed_norm` |
| 12 | `scroll.speedHigh` | 步进 | 归一化上界 | 2.5→6.0：同一串快滚的倍率从 `3.00` 降到 `2.42`（speed 4.05） |
| 13 | `scroll.durationSlow` | 步进 | 慢速动画时长 | 400/40 → 实测 `400/335/84/40/40ms` |
| 14 | `scroll.durationFast` | 步进 | 快速动画时长 | 同上 |
| 15 | `scroll.idleOpacity` | 步进 0.1–1.0 | 滚动条静置透明度（改完立刻生效，不等下一次滚动） | 0.6 → 停手后 `scrollbar.alpha=0.6`（默认 0.35） |
| 16 | `scroll.fadeDelay` | 步进 300–3000ms | 回落延迟 | 3000：1.4s 仍 `alpha=1.0`，4.6s 降到 `0.6`；300：1.2s 内已回落 |
| 17 | `sidebar.width` | 步进 180–480 | `ShellLayout::set_width(Left)`（与拖分隔条同一个字段） | 999 → 钳到 `480`，左栏立即 480；恢复默认 → `280` |
| 18 | `preview.videoFrames` | 开关 | **占位**（M4 接预览） | — |
| 19 | `preview.backend` | 下拉 web/native | **占位**（M4 接预览） | — |
| 20 | `files.confirmTrash` | 开关 | `FilePanel` 的 Delete 分支 | 开：Delete → `overlay=confirm, confirmCount=1`（不删）；Esc 取消；关：直接进回收站 |
| 21 | `files.permanentDeleteConfirm` | 开关 | Shift+Delete 分支 + 关掉时的红字 | 关：文件被直接删除，`status=正在永久删除 1 项（不可恢复，无法从回收站还原）`（含「无法」→ 红）；开：弹同一套确认浮层 |
| 22 | `search.resultLimit` | 步进 50–2000 | **占位**（搜索面板未接） | — |
| 23 | `advanced.logRetentionDays` | 步进 1–30 | **已接入**（M6：滚动日志与崩溃报告保留天数，见 notes-crash-watchdog.md） | `applied:true`，启动时清理过期日志/报告 |
| 24 | `advanced.crashHelper` | 开关 | **已接入**（M6：`bosun-watchdog.exe` + panic/UEF 报告） | `applied:true`；关掉则不拉起看门狗、不装 crash hook |

### 2.1 视图类为什么「作用到活动窗格」

窗口只有一份焦点，用户改「当前视图」时指的是**他正在看的那个窗格**；把全部窗格一起改会让另一栏的布局突然跳变。所以：

- `view.mode` / `view.zoomLevel` → 只改活动窗格；
- **新窗格继承**：`split_pane` 把 `showHidden / foldersFirst / tuning / 删除确认` 抄进新窗格的 `PanelInit`，
  视图与档位沿用被切分窗格（`PanelInit::from_pane` 的原语义）；
- 反过来，Ctrl+滚轮 / Ctrl+= / 工具栏换视图改的是**窗格**，所以 `settings_snapshot()` 把
  `view.mode / view.zoomLevel` 用活动窗格的真值覆盖后再给窗口、探针与磁盘 —— 两处永远是同一份数。

### 2.2 启动时的优先级

| 场景 | 行为 |
|---|---|
| 有会话（`--session-dir` 或用户目录） | 每窗格的位置/视图/档位以**会话**为准（P2 的「按窗格记住档位」不能被全局默认值冲掉），随后 settings.json 由 `persist_settings` 同步成窗格真值 |
| 全新启动（无会话） | `view.mode / view.zoomLevel` 套到全部窗格；其余项本来就对所有窗格生效 |
| 任何启动 | `showHidden / foldersFirst / 滚动参数 / 删除确认` 一律来自 settings.json；侧栏宽度以会话为准（拖过的宽度比设置更近） |

## 3. 探针与 state

| 命令 | 行为 | 回包 |
|---|---|---|
| `{"cmd":"settings","action":"open"}` / `close` | 开/关覆盖层（开时焦点交给对话框） | 完整状态 |
| `{"cmd":"settings","action":"page","page":"scroll"}` | 切分类（未打开则先打开） | `settingsPage=scroll` |
| `{"cmd":"settings","action":"set","key":"view.showHidden","value":true}` | 校验→夹紧→生效→落盘 | `settings` 里是该键的**实际生效值**；非法键/值返回 `ok:false` |
| `{"cmd":"settings","action":"get"}` | 只读 | 24 项快照 |
| `{"cmd":"settings","action":"defaults"}` | 恢复默认 + 全部作用点重套 + 落盘 | `changed:"*"` |

`state` 追加：`settingsOpen`、`settingsPage`、`settings`（24 项快照）、`settingsPages`（7 分类 key/标题/副标题）、
`settingsApplied`（逐项 `applied`）、`settingsFile`、`wallpaperTint`（实际生效值）。

## 4. 自检 53 → 56

| # | 断言 | 细节 |
|---|---|---|
| 54 | 定义表 24 项与默认表对齐 + JSON 往返 | `SETTING_DEFS.len()==24` 且每个键在 `defaults()` 里；改 3 项 → `save` → `load` 读回一致，其余 21 项仍是默认 |
| 55 | 恢复默认 | `reset_to_defaults()` 后与 `Settings::defaults()` 逐项相等 |
| 56 | 数值钳制 + 非法值报错 | `wheelStep 9→2.0 / -1→0.3`、`zoomLevel 99→5 / -9→-2`、`fadeDelay 1→300`、`idleOpacity 4→1.0`；`view.mode="grid"`、`showHidden=3`、未知键都返回错误 |

`--self-test` → `56/56 checks passed` / `SELF-TEST: ALL PASSED`。

## 5. 妥协与已知限制（如实）

1. **`state.backdrop` 仍是 `acrylic`**：关掉 `appearance.mica` 撤的是 DWM 的 `SYSTEMBACKDROP_TYPE`（Mica 层）并把面板退回不透明纯色；
   GPUI 窗口本身的 `WindowBackgroundAppearance::Blurred` 是建窗参数，运行时改不了。所以 `state.micaEnabled` 说「有没有 Mica 层」是真话，
   `backdrop` 说的是「窗口合成方式」，两个字段语义不同，别混读。
2. **`entryCount` 不随 `showHidden` 变**：Rust 线的 `entryCount` 是**枚举到的全部条目**（隐藏项也在里面，`Entry.attrs.hidden` 记着），
   过滤发生在 `DirModel` 的可见集里，所以变的是 `modelCount`（705→706）。这比「重新枚举一遍目录」快得多，也是 M1 起就有的口径。
3. **下拉需要真实点击才能展开**：探针没有通用命中测试（`clickProbe` 只打文件列表），所以「点开下拉→选一项」只验证了**下半段**
   （`settings set view.mode icons` 与下拉选项走同一个 `set_setting`）与静态渲染。真人点一次即可确认。
4. **点遮罩不关闭**：遮罩 div **没有**挂任何 `on_click` / `on_mouse_down`（Qt 只认 Esc），这一点是代码事实而不是实测 ——
   探针同样没有命中测试，需要人眼点一下遮罩确认「没反应」。
5. **`settingsPage` 关闭后回落到 `appearance`**：与 Qt 的 `onClosed: pageId = "appearance"` 一致。
6. 渲染细节：面板 `#F21E1E20` / 卡片 `#0AFFFFFF` 等取自 Qt 的 `#AARRGGBB`，而 GPUI 的 `rgba()` 是 `0xRRGGBBAA` —— **必须换序**（见 §6 坑 2）。

## 6. 坑（按踩到的顺序）

1. **`micaEnabled` 报「调用成功」而不是「有材质」**：第一版 `apply_environment` 对关材质那条路把 `clear_system_backdrop(...)`
   的返回值直接当生效值，而它返回的是 `DwmSetWindowAttribute` 的 `is_ok()`（撤成功也是 `true`），于是「关掉 Mica」在 state 里看起来没生效。
   正解：`micaEnabled` 的语义钉死为「窗口此刻有没有 Mica」，关掉那条路无条件报 `false`（撤失败只多打一行日志）。
2. **Qt 颜色是 AARRGGBB，GPUI 是 RRGGBBAA**：`rgba(0x12ffffff)` 画出来是**青色**（R=0x12,G=0xff,B=0xff,A=0xff），
   整个对话框变成半透明青色板。截图一眼就能看出来 —— 这也说明「截图验收」不是形式。
3. **WGC 会拿到上一帧**：切分类后立刻 `shot`，7 张里有 4 张是上一页（`sidebar` 那张甚至是 `scroll` 的同一份字节）。
   正解：切页后先等一拍再截一张丢掉，第二张才是当前页。
4. **`DirModel` 缺「目录优先」的入口**：`set_sort` 只改主键，不能用来改 `folders_first`（会把排序键一起带上）；
   新增 `set_folders_first`（一行 rebuild），不动 P1 的排序语义。
5. **`toast` 不是每次都能断言**：`poll_all` 按「状态文案变了」去重，同一个数量连续删两次会得到完全一样的文案，第二次不会弹 toast。
   这不是 bug（去重是有意的），但验收要挑不同的文案/数量。

## 7. 改动落点

- `crates/bosun-core/src/settings.rs`：`SettingPage` / `SettingKind` / `SettingDef` / `SETTING_DEFS`、
  `set_clamped` / `snap_number` / `normalized` / `reset_to_defaults` / `load` / `save`、类型化 getter；3 条单测
- `crates/bosun-core/src/model.rs`：`DirModel::set_folders_first`
- `crates/bosun-ui/src/settings_window.rs`（新）：覆盖层 Dialog、三种控件、Esc/←→、内联下拉
- `crates/bosun-ui/src/file_panel.rs`：`ScrollTuning`（滚动参数从常量改为运行期真值）、
  `set_tuning / set_show_hidden / set_folders_first / set_delete_policy`、删除的两条确认路径、确认浮层分「回收站/永久删除」两种文案
- `crates/bosun-ui/src/root.rs`：`settings` / `settings_ui` 字段、`set_setting` / `reset_settings` / `settings_snapshot` /
  `settings_state` / `probe_settings`、`open/close/toggle_settings`、`Ctrl+,`、渲染设置的覆盖层、`split_pane` 继承设置
- `crates/bosun-ui/src/theme.rs`：设置窗口的 9 个颜色（Qt 数值换序）、开关色、风险红字
- `crates/bosun-ui/src/lib.rs`：注册 `settings_window`
- `crates/bosun-win/src/mica.rs`：`clear_system_backdrop`（`DWMSBT_NONE`）
- `crates/bosun-app/src/bridge.rs`：`settings` 请求/命令、`apply_environment`（启动与每次设置命令后重套 DWM 材质 + surfaceAlpha）
- `crates/bosun-app/src/runtime.rs`：`settingsOpen/settingsPage/settings/settingsApplied/wallpaperTint`
- `crates/bosun-app/src/main.rs`：读 `<dataDir>/settings.json`、把 `Settings` 与「是否恢复了会话」传给 RootView
- `crates/bosun-app/src/selftest.rs`：第 54–56 条

## 8. 截图（`D:\Temp\Bosun-Test\`）

- `m5-settings-appearance.png` / `-view` / `-scroll` / `-sidebar` / `-files` / `-search` / `-advanced.png`（7 分类）
- `m5-settings-files-red.png`：永久删除确认关掉后的**红字**风险提示
- `m5-confirm-trash.png`：`files.confirmTrash=true` 时 Delete 的确认浮层（默认焦点在「取消」）

## 9. 需要人眼/真键盘确认的部分

1. 点遮罩**不**关闭（代码无绑定；探针没有命中测试）；
2. 下拉点开后的选项列表外观（点开需要真实鼠标）；
3. 关掉 Mica 后的**观感**（WGC 抓不到 DWM 材质，只能人眼看窗口底）；
4. `Ctrl+,`、`Esc` 的真实键路径（探针走的是同一条 `handle_shortcut`，但真实键盘还要过焦点）。
