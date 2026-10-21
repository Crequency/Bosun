# 全盘索引与搜索后端（SearchIndex / USN + 多线程遍历）

- 状态：已实现（USN 路线代码就绪；本机是普通用户令牌，实机只验证了回退路线与「权限判定 → 回退」）
- 日期：2026-10-21
- 关联：ADR 0001、ADR 0002
- 代码：`src/core/search_index.{h,cpp}`、`src/core/search_storage.{h,cpp}`、
  `src/platform/usn_journal.{h,cpp}`、`src/platform/fs_walker.{h,cpp}`

## 1. 实测数字（本机 Win11 26200 / 32 核 / NTFS，普通用户令牌，16 线程遍历）

| 根 | 条目数 | buildMs | queryMs | 索引池占用 | 单条成本 |
| --- | --- | --- | --- | --- | --- |
| `D:\Projects\Crequency\Bosun` | 32,015 | 34 | 1（`index`） | 6 MB | 196 B |
| `D:\Projects\Crequency`（含 .toolchain） | 108,433 | 286 | 2（`readme`） | 17 MB | 164 B |
| `C:\Windows` | 332,279 | 1,789 | 21（`dll`） | 103 MB | 325 B |
| `D:\Projects` | 498,988 | 855 | 10（`readme`） | 65 MB | 130 B |
| `C:\` + `D:\` 全盘 | 6,127,063 | 12,515 | 164（`readme`） | 1,064 MB | 174 B |
| 默认根 = 全部固定卷 `C:\ D:\ G:\` | 6,529,279 | 14,388 | 219（`readme`） | 1,110 MB | 170 B |

全盘那轮的进程峰值工作集（20 ms 轮询 `PeakWorkingSet64`）**1,043 MB**（默认全固定卷那轮
1,096 MB），与池占用基本一致（未写入的 capacity 页不计入 RSS）。

- **query 伸缩是线性的**：499k → 10 ms，6.13M → 164 ms（≈27 ns/条目）。验收要求「20 万条目 query
  在 50 ms 量级」，20 万条目实测数量级 **4–8 ms**（`C:\Windows` 332k/21 ms 与 `D:\Projects`
  499k/10 ms 之间插值；命中多寡会影响候选排序耗时，`dll` 这类高频词更贵）。
- 冷缓存下的第一次全盘扫描是 **约 70 s**（同一份数据第二次 12.5 s）：瓶颈在 Windows Defender
  对首次访问的每个目录做实时扫描，不是我们的循环。
- 单条成本 = 索引池占用 / 条目数。`C:\Windows` 那行偏高是因为 WinSxS 的目录路径极深
  （平均 120+ 字符），目录路径池摊销大。

## 2. 两条路线

### 2.1 首选：NTFS USN 日志（`src/platform/usn_journal.cpp`）

```
CreateFileW("\\.\C:", GENERIC_READ, FILE_SHARE_READ|FILE_SHARE_WRITE)
  → DeviceIoControl(FSCTL_ENUM_USN_DATA, MFT_ENUM_DATA{StartFrn, 0, MAXLONGLONG})
  → 每次 1 MB 缓冲，回一批 USN_RECORD；缓冲区头 8 字节是下一次的 StartFrn
