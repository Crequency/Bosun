# UI 美化包：Material 文件图标 / 框选末行 / 光标 / 分隔条

- 日期：2026-12-12
- 关联：notes-rust-m2.md（Shell 图标现状）、notes-interaction-p1.md（框选语义）、notes-rust-m3.md（外壳/分隔条）
- 只记录实测结论与取舍：哪个数字是真的、哪个坑真的踩了、哪条验收是截图还是 state 断言。

## 0. 一句话结论

四项全部落地：图标换成 Material 子集（34 个 SVG，共 20 KB，按设备像素光栅化、保留原色），
框选末行漏选的根因是**行区间用了 half-open 口径 + 渲染层自己又算了一遍矩形**，已改为闭区间 +
"一次算、两边用"；列表项光标回到默认箭头；三条分隔条常态与面板同色、只在 hover 时出现色差。
`--self-test` 60 → **62/62 全过**。

## 1. 任务一：文件图标改用 Material Icon Theme

### 1.1 来源与子集（不是全量）

| 项 | 值 |
|---|---|
| 上游 | material-extensions/vscode-material-icon-theme（MIT） |
| 版本 | npm `material-icon-theme@5.41.0`（仓库的 `dist/` 不入库，GitHub 上取不到，只能走 npm 包） |
| 取法 | `cdn.jsdelivr.net/npm/material-icon-theme@5.41.0/icons/<name>.svg` 与 `dist/material-icons.json` |
| 子集 | **34 个图标** / `mapping.json` 收 72 个扩展名 + 8 个文件名 |
| 体积 | SVG 34 个 **14,871 字节**、mapping 2,245、LICENSE 1,085、README 1,908 → **合计 20,109 字节**（目标 < 2 MB） |
| 落点 | `assets/icons/material/`（SVG 走 `include_bytes!` 编进二进制，便携包不会漏拷） |

收录清单：file / folder / folder-open / pdf / word / table / powerpoint / document / markdown / log /
image / svg / video / audio / zip / json / javascript / typescript / rust / python / html / css / sass /
xml / yaml / toml / settings / database / font / console / powershell / git / nodejs / tsconfig。

### 1.2 为什么不用 GPUI 的 `svg()` 元素

`gpui 0.3.0` 的 Svg 元素只把 SVG 画成**单色 alpha 掩码**，再用 `text_color` 染一次色
（`gpui/src/window.rs:5849 paint_animated_svg` → `svg_renderer.rs:289 render_alpha_mask`）。
Material 图标靠自身颜色区分类别（pdf 红、word 蓝、video 橙…），染色会把这条信息抹平。
所以 `file_icons.rs` 走 `SvgRenderer::parse_svg` + `render_parsed`：
按**目标设备像素**（`size × dpi`）光栅化成 `RenderImage`，再用 `img()` 1:1 贴上屏。
每个 `(图标, 像素尺寸)` 只光栅化一次（上限 256 项，超了整表清空），
换档/换 DPI 才重新生成——所以 16px 与 88px 都是矢量重采样，不是位图放大。

### 1.3 匹配优先级

```
目录（folder / folder-open，展开态由调用方给）
  → 完整文件名（package.json → nodejs；大小写不敏感）
  → 扩展名（pdf → pdf；72 条）
  → 默认 file.svg
例外：shellWhitelist（exe/lnk/msi/scr/cpl/url）→ 直接交回 Shell，不在这里猜
```

文件列表不就地展开目录，所以列表里 `dir_expanded` 恒为 false；folder-open 的映射与解析
已经实现并被自检覆盖（第 60 条），等树视图复用 `match_icon` 时传真实展开态即可。

### 1.4 与 Shell 图标的分工

| 场景 | 谁画 | 理由 |
|---|---|---|
| 详情行 16px | Material | 类型图标，颜色/形状要能分辨 |
| 网格 32–88px（档 0..5、双栏 18px） | Material（图片/视频除外） | 同上；SVG 按档位尺寸现光栅化 |
| 图片/视频 | Shell `IconVariant::Thumb` | 内容预览（首帧/缩略图）不是类型图标 |
| exe/lnk/msi/scr/cpl/url | Shell `Small/Thumb` | 只有 Shell 知道 PE 资源里的真实图标 |

网格里 PDF/Office 也改回 Material（原先走 Shell，但本机 `iconProbe` 回报
`kind:"icon"`——Shell 并没有缩略图处理器，给的本来就是类型图标）。这条取舍见 §7。

### 1.5 探针与 state

```jsonc
{"cmd":"iconThemeProbe","name":"x.pdf"}
-> {"ok":true,"result":{"name":"x.pdf","theme":"material","version":"5.41.0",
    "icon":"pdf","svg":"pdf.svg","matched":"extension","mapped":true}}
{"cmd":"iconThemeProbe","name":"package.json"}  -> svg=nodejs.svg  matched=fileName
{"cmd":"iconThemeProbe","name":"src/"}          -> svg=folder.svg  matched=folder
{"cmd":"iconThemeProbe","name":"x.unknownext"}  -> svg=file.svg    matched=default
{"cmd":"iconThemeProbe","name":"setup.exe"}     -> matched=shell   mapped=false（交给 Shell）
```

