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

- ~~M2b：右键菜单（`IContextMenu`）~~ → 见 §14（M2b1 已落地）；
- M2b2：拖放、文件操作（`IFileOperation`）、撤销栈；
- M3：文件夹内容缩略图（目录级 preview）、目录大小；
- 之后：图标叠加角标、主题感知图标、`thispc:` 的盘符图标。

## 14. M2b1：右键菜单改用 Windows 原生 IContextMenu（2026-12-11）

### 14.1 落地范围

| 层 | 文件 | 内容 |
|---|---|---|
| Win32 | `crates/bosun-win/src/context_menu.rs`（新，约 700 行） | `SHParseDisplayName` + `SHBindToParent`/`SHBindToObject` → `IShellFolder` → `GetUIObjectOf`/`CreateViewObject(IID_IContextMenu)`；`QueryContextMenu` 读条目；`TrackPopupMenuEx` 弹出；`InvokeCommand` 执行；宿主窗口 WndProc 把 owner-draw 消息转给 `IContextMenu3/2` |
| Win32 | `crates/bosun-win/src/lib.rs` | 挂模块 |
| 视图 | `crates/bosun-ui/src/file_panel.rs` | 右键按下定选中集、松开弹菜单（延迟一帧、在 App 借用之外）；**执行了命令**才重新枚举（取消菜单不动列表）；探针入口 |
| 应用 | `crates/bosun-app/src/bridge.rs` | 命令 `contextMenu`（query/show/invoke/verb）；退出前释放菜单对象 |
| 应用 | `crates/bosun-app/src/runtime.rs` | `state` 追加 `contextMenuItems` / `lastInvokeMs` |
| 应用 | `crates/bosun-app/src/selftest.rs` | 24 → 26 项 |
| 构建 | `Cargo.toml` | windows 特性 +`Win32_UI_Shell_Common`（ITEMIDLIST / SHParseDisplayName / SHBindToParent）、+`Win32_System_LibraryLoader`（宿主窗口要 `GetModuleHandleW`） |

拖放、文件操作队列不在本次范围。

### 14.2 为什么这么拆（线程与借用）

- 所有 COM 调用都只能发生在 **UI 主线程**：`TrackPopupMenuEx` 的模态循环必须跑在拥有菜单宿主
  窗口的线程上。GPUI 的主线程本来就是 STA——`gpui_platform_windows` 的 `WindowsPlatform::new`
  里调了 `OleInitialize`（等价 `CoInitializeEx(APARTMENTTHREADED)`）。`context_menu` 仍然
  自己调一次 `CoInitializeEx` 并**保持到进程结束**（不 `CoUninitialize`），探针回报
  `apartment: "sta"`。
- **弹出必须晚一帧**：`request_menu` 只把目标记下来，靠 `cx.spawn` 在 GPUI 前台执行器上等 1ms
  再真弹。原因：弹出会跑模态消息循环，如果就在 mouse_up 监听里调用，AppCell 还处于借用中，
  GPUI 自己的窗口消息（`WindowHandle::update` 用 `try_borrow_mut`）会被直接丢掉。
  同理，探针的 query/show/invoke 在 `bosun-app` 里也拆成"借用内取数据 → 借用外调 Shell → 借用内刷新"。
- **右键在 mouse_up 弹**：`WM_RBUTTONDOWN` 就弹的话，紧随的按键松开会被菜单当成"在第一项上松开"
  从而执行默认项（Qt 线踩过）。Explorer 的 `WM_CONTEXTMENU` 也是松开时触发。
- **宿主窗口**：`TrackPopupMenuEx` 要求 owner 是前台窗口，否则点菜单外面收不起来。这里自建
  隐藏的 `BosunShellMenuHost`（`WS_POPUP` + `WS_EX_TOOLWINDOW`，屏幕外 0×0），弹之前
  `SetForegroundWindow`。**不用 GPUI 的 HWND**：owner-draw 消息只送到菜单 owner 的窗口过程，
  用 GPUI 的窗口就得在弹出期间 subclass 它的 WndProc，风险远高于一个空壳窗口。

### 14.3 实测菜单项（本机 Windows 11 26200，zh-CN）

**文件行（`preview-media` 里选了 a-problem.pdf，普通菜单，36 项）**：

```
打开(&O) / 询问 Copilot / WinRAR / Bandizip (&B) / 在沙箱中运行(&X) /
移动(&M)到 OneDrive - NimbusDigit / 移动(&O)到 OneDrive - 个人版 /
使用 File Locksmith 解锁 / 在记事本中编辑 / 通过 Code 打开 / 通过 Z&ed 打开 /
使用 PowerRename 重命名 / 设置强制在沙箱中运行 / 在沙箱中打开目录 /
Edit with BowPad / 挂载为 ImDisk 虚拟磁盘 / &Open with Sublime Text /
添加到收藏夹(&F) / 使用 ToDesk 快传文件 / 使用 Microsoft Defender扫描... /
File Converter / Sign and encrypt / More GpgEX options / 打开方式(&H) /
复制文件地址(&A) / 共享(&S) / 还原以前的版本(&V) / 发送到(&N) /
剪切(&T) / 复制(&C) / 创建快捷方式(&S) / 删除(&D) / 属性(&R)
```

第三方扩展（Copilot / WinRAR / Bandizip / OneDrive / PowerRename / BowPad / ImDisk / Sublime /
ToDesk / Defender / GpgEX / File Locksmith / Everything 之类）**全部在内**——这正是 ADR 0003
要的东西。`handler: "IContextMenu3"`、`apartment: "sta"`、quoteMs 首次 595ms、之后 20-60ms。

**目录空白（`D:\Temp\Bosun-Test` 与 `preview-media` 完全相同，19 项）**：

```
新建文件夹(&N) / 在沙箱中运行(&X) / AMD Software: Adrenalin Edition /
在终端中打开(&T) / 在终端预览中打开(&P) / 通过 Code 打开 / 通过 Z&ed 打开 /
使用 PowerRename 重命名 / 使用 Visual Studio 打开(&V) / Open Folder with BowPad /
Open Git &GUI here / Open Git Ba&sh here / &PowerShell 7 / &搜索 Everything... /
使用 PowerRename 重命名(&E) / 授予访问权限(&G) / 新建(&W) / 属性(&R)
```

**Shift 菜单（同一目录背景）**：多出两项——`在此处打开 Powershell 窗口(&S)` 与
`在此处打开 Linux shell(&L)`（19 → 21）。**文件菜单的 Shift 档在本机与普通档逐项相同**：
Win11 的经典菜单本来就含"打开方式/发送到"，`CMF_EXTENDEDVERBS` 只剩目录背景那一档有差异。

**"查看/排序/刷新"不在背景菜单里**：它们属于 Explorer 的 DefView（视图窗口），
`IShellFolder::CreateViewObject(IID_IContextMenu)` 拿不到。要补齐得自己建 `IShellView`
并实现 `IShellBrowser`，属于后续任务，不是本次没接。`粘贴` 同理：剪贴板里没有文件时 Shell
本来就不插这一项（本次测试剪贴板是文本）。

### 14.4 InvokeCommand 实测

映射先验证再执行：`GetCommandString(GCS_VERBW, id - idCmdFirst)` 对得上
（20→`properties`、26→`copy`、81→`copyaspath`、124→`open`、131→`pintohomefile`），
所以 `InvokeCommand` 的 `lpVerb = id - idCmdFirst` 是正确的。

