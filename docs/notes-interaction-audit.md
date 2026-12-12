# Qt 版交互设计对照（重写参考）

> 从 git 历史 `560a9c9` 的 QML/C++ 与 `docs/dev-notes.md` 逐条核对得出，2026-12-12。
> 用途：Rust 版做交互升级时的**规格来源**——哪些是有意设计（保留意图）、哪些是当时妥协（重写改掉）。
> 路径省略 `qml/` 前缀。

## 1. 列表与选择

- 单击行 → 按下即选中（未选中行）；**已选中行按下不改选择**，松手未拖动才收缩为单选 / Ctrl 取消；
  Ctrl 修饰判定用 `ctrlAtPress`（按下时记，不看松手瞬间）`FilePane:2043-2126`
- 双击行/格 → 打开（目录进入，文件 shell 打开）`:2126,2358`
- Ctrl 单击 toggle、Shift 区间到 anchor；Ctrl+A 全选、Esc 清空（先 `bandCancel` 停自动滚动）
- 空白单击 → 只清**本窗格**，延迟 250ms 执行；双击 → 清**所有**窗格（`blankClickConsumed` 防补刀）`FilePane:1882`、`PaneArea:83-90`
- gutter 28 DIP：永不抢点击、可从最左缘起手框选；左侧 3 DIP 竖条**只表示选中不表示 currentIndex** `FilePane:1954-1975`
- hover `#242424`、选中 `#2f4d76`(活动)/`#3a3a3a`、竖条 `#4c9aff`；网格 48 图标+4+30 文本=82 高（文本块固定 30 防同排跳动）
- 框选：位移 > **4 DIP** 才进入；Alt 跨分栏，Alt 用 **40ms 轮询** `queryKeyboardModifiers` `PaneArea:31,522`
- 自动滚动：`speed=clamp(移出量×12, ±1200) DIP/s`，16ms/帧、≤19.2 DIP/帧；**直接累加 contentY**（180ms 动画逐帧重启会被抹平）`PaneArea:71-75,404`

## 2. 键盘

- 有：Delete（回收站）、Shift+Delete（永久）、Ctrl+C/X/V、F2、F5、Ctrl+T/W、Ctrl+Shift+N、Backspace、Ctrl+A、Ctrl+F、Esc、Ctrl+=/-/0、Ctrl+\、Ctrl+Shift+\、Enter（仅目录）、Ctrl+Alt+P、Ctrl+, `Main:1773-1806`
- 删除双通道：窗口 Shortcut 受 `fileViewFocused()` 守卫 + 窗格 `Keys.onPressed` 兜底 `Main:1560-1600`
- 侧栏树：↑↓←→ / Enter（←=折叠或父，→=展开或子）`NavigationSidebar:226-250`
- **没做（不是回归）**：行导航方向键、Home/End/PgUp/PgDn、首字母跳转、Ctrl+Z、Ctrl+L、Alt+Enter、Ctrl+Tab、页签拖拽重排/恢复已关页签
  （dev-notes §10 明确列为未做；`tabbed_directory.h` 无相关 API）

## 3. 滚动

- `SmoothScrollBar` 是**唯一**入口：8 DIP 透明轨道、6 DIP 滑块、最小 24 DIP；静置 0.35 → 活跃 1.0，**1200ms** 回落（刻意不归零）
- 一格 `angleDelta=120` × wheelStep 0.7 = **84px**；速度 EMA `τ=80ms`；`k=smoothstep` → 位移 1.0–3.0×、时长 200–90ms
- 点轨道 = 翻一页（不跳到点击点）；拖滑块跟手（`grabOffset`）；触控板 `pixelDelta` 优先；**无惯性/fling**
- Ctrl+滚轮 → 5..0 档：网格单元 `[72,96,116,140,168,200]`、−1 列表、−2 双栏；缩放后锚点居中
- 设计意图：滚动条**刻意不彻底隐藏**（否则用户不知道能滚）

## 4. 拖拽

- 行内拖动阈值 **5 DIP** → `DragHelper.startFileDrag`，CF_HDROP + `Preferred DropEffect=1(Copy)`
- 从 Explorer 拖入：`DropArea` 整块高亮 + 2px 边框 + 「释放以复制到此处」，只 accept Copy
- 分栏分隔条：命中轨道 6 DIP、把手 4×28、常态/hover/拖动三色；**双击 = 0.5 均分**；窗格最小 240 DIP、最多 4 格
- 预览工具段拖高：`min 96 / max 视口−96`，会话级记忆不落盘；无双击复位
- 侧栏宽度拖动：每帧只改内存，停手 **400ms** 才写 settings

## 5. 预览交互

- 输入 `previewPaths + previewIndex`；**翻页只动 previewIndex，绝不动选中集**；眼睛标记跟"预览项"
- 全图片 ≤**64** 进查看器；多类型才分组堆叠；汇总采样 **200** 项；顺序 `image,video,text,pdf,office,folder,exe,other`，**info 段恒在首位（空选也显示）**
- 段默认高：info 240 / image 220 / video 220 / text 170 / pdf 220 / other 120；展开占满 `视口−34`，⤢/⤡，**Esc 还原**
- 图片：旋转 90°、左右/上下镜像、复位；zoomIn/Out 1.25× 存在但**无滚轮缩放与拖拽平移**
- 分组翻页 ‹ 1 / 3 ›；←→ 只作用于"聚焦组"
- PDF：默认封面 + 名/大小/页数 + 「全屏预览 ⤢」，**不创建 embed**；单击才建覆盖层 embed；**Esc 关闭并销毁**
- 视频：播放/暂停、可拖 seek、时间、静音/音量 0.8；隐藏即 pause
- 空闲销毁：可见 5min / 不可见或最小化 1min 销毁 WebView2，重建后重放选择集

