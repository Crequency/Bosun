# M2a 笔记：Shell 图标与缩略图

- 里程碑：M2a（把占位方块换成真正的 Windows Shell 图标与缩略图）
- 日期：2026-12-11
- 关联：[notes-rust-m0.md](notes-rust-m0.md)、[notes-rust-m1.md](notes-rust-m1.md)、[ADR 0014](adr/0014-rust-gpui-rewrite.md)

> 只写**实测结论**：哪一行 API 真的存在、哪个数是真的、哪个坑真的踩了。

## 1. 落地范围

| 层 | 文件 | 内容 |
|---|---|---|
| Win32 | `crates/bosun-win/src/shell_icons.rs`（新，约 1100 行） | `SHGetFileInfoW` + `SHGetImageList` 取普通图标，`IShellItemImageFactory::GetImage` 取缩略图；`HICON`/`HBITMAP` → RGBA；`IconKey` / `IconCache`（LRU 2048 + 64 MiB）/ `IconWorkers`（4 线程 STA） |
| Win32 | `crates/bosun-win/src/lib.rs` | 挂模块；说明 M2b 才加 `shell_menu` / `file_ops` |
| 视图 | `crates/bosun-ui/src/icons.rs`（新） | 请求去重、`RenderImage` 缓存（LRU 512）、只画视口内行 |
| 视图 | `crates/bosun-ui/src/file_panel.rs` | 详情行首 16、大图标格 64 换成真图标；`icon_scale` 抄 DPI；`poll_icons` |
| 视图 | `crates/bosun-ui/src/root.rs` | 轮询：有枚举或图标在途时 15ms，全闲 200ms |
| 应用 | `crates/bosun-app/src/bridge.rs` | 新命令 `iconProbe` |
| 应用 | `crates/bosun-app/src/runtime.rs` | `state` 追加 `iconCache{hits,misses,size,bytes,inflight}` 与 `thumbsEnabled` |
| 应用 | `crates/bosun-app/src/selftest.rs` | 20 → 24 项 |
| 构建 | `Cargo.toml` / `crates/bosun-ui/Cargo.toml` | windows 特性 `Win32_UI_Shell` + `Win32_System_Com` + `Win32_System_Threading`；ui 加 `bosun-win` 与 `image` |

没有改 `crates/bosun-core/**`（`Entry` 的数据模型不动，图标纯视图层），没有改 `web/**`，没有改 WGC/capture。
右键菜单、拖放、文件操作按任务边界留给 M2b。

## 2. 普通图标

1. `SHGetFileInfoW(path, attrs, &mut shfi, size, SHGFI_SYSICONINDEX)` 拿系统图像列表下标 `iIcon`；
2. `SHGetImageList(SHIL_SMALL|LARGE|EXTRALARGE|JUMBO)` 取 `IImageList`（注意它在 `Win32::UI::Controls`，不在 Shell 模块），
   `GetIcon(iIcon, ILD_TRANSPARENT)` 得到目标尺寸的 `HICON`；
3. `HICON` → RGBA：`GetIconInfo` 量尺寸 → `CreateDIBSection`（32bpp、**负高度 = 自上而下**）→
   `DrawIconEx(DI_NORMAL)` → `GdiFlush` → 拷出 BGRA → 换序 → 缩放到目标像素。

为什么不用 `SHGFI_ICON` 一步到位：它只给系统固定尺寸（16/32）。详情视图在 150% DPI 下需要 24 像素，
大图标视图需要 96 像素，直接取 32 会明显发糊。`SHGFI_ICON` 只作为图像列表不可用时的降级。

类键（按扩展名/目录）走 `SHGFI_USEFILEATTRIBUTES` + 合成名字（`bosun.txt` / `bosun-folder`）：
Shell 只查注册表里的扩展名关联，**不碰磁盘**，所以"一万个 .txt"只在第一次付一次调用。

尺寸选择：`pixels <= 16 → SHIL_SMALL`，`<= 32 → SHIL_LARGE`，`<= 64 → SHIL_EXTRALARGE`，否则 `SHIL_JUMBO(256)`；
拿到更大的图后用面积平均（预乘后平均再反预乘）缩到目标像素，避免透明边缘发黑。