| 测试项 | 结果 |
|---|---|
| `复制文件地址(&A)`（id 81 / copyaspath） | **成功**：剪贴板变成 `"D:\Temp\Bosun-Test\preview-media\a-problem.pdf"`，`ms=1`；测试后原剪贴板文本已还原 |
| `属性(&R)`（id 20 / properties） | **成功**：进程里出现 `#32770` 窗口 `a-problem.pdf 属性`，`InvokeCommand` 立刻返回（`ms=0`，属性表是非模态的）；用 `WM_CLOSE` 关掉 |

没有执行删除/移动/压缩类。`打开` 会拉起外部程序，也没自动化执行。

### 14.5 坑（按踩到的顺序）

1. **进程内第一次 QueryContextMenu 少 11 项**：同一份选中集，第一次 25 项、第二次起稳定 36 项
   （少的是 Copilot/WinRAR/OneDrive/Code/Zed/记事本/PowerRename 这一批"现代动词"桥接项）。
   原因是这些扩展的注册/加载发生在首调之后。探针与自检都按"首调可能不全"处理（Shift 断言先热身
   一次再比），**不改代码去预热**：预热要 595ms，会让第一次右键更慢，而首调已经有 25 项（含第三方）。
2. **不释放 IContextMenu 会让进程退不掉**：`--self-test` 打印完全部结果后 45s 仍不退出
   （`ExitProcess` 卡在 Shell 扩展的 DLL 收尾/RPC 清理上）。修法：`context_menu::close()`
   在 self-test 结束与 app 退出（`App::on_app_quit`，覆盖用户点关闭按钮）时显式 Release 菜单对象
   并 `DestroyWindow` 宿主窗口；退出回到 **1.6s / 148ms**。
   *这个坑连带的后果*：两次挂住的 self-test 进程成了"终止中但映像仍映射"的僵尸，
   锁住 `target\debug\bosun.exe`（cargo 报 os error 5），只能改名旧产物让 cargo 写新文件。
3. **`CMIC_MASK_UNICODE` windows crate 没生成**（0x00004000，在 shlobj_core.h）：本地定义。
   不设它，扩展会按 ANSI 解释 verb。
4. **`ITEMIDLIST` / `SHParseDisplayName` / `SHBindToParent` 在 `Win32_UI_Shell_Common`**，
   `GetModuleHandleW` 在 `Win32_System_LibraryLoader`：两个 feature 都要显式打开，否则整个
   `Shell::Common` 模块不存在。
5. **第三方扩展会用自己的一套 id**：Bandizip 每次查询给的是随机绝对 id（实测
   `118764755`、`1286547181`），超出 `1..=0x6FFF` 段，按 `id - idCmdFirst` 执行一定是错的。
   所以 `invoke` 只对 Shell 自己的顺序 id 可信；Bandizip 这类"自带 id"的项要靠它自己的 UI。
   （探针返回 id 时如实透传，不掩盖。）
6. **`GetCommandString` 有崩溃风险**：Qt 线就是因为它在第三方扩展上崩过才改成文本匹配。这里
   只在探针的 `verb` 动作里对**单条**调用，列表路径永不调用。
7. **`SetForegroundWindow` 的隐藏 owner**：宿主窗口不 `ShowWindow`（屏幕外 0×0），
   弹菜单前 `SetForegroundWindow`，弹完 `PostMessage(WM_NULL)` 收尾——这是托盘图标的经典写法。
8. **`SHParseDisplayName` 比 `ILCreateFromPathW` 稳**：前者走 Shell 命名空间（UNC / 长路径），
   后者只认文件系统形态。父目录用 `SHBindToParent` 直接拿，不绕 `SHGetDesktopFolder`
   （桌面文件夹的 `ParseDisplayName` 不保证解析 DOS 路径）。

### 14.6 已知限制 / 没能自动验证的部分

1. **`show`（真弹出 `TrackPopupMenuEx`）与 owner-draw 消息转发没有自动化**：系统菜单是独立的
   `#32768` 窗口，窗口截屏抓不到、也不允许注入键鼠。只能人眼点：`右键文件行 / 右键空白 /
   Shift+右键`，看菜单是否在光标处弹出、点外面是否收起、带图标的第三方项（PowerRename、
   ToDesk、BowPad）是否正常绘制。`HandleMenuMsg2` 的降级链（V3 → V2 → DefWindowProc）
   同样只能在那一刻生效。
2. **Shift 对文件菜单无差异**（本机 Win11），差异只在目录背景（+2 项）。要"文件也走扩展动词"
   得等 Win11 那套 `IExplorerCommand` 宿主，不是 `CMF_EXTENDEDVERBS` 能给的。
3. **查看/排序/刷新/粘贴**见 §14.3 末。
4. **多选跨目录**不支持：`GetUIObjectOf` 要求所有子 PIDL 同属一个 `IShellFolder`，当前 UI
   的多选本来就只在当前目录内。
5. **菜单期间主窗口会失去激活**（原生菜单必然是独立窗口），Mica 可能短暂变平——与 ADR 0003
   接受过的代价一致，本次没做规避（不抢焦点就没法让菜单正常收起）。

### 14.7 探针与自检

```json
{"cmd":"contextMenu","action":"query","target":"selection|background","shift":false}
-> {"ok":true,"result":{"target":"selection","shift":false,"extended":false,"count":36,
    "items":[{"id":124,"text":"打开(&O)","image":false,"default":true,"enabled":true,
              "submenu":false,"checked":false}, ...],
    "apartment":"sta","handler":"IContextMenu3","queryMs":48,"ms":49}}

{"cmd":"contextMenu","action":"show","target":"selection"}          -> {"shown":true,"command":null,"ms":...}
{"cmd":"contextMenu","action":"invoke","id":81}                    -> {"invoked":81,"ms":1}
{"cmd":"contextMenu","action":"verb","id":81}                      -> {"id":81,"verb":"copyaspath"}
```

- `query` **只 `QueryContextMenu` 到 HMENU 里读文本/状态，不 `TrackPopupMenu`**：不弹、不抢焦点，
  查完把菜单留在 thread_local 里，`invoke` 回到同一个 `IContextMenu` 上执行。
- `show` 阻塞到菜单关闭（模态循环），人点的路径；管道这条命令可能超过 10s 响应超时，属正常。
- `state` 追加 `contextMenuItems`（最近一次 query 的项数）与 `lastInvokeMs`（最近一次 invoke 耗时，
  属性表这类非模态命令是 0）。
- 自检 24 → **26/26**：新增"原生菜单项查询非空（STA）"（25 项、含 `打开`、
  `apartment=sta`、`IContextMenu3`）与"Shift 菜单项多于普通菜单"（目录背景 19 → 21，
  多出 `在此处打开 Powershell 窗口` / `在此处打开 Linux shell`）。自检跑完 **1.6s 退出**。

### 14.8 手工验收

1. 进程：`target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev`；
2. 导航到 `D:\Temp\Bosun-Test\preview-media`，**右键 a-problem.pdf**：应弹出系统菜单，
   第一项"打开"加粗、带图标项（PowerRename/ToDesk/BowPad）显示自己的图标、点子菜单能展开；
3. **右键空白处**：新建(&W)/新建文件夹/属性 + 目录背景扩展；
4. **Shift+右键空白处**：多出"在此处打开 Powershell 窗口 / 在此处打开 Linux shell"；
5. 点菜单外面或按 Esc：菜单收起，焦点回到主窗口；
6. 用「新建 → 文件夹」或「属性」之后：列表应自动重新枚举（新建的文件夹立刻出现）。