```

- **必须先查权限**：`GetTokenInformation(TokenElevation)` → `TokenIsElevated`。普通令牌打开卷句柄
  必然 `ERROR_ACCESS_DENIED`；与其逐卷试错再把错误码丢给用户，不如先问一次令牌再决定路线
  （`isProcessElevated()`），状态栏文案也就有了解释力。
- **只读**：卷句柄只申请 `GENERIC_READ`，不改日志、不写盘、不触发任何写入。
- **记录里没有文件大小**。USN_RECORD_V2 只有 FRN / ParentFRN / USN / Reason / FileAttributes / 名字。
  要大小就得逐文件 `GetFileInformationByHandle`（几十万次 IO，比整棵树遍历还慢），所以 USN 路线
  `size` 一律未知：`ItemSizeUnknown` 标志位让展示层输出「—」而不是骗人的 0。
- **全路径靠父链解析**：USN 是平铺记录流。先建 `FRN → 记录下标` 映射（同一 FRN 出现多次时保留
  `USN` 最大的那条 = 最新名字），再沿 `ParentFileReferenceNumber` 回溯算层级，最后按「深度升序」
  处理，保证父目录路径先进池。父记录不在枚举结果里（父目录已删除）或父链超过 1024 层（环/脏数据）
  时整条链标 orphan 丢弃 —— 宁可漏，不可拼出错误路径。
- **根目录**：NTFS 卷根的 MFT 记录号固定是 5，`ParentFrn == 5` 即一级条目。
- **脏记录过滤**：带 `USN_REASON_FILE_DELETE` 或 `FileAttributes == 0` 的记录直接丢（已删除文件在
  MFT 槽位被复用前仍会出现在枚举里，这是 USN 枚举最常见的坑）。
- **reparse point 不进链**（junction 会绕成环），系统目录按名单跳过。
- 失败时**返回 false 且 storage 一定没被改动**，调用方无缝回退到遍历。

MinGW-w64 13.1 的坑（会让整棵树编译不过，已踩）：
`winioctl.h` 只有**非版本化**名字 `MFT_ENUM_DATA` / `USN_RECORD`（布局与 MSDN 的
`MFT_ENUM_DATA_V0` / `USN_RECORD_V2` 逐字段一致），没有 `ntifs.h`、没有带 `_V0`/`_V2` 的名字；
而且字段名是小写 `Usn`（MSDN 文档写成 `USN`）。处理方式是文件内两个 `using` 别名 + 一处注释，
不为了好看去复制一份结构体定义。记录长度下限用 `offsetof(USN_RECORD, FileName)`，别用
`sizeof(USN_RECORD)`（末尾 1 个 `WCHAR` 加对齐会让它比真实头部大）。

### 2.2 回退：多线程 FindFirstFileExW（`src/platform/fs_walker.cpp`）

触发条件：未提权、非 NTFS、或根是某个子目录（子树用遍历更直接，还能拿到准确大小）。

**卷过滤**：`roots` 为空时只索引 `GetDriveTypeW == DRIVE_FIXED` 的卷（本机 = C:、D:、G:）。
网络盘（E:）和可移动盘（F:、H:）不默认进索引——网盘可能是 KC 级的慢速 SMB、U 盘会拔掉，
默认扫它们会让「启动建索引」变成不可预期的事故。要索引就显式 `setRoots()` / `--search-root`。
另外 USN 路线只对**整个卷根**生效：`--search-root D:\Projects` 这种子树根走遍历，
这样既不用为了子树去解析整卷的 FRN 链，也能拿到准确的文件大小。

- 目录任务队列 + `condition_variable`；`pending` = 队列中 + 正在扫的目录数，归零即整棵树完成。
- 线程数 `hardware_concurrency` 收敛到 **[2, 16]**：NTFS 上并行度再高也压不出更多 IO，
  反而加剧内核每目录查找锁的争抢（16 线程在本机把 500k 条目压到 0.9 s）。
- `FindExInfoBasic`（跳过 8.3 短名）+ `FIND_FIRST_EX_LARGE_FETCH`（一次多取）。
- 路径统一加 `\\?\` 前缀，长路径（> MAX_PATH）也能走；UNC 根转成 `\\?\UNC\...`。
- 跳过 reparse point（防环）、跳过 `System Volume Information` / `$Recycle.Bin` / `Config.Msi` /
  `$WinREAgent` / `$SysReset`；单个目录 `ERROR_ACCESS_DENIED` 只计数不中断其它分支。

## 3. 内存：为什么不是「每条一个 QString path」

百万条 × 100 字符路径 = 200 MB 起步，加上 `QString` 的 32 字节头和堆碎片会失控。实际布局：

```
Item  24 B  { size(8) nameOff(4) nameLen(4) dirId(4) flags(1) }
Dir    8 B  { pathOff(4) pathLen(4) }
名字池       分块 char16 池，原始大小写，展示用
小写名字池   分块 char16 池，与名字池同偏移同长度，匹配用
目录路径池   分块 char16 池，目录全路径，一个目录下的文件共享
```

- 条目**不存路径**：文件只存 `dirId`，命中时才拼 `目录路径 + '\' + 名字`，而且只拼 `limit` 条。
  这一条是设计核心：6.1M 条目如果每条存路径，仅路径就 >1.2 GB。