## 3. 缩略图

`SHCreateItemFromParsingName(path) → IShellItemImageFactory`，然后
`GetImage(SIZE{cx: pixels, cy: pixels}, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)`。

- `THUMBNAILONLY` 是有意的：拿不到真缩略图就返回失败，我们才敢把 `kind` 标成 `thumb`；
  不设它时 Shell 会把图标伪装成缩略图返回，验收就无法区分"有封面"和"回落图标"。
- `BIGGERSIZEOK` 让 Shell 返回更大的图（例如要 96 给 256），再自己降采样，比让小图放大清楚。

`HBITMAP` → RGBA：`GetObjectW` 量尺寸 → `GetDIBits(32bpp, 负高度)` → 换序 → **反预乘** → 缩放。
Shell 的缩略图是预乘 alpha，GPUI 要直通 alpha；不反预乘的话半透明边缘会偏暗。

## 4. 缓存键：为什么要分两类

`state.iconCache` 的命中率与 10 万项能不能扛住，全在这个设计上：

| 键 | 何时用 | 是否需要磁盘 |
|---|---|---|
| `Class { variant, class, pixels }` | 普通文件图标（按扩展名）、目录 | 否（`SHGFI_USEFILEATTRIBUTES`） |
| `File { variant, path, modified, size, pixels }` | 缩略图、自带 PE 图标的可执行文件 | 是 |

- `class` 是扩展名（`dir` / `noext` 是特例）；`pixels` 进键，因为同一文件在详情视图与大图标视图要不同尺寸。
- `File` 键里带 `modified + size`：文件被覆盖后自动失效，不需要任何失效通知（没有 `ReadDirectoryChangesW` 也能正确）。
- `SELF_ICON_EXTS`（exe/lnk/ico/scr/msi/cpl/dll/url/appx/msix）必须逐文件，否则所有 exe 会显示成同一张图。
- **`THUMBNAIL_EXTS` 白名单**：只有图片/视频/文档类型才允许出现 `File` 缩略图键。

### 4.1 白名单是实测逼出来的（重要）

第一版对**所有**文件都走"逐文件缩略图键"。在大图标视图打开 `big10w`（10 万个 `.txt`）时实测：

| 版本 | 切到图标视图并跳到第 5 万行后 `iconCache` |
|---|---|
| 无白名单 | `size=205, bytes=7349760, misses=1056, inflight=96` —— 一屏 96 个格子 96 次 Shell 调用，缓存被无意义地灌满 |
| 有白名单 | `size=13, bytes=271872, misses=65, inflight=0` —— 全是扩展名类键，一次调用覆盖整屏 |

所以 `key_for()` 里：`per_file = SELF_ICON_EXTS.contains(ext) || (variant == Thumb && THUMBNAIL_EXTS.contains(ext))`，
其余扩展名在大图标视图里也用类键（显示 96 像素的大图标）。代价是新格式要手工补白名单。

### 4.2 LRU 与额度

- `LruCache<K,V>`：`HashMap` + 单调递增访问序号，淘汰时线性找最小序号。容量 2048 级的小表，
  线性扫描是微秒级；不引额外依赖。
- `IconCache` 双额度：条目 2048 **且** 字节 64 MiB（96×96 RGBA 一项 36 KB，只按条数限制最坏到 70 MB）。
- `inflight: HashSet<IconKey>` 同时做**去重**和 `state.iconCache.inflight` 的数据源：
  一帧里同一键被多行请求只投一次；队列满时调用方必须 `cancel` 撤销（不撤销这个键会永远卡在"在途"）。
- 切目录 `abandon_inflight()`：作废在途请求，但**保留条目**（键里带路径与 mtime，跨目录复用是安全的）。
- 后台回来的结果若已不在途（`complete` 返回 false）直接丢弃，这就是"导航切走后的旧结果"。

## 5. 异步

- `IconWorkers::new(4)`：4 个固定线程，线程名 `bosun-icon-{0..3}`；
- 每个线程 `SetThreadPriority(THREAD_PRIORITY_BELOW_NORMAL)` —— 缩略图会拉起视频解码/PDF 渲染，不能和用户的程序抢 CPU；
- 每线程 `CoInitializeEx(COINIT_APARTMENTTHREADED)`，线程存活期间持有 `ComApartment` 守卫；
  `RPC_E_CHANGED_MODE` 视为"已被宿主初始化"，守卫不 `CoUninitialize`；