## 15. M2b2：双向拖放（2026-12-11）

### 15.1 GPUI 0.3.0 自带的拖放能力（读源码 + 跑实例确认）

| 能力 | 位置 | 能不能复用 |
|---|---|---|
| 窗口级 `IDropTarget` + `RegisterDragDrop` | `gpui_platform_windows/src/window.rs:1173`（实现）、`:1545`（注册） | **复用**：Explorer 拖入时它把 `CF_HDROP` 解析成路径 |
| `FileDropEvent::{Entered,Pending,Submit,Exited,Ended}` | `gpui/src/interactive.rs:758` | **复用**：`Entered` 带 `ExternalPaths`，`Submit` 只带坐标 |
| `.on_drop(|&ExternalPaths|)` | `gpui/src/elements/div.rs:3024` | **复用**：drop 监听挂 MouseUp，只有命中的元素触发；拿到的就是路径列表 |
| 外部拖拽 → 内部拖拽的翻译 | `gpui/src/window.rs:6670` | 间接复用：高亮只能借它建的 `active_drag` 识别（见下面第 3 条） |
| `ExternalDragPayload` / `FileDragPaths` / `start_external_drag` / `can_start_external_drag` | `gpui/src/interactive.rs:727`、`gpui/src/platform.rs:1473` | **不能复用**：`gpui_platform_windows-0.3.0` 没实现 `can_start_external_drag`（默认 `false`）与 `start_external_drag`，`external_drag_payload` 在这条平台上是空操作 |

三个必须知道的限制：

1. **drop 事件里没有修饰键**：`Submit` 被翻译成 `MouseUpEvent` 时 `modifiers` 被写死成 `Modifiers::default()`（`gpui/src/window.rs:6697`）。Shift/Ctrl 只能在回调里用 `GetKeyState` 现读（`drag_drop::current_modifiers`）。
2. **拖入光标永远显示复制**：GPUI 的 `IDropTarget` 在 `DragEnter/DragOver/Drop` 里都写死 `pdweffect = DROPEFFECT_COPY`（`gpui_platform_windows/src/window.rs:1205/1253/1295`）。落盘效果是我们自己的，Shift 移动时光标仍带 `+`。
3. **`Entered`/`Pending` 不会以 `FileDropEvent` 到达监听器**：它们先被翻译成 MouseMove。所以拖入悬停高亮只能靠 `cx.has_active_drag()` + 左键按着来识别（外部拖拽由 GPUI 建 `active_drag`）；离开窗口用 `.on_file_drop_exit` 收尾。

### 15.2 补了什么（`crates/bosun-win/src/drag_drop.rs`，约 1000 行）

| 层 | 内容 |
|---|---|
| 出站数据对象 | `#[implement(IDataObject)]`：`CF_HDROP`（`DROPFILES` 头 + UTF-16 路径 + 双 NUL，HGLOBAL）+ `Preferred DropEffect = COPY|MOVE`；`SetData` 接受任意 HGLOBAL / IStream 格式并保存（`DragImageBits` 是 HGLOBAL，`DragContext` 是 IStream —— 后者不收 `InitializeFromBitmap` 直接返回 `E_NOTIMPL`，这是实测踩到的） |
| 拖出 | `#[implement(IDropSource)]`：Esc 取消、左键松开落下；`DoDragDrop` 允许 COPY|MOVE；返回 `DROPEFFECT` 决定结果 |
| 拖拽影像 | `IDragSourceHelper::InitializeFromBitmap`：第一个条目的 32×32 `SHGFI_ICON` 画进品红底 DIB，品红做透明色键；失败退回 OLE 默认影像（`dragSourceProbe.dragImage` 如实报） |
| 落盘 | `apply_drop(sources, target, effect)`：复制/移动、递归目录、跨盘移动退化为复制+删除、同名自动 ` - 副本`(2..999)、单条失败不中断、长路径 `\\?\` 前缀；拖入回调与 `dropTargetProbe` **共用** |
| 拖出触发 | 行上左键按下记起点；位移 ≥ `DRAG_THRESHOLD_PX`(4) 且仍按左键 → 延迟 1ms（等 App 借用释放）调 `DoDragDrop`；按在未选中行上时先选中它（Explorer 行为）；`dragging` 闸门挡住 OLE 模态循环期间重入 GPUI 的鼠标事件 |
| 拖入效果 | Ctrl=复制、Shift=移动、都不按=同盘移动/跨盘复制（`resolve_effect`）；同盘判断用盘符或 UNC 共享名前缀 |
| 高亮 | `DropHover{row,effect}`：整块列表半透明覆盖 + 强调色边框 + 悬停行/格子条带 + 左下角提示文案；`dropHover` 探针可直接设置（不注入键鼠） |
| 状态栏 | 成功后追加 `已复制/已移动 N 项`，有重名时追加 `（N 项重名，已加 副本）`，失败追加 `N 项失败` |

拖出返回 `DROPEFFECT_MOVE` 时**只刷新列表、绝不删除源**：Explorer 的 drop 处理器已经完成移动，源再删一次就会把已搬走的文件删掉。

### 15.3 探针实测（`--debug-pipe bosun-m2d`）

```json
{"cmd":"dragSourceProbe","selected":[0,1]}
-> {"ok":true,"result":{"paths":["D:\\Temp\\Bosun-Test\\preview-media\\a-problem.pdf",
    "D:\\Temp\\Bosun-Test\\preview-media\\b-solution.pdf"],
    "preferredDropEffect":"copy|move","count":2,"dragThreshold":4.0,"dragImage":true,
    "dragImageError":null}}