- 小写名字池避免查询时逐条 `QString::toLower`（会额外产生 `QString` 头 + 一次 malloc，
  百万条就是几百 ms 和 32 B/条）。查询直接在 `char16_t` 上线性扫。
- **分块池（`CharPool`）而不是 `std::vector`**：vector 的翻倍扩容在百万级下既留下最多 50% 的
  capacity 余量（实测 650 万条目时池占用 1.8 GB，实际码元只有约 1.1 GB），扩容瞬间还要再翻倍
  拷一次，把峰值也顶上去。分块池每块 1 M 码元（2 MB），只多花最后一块的零头。
  代价是 offset → 块号多一次数组寻址，在查询热点里可以忽略。

**两个真踩到的坑，值得记住**：

1. `reserve(size + nameLen)` + 循环 `push_back` 是 O(n²)。每次 reserve 的容量都刚好等于新长度，
   下一次追加必然扩容并把整个池拷一遍 —— 10 万条目 **33 秒**。改成翻倍预留后同一棵树 **0.33 秒**
   （100 倍），这也是后来下决心换分块池的原因。
2. 分块池的第一版在「上一块正好写满」时判断错了：`m_size` 已经对齐到块边界，
   「尾块剩余空间」看起来还是满的，于是继续往**上一块**里写，跨过块边界后
   `at()` 会索引到不存在的块 → 6.1M 条目的全盘索引直接 `0xC0000005` 崩溃。
   正确做法是按块号判断：`(m_size >> kBlockShift) >= m_blocks.size()` 时必须开新块。
   **教训：池化 + 手写偏移运算一定要有「跨块」用例（用 `C:\Windows` 或全盘跑一遍就能暴露）。**

要再降内存的可选路径（尚未做，按性价比排序）：
小写名字池改存 UTF-8（纯 ASCII 名字 1 B/字符，省 ~36 B/条）；只存一份名字、匹配时按码位
`toLower`（省 36 B/条，查询慢约 2 倍）；给 `Item` 加 26 位字母掩码做预筛（查询快 ~1.5 倍，
条目 +8 B）。三者互斥，取决于以后更在意内存还是延迟。

## 4. query：主线程只做内存过滤

```
for each item:                      # 6.1M 次，~27 ns/条
    nameLen < needleLen ? 跳过
    在小写名字池上找首码元 + 朴素匹配（手写，内层循环可向量化）
    rank = 完全相等(0) / 前缀(1) / 子串(2)，pos = 命中偏移
排序：rank → pos → 路径长度 → 索引（稳定），partial_sort 只取前 limit 条，limit 上限 1000
```

- 大小写：ASCII 走 `c|0x20` 快路径，其余 `QChar::toLower`（中文无大小写，原样）。
  这是**逐码元简单映射**，不是 `toCaseFold` 完整折叠（ß→ss 这类不做），与资源管理器的匹配手感一致。
- 中文：池里存的就是 UTF-16，中文子串直接命中，不需要分词。
- `query()` 无 IO、无锁、命中数 ≤ limit 前不分配 QString。
- 返回 `QVariantMap{path,name,isDir,size,sizeText}`；目录的 `sizeText` 为空，USN 路线未知大小输出「—」。

实测排序正确性（临时 fixture，含 `readme`、`readme.md`、`my-readme.txt`、`xreadme-old.log`）：
`readme` → `readme`、`readme.md`、`xreadme-old.log`(pos 1)、`my-readme.txt`(pos 3)，
即 完全相等 > 前缀 > 子串位置靠前；`ReAdMe` 结果一致；`文档` 命中 `文档归档.txt` 与
`项目说明文档.md`（前缀优先）。

