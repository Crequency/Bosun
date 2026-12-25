# Bosun browser integration

Chrome / Edge 扩展（Manifest V3）把浏览器下载交给 Bosun 的下载管理器。它有两种入口：

- **自动接管**：`downloads.onCreated` 发现新的 HTTP(S) 下载后立即暂停，向 Bosun 发出带 `offerId` 的托管请求；Bosun 弹出确认窗，用户点「加入下载」后才取消浏览器项并把 URL 交给现有下载队列；点「忽略」、20 秒超时、Bosun 不在或返回忙/禁用等任何失败都恢复浏览器下载。
- **右键菜单**：链接右键菜单的 **用 Bosun 下载此链接** 保持不变，直接把链接发给 Bosun 确认（不涉及浏览器下载项）。

## 安装

1. 打开 Bosun，确认 **Settings → Downloads → 接收浏览器发送的链接** 已开启（同一个开关同时控制右键菜单和自动接管；关闭后扩展会立即恢复浏览器下载）。
2. 在 Bosun 安装目录或 portable 目录运行 `pwsh -File .\browser-extension\register.ps1`。用 `-Browser Chrome` / `-Browser Edge` 只注册一个浏览器；`-HostPath` 指向 `bosun-native-host.exe`。
3. 打开浏览器扩展页，开启开发者模式，把 `browser-extension` 目录作为解包扩展加载（Chrome/Edge 均可）。
4. 正常下载一个 HTTP(S) 文件：浏览器下载先被暂停，Bosun 右下角出现「浏览器下载确认」窗。点「加入下载」→ Bosun 入队、浏览器项被取消；点「忽略」或等 20 秒 → 浏览器项恢复。工具栏图标上的数字是仍在等待 Bosun 确认的下载数。

移除：卸载解包扩展，再运行 `pwsh -File .\browser-extension\register.ps1 -Unregister`。移动 portable Bosun 后要重新注册。源码 checkout 用 `.\scripts\rust-build.ps1 -Release` 构建，并给 `register.ps1` 传 `-HostPath .\target\release\bosun-native-host.exe`。

## 自动接管的边界

扩展只接管同时满足下列条件的下载；其余下载完全不碰，浏览器照常完成：

- `url` 是 `http:` / `https:`，无用户名/密码，长度 ≤ 8 KiB（与 Bosun 的 URL 校验一致）；`blob:`、`data:`、`file:`、扩展页面等协议直接跳过。
- 不是隐身下载（`manifest.incognito = not_allowed`，同时检查 `item.incognito`）。
- 不是任何扩展发起的下载（`byExtensionId` 存在即跳过，包括本扩展）。
- 尚未完成、未被用户暂停；暂停/恢复只使用 `chrome.downloads` 的 pause/resume/cancel。
- 暂停后重新查询下载项：`state` 仍为 `in_progress` 且 `paused = true`；`danger` 不是 `safe`/`accepted`（例如被 Safe Browsing 标记的项会恢复并交给浏览器）。暂停失败、已完成、已被删除的项都会清理记录并放回浏览器；被浏览器中断（`interrupted`，且不是用户主动取消 `USER_CANCELED`）的可恢复项会尝试 `resume` 交还浏览器。

**不会发送** Cookie、Authorization、Referer、请求头、浏览器本地路径或文件内容；只发送 URL 和每次尝试一个随机 `offerId`。扩展在 `chrome.storage.local` 里只保存进行中的 `{ id, url, offerId, phase, ticket, offeredAt }`，决定后即删除。

**需要登录态的链接**：扩展无法从下载项判断是否需要 Cookie。只带 URL 的 Bosun 下载拿不到浏览器登录态，这类链接请在确认窗点「忽略」（浏览器项立即恢复），或先关闭「接收浏览器发送的链接」。若误确认，Bosun 会按普通下载失败（如「需要更新链接」）处理，不会假装成功。

**已存在/并发**：

- 同一 `offerId` 重发是幂等的（service worker 重启后恢复用）：Bosun 返回同一 `ticket` 或已经得出的结果，不会弹出第二个确认窗。
- 同一 URL 的多个下载共享一个确认窗和 ticket；接受时全部取消浏览器项（Bosun 只入队一次），拒绝时全部恢复。
- 已有确认窗（剪贴板提示或另一个 URL）时，新来的自动请求立即得到 `busy` 并恢复浏览器下载；不会顶掉用户正在看的确认窗。
- Bosun 返回 `alreadyQueued`（队列里已有同 URL 的未完成任务）或 `accepted`（重发的 offerId 已被接受）时，取消浏览器项，避免重复下载；其余状态（`busy` / `disabled` / `invalid` / `unavailable` / `declined` / `expired` / `unknown`）一律恢复浏览器下载。
- 用户手动恢复/取消浏览器项、下载完成或被删除时，扩展会撤销 Bosun 中仍挂着的确认（`withdrawDownload`），避免之后再点「加入下载」造成重复。