```

- `paths` 与选中行 0/1 一致；`dragImage:true` 证明 `SetData(DragImageBits) + SetData(DragContext) + InitializeFromBitmap` 整条路能跑。
- `dropTargetProbe` 第一次 `effect:copy` 到 `D:/Temp/Bosun-Test/drop-out`：`completed:2, renamed:0, ms:1`，两个文件真实出现、内容与原文件一致；
- 第二次同参数：`completed:2, renamed:2, conflictRenamed:2`，落成 `f-notes - 副本.txt` / `g-image - 副本.png`，原文件不被覆盖；
- `effect:"move"` 单独验过：两个文件从源目录消失、出现在目标目录（同盘 rename；跨盘会走复制+删除回退）；
- `state` 同时给出 `dropProbeCount:2`、`lastDropMs:1`、`dragThreshold:4.0`。

截图：`m2d-drop-hover.png`（WGC，1924×1202）—— `preview-media` 里 `a-problem.pdf` 选中，`dropHover` 设置 `row=1,effect=move` 后整块列表出现蓝色边框/半透明覆盖、`b-solution.pdf` 一行高亮、左下角显示「移动到此文件夹」。

### 15.4 自检

`--self-test` **29/29 全过**（原 26 + 拖放 3 项）：

27. `drag: CF_HDROP 编解码 + Preferred DropEffect` —— 构造数据对象、`GetData(CF_HDROP)` 解析回两个路径、`PreferredDropEffect=copy|move`；
28. `drag: drop 内部函数复制（真实文件）` —— `apply_drop` 复制两个文件到临时目录，内容逐字节核对；
29. `drag: 同名自动加 - 副本` —— 再复制一次，断言 `one - 副本.txt` / `two - 副本.txt` 出现且原文件不变。

### 15.5 真实拖放的人工验证（禁止模拟键鼠，只能人点）

实例：`target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-m2d`，导航到 `D:\Temp\Bosun-Test\preview-media`。

**拖出到资源管理器/桌面：**
1. 单击选中 `f-notes.txt`，按住左键往窗口外拖（位移超过 4 像素才算拖拽）；应看到跟随光标的 32×32 图标；
2. 拖到桌面或另一个资源管理器窗口上，光标应显示移动/复制提示；松手后目标里出现文件；
3. 回到 Bosun：同盘默认移动，文件已不在列表里（Explorer 完成）；跨盘则是复制，源仍在；
4. 按住 Shift 再拖：强制移动；按住 Ctrl 再拖：强制复制；都不按：同盘移动、跨盘复制；
5. 拖动中途按 Esc：拖拽取消，列表不变。

**从资源管理器拖入：**
1. 从资源管理器拖 1–2 个文件到 Bosun 列表上；进入列表区域时应出现蓝框 + 半透明覆盖、目标行条带、左下角提示，目标行随光标移动；
2. 松手后文件出现在当前目录，状态栏追加「已复制/已移动 N 项」；同名变成 ` - 副本` 并在状态栏标注重名数量；
3. 拖出去（不松手离开窗口）时高亮消失；
4. 按住 Ctrl/Shift 拖入分别强制复制/移动（注意 GPUI 光标提示恒为复制，以实际落盘为准）。

### 15.6 已知限制 / 降级路径（如实）

1. **落盘在 UI 主线程同步执行**：大文件/大目录复制会冻住界面直到完成（IFileOperation 队列是后续任务）。探针与真实拖放同一条路径，所以探针也同步。
2. **光标效果不能自定义**：GPUI 的 `IDropTarget` 固定回 `DROPEFFECT_COPY`；Shift 移动时光标仍显示复制。真正效果按我们读到的修饰键执行。
3. **拖拽影像只有一个条目**：32×32 图标 + 品红透明色键；多选时不会显示 N 项。`InitializeFromBitmap` 失败时静默退回 OLE 默认影像，拖拽本身不受影响。
4. **数据对象只提供 CF_HDROP + Preferred DropEffect（+ helper 挂的 DragImageBits/DragContext）**：没有 `FileGroupDescriptorW`/`FileContents`，需要虚拟文件流的接收方不会工作；Explorer/桌面/大多数终端都认 CF_HDROP。
5. **拖到自己身上**：文件拖进它所在的目录会按冲突规则落成 ` - 副本`（同一个 `apply_drop`，没有特判）；目录拖到它自己或自己的子目录上直接记 `failed` 拒绝——不拦会无限递归复制。
6. **非 Shell 目标返回 MOVE 但没真的移动**：按协议只刷新、不删源，列表可能与磁盘不一致；这是不重复执行用户操作的取舍。
7. **跨盘移动是复制 + 删除源**：中途失败会留下部分副本并报 `failed`，没有回滚（撤销栈不在本次范围）。
8. **拖出起手只在列表内部有效**：`on_mouse_move` 只在列表热区收到事件；按下后立刻冲出窗口的极端操作可能不触发（重新拖动即可）。
9. **拖入高亮依赖 `has_active_drag`**：以后接入内部拖拽（GPUI `on_drag`）时内部拖拽也会让它为真，需要按 payload 类型再区分；本次没有内部拖拽，所以安全。

### 15.7 改动边界说明

- 新增 `crates/bosun-win/src/drag_drop.rs`，在 `crates/bosun-win/src/lib.rs` 挂模块；
- `Cargo.toml` 打开 windows 特性：`Win32_System_Ole`、`Win32_System_Com_StructuredStorage`（`IDataObject_Impl` 的生成条件）、`Win32_System_Memory`、`Win32_System_DataExchange`（`RegisterClipboardFormatW`）、`Win32_System_SystemServices`（`MODIFIERKEYS_FLAGS`）、`Win32_UI_Input_KeyboardAndMouse`（`GetKeyState`）；
- `crates/bosun-win/Cargo.toml` 增加 `windows-core = "0.62.2"`：`#[implement]` 展开直接引用 `::windows_core`；
- `crates/bosun-ui/src/file_panel.rs`（拖入/拖出/高亮/状态提示）、`crates/bosun-ui/src/root.rs`（探针与点击抑制）、`crates/bosun-ui/src/status_bar.rs`（一行状态提示 —— 任务清单里没列这个文件，但状态栏提示必须改这里）；
- `crates/bosun-app/src/{bridge,runtime,selftest}.rs`。

## 16. M2b2b1：IFileOperation 文件操作队列 + 进度浮层（2026-12-11）

### 16.1 落地范围

| 层 | 文件 | 内容 |
|---|---|---|
| Win32 | `crates/bosun-win/src/file_ops.rs`（新，约 1500 行） | 进程内唯一队列：专用 **STA 线程 + 自有消息泵**；`IFileOperationProgressSink` 进度水槽；`IOperationsProgressDialog` 记账（字节）；取消；`snapshot()` 给 UI 与探针共用 |
| 视图 | `crates/bosun-ui/src/file_panel.rs` | 底部进度浮层（文件名 / 序号 / 字节 / 进度条 / 取消 / 错误计数）、队列轮询、状态栏一句话结果；**拖入改走队列** |
| 视图 | `crates/bosun-ui/src/root.rs` | 主循环接上 `poll_file_ops`（有活 15ms、空闲 200ms） |
| 应用 | `crates/bosun-app/src/bridge.rs` | 命令 `fileOp / fileOpState / fileOpWait / fileOpAbort`（**不走主线程**，管道线程直接问队列） |
| 应用 | `crates/bosun-app/src/runtime.rs` | `state` 追加 `fileOps{pending,running,done,failed}` 与 `ioProgress`（空闲 null） |
| 应用 | `crates/bosun-app/src/selftest.rs` | 29 → **32** 项 |
| 构建 | `Cargo.toml` | windows 特性 +`Win32_UI_Shell_PropertiesSystem`（`PDOPSTATUS` 与 `IOperationsProgressDialog` 的 _Impl 生成条件） |

### 16.2 三条不能绕过的接口事实（读 SDK 头文件确认，不是猜）

1. **`IFileOperation` 没有 `Abort()`**。`ShObjIdl_core.h` 里的方法表是
   `Advise/Unadvise/SetOperationFlags/SetProgressMessage/SetProgressDialog/SetProperties/
   SetOwnerWindow/ApplyPropertiesToItem(s)/RenameItem(s)/MoveItem(s)/CopyItem(s)/
   DeleteItem(s)/NewItem/PerformOperations/GetAnyOperationsAborted` —— 没有 Abort，
   windows-rs 生成的 `impl IFileOperation` 也没有。
   **文档给出的取消语义是"回调返回错误值"**（`PreCopyItem` 的 Return value：
   "In the case of an error value, the copy operation **and all subsequent operations**
   pending from the call to IFileOperation are canceled"）。所以取消 = 在 sink 回调里
   返回 `E_ABORT`：`StartOperations` / `Pre*Item` / `Post*Item` / `UpdateProgress` 四处都查，
   命中就一直返回错误值。
2. **`IFileOperationProgressSink` 没有字节计数**。`PostCopyItem` 只有 `hrCopy`，
   没有 `ulSizeTransferred`。想拿字节只能走 `IFileOperation::SetProgressDialog` 装一个
   自己实现的 `IOperationsProgressDialog`，读 `UpdateProgress(sizeNow, sizeTotal, ...)`。