- 队列 `sync_channel(1024)` + `try_send`：滚动刷过几百行时不会无限堆积，满了就放弃这一格（下一帧还会再试）；
- **Drop 不 join**：一张视频缩略图可能要几秒，退出时等它会把关窗口拖成"未响应"。

主线程侧：`FilePanel::poll_icons` 每轮把后台结果搬进缓存并 `cx.notify()`，
`RootView::new` 的轮询在"枚举或图标在途"时 15ms、全闲 200ms（GPUI 空闲帧约 33ms）。

## 6. UI 接入

- 详情视图行首：16 逻辑像素，占位方块与真图标共用同一套外边距（`ml/mr 4`），换图时行不跳；
- 大图标视图格子：64 逻辑像素居中，下方文件名（M1 的布局/行高/列宽/选中竖条一律没动）；
- 请求点就在 `render_details_row` / `render_icon_cell` 里 —— `uniform_list` 只对可见行调用它们，
  这就是"只请求视口内的行"，没有额外的可见区间计算；
- `IconState::request` 三级查找：`images(LRU 512)` → `cache(LRU 2048)` → 投递后台任务（返回 `None`，
  本帧继续画占位方块）；命中 `images` 时也记一次 `record_hit`，否则统计只跟到位图缓存这一层；
- `IconBitmap(RGBA) → RenderImage`：GPUI 的 `RenderImage` 存 **BGRA**（它的 PNG 解码器也是先 swap），
  所以 `chunks_exact_mut(4).swap(0,2)` 后再 `image::Frame::new(RgbaImage)`。`image` 必须用 workspace 里**同一份**，
  两个版本会得到不兼容的 `Frame`。

## 7. 实测：探针 `iconProbe`（96 像素，150% DPI 下 64 逻辑像素）

| 文件 | kind | 尺寸 | 耗时 |
|---|---|---|---|
| a-problem.pdf | icon | 96×96 | 95 ms（首次，冷） |
| b-solution.pdf | icon | 96×96 | 13 ms |
| c-extra.pdf | icon | 96×96 | 12 ms |
| d-design.docx | icon | 96×96 | 52 ms |
| e-clip.mp4 | **thumb** | 96×96 | 11 ms |
| f-notes.txt | icon | 96×96 | 10 ms |
| g-image.png | **thumb** | 96×96 | 13 ms |

全部非占位。**PDF/docx 在本机没有可用的 Shell 缩略图处理器**（`GetImage(THUMBNAILONLY)` 直接失败），
拿到的是 96 像素的 PDF/Word 图标 —— 这是"已知问题"第一条，不是代码没接。

> 夹具补充：`preview-media` 原本没有 png，验收要求里有，所以从 `assets/logo/bosun-256.png`
> 复制了一份 `g-image.png`（测试目录，可随意破坏）。

## 8. 实测：界面与十万项

### 8.1 详情 / 大图标（preview-media）

- `m2-icons-details.png`：PDF/Word/mp4/txt/png 五种图标各不相同，行布局与 M1 一致；
- `m2-icons-grid.png`：PDF/Word/txt 是 64 像素图标，mp4 是**视频首帧**，png 是**图片本身**；
- 缓存：详情视图 `size=6, bytes=13824`（6 个 24px 类键），切到大图标后 `size=13, bytes=271872`
  （6×24px + 7×96px），`misses` 只增加 30 次，`inflight` 归零。

### 8.2 big10w（100000 项）

