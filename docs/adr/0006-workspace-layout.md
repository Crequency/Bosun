# ADR 0006 — 工作区布局：分栏树 + 自算矩形 + 右侧工具边栏

- 状态：已接受
- 日期：2026-10-26
- 关联：ADR 0005（窗口壳）、ADR 0004（预览宿主）

## 背景

窗口壳做完之后，工作区还是写死的三列：`NavigationSidebar | SplitView { FilePane 左 | FilePane 右 } | PreviewPanel`。

- 两个窗格是硬编码的 `leftPane` / `rightPane`，`root.activePane` 直接指向其中之一；
- 右侧预览是 `SplitView` 的固定第三列，没有开关、也不承载别的工具；
- 会话只存 `leftTabs / rightTabs` 两份页签列表。

要满足的使用场景是：默认单窗格单页签，用户按需把某个窗格一分为二（左右或上下），最多四格，
布局与每格的页签都要能跨启动恢复；右侧是一条可开关的"工具边栏"，预览只是它的第一个工具。

## 备选方案

| 方案 | 问题 | 结论 |
| --- | --- | --- |
| 继续写死 2~4 个 `FilePane`，用 `visible` 拼 | 布局组合爆炸，嵌套分栏表达不出来 | 放弃 |
| 递归 QML 组件（`SplitNode` 里实例化 `SplitNode`） | QML 直接禁止自引用：`SplitNode is instantiated recursively` | 放弃 |
| 拆成 `SplitNode` + `SplitBranch` 两个文件互相引用 | 同样被判定：`Cyclic dependency detected between SplitNode.qml and SplitBranch.qml` | 放弃 |
| 固定层数的 `SplitLevel1/2/3` 三个文件 | 能跑，但三份几乎一样的代码，且把"最多 4 格"焊死进文件结构 | 放弃 |
| **JS 递归算矩形 + Repeater 绝对定位** | 递归只发生在 JS，QML 侧没有递归类型；分隔条宽度与交互完全可控 | **采纳** |

## 决策

### 数据模型

```
layout.tree = { kind:"split", orientation:"row"|"column", ratio, first, second }
            | { kind:"pane", paneId:"p1" }
layout.panes = { "p1": { tabs:[{path, history, index}], path, viewMode } }
layout.activePaneId = "p1"
layout.nextSerial = 2
```

- `orientation:"row"` = 左右两半，`"column"` = 上下两半。
- 树只引用 `paneId`，页签状态平铺在 `panes` 里：删除窗格不必爬树改状态。
- 结构变化用**持久化更新**（只克隆"根 → 目标"这一条路径，其余子树保持同一对象），
  这样 QML 只会重建受影响的子树。

### 渲染：`PaneArea.qml`

- `computeRects(node, x, y, w, h, out)` 递归算出每个叶子窗格的矩形和每条分隔条的矩形；
- 窗格用 `Repeater { model: leafIds }` 实例化 `PaneHost`，几何由 `relayout()` 直接赋值；
- 分隔条只是 `Rectangle`（6 DIP，默认 `SplitView` 给的是 1~2 DIP，抓不住）；
- 拖动由一个铺满整个工作区、位于窗格**下层**的 `MouseArea` 统一处理：窗格铺满自己的矩形，
  6 DIP 的空隙是唯一没被覆盖的地方，所以"按在空隙上"必然是拖分隔条；
- 分隔条双击均分：`ratio = 0.5` 后重排。

### 分栏比例不靠拖动信号

`ratio` 只在三个时机由**实际几何**量出来（`captureRatios`）：拖动结束、结构变化前、保存会话时。
不能用"子项宽度变化"来写比例——首帧布局会先把子项摆成极小尺寸，那一次会把比例写成 0.15。
测量用 `PaneHost.mapToItem(paneArea, 0, 0)` 的并集算，与渲染方式无关。

### 窗格生命周期