## 状态机（background.js）

每个下载项在 `chrome.storage.local` 中有一条记录，`phase` 只会向前走：

```text
onCreated → pausing → offering → pending → 结束（记录删除）
```

- `pausing`：先持久化记录，再 `downloads.pause(id)`，然后重新查询确认 `paused && state === in_progress`；失败即删记录（浏览器下载未受影响）。
- `offering`：发送 `offerLink`。`offered` + `ticket` → `pending`；`alreadyQueued`/`accepted` → `cancel`；其它或 native host 不可用/超时 → `resume`。
- `pending`：每 700 ms `pollDownload(ticket)`。`pending` 继续；`accepted` → `cancel`；`declined`/`expired`/`unknown` → `resume`；`busy`/`unavailable`/超时 → 先 `withdrawDownload`（若此时 Bosun 已接受则改为 `cancel`），否则 `resume`。超过 30 s 仍未决定同样回退。
- 所有 native 调用串行执行（Bosun 的命名管道一次只服务一个连接），因此并发下载不会互相得到假的 `busy`。
- service worker 休眠/重启：每次唤醒都会从 storage 恢复记录并继续；`chrome.alarms` 每 30 秒兜底唤醒（Chrome 120+ 的最短周期，旧版会按浏览器最小粒度）。暂停前先写 storage，因此不会出现「已暂停但没有记录」的孤儿下载。
- 任何意外错误都走「恢复浏览器下载」；只有明确 `accepted` 或 `alreadyQueued` 才取消浏览器项。

## Native Messaging 协议（v1）

`chrome.runtime.sendNativeMessage` 每次调用启动一个 `bosun-native-host.exe`：它把 stdin 的一帧 JSON 转发到当前用户 SID 的命名管道 `\\.\pipe\Bosun.Downloads.v1.<sid>.<session>[.debug.<name>]`，再把 Bosun 的一帧回复写到 stdout。请求必须带 `version: 1`，未知字段会被拒绝（`deny_unknown_fields`）。

请求：

| `action` | 字段 | 说明 |
| --- | --- | --- |
| `offerLink` | `version`, `url`, 可选 `offerId`（≤64 个 `[A-Za-z0-9_-]`） | 弹出确认窗。成功：`{"version":1,"status":"offered","ticket":"<token>"}`；其它即时结果：`alreadyQueued` / `busy` / `disabled` / `invalid` / `unavailable`，重发 `offerId` 时可能是 `accepted` / `declined` / `expired`。 |
| `pollDownload` | `version`, `ticket` | 读取确认结果：`pending` / `accepted` / `declined` / `expired` / `unknown`（进程重启后未知）/ `unavailable`。 |
| `withdrawDownload` | `version`, `ticket` | 扩展放弃这个浏览器项：若仍在等待则关闭确认窗并返回 `declined`；已接受返回 `accepted`；已拒绝/超时返回原状态；未知返回 `unknown`。 |

回复统一为 `{"version":1,"status":"..."}`，仅 `status=offered` 时附带 `ticket`。不带 `offerId` 的旧版右键请求仍然兼容；旧版扩展收到带 `ticket` 的回复会忽略额外字段。

`ticket` 生命周期：`offered` 后为 `pending`；用户点「加入下载」且 Bosun 确实入队（或队列已有未完成同 URL 任务）→ `accepted`；点「忽略」/被撤销/设置关闭 → `declined`；20 秒确认窗超时 → `expired`。决定后的 ticket 在 Bosun 进程内保留 120 秒，供迟到的轮询读取。

安全边界：命名管道 ACL 只允许当前用户 SID；native host 只在 Chrome 传入的扩展 origin 等于 `chrome-extension://dadpdjfklbhbijehhibcbbmfbmcelmod/` 时才转发；只接收 URL / `offerId` / `ticket`，不接收 Cookie 或请求头。

## 调试

debug bridge（`--debug-pipe`）的 `downloadClipboard` 命令额外提供 `offerBrowser`（`text` 为 URL，走同一个 `offer_browser_download`）、`poll`（`text` 为 ticket）、`withdraw`（`text` 为 ticket）和 `state`；返回的 JSON 里有 `pendingTicket`、`tickets`、`offerStatus`、`ticketState`，可以不开浏览器验证确认→取消/恢复的完整流程。