| 指标 | 本次实测 | M1 基线 | 结论 |
|---|---|---|---|
| `navigate` 管道往返 | 3.6 ms | 2.0–6.5 ms | 不变 |
| `loadMs`（全量 10 万） | **271 ms**（另有 212 / 308 两次样本） | 196–266 ms | 同量级；进程内第一个大目录是 308 |
| `firstBatchMs` | **116 ms**（另有 42 / 137） | 41–95 ms | 同量级，首次偏慢 |
| `sortMs` | 5 ms | 3–5 ms | 不变 |
| `scroll rows:50000` 的 `scrollMs` | **0.004 ms**（面板内处理） | — | 只改 scroll handle 偏移 |
| 同一命令管道往返 | **0.1–4 ms** | — | 含一帧唤醒 |
| 连续 20 次跳转（5k→95k→50k）往返 | 0.1–3.5 ms，无一次超过 4 ms | — | 不卡死 |
| 滚轮 20 格往返 | 0.1–0.2 ms（每格 3 行） | — | 不卡死 |
| 跳转 5 万行后 `iconCache` | `size=13, inflight=0, misses` 不增长 | — | **零新增 Shell 调用** |
| 内存（10 万项 + 已浏览过缩略图） | 工作集 102.5 MB / 私有 108.9 MB | 82.4 / 121.6 MB | 不可直接比（本次含纹理与缩略图） |

- 详情视图与图标视图在 10 万项下都不再新增 Shell 调用：`.txt` 走 `Class` 键。
- 截图 `m2-icons-50000.png`（第 50000 行，每行都是真 txt 图标）与 `m2-icons-10w-grid.png`
  （大图标视图第 ~4170 网格行，12 列）都是同一份构建。
## 9. 探针与自检

`state` 追加：

`@json
"iconCache": { "hits": 799, "misses": 65, "size": 13, "bytes": 271872, "inflight": 0 },
"thumbsEnabled": true
`@

- `hits/misses` 的口径是"**每行每次绘制查一次缓存**"，不是 Shell 调用次数：`misses` 里首次的那些才会真的调 Shell，
  观察 `size` 增长与 `inflight` 更直接。
- `scroll` 的响应追加 `scrollMs` 与当时的 `iconCache` 快照（验收要看滚动耗时与图标缓存是否爆炸）。

新命令：

`@json
{"cmd":"iconProbe","path":"D:/Temp/Bosun-Test/preview-media/e-clip.mp4","size":96}
-> {"ok":true,"result":{"ok":true,"width":96,"height":96,"kind":"thumb","bytes":36864,"pixels":96,"ms":11}}
`@

`size` 省略时按当前 `dpiScale` 的 64 逻辑像素算；范围 1..=1024，越界直接 `ok:false`。

自检 `--self-test`：**24/24 全过**（原 20 项 + 图标缓存键 / LRU 淘汰 / 无缩略图回退 / 视频缩略图）。
其中"视频缩略图"这一项真的调 `GetImage` 拿 `e-clip.mp4` 的缩略图（夹具不在时如实标注跳过）；
`cargo test -p bosun-win` 另有 6 项（键、LRU、字节额度、在途去重、白名单）。

## 10. 坑（按踩到的顺序）

1. **Shell 对斜杠很挑**：同一个文件用 `D:/Temp/x/f.txt` 探测一路失败（`shell returned no bitmap`），
   换成反斜杠立刻成功。列表里的路径来自 `FindFirstFileExW` 本来就是反斜杠，所以只有探针要归一化
   （`probe_path` 里把 `/` 换成反斜杠）。
2. **`GetDIBits` 不能拿"选进该 DC 的位图"**：`HBITMAP` 不能先 `SelectObject` 再查，否则行为未定义；
   这里只建 DC 取格式，不选入。
3. **先删再读会直接崩进程**（M0 在 PrintWindow 上踩过）：`CreateDIBSection` 的位内存归 `HBITMAP` 所有，
   必须**先拷贝**再 `DeleteObject`。`HICON` 的 `hbmColor/hbmMask` 也必须在 `GetIconInfo` 之后显式删掉，
   否则每张图漏两个 GDI 对象。
