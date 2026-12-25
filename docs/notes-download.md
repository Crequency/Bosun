# 下载内核：多连接分段传输与恢复

实现位置：`crates/bosun-download/src/http.rs`；设置项：`downloads.connections`（1–8，默认 4）。

## 模式选择

- 新任务且连接数大于 1：先发 `GET Range: bytes=0-0` 的最小探测请求（`Accept-Encoding: identity`）。
- 探测得到 206、有效 `Content-Range: bytes 0-0/TOTAL`、`TOTAL ≥ 2 × 64 KiB`，且响应带强 ETag 或 Last-Modified 时，按字节区间切成 N 段（N 受设置与 `MAX_CONNECTIONS = 8` 限制，每段不小于 64 KiB），由有界工作线程池并行写入同一暂存目录的 `part-N` 文件。
- 服务器忽略 Range 返回 200：这一条 200 响应直接交给原单连接读取循环写入 `data`，不会为了回退再下载一次完整正文。
- 连接数为 1、文件较小、206 缺少可用校验器、或 416 拒绝 1 字节探测：回退现有单连接路径（普通 GET / 原有 Range 续传）。
- 单连接旧 checkpoint（journal 无 `segments`）继续走原逻辑，兼容旧队列状态。

## 校验与续传

- 每段请求带 `Range: bytes=start+committed-end` 与 `If-Range: <validator>`。强 ETag 优先，缺失时用 Last-Modified（弱 ETag 不作 If-Range）。
- 206 必须严格满足：`Content-Range` 起始等于请求起点、结束等于段尾、总长等于探测值、响应校验器与 `If-Range` 一致、最终 URL 一致、`Content-Length` 若存在则等于剩余字节数。200/416/不一致会丢弃全部分片并重置 checkpoint，下一次重试重新探测。
- 每个 `part-N` 只存自己那一段（文件内偏移 = 段内 committed），与全局字节区间无关。
- `Partial`/journal 增加 `segments: [{start, end, committed}]`（半开区间）。journal 只在分片 `sync_all` 之后更新，从不超前于磁盘。
- 暂停/停止信号（`Progress.paused`）与失败传播会置位共享 abort；各 worker 在读取循环边界检查，关闭响应，将已写数据 sync 后写入 journal。已完成的段再次启动时不再发请求。
- 恢复时校验布局连续覆盖 `[0,total)`、`committed ≤ len`；若分片文件短于记录值，该段从 0 重下；小于记录长度时对齐到磁盘实际长度；文件尾部多出的未确认字节截掉。缺校验器或 URL 带查询串（不可恢复身份）时不冒险续传，清理分片后重新开始。
- 全部段到齐后按顺序合并到 `data`，核对总长度并 fsync，再置 `ready` 写 journal；沿用原 `publish`：写 Zone.Identifier 后用硬链接发布为最终名，同名已存在时使用「副本」序号，不覆盖已有文件。
- 失败保留可恢复分片；`cleanup` 清理 `data`、`part-*` 与 journal。

## 进度与资源边界

- `Progress.bytes` 为各段已接收字节之和（原子累加）；`Progress.total` 为探测/响应总长，未知为 `u64::MAX`。暂停收尾后以各段持久 committed 之和校正进度。
- 工作线程数 = min(配置连接数, 段数, 8)。默认每任务 4 个连接；任务级并发仍由原 `MAX_ACTIVE = 3` 控制。
- 分片客户端总超时 120s（单个分段请求），连接超时 8s；单连接路径保持原 20s。
- 无新增依赖；重定向规则、无 Cookie/Authorization、https 不降级 http 等安全边界沿用原 `client` 构造。

## 自动重试与退避

