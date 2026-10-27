# ADR 0008 — 右键菜单：Win11 风格自绘 + Shift 走系统原生

- 状态：已接受
- 日期：2026-10-27
- 关联：ADR 0003（原来直接弹 IContextMenu 原生菜单）

## 背景

ADR 0003 直接 QueryContextMenu + TrackPopupMenu 弹系统原生菜单。问题是 Win11 上它长的是 Win10 那套老菜单，
和系统其它地方格格不入；用户要求"Win11 直接给新式菜单，按住 Shift 才给老的原生菜单"（与 Explorer 的
"显示更多选项"一致）。

## 备选方案

| 方案 | 问题 | 结论 |
| --- | --- | --- |
| 继续只弹原生菜单 | Win11 上是 Win10 样式 | 放弃 |
| IExplorerCommandProvider + 自建菜单宿主 | Win11 新菜单由 Shell 自己合成，没有公开接口把命令列表渲染成可交互菜单 | 放弃 |
| QML 画菜单 + 调 shell 命令 | 丢失第三方扩展项（压缩软件/IDE 的右键项全靠原生菜单） | 放弃 |
| **原生 owner-draw 自绘 Win11 风格菜单 + 显示更多选项** | 命令仍来自 IContextMenu，第三方项不漏；视觉可控 | **采纳** |

## 决策

- 默认：隐藏宿主窗口 + WM_MEASUREITEM/WM_DRAWITEM 自绘菜单项（Segoe UI 9pt、34 DIP 行高、圆角 hover、
  连分隔线也自绘——系统画的浅色分隔线在深色菜单里会成白线）。命令按 verb 枚举：
  open / openas / copy / cut / paste / delete / properties。
- 「显示更多选项」与 Shift+右键：把系统原始 IContextMenu 整份弹出来（子菜单、第三方扩展都在里面）。
  Shift 状态用 GetKeyState(VK_SHIFT) 在 C++ 里判断，QML 调用签名不变。
- 深色：读 AppsUseLightTheme，并在静态初始化（main 建窗之前）调 uxtheme 的 SetPreferredAppMode +
  FlushMenuThemes——只在弹菜单前调的话 Shift 弹的原生菜单仍是浅色；系统外框用 WH_CBT 钩子补 DWM 深色边框/圆角。
- 位置：QML 的 mapToGlobal 是逻辑坐标，TrackPopupMenu 要物理像素，按点击所在屏的 DPR 换算，用 TPM_SCREENCOORD。
- QML 是在右键按下时调用的：直接弹会被紧随的 ButtonUp 取消。现在 show() 同步返回 true，
  真正弹出用 QTimer::singleShot(80ms) 延迟，上下文用 shared_ptr 活到弹出之后。

## 后果

- 菜单视觉与 Win11 一致，第三方扩展项通过「显示更多选项」/Shift 仍然可达。
- 菜单项暂无图标与快捷键列；系统浅色模式未实测（本机深色）；跨屏负坐标只做了公式推导。
- 观察到 QML 的 row.mapToGlobal 比真实点击点偏左约 29 DIP（菜单严格落在传入坐标上，
  window.position() 与原生 rect 一致说明偏移来自 Qt 的 mapToGlobal 本身），后续可改用事件的 screenX/screenY。
## 追加（同日）：为什么从"verb 白名单"改成"全量枚举"

第一版自绘菜单只列了 open/openas/copy/cut/paste/delete/properties。用户要求"就要 Win11 那个菜单"之后做了探针，
结论是：新式菜单弹不出来（`IExplorerCommandProvider` 只有 IID、无 CLSID/导出函数，`QI` 一律 `E_NOINTERFACE`），
但 `IContextMenu` 里能枚举到 **54 项 / 24 个图标 / 9 个子菜单**，第三方扩展项全在里面。
于是把菜单改成"自绘 WS_POPUP + 全量递归枚举 + hbmpItem 转 QImage 画图标 + 顶部动作条 + 子菜单独立弹窗 +
键盘导航"。拿不到的是重命名（DefView 提供，走应用自己的对话框）、Zip 压缩项、Explorer 内部合成的现代命令
（共享/收藏夹/压缩到），以及 Win11 的圆角动效与彩色动作图标——这些差异在菜单层面无法消除。