4. **`GetIconInfo` 对单色图标只给掩码**：掩码高度是图像的两倍，尺寸要减半；`DrawIconEx` 的 `DI_NORMAL` 会自己合成掩码。
5. **alpha 全 0 的 DIB**（老式图标/无 alpha 的 DDB）：按"纯黑 = 透明"补不透明度，这是有损启发式，只在整张图 alpha 全 0 时启用。
6. **`SHGetImageList` 的 `IImageList` 在 `Win32::UI::Controls`**（comctl32），不在 `Win32::UI::Shell`，查 API 时别在 Shell 模块里找。
7. **`RPC_E_CHANGED_MODE` 不是错误**：线程已被宿主初始化成别的 apartment 时必须继续用，且**不能** `CoUninitialize`。
8. **主线程不要碰 COM**：`iconProbe` 用一次性线程 + 自建 apartment，主线程是 GPUI/D3D11/WGC 的地盘。
9. **`ImageSource::Render` 要 BGRA**，而 `IconBitmap` 存 RGBA；而且 `image` crate 必须是 workspace 那一份，
   否则 `image::Frame` 类型不兼容。
10. **编译时 exe 被运行中的实例占住**：cargo build 报 failed to remove file ... os error 5，
    先按 PID 停掉自己起的实例再构建（不要按名字批量杀）。

## 11. 已知问题与妥协（如实）

1. **PDF/docx 在本机出不了缩略图**：Shell 没有注册这两个类型的缩略图处理器，`GetImage(THUMBNAILONLY)` 失败后回退图标。
   截图里 PDF 是 PDF 图标而不是封面。要真封面得等 M4 的预览后端（或装 Office/PDF 缩略图处理器）。
2. **缩略图白名单要手工维护**：`THUMBNAIL_EXTS` 之外的扩展名永远只显示图标（即使系统有处理器）。
   这是为了十万项不被"每个文件一次 Shell 调用"拖死的取舍，见 §4.1。
3. **没有单次 Shell 调用的超时**：第三方缩略图处理器卡住时，4 个线程会被占满（界面不卡，但图标不出来）。
   `BOSUN_THUMBS=0` 可整体关掉（它同时会写进 `state.thumbsEnabled`），本次自动验收没有跑这个分支。
4. **目录不生成缩略图**：Windows 本身不为文件夹生成缩略图，这里取 JUMBO 文件夹图标；文件夹内容预览是 M3。
5. **云文件/网络共享没有特殊处理**：`GetImage` 失败即回退；云占位文件可能触发下载（**未验证**，测试环境没有云文件）。
6. **图标叠加角标没做**：快捷方式箭头、共享、云状态都不会出现，只画基础图标。
7. **没有按主题取图标**：暗色/高对比度下 Explorer 会取不同的图标集，这里用系统默认的一档。
8. **没有分区（volume）与"此电脑"图标**：`thispc:` 还不支持（M1b/M2b 的范围）。
9. **`iconProbe` 在主线程同步等**（单次 10–100 ms）：探针语义就是"同步问一句"，列表路径是异步的；
   连续发大量 `iconProbe` 会让界面短暂迟滞，这是探针的边界，不是列表的路径。
10. **RenderImage 的 GPU 内存不完全可控**：`images` LRU 只控制句柄数量，GPUI 图集何时回收纹理由它自己的策略决定。
11. **`misses` 不是 Shell 调用次数**：口径是"每行每帧一次查找"，报告"命中率"时要注意
    （本次 10 万项目录：滚动 20 次 + 1 次跳转，`size` 一直是 13，等于零新增 Shell 调用）。
12. **详情视图 16 逻辑像素在 150% 下请求 24 像素**，取的是 32 像素的 `SHIL_LARGE` 降采样；
    其他 DPI 会取最接近的档位再缩，不是逐 DPI 原生。

## 12. 手工验收（当前实例）

- 进程：`target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-m2`
- 界面：`D:\Temp\Bosun-Test\big10w`（100000 项，详情视图，停在第 50000 行）
- 可看：行首真图标（txt）、点右上 [大图标] 看 64 像素大图标、滚到任意行；
  导航到 `preview-media` 看 PDF/Word/mp4/png 各自的图标与视频首帧缩略图。
- 截图：`m2-icons-details.png` / `m2-icons-grid.png` / `m2-icons-50000.png` / `m2-icons-10w-grid.png`

## 13. 下一里程碑

- M2b：右键菜单（`IContextMenu`）、拖放、文件操作（`IFileOperation`）；
- M3：文件夹内容缩略图（目录级 preview）、目录大小；
- 之后：图标叠加角标、主题感知图标、`thispc:` 的盘符图标。