`state.iconTheme`：

```json
{"name":"material","version":"5.41.0","mapped":true,"icons":34,
 "fileNames":8,"fileExtensions":72,"shellWhitelist":["exe","lnk","msi","scr","cpl","url"]}
```

### 1.6 实测（`preview-media`，7 项）

- 详情视图：pdf（红·A 标记）/ docx（蓝·W）/ mp4（橙·录像带）/ txt（蓝·文档）/ png（绿·图片）
  五种图标颜色与形状都不同 —— `m_ui-details-icons.png`；
- 网格档 0（72×70）/ 3（140×128）/ 5（200×188）：`m_ui-grid-0.png` / `m_ui-grid-3.png` / `m_ui-grid-5.png`，
  88px 下 PDF 的红底与 Word 的 W 边缘依然锐利（同一份 SVG 重采样，不是放大 16px 位图）；
- png 在网格里仍是 Shell 缩略图（蓝底 logo），详情行则是 Material image 图标——分工按设计生效。

## 2. 任务二：框选最后一行没有选中样式

### 2.1 根因（两个叠在一起）

1. **行区间是 half-open 口径**：`band_row_range` 用 `ceil((top+height)/行高) - 1`。
   底边正好落在行边界（28 的整数倍）时，下一行不算命中。150% DPI 下逻辑坐标按 1/1.5 量化，
   行边界完全可达；而视觉矩形被设备像素对齐后，边框/填充常常正好压到下一行的第一行像素——
   于是出现"框明明压住了 g-image，它却不亮"。
2. **渲染层与命中层各算一次矩形**：`band_overlay` 又调了一次 `screen_rect(scroll_now)`。
   自动滚动推进的那一帧里两次读到的 scroll 可能不同，视觉与选中会差一行。

复现实测（修复前，`preview-media` 7 项，详情视图，行高 28）：

| 探针 | 矩形底边 | 旧结果 |
|---|---|---|
| `from=[100,70] steps=14 stepPx=7` | 168.0（正好 g-image 顶边） | `lastRow=5`、`selectedRows=[2,3,4,5]`（漏 g-image） |
| `from=[100,70] steps=20 stepPx=7` | 210.0（末行下方空白） | `lastRow=6`、选中 [2..6] |

### 2.2 修法

- `file_panel::band_rows(rect_top, rect_height, scroll, row_height, count)`（pub 纯函数）：
  底边从 `ceil(bottom/行高) - 1` 改成 `floor(bottom/行高)`——**闭区间**：
  矩形纵向范围只要与某行有交集（含恰好碰到行上边界）就选中它；末行照旧夹到 `count-1`。
- 详情行、网格行、`band_cells` 三处共用这一个函数；网格另加"矩形整段在内容之外 → 不选"的守卫，
  避免尾行夹紧把"框在空白处"变成"选中最后一行"。
- `BandDrag.rect`：`refresh_band_geometry` 把实际应用到选择集的矩形存下来，渲染层直接画它，
  不再自己算——视觉与命中从此是同一组数字（自动滚动每帧仍先 apply 再重绘，矩形照样跟着内容走）。

### 2.3 修复后实测

- 边界：`steps=14 stepPx=7` → `lastRow=6`、`selectedRows=[2,3,4,5,6]`（旧：[2,3,4,5]）；
- 末行下方空白：`steps=20 stepPx=7` → `firstRow=2 lastRow=6`、`selectedRows=[2,3,4,5,6]`、
  `accentBarRows=[2,3,4,5,6]`；截图 `m_ui-band-bottom.png` 里 c-extra → g-image 五行全部高亮；
- `m_ui-band-boundary.png`：矩形底边正好压在 g-image 顶边，g-image 也高亮。

### 2.4 自检（第 61 条）

`band_rows` 直接断言四种底边位置（行高 28、7 行）：
行内 `(top=62,h=60) → (2,4)`；行边界 `(bottom=140 整数倍) → (2,5)`；
末行下方 `(top=170,h=90) → (6,6)`；滚动换算 `scroll=+84 → (5,6)`；空表 `→ (0,0)`。

## 3. 任务三：列表/网格 item 的 cursor 改回 normal

删掉三处 `.cursor_pointer()`：详情行命中区（`file-row-hit-*`）、大图标格（`file-cell-*`）、双栏格。
**只删 item 本身**——页签、页签关闭按钮、`+`、左右/上下切分按钮、视图切换按钮、滚动条轨道的光标全部保留
（那些是按钮/可拖区域）。理由写进注释：文件行不是按钮，Explorer 与 Qt 版都是默认箭头。

## 4. 任务四：split 把手仅 hover 时才有色差

### 4.1 根因