- `PaneHost` 持有唯一一个 `FilePane`，把它的信号收口成 `owner.activatePane / splitPane / closePane`；
- 最后一个页签被关（`Ctrl+W` 或页签上的 ×）时不直接关页签，而是 `lastTabCloseRequested`：
  还有别的窗格就移除这一格（兄弟节点上提），只剩一格则什么都不做——**每个窗格恒有至少一个页签**；
- 结构变化会重建全部 `PaneHost`，所以变化前必须 `capturePaneStates()` 把页签/路径抄进
  `layout.panes`；重建后的 `PaneHost` 从那里恢复。代价是一次目录重枚举，收益是实现简单可靠。

### 边界

- 最多 4 格；`canAddPane()` 为假时两个分栏按钮 `enabled: false`（tooltip 说明原因）。
- 分栏按钮只出现在**活动窗格**的工具栏上，`Ctrl+\` / `Ctrl+Shift+\` 同效。
- 新窗格继承当前窗格的路径，并接走焦点。
- 窗格宽度 < 720 时自动隐藏"修改时间 / 类型"两列，只留名称与大小。

### 右侧工具边栏

`RightSidebar.qml`：工具内容 `StackLayout` + 右侧 36 DIP 竖直图标栏，工具用数组注册
（现在只有 `preview`）。**图标栏常驻**，它本身就是开关：点已激活的工具图标收起内容区，
点别的工具图标切换并展开——不再单独准备开关按钮。列宽语义是“图标栏 + 内容宽”，
会话里只存内容宽；收起时整条边栏只剩 36 DIP。`Ctrl+Alt+P` 仍可切换。

关于面板的背景做 backdrop-blur，按渲染后端分两条路：

- **有 GPU**（`QSGRendererInterface::graphicsApi()` 不是 Software/Null/Unknown）：
  `ShaderEffectSource { hideSource: true; live: true }` 接管身后工作区，`MultiEffect` 实时高斯模糊，
  再压一层暗色；
- **没有 GPU**：软件后端下 ShaderEffect 一律不生效，直接铺不透明底（overlay `#f21b1b1e`、
  卡片 `#FF1E1E20`），不给“说不清颜色”的半透明。

探测在 `src/platform/gpu_info.cpp`，`sceneGraphInitialized` 之后才判定，之前一律按有 GPU 处理。
踩坑记录见 dev-notes §19.2（`ShaderEffectSource` 用 `visible: false` 时既不出纹理也不出画面，
这是前三次“效果不生效”的真正原因）。

### 会话格式与迁移

新格式只写 `layout`；读到只有 `leftTabs/rightTabs` 的旧会话时迁移成左右分栏（某一侧为空则退化成单窗格），
开发期不做双写。

## 后果

- 分栏/关闭窗格会重建全部窗格（短暂重新枚举目录）。要消除它得给 `PaneHost` 做按 id 复用的对象池，
  属于优化，等真的碍事再说。
- 双击分隔条均分依赖 `MouseArea.onDoubleClicked`。应用内调试接口的合成事件走不到那条路径
  （平台层才负责把第二次按下翻译成 `MouseButtonDblClick`），所以这一条只能人工验证——
  与文件行双击打开目录是同一套机制，行双击本来就是好的。
- TODO：把页签拖到另一个窗格边缘触发分栏（现在只能整格分）。

## 验证

`--path D:\Temp\Bosun-Test --debug-pipe` 实例上断言：默认 `paneCount=1`；`Ctrl+\` 后
`paneCount=2`、新窗格路径与原窗格相同、`activePaneId` 指向新窗格；再 `Ctrl+Shift+\` 得到嵌套三格；
分到 4 格后再分仍为 4；`Ctrl+W` 依次关到 1 格后不再减少；拖分隔条后 `ratio` 变化且 `paneRects` 跟随；
真实实例重启后 `paneCount`、`ratio`（0.497）、各格路径与页签都恢复。