3. **"看目标文件多大"不是进度**：NTFS 会预分配，目标文件一创建就是完整长度
   （实测 2GB 复制到 0.19s 时文件已是 2048MB）。所以按文件大小采样只作为
   `UpdateProgress` 完全不来的兜底，一旦 Shell 报过字节就自动让位
   （`Shared::transfer_reported`）。

### 16.3 线程模型

- 队列线程 `bosun-file-ops`：启动时 `CoInitializeEx(APARTMENTTHREADED)`，
  **不** `CoUninitialize`（与 `context_menu` / `shell_icons` 同一条规矩），优先级 BelowNormal。
- **自有消息泵**：空闲时每 50ms 一轮 `PeekMessageW(PM_REMOVE) + TranslateMessage +
  DispatchMessageW`。为什么需要：STA 线程在等别的 apartment 投递调用时必须泵消息，
  否则对方一直等在门口。`PerformOperations` 是同步阻塞的，所以 sink 回调入口也补泵一次
  —— 但**只在回调确实落在本线程时泵**（`owner_thread` 比对），否则等于替 Shell 的复制
  引擎线程取走它自己的消息。
- 串行是结构保证：一条线程、一个 mpsc 队列、一个 `IFileOperation` 一次。
- **`pending→running` 之间不能有空窗**：worker 从通道取走 job 后立刻 `begin(占位进度)`
  再 `dequeue()`。否则 `fileOpWait` 有机会看到"既不在跑也没排队"而误判空闲
  （第一次实测就是这么假成功的）。

### 16.4 探针实测（`--debug-pipe bosun-m2f`，Windows 11 26200 / NVMe）

**200MB 复制（`fsutil file createnew` 造的真 0 填充文件）**

~~~
{"cmd":"fileOp","action":"copy","items":["D:/Temp/Bosun-Test/m2f/src/big200.bin"],
 "target":"D:/Temp/Bosun-Test/m2f/dst-a"}
-> {"ok":true,"opId":1}
~~~

复制期间每 25ms 抽一次 `ping` + `fileOpState`：

| t(s) | ping | state | phase | bytesDone |
|---|---|---|---|---|
| 0.01 | 0.4ms | 3.3ms | start | 0 |
| 0.05 | 0.4ms | 0.6ms | start | 0 |
| 0.08 | 0.4ms | 0.5ms | progress | 42 MB |
| 0.11 | 0.4ms | 0.5ms | progress | 144 MB |
| 0.14 | 0.4ms | 0.6ms | finish | 200 MB |
| 0.18 | 0.4ms | 0.7ms | — | 0 |

结果：`elapsedMs:151`、`bytes:209715200`、`created:["big200.bin"]`。
**UI 完全不冻**：整段复制期间 `ping` 恒定 0.4ms、`state` 0.5–0.7ms（首帧 3.3ms 是管道
冷启动）。**200MB 只要 151ms**，25ms 一档只抓到两档非零字节 —— 要看清进度条得用 2GB（下表）。

**2GB 复制（进度可见）**：`elapsedMs` 1116 / 911 / 759（多次），期间 `ping` 0.3–0.7ms、
`state` 0.2–0.5ms；字节进度 119 → 226 → 385 → 542 → … → 2048 MB 单调推进，
来源是 `UpdateProgress` 的 `(sizeNow, sizeTotal)`。截图时 `986 MB / 2.00 GB（48%）`。

截图：`D:/Temp/Bosun-Test/m2f/m2f-progress.png`（WGC 1924×1202）—— 列表底部出现
`复制中 · big2g.bin` / 蓝色进度条 48% / `0/1 · 48% · 986 MB / 2.00 GB` / 右侧「取消」按钮；
状态栏同时给出上一条操作的结论（`复制已取消（完成 0 项）`）。

**冲突策略（两文件同名）**

| 策略 | 结果 |
|---|---|
| `collision:"rename"` | `created:["alpha - 副本.txt","beta - 副本.txt"]`，原文件内容不变（`alpha-v1`）。命名由 Shell 自己起（`FOF_RENAMEONCOLLISION`），与 `drag_drop` 里那份" - 副本"规则一致 |
| `collision:"overwrite"` | 目标里 `over.txt` 的 `old-content` → `new-content-1234`，`Length 16`，没有多出副本 |
| `collision:"ask"`（默认系统对话框） | **没有自动测**：要弹模态框，自动化会卡死；只人工验（见 16.8） |

**移动**：同盘 `D:→D:` 源消失、目标出现；跨盘 `D:→C:\Temp\bosun-m2f-cross` 同样源消失、
目标 12 字节内容一致（Shell 内部走复制 + 删除）。

**删除 → 回收站**：`action:"delete"`（`permanent:false` → `FOF_ALLOWUNDO`）后源文件消失，
Shell 回收站里能查到 `recycle-me-m2f.txt`；`created` 如实报出回收站内部名 `$RZ5WHNC.txt`
（UI 不在状态栏播报它 —— 那是干扰信息）。**永久删除（`permanent:true`）没有自动测**。

**rename / createFolder**：`renameme.txt → renamed-m2f.txt` 内容不变；`新文件夹-m2f` 真建出来；
`elapsedMs` 8–13ms（不经过复制引擎，所以没有那 ~150ms 的初装成本）。

**3 个操作连提（串行）**：提交后立刻读 `fileOpState`：

~~~
submit pending running opId phase
    10       0       1   10 start
    11       1       1   10 finish
    12       2       1   10 finish
~~~

即"10 在跑，11/12 排队"，最终 `done:12`，三个文件都到齐。

**取消（2GB 复制中途）**：

~~~
{"cmd":"fileOpAbort"} -> {"ok":true,"result":{"requested":true,"running":true}}
... 等待 ...
{"opId":13,"kind":"copy","ok":false,"cancelled":true,"completed":0,"failed":0,
 "bytes":499122176,"elapsedMs":303,"error":null}
~~~

取消点读到 453MB，结果里 `bytes:476MB`（取消请求落下时用户看到的数值），`dst-abort` 里
**没有残留文件**（Shell 自己清掉了半成品）。`error` 为空：取消不是错误。

### 16.5 坑（按踩到的顺序）

1. **`SHCreateItemFromParsingName` 不认正斜杠**：`"D:/Temp/x"` 直接回 `0x80070057`（参数错误）。
   探针允许写正斜杠，所以在 `shell_item()` 里统一换成分隔符反斜杠。
   （同一台机器上 `std::fs` 与 `create_dir_all` 都吃正斜杠，只有 Shell 命名空间挑。）
2. **`IFileOperation::Abort()` 根本不存在**（见 16.2.1）：第一版按任务描述写了 Abort 调用，
   编译期就找不到方法。改成"回调返回 `E_ABORT`"，行为一样（`GetAnyOperationsAborted` 为真、
   半成品被清掉），而且这是文档给的正路。
3. **字节进度不能看文件大小**：NTFS 预分配让目标文件一开始就是最终长度，第一次实测
   2GB 复制在 0.19s 就报"2048 MB / 2048 MB"。改用 `IOperationsProgressDialog::UpdateProgress`。
4. **`pending` 与 `running` 之间有空窗**：worker 先 `dequeue()` 再准备，`fileOpWait` 撞进这几
   毫秒就会看到"空闲"、返回的 `last` 还是上一条。顺序改成"先 begin 占位、再 dequeue"。
5. **取消请求会跨操作泄漏**：`abort_requests` 是计数，操作只在开始 `swap(0)` 消费一次，
   取消后计数还在 → 下一条排队操作一上来就被打掉。改成操作结束也清账。
