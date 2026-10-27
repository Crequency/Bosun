# ADR 0007 — 全盘搜索优先对接 Everything，缺失时回退本地索引

- 状态：**已被 [ADR 0009](0009-everything-only-search.md) 取代**（不再保留本地回退）
- 日期：2026-10-27
- 关联：ADR 0001

## 背景

全盘搜索原来只有本地路线：MFT/USN 枚举 + 目录遍历，首次建索引要几十秒到几分钟，NTFS 之外退化成遍历。
用户机器上普遍装了 Everything（常驻、已建好全盘索引、700 万项也就几十毫秒），放着不用可惜。

## 备选方案

| 方案 | 问题 | 结论 |
| --- | --- | --- |
| 只留本地索引 | 首次建索引慢；未提权时 USN 不可用只能遍历 | 放弃 |
| 依赖 Everything SDK（Everything64.dll） | 多一个必须随包分发的二进制，版本/位数要对上 | 放弃 |
| **Everything 窗口 IPC（WM_COPYDATA）** | 无 DLL 依赖；协议要自己实现且是异步回包 | **采纳** |
| 调 es.exe 命令行 | 每次搜索起一个进程 | 放弃 |

## 决策

- 新增 EverythingIndex（src/platform/everything_index.{h,cpp}）：无 DLL，直接跟 Everything 的隐藏窗口对话。
- SearchIndex 保留原有 QML 接口与信号不变，内部加后端选择：build() 先 probe Everything，成功就立刻 Ready
  （并释放本地索引），失败静默走原来的 USN/目录遍历；运行期掉线 disable() 后排队重建本地索引。
- 严格"能回退"：Everything 的可用性只影响速度，不影响功能。

## 三个实测出来的坑

1. 窗口类名不是 EVERYTHING_TASKBAR_NOTFOUND（很多老资料这么写），Everything 1.4.1 实际是
   EVERYTHING_TASKBAR_NOTIFICATION。
2. Everything 不用 SendMessage 同步回包，而是把结果 PostMessage 到 reply_hwnd。"发完就等返回值"拿不到东西；
   在调用栈上泵消息又会重入 Qt 事件循环。最终：自带隐藏回复窗口 + 独立 IPC 线程 + MsgWaitForMultipleObjectsEx
   消息泵，GUI 线程只在条件变量上等（800 ms 收尾 / 1.2 s 放弃）。
3. 只在本地按 roots 前缀过滤不够：Everything 按名字升序回前 N 条，根内命中会被别的目录挤出去。
   现在把 roots 拼成 path:"..." 过滤子句（多根用 |）再本地精筛兜底。

## 后果

- 本机（Everything 1.4.1.1032，732 万项）实测 build 30 ms、query 26~32 ms，不再建本地索引。
- query() 是同步阻塞的：正常几十毫秒，最坏 1.2 s 放弃并回退——Everything 卡死时会先卡一次界面。
- Everything < 1.4.1 只有 QUERYW 协议，拿不到文件大小（显示 "—"）。
- Everything 的匹配语义比本地索引宽（默认也命中路径里的词），命中集合可能略多。
