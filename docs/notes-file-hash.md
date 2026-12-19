# 文件哈希：算法、基准与默认限制

状态栏的哈希 part 只在文件面板单选一个文件时出现，保持直角，不参与圆角。
点击它打开的是一个独立 PopUp 窗口（不是窗口内的半透明卡片）。浮层复用右键菜单的
`PopupMica` 材质路径，但**不做** shadow_inset / padding / 额外外框：材质 HWND 和内容区都
严格等于浮层客户区（实测均 500×560），因此不会出现材质层比内容大一圈或小一圈。内容层叠
`theme::popup_background(Backdrop::Mica, …)`，圆角由内容卡和 PopupMica 的系统圆角共同呈现。
浮层使用与右键菜单相同的非激活弹窗路径：`attach_popup(..., activate = false)`，不抢主窗口
焦点。因此主窗口保持 active 且继续显示 Mica，浮层本身也显示 Mica——主窗体和浮层同时有材质。
位置按该 part 的屏幕 bounds 计算，且在窗口与材质 HWND 创建完成后才 `position_popup`。
浮层先用 `PopupFrame::remove` 去掉 GPUI PopUp 的非客户区描边（顶部那条 1px 亮线来自它），
然后再次 `prepare_popup` 恢复 500×560 客户区，再定位材质层；实测材质 HWND 与内容区同为
750×840 物理像素、同 origin，不做额外 inset。水平居中悬在状态栏上方；点击主窗体任意
位置或在主窗体失焦时收起。十六进制列使用 Consolas 等宽字体；按住 Shift 时超过 12 位的值显示为
前 6 位 + 10 个点 + 后 6 位，松开恢复完整值（CRC-8/16/32 等短值保持完整）。

十种算法：

| 算法 | 实现 | 加速 |
| --- | --- | --- |
| MD5 | md-5 | 仅兼容校验 |
| SHA-1 | ring | 汇编 / SHA-NI 路径 |
| SHA-256 | ring | 汇编 / SHA-NI 路径 |
| SHA-384 | ring | 汇编 |
| SHA-512 | ring | 汇编 |
| SM3 | 自带流式实现 | 纯 Rust |
| XXH3-64 | xxhash-rust 流式实现 | SIMD 路径 |
| CRC-8 | 自带位实现 | 纯 Rust |
| CRC-16 | 自带位实现 | 纯 Rust |
| CRC-32 | crc32fast | SSE4.2 / PCLMUL 路径 |

每个算法都在自己的工作线程里流式读取文件（1 MiB 缓冲），不会把文件整体读进内存。
调度线程按设置里的并发数开固定数量的 worker；UI 线程只通过 futures channel
收“某个算法完成”的事件与最终完成事件，因此计算过程不阻塞 UI。

## 基准

示例在本机（Windows 11，x86_64，32 逻辑核）上运行：

```text
cargo run --release -p bosun-core --example hash_bench -- 256 4
cargo run --release -p bosun-core --example hash_bench -- 256 7
```

256 MiB 文件、单线程逐算法（release）：

| 算法 | 吞吐 |
| --- | ---: |
| MD5 | ~663 MiB/s |
| SHA-1 | ~594 MiB/s |
| SHA-256 | ~1648 MiB/s |
| SHA-384 | ~795 MiB/s |
| SHA-512 | ~790 MiB/s |
| XXH3-64 | ~5627 MiB/s |
| CRC32 | ~6321 MiB/s |

原七算法并行（同一文件、pool 并发 4）的 release 结果（新增 SM3/CRC-8/CRC-16 后总耗时会略增）：

- wall **0.499 s**，进程 CPU 时间 **1.766 s**（约 3.54 核）
- 整体吞吐 **513 MiB/s**
- 按此吞吐外推，**3 s 约 1540 MiB（1.50 GiB）**

并发 7 的对照：wall 0.395 s、CPU 1.609 s（约 4.08 核）、约 648 MiB/s
（3 s ≈ 1945 MiB）。debug 构建 64 MiB、并发 4 时约 448 MiB/s、3.17 核；
debug 下 SHA-256 也能到 ~1.6 GiB/s，主要瓶颈是 SHA-512/MD5 等以及重复读文件。

基准只算 CPU+缓存读取吞吐，冷磁盘会比这慢（尤其是 7 个 worker 各打开读一遍文件）；
内存占用是每个 worker 一个 1 MiB 缓冲，与文件大小无关。

## 默认限制（依据基准）

- **自动计算单文件上限：512 MiB**（设置 `files.hashAutoLimitMB`，0 表示不自动计算）。
  3 s 的外推约 1.5 GiB；512 MiB 在并发 4 下约 1 s 的 CPU/IO 工作，留出前台余量。
  超过这个大小的文件不自动算，点状态栏哈希 part 打开面板后才开始。
- **默认并发 4**（设置 `files.hashConcurrency`，1–7）。并发 7 只快约 1.26 倍，
  但占用 CPU 核数更多；默认 4 是吞吐和前台干扰的折中。
- 两个设置都在设置窗口的「文件操作」页，可在运行中调整并立即生效（当前选择会按新值重算）。
- 计算中点击状态栏或切换到其他选择会取消（worker 在块间检查取消标志），不会把旧文件的结果写回新选择。