## 5. 后台线程、进度与取消

- `build()` **立刻返回**：置 `Building`、起 `std::thread`，不在这里做任何 IO。
- worker 结束时用 `QMetaObject::invokeMethod(..., QueuedConnection)` 把「发布索引 + 发信号」丢回
  主线程 —— `stateChanged/statusChanged/progressChanged/buildFinished` 永远在主线程发。
- 每轮 `build()` 有自增 `generation`，迟到回调按 generation 丢弃，避免上一轮覆盖新一轮状态。
- 进度：worker 侧 120 ms 节流，`entryCount` 建索引期间返回已扫描条目数。
- `cancel()` 置原子标志：遍历每 1024 条检查、USN 每 1 MB 一批检查；取消后**保留上一轮索引**
  （`state` 回 `Ready`，没有旧索引则回 `Idle`），仍然只发一次 `buildFinished(false)`。
- 析构：置取消 + `join`，绝不 detached（否则回调会打到已析构的 QObject 上）。

用仓库外的独立 harness（moc + 直接链接这几个 .cpp，不进仓库）验证过：

```
build() 返回耗时 = 0 ms, state=Building, entryCount=0      # 不阻塞
取消前采样: entryCount=1577, state=Building                  # 进度在动
取消轮: finishedCount=1 ok=0 state=Idle status=索引已取消      # 只发一次，回滚状态
成功轮: finishedCount=1 ok=1 entries=42 buildMs=2
连调两次 build(): state=Building → 双 build 轮 finishedCount=1  # 重入是 no-op
取消后旧索引仍在: entries=42, query(index) hits=2              # 旧索引没被破坏
```

## 6. 状态文案（向用户解释「为什么慢 / 为什么没提权」）

`statusText` 一轮结束后形如（`routeText` 只放路线部分，方便 QML 单独展示）：

```
目录遍历（16 线程，未提权：USN 需要管理员） · 6,127,063 项 · 12,514 ms · 索引 1,064 MB
USN 日志 · 1,234,567 项 · 812 ms · 索引 210 MB
USN 日志 + 目录遍历（16 线程） · ...      # roots 里有的卷走 USN、有的走遍历
```

## 7. 已知缺口（明确没做）

1. **USN 增量**：每次都重新枚举整卷。增量要记 `USN_JOURNAL_DATA.UsnJournalID + NextUsn`，
   下次用 `FSCTL_READ_USN_JOURNAL` 读增量并重放 rename/delete（删条目 + 改父链），
   还要处理 journal 被删除重建（JournalID 变化）时的全量重建。这是下一步最大的一块。
2. **USN 路线没有文件大小 / 修改时间**：要么读 MFT `$DATA` 属性（要直接解析 MFT），
   要么逐文件查询（不可接受），暂不做。
3. **硬链接**：同一个 MFT 记录只保留一条名字（USN 路线）；遍历路线下硬链接会各出现一次。
4. **只索引名字，不索引路径和内容**：要按路径匹配得再加一个 `pathLower` 池（又一份内存）。
5. **不做持久化**：进程退出即丢，下次冷启动重建（全盘冷缓存约 70 s，热缓存 12.5 s）。
   持久化可以用内存映射的池文件，避免每次启动重建。
6. **本机是普通用户令牌**，USN 路线只验证了「权限判定 → 回退」这一半；真正跑通
   `FSCTL_ENUM_USN_DATA` 需要在管理员终端再验一次（同一条 `--search` 命令即可，
   状态文案会变成「USN 日志 · …」）。
7. `System Volume Information` / 回收站整棵跳过（所以搜不到回收站里的东西）。
8. `--search` 只测单个 query；CLI 没有 cancel 开关（`main.cpp` 不在本任务写作用域），
   cancel 用上面那个独立 harness 验证。