6. **取消时 Shell 补发 100% 回调**：`counters.bytes` 在取消后会被刷成完整大小，拿它当结果
   会谎报"复制完了"。改成记录 `request_abort()` 那一刻的 `bytes_done`。
7. **取消那一条既不该记成功也不该记失败**：`PostCopyItem` 的 HRESULT 就是"用户取消"，
   记成功会写"完成 1 项"、记失败会写"1 项失败"。现在命中取消标志时两个计数都不动。
8. **小文件 copy 固定 ~151ms**：`PerformOperations` 首次拉起复制引擎的固定成本
   （rename/createFolder 只要 8–13ms）。这是系统行为，不是我们的轮询延迟。

### 16.6 探针、状态与自检

~~~
{"cmd":"fileOp","action":"copy|move|delete|rename|createFolder","items":[...],
 "target":"...","collision":"rename|overwrite|ask","permanent":false}
-> {"ok":true,"opId":N}

{"cmd":"fileOpState"}
-> {"ok":true,"result":{"pending":0,"running":1,"done":12,"failed":1,"cancelled":1,
    "opId":13,"kind":"copy","currentName":"big2g.bin","currentIndex":0,"totalItems":1,
    "bytesDone":499122176,"bytesTotal":2147483648,"failedItems":0,"phase":"progress",
    "progress":{...},"recent":[{"opId":...,"ok":...,"cancelled":...,"completed":...,
    "failed":...,"bytes":...,"elapsedMs":...,"error":...,"target":...,"folder":...,
    "items":...,"created":[...]}]}}

{"cmd":"fileOpWait","timeoutMs":30000}
-> {"ok":true,"result":{"idle":true,"timedOut":false,"waitedMs":163,"pending":0,
    "running":false,"done":...,"failed":...,"cancelled":...,"last":{...},"recent":[...]}}

{"cmd":"fileOpAbort"}
-> {"ok":true,"result":{"requested":true,"running":true}}
~~~

`state` 追加 `fileOps{pending,running,done,failed}` 与 `ioProgress`（空闲为 `null`，
运行中就是上面那组扁平字段）。`fileOpState` / `fileOpWait` 的 `recent` 只留最近 5 条
（`RECENT_LIMIT`）。

自检 **32/32**，新增：

30. `fileOp: 队列串行执行 3 个复制` —— 提交 3 条，断言 `opId` 严格递增且与提交顺序一致、
    3 个文件到齐、队列回到空闲；
31. `fileOp: 冲突策略 rename/overwrite` —— 先 `rename`（原文件不动、出现 " - 副本"），
    再 `overwrite`（内容真的被替换）；
32. `fileOp: 取消（预置请求 → 起点中止）` —— 先 `request_abort()` 再提交，断言
    `cancelled:true`、`ok:false`、目标目录里没有残留。

`crates/bosun-win` 的 3 个单测覆盖" - 副本"命名、`Op::validate()` 的各种畸形参数、
`Collision/OpKind` 的解析往返。

### 16.7 已知限制 / 没能自动验证的部分（如实）

1. **`collision:"ask"` 没有自动测**：它是"默认系统对话框"那一档，自动化一碰就是模态框。
   人工验证步骤见 16.8 第 4 条。
2. **永久删除（`permanent:true`）没有自动测**：会真的丢数据，只保留代码路径
   （`FOF_NOCONFIRMATION | FOF_NO_UI`、不加 `FOF_ALLOWUNDO`）。验收只测了回收站路径。
3. **浮层「取消」按钮没有自动点**（禁止注入键鼠）：按钮与探针 `fileOpAbort` 调的是同一个
   `file_ops::request_abort()`，属于代码级共用；视觉上见 `m2f-progress.png`。
4. **拖入走队列这一段没有自动化证据**：拖放要真人拖（AGENTS `2 禁止注入键鼠）。
   代码上 `external_drop` 已改成 `file_ops::submit`，状态栏先写"已加入队列"，完成后由
   `poll_file_ops` 覆盖成结果；`dropTargetProbe` 仍走同步 `apply_drop` 作为兜底
   （自检 27/28/29 依赖它）。
5. **进度浮层没有"预计剩余时间"**：`GetMilliseconds` 我们没实现（Shell 只在有真实进度
   对话框时才问），要做得自己算速率。
6. **目录复制/删除的字节进度**：`prepare()` 清点目录字节有 5 万条目预算，超出部分不计入
   `bytesTotal`（进度条会提前到 100%，然后停在 finish 等 Shell 收尾）。
7. **没有撤销栈**：`FOF_ALLOWUNDO` 只保证"删到回收站"，撤销/重做是下一个任务。

### 16.8 手工验收（当前实例）

`target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev`，导航到
`D:\Temp\Bosun-Test\m2f`。

1. **大文件**：把 `src\big2g.bin`（或任意大文件）拖到 `dst-b` —— 列表底部出现进度浮层，
   字节数与百分比单调走；同时在列表里滚动、点选，界面不卡。
2. **取消**：同一个复制进行中点浮层右侧「取消」—— 浮层消失，状态栏写"复制已取消"，
   目标目录里没有半成品。
3. **冲突**：再复制一次同名文件 → 出现 `xxx - 副本.txt`；只有 `collision:"overwrite"`
   的探针才会覆盖。
4. **ask 策略人工验证**（唯一没自动测的冲突档）：

   ~~~
   .\scripts\ui.ps1 -Pipe bosun-dev -Command '{"cmd":"fileOp","action":"copy","items":["D:\Temp\Bosun-Test\m2f\src\alpha.txt"],"target":"D:\Temp\Bosun-Test\m2f\dst-a","collision":"ask"}'
   ~~~

   目标里已有 `alpha.txt` 时应弹出系统"是否替换"对话框（Win11 上是 `#32770`）。
   注意：这一档**故意不加 `FOF_NO_UI`**，所以对话框会等用户点；不点就一直挂着队列。
5. **删除到回收站**：删一个文件后到回收站里找得到它。

## 17. M2c：撤销栈 + 剪贴板互操作 + 日常快捷键（2026-12-12）

> 目标：补齐"不用再开资源管理器"的最后三件事 —— Ctrl+Z 能反悔、Ctrl+C/X/V 与
> Explorer 双向互通、Delete/F2/F5/Alt+Enter 这些闭着眼睛也会按的键。

### 17.1 落地范围

| 文件 | 内容 |
|---|---|
| `crates/bosun-core/src/undo.rs`（新） | 撤销栈（深度 20）+ 逆操作描述 + 4 条单测 |
| `crates/bosun-win/src/file_ops.rs` | 操作成功后记一条逆操作；`Job::Restore` 与 `submit_unrecorded` |
| `crates/bosun-win/src/undo_ops.rs`（新） | 出栈 → 翻译成队列动作（UI 快路径不等，探针路径等） |
| `crates/bosun-win/src/recycle.rs`（新） | 从回收站还原（回收站命名空间 + 还原动词） |
| `crates/bosun-win/src/clipboard.rs`（新） | CF_HDROP + "Preferred DropEffect" 读写 |
| `crates/bosun-ui/src/file_panel.rs` | 快捷键、重命名浮层、永久删除确认浮层、撤销播报 |
| `crates/bosun-app/src/{bridge,runtime,selftest}.rs` | `undo`/`undoState`/`clipboard`/`paste` 探针、`state.undoDepth`、4 条自检 |

新增依赖一处：`bosun-win` → `bosun-core`（栈与描述文案在纯逻辑层，执行在 Win 层；不构成循环）。