- 预算 `MAX_RETRIES = 3`：首次尝试之外最多自动重试 3 次。单连接路径按一次 `transfer` 共享预算（探测与正文重试共用）；分段路径每段独立预算，只重试该段缺失的 Range，已完成段不再请求。
- 可重试（瞬态）：连接失败/发送错误、读超时或读错误、意外 EOF/提前截断且尚未到总长、HTTP 5xx/408/429。
- 不自动重试（永久/需人工处理）：401/403/410（`NeedsLink`）、404 及其它 4xx（`Failed`）、`Content-Range`/总长/ETag 变化（`Changed` 重置分片后需手动重试）、不支持的 Content-Encoding、本地磁盘/暂存/合并/写 journal 错误。
- 退避：默认 250ms 起按 2 倍增长（上限 4s），叠加 0–50% jitter；若响应带数字 `Retry-After` 则按该值等待并 clamp 到 5s（HTTP-date 形式未解析，回退到指数退避）。
- 退避等待每 15ms 检查一次 `Progress.paused`（分段 worker 同时看共享 abort）：暂停后返回 `Outcome::Paused`，不发送下一次请求，保留已落盘 Partial/journal。单连接重试会重新计算已持久长度，自动走 `Range: bytes=length-` + `If-Range`（无字节则普通 GET）；分段重试刷新共享状态，只请求 `start+committed..end`。
- 预算耗尽后返回可重试的 `Failed(Partial, message)`，保留 progress/journal；之后用户手动重试从 committed 继续，自动预算重新计数。重试不重复累加 `Progress.bytes`，也不改写已持久 `committed`（失败尝试前先 `sync_all`）。

## 设置与探针

- `bosun-core` 的 `SETTING_DEFS` 增加 `downloads.connections`（Number 1–8，步进 1，默认 4），`Settings::defaults()` 同步加入；`SETTING_DEFS` 长度 64 → 65，自检按定义表逐一核对默认值。
- `bosun-ui/src/downloads.rs`：`Service` 在创建时从数据目录的 `settings.json` 读取连接数；每次 `update_queue` 重新同步；设置窗口写入/恢复默认时直接 `set_connections`。下载页面显示「并行连接：最多 N 个…」。
- 探针 `state.shell.downloads` 增加顶层 `connections`（当前设置）以及每个任务的 `connections`（运行中来自 `Progress.connections`，暂停/失败来自 `Partial::connections()` 的段数，未开始为 0）。未改 bridge.rs。

## 本地测试

`cargo test -p bosun-download --locked -j 4 -- --test-threads=4`（20 项）在 Windows 本地回环 TcpListener mock 上覆盖：

- 4 段并行 320 KB：1 次探测 + 4 个 Range、区间无缺口、If-Range、发布为副本不覆盖已有文件、暂存清空。
- 忽略 Range 的 200：只发 1 次请求，直接消费探测响应回退单连接。
- 小文件支持 Range：1 次探测 + 普通 GET 单连接。
- 单连接截断自动重试：首次 200 只发一半后断开，自动 `Range bytes=half-` + `If-Range` 成功；progress/journal committed 为总长不双计。
- 单连接 429 + `Retry-After: 1`：等待 ≥0.85s 后自动重试成功，共 2 次请求。
- 分段 503：仅失败段自动重试 1 次（`Retry-After: 0`），Range 列表为 4 段 + 先败段重复，progress/journal committed=320000。
- 某段持续截断：自动重试预算耗尽后 Failed 保留 checkpoint；`recover` 后手动重试仅请求缺失区间并得到完整文件。
- 单连接预算耗尽：1 次截断（持久 4/8）+ 3 次 503 后 Failed，共 4 次请求；progress/journal committed=4、expected=8、validator 保留；手动重试仅请求 `bytes=4-` 并完成。
- 401/403/404/410：单连接与探测路径均只发 1 次请求不重试（鉴权/消失→NeedsLink，404→Failed）。
- 探测 503：退避后重试探测，再切 4 段；验证退避耗时与请求数。
- 暂停打断 `Retry-After: 5` 退避：快速 Paused、期间不发送下一次请求、journal 可恢复；恢复后立即完成，不继承旧等待。
- 分段 worker 同样在退避中暂停：Paused 保留 segments journal，`recover` 后仅续传缺失 Range 并完成 320 KB。
- 206 的 total 或 ETag 不一致：丢弃分片/校验器并重置 journal；下一轮重新探测成功。
- 慢速分段流中暂停：分片 checkpoint 落盘；模拟重启 `recover` 后仅续传缺失字节；进度/发送字节对齐。
- 保留原有单连接断点/更换资源测试（截断现在由自动重试在一次调用内完成）与其它原有测试。

未验证项：未在真实公网服务器（CDN/重定向/慢速）上实测；未编译/运行完整 GUI（由 lead 全量构建复验）；未新增 UI 取消任务入口，取消/暂停共用停止信号。阻塞中的 `send()/read()` 仍要等连接超时/请求超时才能看到暂停，退避等待则可 15ms 级打断。
