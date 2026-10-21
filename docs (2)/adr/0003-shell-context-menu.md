# ADR 0003 — 右键菜单走 Windows 原生 IContextMenu

- 状态：已接受
- 日期：2026-10-21
- 关联：ADR 0001

## 背景

对标 OneCommander 的关键差异点是"右键菜单里有 7-Zip / Git / 杀毒软件这些第三方扩展项"。
Qt Quick 自绘的 `Menu` 拿不到这些项：Shell 扩展只在 `IContextMenu` 的宿主里才会被枚举，
而枚举出来的项（含子菜单、自绘 owner-draw 项）用 QML 复刻代价极高，还容易和扩展的
`IContextMenu3` 行为不一致。

## 备选方案

| 方案 | 第三方扩展 | 子菜单/自绘项 | 工作量 | 结论 |
|---|---|---|---|---|
| 全部自绘（现状 M1–M10） | 无 | 不涉及 | 低 | 只能覆盖内置操作 |
| `IContextMenu::QueryContextMenu` 枚举条目 → 转成 QML Menu | 有 | 结构/文案可复制，owner-draw 项拿不到，`InvokeCommand` 需自行桩接 | 高 | 放弃：复刻成本高于收益 |
| 原生 `TrackPopupMenu` 直接弹 Shell 菜单 | 完全一致 | 原生处理 | 低 | **采纳** |
| `IContextMenu3::HandleMenuMsg2` 自建宿主窗口 | 完全一致 | 完全一致 | 高 | 过度设计 |

## 决策

`ShellContextMenu::show()` 走标准三步：

1. `ILCreateFromPathW` → 父目录 `IShellFolder::GetUIObjectOf(IID_IContextMenu)`；
2. `QueryContextMenu` 让 Shell 自己填条目（`CMF_NORMAL | CMF_EXPLORE`），
   第三方扩展在这里出现；
3. `TrackPopupMenu(TPM_RETURNCMD | TPM_SCREENCOORD)` 阻塞式弹菜单，
   选中 Shell 命令时组装 `CMINVOKECOMMANDINFOEX`（`CMIC_MASK_UNICODE`，
   `lpVerb = command - 1`）交给 `InvokeCommand`。

自绘条目（复制路径 / 在资源管理器中显示）用 `0x7000+` 的 id 段避开 Shell 的 `0x6FFF` 上限，
命中后通过 `commandTriggered(action, paths)` 信号回传给 QML 处理。

菜单是**模态阻塞**的（`TrackPopupMenu` 自带消息循环），因此调用前后都要保证 QML 侧状态一致；
菜单关闭后 Shell 可能已经改动过文件系统（重命名/删除/解压），所以无条件再发一个
`menu-closed` 信号，由 QML 延迟 450ms `reload()` 刷新。

## 后果

- 优点：右键菜单与资源管理器完全一致，零维护成本跟随系统扩展。
- 优点：菜单是原生窗口，DPI、主题、键盘导航、触控板都免费获得。
- 代价：原生菜单不受 Qt 场景图管理，**截图验证必须用屏幕抓取**（`grabWindow` 抓不到）；
  调试期用 `--demo-menu` 参数 3 秒后自动弹出，便于无人值守抓图。
- 代价：`TrackPopupMenu` 阻塞期间 QML 动画/动画计时器停摆（模态消息循环的共同代价），
  目前可接受。
- 空白区域（非条目）右键走同一套壳：`IShellFolder::CreateViewObject(IID_IContextMenu)` 拿
  文件夹背景菜单（`新建 / 粘贴 / 属性 / 显示设置`，以及 BowPad / Git / Everything 这类扩展项）；
  拿不到（某些虚拟目录）时回退到自绘 QML 菜单。两条路径共用 `trackShellMenu` 的弹出与
  `invokeShellCommand` 的命令回放，命令 id 段 `0x7000+` 仍保留给自绘条目。