### 17.2 撤销栈为什么是"纯描述"

`bosun-core` 只允许"不需要窗口、不需要 COM、不依赖线程"的代码，而真正执行逆操作必须在
`file_ops` 的那条 STA 队列上。所以栈里存的是**逆操作该怎么做**（`UndoAction`），
不是"要调哪个接口"：

~~~text
Copy           -> RemoveCopies { paths }                  删掉这次新建的文件（永久删除，不再进栈）
Move           -> MoveBack { now, dir, name }             搬回原目录，再把名字改回去
Rename         -> RenameBack { current, name }            改回原名
Delete(回收站)  -> RestoreRecycled { original, recycled }  从回收站还原
CreateFolder   -> RemoveFolder { paths }                  删掉空目录
永久删除        -> Irreversible { reason }                 占位，撤销时跳过并说明
~~~

三条语义是刻意的：

1. **深度 20**，超出丢最旧的一条；
2. **一次撤销只退一步**：出栈即消费，且撤销自己发起的逆操作走 `submit_unrecorded`，
   否则 Ctrl+Z 会把刚还原的东西又动一遍（栈变绞肉机）；
3. **不可撤销的操作也进栈**：按了 Ctrl+Z 却毫无反应是最差的手感。它占一格，撤销时
   状态栏写"无法撤销：永久删除 1 项 · 未进入回收站"，然后继续往下走。

### 17.3 从回收站还原：这条最难的，绕了两个弯

**第一版（失败）**：`PostDeleteItem` 的 `psiNewlyCreated` 就是回收站条目，取它的
`SIGDN_DESKTOPABSOLUTEPARSING`，再用 `IFileOperation::MoveItem` 搬回原目录。

实测结果：解析名是**文件系统路径**（`C:\$Recycle.Bin\<SID>\$RQ6NFFJ.txt`），
`PerformOperations` 返回 **S_OK**，原文件却没回到原位 —— 连"搬失败了"的错误都没有。
根因：IFileOperation 把这个 `$R` 文件当**普通隐藏文件**搬，而"放回原路径、必要时重建目录、
保留原名"这套语义只存在于 Shell 的**回收站命名空间**里（由 `$I` 元数据决定）。

**第二版（成功）**：走 Explorer 自己那条路 ——
打开回收站文件夹（CLSID `645FF040-5081-101B-9F08-00AA002F954E`）→ `EnumObjects`
（带 `SHCONTF_INCLUDEHIDDEN`，`$R` 条目是隐藏的）→ 按 `$R` 文件名匹配目标条目、拿到
**子 PIDL** → `IShellFolder::GetUIObjectOf::<IContextMenu>` → `QueryContextMenu` →
找"还原"→ `InvokeCommand`。一个菜单调用可还原多条。

第二个坑：**菜单位置 ≠ 命令偏移**。`QueryContextMenu` 期间 Shell 会插入分隔线/子菜单，
它们同样消耗 id 序号，所以 `position != (wID - idCmdFirst)`。第一版用位置算偏移，
`InvokeCommand` 直接回 **0x80070057 (E_INVALIDARG)**。正解：先用
`GetMenuItemInfoW(MIIM_ID|MIIM_STRING)` 读真实 `wID` 与文本，再按 `wID - 1` 做偏移。

"还原"项的定位顺序：**先规范动词**（`GCS_VERBW` 拿到 `undelete`，与语言无关），
**再退回菜单文字**（中文"还原"、英文"Restore"）。两条都不中**直接报错** ——
猜错会执行到"永久删除"，那是不可撤销的。

### 17.4 剪贴板：只认 CF_HDROP + Preferred DropEffect

Explorer 的复制/剪切/粘贴只认这两个格式：`CF_HDROP` 给"有哪些文件"，
`Preferred DropEffect`（一个 DWORD，`DROPEFFECT_COPY`/`DROPEFFECT_MOVE`）
给"复制还是剪切"。少写后者，Explorer 会把剪切当复制；只写后者不写前者，粘贴什么都放不出来。

两个实测细节：

- `OpenClipboard` 是独占的，Office 保存时会短暂占住。这里重试 15 × 20ms（约 300ms），
  不重试会出现"一次 Ctrl+C 莫名其妙什么都没复制"。
- 剪贴板里**没有** Preferred DropEffect 时（.NET 的 `Clipboard.SetFileDropList` 就不写）
  一律按**复制**处理。把"没写"当剪切会让一次普通复制偷偷搬走文件。

互通证据（两条，都不是自证）：

1. Bosun → 第三方：`{"cmd":"clipboard","action":"set",...,"effect":"copy"}` 之后用
   Windows PowerShell 5.1（STA）+ WinForms `Clipboard.GetFileDropList()` 读回，
   拿到的正是那两个路径；
2. 第三方 → Bosun：用同一套 `SetFileDropList()` 写入，`{"cmd":"clipboard","action":"get"}`
   读出 `effectReported:false`（默认复制），`{"cmd":"paste"}` 真的复制到目标目录。

> 顺带一个环境坑：PowerShell 7 的 `Get-Clipboard` **没有** `-Format FileDropList`
> （报 "A parameter cannot be found that matches parameter name 'Format'"），
> 而 `Add-Type -AssemblyName System.Windows.Forms` 在 5.1 的 `-File` 模式下也可能
> 加载不到类型；用 `[System.Reflection.Assembly]::LoadWithPartialName` 或
> `[System.Type]::GetType('System.Windows.Forms.Clipboard, ...')` 更稳。

### 17.5 日常快捷键

| 键 | 行为 | 实现要点 |
|---|---|---|
| Delete | 进回收站，**不确认** | 状态栏"已删除 N 项到回收站 · Ctrl+Z 可还原" |
| Shift+Delete | 永久删除，**必弹确认** | 默认焦点在"取消"；Tab/方向键换焦点，Enter 执行，Esc 取消 |
| F2 | 轻量重命名浮层 | 自绘单行输入框；回车提交、Esc 取消；无光标移动/选区/IME |
| F5 | 重新枚举当前目录 | 只报"已刷新"，不报条目数（清空后读出来一定是 0） |
| Ctrl+Z | 撤销一步 | 先出栈提交，结果落地再播报"已撤销：…"（主线程不等队列） |
| Ctrl+C/X | 写剪贴板 | CF_HDROP + 对应 DropEffect |
| Ctrl+V | 读剪贴板按 DropEffect 走队列 | 目标就是当前目录 |
| Alt+Enter | 属性对话框 | 复用 `context_menu` 的 properties verb（不另造一套 Shell 调用） |
| Esc | 关浮层 | 列表上**不再清空选中**（M1a 的老行为改了，见 17.8 第 4 条） |

浮层的键盘有**优先级**：确认框 > 重命名框 > 列表。否则 F2 之后打字会变成"首字母跳转"。

`Ctrl+Z` 的状态栏播报为什么要等队列：多目录移动的逆操作是"每目录一条 Op"，结果会
一条条落地；播报必须等到队列 idle，否则会出现"已撤销：移动 2 项"后面又跟一句
"已移动 1 项"的半截话。`pending_undo` 就是为此存在的。

### 17.6 探针与状态字段

