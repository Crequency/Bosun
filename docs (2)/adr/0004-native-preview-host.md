# ADR 0004 — 预览面板用 IPreviewHandler 承载原生预览

- 状态：已接受
- 日期：2026-10-21
- 关联：ADR 0001

## 背景

对标 OneCommander 的一点是"选中 PDF / Office 文档，右侧面板直接看到内容"。自己解码 PDF / Office
不现实；Windows 的 IPreviewHandler 正是资源管理器预览窗格用的同一套接口，装了处理器的格式
（Edge 的 PDF、Office 的 Word/Excel/PPT）都能直接复用。

## 备选方案

| 方案 | 覆盖面 | 工作量 | 结论 |
|---|---|---|---|
| 自己写解码器（PDFium / LibreOffice 渲染） | 取决于引入什么库 | 高 | 放弃：体积与许可都不可接受 |
| QtWebEngine 显示 PDF | 仅 PDF | 中 | 放弃：为一种格式拖一个 Chromium |
| 外部进程转图（LibreOffice CLI） | Office | 中 | 放弃：延迟大、要求用户装 LibreOffice |
| **IPreviewHandler + 自建子 HWND** | 系统里装了处理器的全部格式 | 中 | **采纳** |
| QML Video 播放视频 | 视频 | 低 | 视频的后续方案（本机没有视频预览处理器） |

## 决策

- `PreviewHost`（`src/platform/preview_host.{h,cpp}`）创建 `WS_CHILD` 宿主窗口挂到 QQuickWindow 的
  HWND 下，通过 `SHCreateItemFromParsingName` + `IID_IPreviewHandler` 取处理器（失败再查注册表
  CLSID 兜底），`SetWindow` + `SetRect` + `DoPreview` 完成渲染。
- 坐标 = `mapToScene` × `devicePixelRatio`，right/bottom 分别取整，避免分数缩放出现 1 px 缝。
- 几何变化统一经 0 ms 单次 QTimer 合并后再下发，**不在 layout / 渲染栈里同步进 COM**（消息循环重入）。
  容器或窗口不可见时隐藏宿主窗口，切窗口时 `SetParent`。
- 卸载顺序固定为 `Unload → Release → DestroyWindow → OleUninitialize`（仅当由我方初始化过 COM）。
- 面板拆成"标题栏 + 内容区"，原生子窗口只占内容区；标题栏与按钮压在预览区之上会被原生窗口盖住。
- 不支持 / 失败一律降级到面板自带的文本、图片、属性渲染，不留空白子窗口。

## 后果

- 优点：PDF / Office 免维护地跟随系统预览器升级，实现只有一个 pimpl 类。
- 代价：原生子窗口永远在 Qt 场景之上，预览区不能叠弹层；`grabWindow` / `PrintWindow` 都抓不到它，
  自动化验证必须屏幕抓取。
- 代价：Office 预览器冷启动 1–2 s；`IPreviewHandlerFrame` 未实现，PDF 键盘翻页不转发。
- 视频不走这条路：本机没有视频预览处理器，后续用 QML `Video` + Media Foundation。