`theme::splitter_idle()` 原来是 `rgba(0x00000000)`（全透明）。透明像素让窗口背景
（Mica/acrylic）直接透出来，而侧栏/内容是 #1f1f1f / #1b1b1b 的面板色——于是每条 6 DIP 的分隔条
都是"比两侧更亮的一条"，正是用户说的常态色差。给 `divider()` 同样不行：那是半透明白。

### 4.2 修法

- `theme::splitter_idle(mica) = panel_background(mica)`：常态与中央内容面**逐字节同色**；
- hover 仍是 `rgba(0x4c9aff66)`（叠在面板色上是明显蓝），拖动时指针仍在把手上，hover 态即强调色；
- 新增探针 `{"cmd":"splitterHover","target":"left|right|panel|none"}`：只改一个静态开关，
  渲染路径与真实 hover 完全一致（本会话禁止合成键鼠，否则拿不到 hover 截图）。
  `state.splitterHover` 回报当前值，常态必须是 `none`。

### 4.3 像素证据（WGC 1924×1202，150% DPI，物理像素）

竖把手（左栏 260 DIP → 物理 x≈392..400，取 y=700）：

| 状态 | 把手列 | 右侧列表底色 |
|---|---|---|
| 常态 | `#1E1E1E`（392..400 全部） | `#1E1E1E`（同一色，差异只来自 acrylic 的 ±1 抖动） |
| hover | `#325179`（蓝） | `#1E1E1E` |

横把手（下栏 220 DIP → 物理 y≈822..830，取 x=800）：常态 `#1E1E1E` / `#202020`（与邻居同族），
hover `#33527A`。两态截图：`m_ui-splitter-idle.png` / `m_ui-splitter-hover.png`，
另附 `m_ui-splitter-hover-panel.png`（横把手）。

## 5. 自检

`target\debug\bosun.exe --self-test` → **62 passed / 0 skipped / 0 failed of 62**，
`SELF-TEST: ALL PASSED`、退出码 0。新增两条（60、61）：Material 映射命中 + 框选行区间边界；
`cargo build -j 4` 通过（0 warning）；`cargo test -p bosun-ui --lib` 2/2。

## 6. 截图清单（`D:\Temp\Bosun-Test\`）

| 文件 | 内容 |
|---|---|
| `m_ui-details-icons.png` | 详情视图：pdf/docx/mp4/txt/png 五种 Material 图标 |
| `m_ui-grid-0.png` / `m_ui-grid-3.png` / `m_ui-grid-5.png` | 网格 72×70 / 140×128 / 200×188 三档 |
| `m_ui-band-bottom.png` | 框选 c-extra → 末行下方空白：五行全高亮 |
| （边界用例不单独截图） | 矩形底边压在 g-image 顶边时，松手后的画面与上一张**完全相同**（都选中 5 行），差异只在探针的 `lastRow`：旧 5 / 新 6。证据用 JSON + 自检第 61 条，不用截图凑数 |
| `m_ui-splitter-idle.png` | 常态：三条把手都看不出色差 |
| `m_ui-splitter-hover.png` | 左把手 hover：明显蓝色 |
| `m_ui-splitter-hover-panel.png` | 下栏把手 hover：明显蓝色 |

## 7. 妥协与已知限制

1. **图标子集不是全量**：34/1261 个定义、72/1393 个扩展名。没收录的类型落 `file.svg`，
   看起来"所有未知类型都是同一张纸"。扩充步骤见 `assets/icons/material/README.md`。
2. **网格里 PDF/Office 不再显示 Shell 缩略图（本机本来也没缩略图）**：`iconProbe` 对 pdf 回报
   `kind:icon`（实为字符串），说明 Shell 给的是类型图标；任务要求"网格也用 Material 类型图标、
   只有图片/视频保持内容预览"，所以这里交给 Material。哪天装了 PDF/Office 缩略图处理器，
   只需把扩展名加回 `file_icons::has_content_preview`。
3. **folder-open 目前没有真实入口**：文件列表不就地展开目录，所以列表只画 folder；
   映射/解析/自检都已就位，等左栏树复用 `match_icon(name, ext, true, expanded)`。
4. **hover 截图靠探针强制悬停**：真实 hover 与它共用同一个颜色常量，但"鼠标压上去会不会触发 hover"
   本身没有自动化（禁止合成键鼠）。拖动中不额外维持强调色——指针一直压在 6 DIP 把手上，hover 态即持续。
5. **Material 光栅化在主线程**：首次进入某档位时每张图标要解析一次 SVG（微秒级，34 个图标一次性
   也就几毫秒）。没有放后台线程：SVG 渲染器绑定 App 的 asset source，挪走要另建一份解析器，
   收益不足以抵消复杂度。
6. **双栏档（18px）与详情行（16px）用的是不同像素尺寸的光栅化**，缓存里各存一份；两者都小，
   容量上限 256 足够。
7. **`"点击可拖动行"的光标语义没变**：行/格子是默认箭头，但拖出文件时的系统光标、
   拖入时 GPUI 写死的复制光标不在本轮范围（见 notes-rust-m2.md §15.6）。