~~~text
{"cmd":"undo","timeoutMs":20000}   -> {empty,skipped,description,status,queued,opIds,ok,error,waitedMs,depth}
{"cmd":"undoState"}                -> {depth,last,reversible,lastKind,lastReversible,capacity}
{"cmd":"clipboard","action":"set","items":[...],"effect":"copy|move"} -> {count,effect,paths,ms}
{"cmd":"clipboard","action":"get"} -> {count,paths,effect,effectReported,rawEffect,ms}
{"cmd":"paste"}                    -> {effect,count,target,opId,pasteMs}
state.undoDepth / undoLast / undoReversible / undoCapacity
state.overlay / renameText / confirmCount        （F2 与 Shift+Delete 的可断言证据）
key 命令的 result 也带上 overlay/status/undoDepth
~~~

`undo` 走管道线程（要等队列，等在主线程会冻 UI）；`paste` 走主线程（目标目录只有 UI 知道）。

### 17.7 实测（`--debug-pipe bosun-m2u`，`D:\Temp\Bosun-Test`）

四种撤销（全部在真实实例上跑过，文件系统前后各查一次）：

| 操作 | 记录 | 撤销结果 |
|---|---|---|
| 复制 3 项到 `m2c-dst` | `depth=1 last="复制 3 项" lastKind=removeCopies` | 副本 3 个都没了，源文件不动；`status="已撤销：复制 3 项"` |
| 移动 `alpha.txt` 到 `m2c-move` | `lastKind=moveBack` | 移回 `m2c-src`，`m2c-move` 里消失 |
| 重命名 `rename-me.txt -> renamed-by-m2c.txt` | `lastKind=renameBack` | 改回 `rename-me.txt` |
| 删除 `trash-me.txt` 到回收站 | `lastKind=restoreRecycled`（`created:["$RKYA227.txt"]`） | **从回收站还原**，内容 `payload-trash` 一致 |
| 永久删除 `perm-me.txt` | `lastKind=irreversible reversible=false` | `{"skipped":true,"reason":"未进入回收站"}`，文件不回来 |

冲突改名下的移动撤销（额外补的一条）：`a\dup.txt` 移到已有同名文件的 `b\`，
Shell 改名成 `dup - 副本.txt`；撤销时**两条 Op**（先搬回 `a\`、再改回 `dup.txt`），
最终 `a\dup.txt` 内容 `from-a`，`b\dup.txt` 仍是 `from-b`。

快捷键（`{"cmd":"key",...}`）：

- `Key_F5`：外部新建 `m2c-src\f5-new.txt` 后 `entryCount 5 -> 6`，`loadMs=146`；
- `Key_F2`：`overlay=rename renameText="alpha - 副本.txt"`，截图 `m2c-f2-rename.png`；
  再用 16 次 `Key_Backspace` + 逐个字母打 `m2crenamed` + `Key_Return` -> 真的改名成功，
  `Key_Z`+ctrl 撤销回 `alpha - 副本.txt`；
- `Key_Delete`：状态栏"已删除 1 项到回收站 · Ctrl+Z 可还原"，文件消失；
  `Key_Z`+ctrl 之后文件回来（走回收站还原）；
- `Key_Delete`+shift：`overlay=confirm confirmCount=1`，截图 `m2c-shift-delete-confirm.png`；
  方向键切焦点再切回，`Key_Return` -> "已取消永久删除"，文件安然无恙；
- `Key_C`+ctrl：状态栏"已复制 1 项到剪贴板"，独立读取器读到同一个路径；
- `Key_V`+ctrl：目标目录出现该文件；
- `Key_X`+ctrl：剪贴板 `effect=move rawEffect=2`（Effect 写对了）。

### 17.8 坑（按踩到的顺序）

1. **`IFileOperation::MoveItem` 搬不回回收站条目**：返回 S_OK，文件不回原位（见 17.3）。
   这是本里程碑最贵的一次误判 —— "没有报错"不等于"做成了"。
2. **菜单位置当命令偏移 -> 0x80070057**：分隔线也吃 id 序号（见 17.3）。
3. **`Add-Type -AssemblyName System.Windows.Forms` 在 PS 5.1 的 `-File` 模式下不生效**，
   `[System.Windows.Forms.Clipboard]` 报 "Unable to find type"；换
   `LoadWithPartialName` / `Type::GetType` 才行。
4. **`Esc` 的老语义与 M2c 冲突**：M1a 里 `Esc` 是"清空选中"，M2c 约定是"关浮层、
   有选中时不清空"。改成后者 —— 清空选中的正路是点空白处。
5. **F5 的"已刷新 · 0 项"**：`begin_load` 先清空模型，紧接着读 `entry_count()` 必然是 0。
   第一版真的这么写了，改成只报"已刷新"。
6. **撤销的播报会被操作结果覆盖**：`poll_file_ops` 每条结果都会写状态栏，
   Ctrl+Z 之后先看到"已删除 3 项"会让人以为撤销没生效。加了 `pending_undo`，
   队列 idle 时才用"已撤销：…"收尾。
7. **cargo 换不掉正在运行的 exe**：`failed to remove file ... target\debug\bosun.exe`。
   起验证实例之后要重建，必须先按 PID 关掉自己那一个（僵尸 56360/87868 不碰）。

### 17.9 已知限制 / 妥协（如实）

1. **重命名浮层是"轻量输入框"**：没有光标移动、没有选区、没有 IME 组合 —— 中文文件名
   改不了（英文/数字可以）。要完整文本编辑得先有自己的 IME 处理，单开一期。
2. **探针路径打不出符号**：`{"cmd":"key"}` 只有键名没有 `key_char`，所以只能输入
   单字符键名（字母/数字）。真实按键走 `key_char`，`-`、`.`、空格都正常。
3. **Alt+Enter 只验证到"查到了属性项"**：`id=20 text=属性(&R)`，
   `{"cmd":"contextMenu","action":"verb","id":20}` 回 `properties`，与 `show_properties`
   的定位顺序一致；但**没有**自动 `InvokeCommand` —— 属性对话框是 Shell 的模态窗口，
   自动化会把主线程挂在那里等人点。这一条等人手验。
4. **撤销栈是进程内的**：退出即清空，不落盘。Explorer 也一样（重启资源管理器就没了）。
5. **载入/图标队列不进撤销栈**：只有 file_ops 队列的动作有逆操作。
6. **拖入（drag & drop）也走 file_ops**，所以它同样会进撤销栈 —— 这是有意的，
   但意味着"拖了 200 个文件"占掉栈里一格（一格 = 一次撤销，符合 Explorer 的语义）。

### 17.10 手工验收（当前实例）

`target\debug\bosun.exe --path D:\Temp\Bosun-Test --debug-pipe bosun-dev`，
导航到 `D:\Temp\Bosun-Test\m2c-src`：

1. 选中一个文件按 `F2` -> 浮层出现，改名回车 -> 状态栏"正在重命名为 …"，列表刷新；
   `Ctrl+Z` -> 名字回来了。
2. 选中文件按 `Delete` -> 状态栏"已删除 N 项到回收站 · Ctrl+Z 可还原"；
   `Ctrl+Z` -> 文件回到原位（这条走的是回收站还原）。
3. `Shift+Delete` -> 确认框，默认焦点在"取消"；`Tab` 切到"永久删除"回车才真删。
4. 在 Explorer 里 `Ctrl+C` 两个文件 -> 回到 Bosun `Ctrl+V` -> 文件出现在当前目录；
   反向：Bosun 里 `Ctrl+C` -> 切到 Explorer `Ctrl+V` -> 粘贴可用（格式与 DropEffect 都对）。
5. `Alt+Enter` -> 系统的文件属性对话框（模态，关掉后列表自动刷新一次）。
6. `F5` -> 状态栏"已刷新"，外部改动（新建/删除）反映到列表。
