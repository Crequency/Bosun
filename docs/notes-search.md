# 搜索子系统（Everything-only）

- 状态：已实现（2026-10-28 起强依赖 Everything 服务；本地索引整条链路已删除）
- 关联：ADR 0009（本方案）、ADR 0007（已被取代）
- 代码：`src/core/search_index.{h,cpp}`、`src/platform/everything_index.{h,cpp}`

> 旧的 USN/MFT 本地索引（`search_storage` / `usn_journal` / `fs_walker`）已整体移除，
> 本文件前半部分关于本地索引的内容不再适用。

## 链路

```
QML  SearchIndex.query(text)
  → 拼 roots：text + ' ' + path:"root1"|path:"root2"     // roots 为空则不拼，直接全盘
  → EverythingIndex（IPC 线程 + 作业队列）
      FindWindowW(EVERYTHING_TASKBAR_NOTIFICATION)
      WM_COPYDATA(dwData=18, QUERY2W) → PostMessage 回包到隐藏窗口 → 消息泵收结果
  → 结果映射 {path, name, isDir, size, sizeText}，按 limit 截断
```

## 铁律

- **查询文本原样转发**：不转义、不加引号、不本地过滤、不重排。`*.pdf`、`ext:pdf`、`path:"..."`、
  `!排除`、空格 AND、正则全部按 Everything 的语义工作。
  （历史教训：之前为了收紧根边界又在本地做了子串精筛，结果 Everything 明明返回了 `*.pdf` 的结果，
  被 `indexOf("*.pdf")` 全部丢掉——用户看到的就是"`*.pdf` 搜不出来"。）
- 需要限制范围就用 Everything 自己的 `path:"..."`，不要在结果上做二次语义加工。

## 不可用时

`state = Failed`，`statusText` 给可行动文案（「未检测到 Everything 服务：全盘搜索不可用」），**不回退**去建本地索引；
运行期掉线同样置 Failed，下次探测会重新找窗口（Everything 重启可自愈），探测失败有 5s 冷却。

## 两个实测坑

1. IPC 窗口类名是 `EVERYTHING_TASKBAR_NOTIFICATION`（不是很多资料写的 `...NOTFOUND`）；
2. Everything 不用 `SendMessage` 同步回包，而是 `PostMessage` 到 `reply_hwnd`——
   "发完等返回值"什么都拿不到，又不能在自己调用栈上泵消息（重入 Qt 事件循环），
   所以 IPC 必须走独立线程 + 自己的消息泵。

## 性能（本机 Everything 1.4.1.1032，730 万项）

探测 ~30ms；查询 20~70ms（`*.pdf` 22ms、`a*.pdf` 53ms、`path:... ext:exe` 75ms）。

## 未实测

- Everything < 1.4.1 的 QUERYW 分支（只有 QUERY2W 在真机上跑过）；
- 运行期杀掉 Everything 再拉起的自愈链路（只做了代码走查）。