## 6. 侧栏与外壳

- 图标栏 **常驻 36 DIP**：点已激活图标 = 收起，点别的 = 切换并展开；无独立开关按钮
- 宽度语义 = 36 + 内容宽；内容 min 150 / max `min(720, 窗宽×60%)`；首帧 **700ms** 后才允许写回
- 收起要把 preferred/min/max 三个宽度一起收成 0，否则留空条

## 7. 设置窗口

- **覆盖层 Dialog 而非独立 Window**，6 分类；写值即落盘、**无保存按钮**；「恢复默认」；无切换动画
- 风险项：永久删除确认关掉时红字提示"不可撤销"

## 8. 反馈与状态

- toast 在 footer：高 30 DIP、**2800ms** 自动清、绿 `#6fcf97`/红 `#e06c75`、最大宽 60% elide
- 状态栏三段：toast / 路径（ElideMiddle, 0.55 透明）/ 版本
- 永久删除确认：数量 + 前 5 个样本 + 「…等 N 项」+ 红字；**默认焦点在「取消」**；Esc=取消；**点遮罩不关闭**
- 回收站删除默认不确认（`confirmTrash=false`）、Shift+Delete 默认确认

## 9. 上下文菜单

- 自绘 Win11 风格：行高 34、顶部动作条 76、图标 16、左内边距 12；全量枚举（文件 54 / 文件夹 36 / 背景 14 项、9 个子菜单、≤3 层）
- 「显示更多选项」与 **Shift+右键** → 原生 IContextMenu；右键 press 后 **80ms** 延迟弹出

## 10. 窗口与标题栏

- 标题栏 48 DIP；三个 caption 按钮 **46×48**、原生 NC 命中；缩放边框 8 DIP
- caption hover 来自 `WindowChrome.hoveredCaptionButton`（NC 区收不到 enter/leave）
- 关闭过渡自实现：拒绝首次 close → 130ms 淡出 → 再 close
- Mica：窗口背景全透明，面板 `surfaceAlpha = 0.35 + 0.30 × 壁纸亮度`

## 明确的设计意图（重写时守住）

1. **PDF 默认不创建 `<embed>`**，单击封面才建，Esc 关闭并销毁
2. **预览必须有文件信息段**，空选也显示（info 恒首位）
3. **每组工具段可拖高**，⤢ 临时展开占满、Esc 还原
4. 预览跟**选择集**工作，翻页不许改选中集
5. 右键菜单要**全量枚举**（不是 verb 白名单）
6. 同窗格拖文件先单击选中再按住拖
7. 边栏开关**就是工具图标本身**
8. 滚动条**刻意不彻底隐藏**
9. 单击 gutter 只清**当前**窗格

## 踩过的交互坑（现象 → 根因 → 正解）

| 现象 | 根因 | 正解 |
|---|---|---|
| 纯垂直拖动框选无反应 | `selectRect.width==0` 当成空框 | 列表分支兜底整行宽 |
| 10 万行拖框卡顿 | 两个 var 绑定每帧摊平 10 万行 | 选中集 path→true map |
| 滚出视口的行选不上 | `itemAtIndex` 只对可视区有效 | 纯几何算 first/last |
| 框选起点随自动滚动漂移 | 锚点钉屏幕坐标 | 锚点钉内容坐标 |
| 拖动中松开 Alt 不回退 | QML 只在鼠标事件拿修饰键 | 40ms 轮询 |
| 搜索框回车/Ctrl+A 失效 | 窗口级 Shortcut 不看焦点 | `textInputFocused()` 守卫 |
| 轻点空白变框选 | 按下就 clearSelection | 4 DIP 阈值，松手才判单击 |
| 边栏一启动就最窄 | 首帧布局写入 minimumWidth | 700ms 门 |
| 关掉边栏留空条 | SplitView 不因 visible:false 摘除 | 三个宽度一起收 0 |
| 菜单一弹出 Mica 消失 | 浮层抢前台让主窗失活 | WS_EX_NOACTIVATE + 钩子 |
| 三个子菜单同时挂着 | 每个子菜单各跑模态循环 | 单 MenuSession 热区 |
| 滚动一顿一顿 | 滚轮与滚动条各写 contentY | 只让滚动条写 |
| 自动滚动一跳一跳 | 复用 180ms 动画逐帧重启 | 直接累加 contentY |
| Mica 开着却看不见 | 窗口+面板两层叠加近不透明 | 窗口底全透明 |
| 右键菜单一闪就没 | press 弹出被 ButtonUp 取消 | 80ms 延迟 + 持有对象 |
| 删除后落点被清 | finishLoad 尾部 applySort 再 reset | 先记 anchor 再选 |
| 视频不自动播放 | onCurrentPathChanged 的 pause 顶掉 autoPlay | 只在路径变空时 pause |
| `thispc:` 导航卡死 15s | v0.4 M1 的 ThisPcView 全模型遍历 + Repeater | 重写按大目录标准验收 |

## 关键结论

Qt 版的行导航（方向键/Home/End/首字母）**从未实现**，`itemAtIndex` 依赖实例化的选择算法也从未做对。
Rust 版这两块属于**新增能力，不是回归修复**；其余上表每一条都是已付出代价的结论，别当 bug 改掉。
