# Bosun v0.4.0 开发计划（可用性版本）

- 状态：执行中（M1 起步）
- 基线：v0.3.0（HEAD 394a005）
- 目标：达到「可以不再打开 Windows 资源管理器」的日常可用度
- 关联：[ADR 0011](adr/0011-location-abstraction.md)（位置抽象）、[ADR 0010](adr/0010-file-operation-engine.md)（操作引擎，M2 落地）

## 0. 验收口径

不是功能打勾，而是**任务级走查**：复制 5 GB 文件夹带进度、冲突可选、误删可撤销、磁盘可管理、网络共享可访问、
U 盘可进出，全部在 Bosun 内完成。发版前跑 60 条与 Explorer 平行的手测清单。

## 1. 工作流与里程碑

| 里程碑 | 内容 | 累计人日 | 交付标准 |
|---|---|---|---|
| M1 骨架 | W1 位置抽象与「此电脑」页面、W8.1 ADR | 16 | 此电脑可用：系统文件夹 + 各盘容量 + 网络位置，可进出 |
| M2 操作 | W2 IFileOperation 操作引擎 | +18 | 复制/移动/删除/改名有进度、冲突对话框、撤销栈 |
| M3 对齐 | W3 导航树、5 种视图、视图记忆、回收站、网络、长路径 | +17 | 与 Explorer 的浏览能力对齐 |
| M4 完整 | W4 应用内 Shell（属性/压缩/快捷方式/剪贴板互操作）、W5 输入与可访问性、W6 性能 | +17 | 快捷键/状态栏/属性/压缩可用 |
| M5 发版 | W7 打磨、W8 文档与 CI | +4 | 手测清单全过 → v0.4.0 |

详细任务表见本文件 §3；每个里程碑结束出 `0.4.0-alpha.N` 预发布供验收。

## 2. 已定的取舍

- **压缩**：内建 zip（W4.3），不只依赖 Shell 右键。
- **ACL / 安全页**：v0.5，v0.4 的属性对话框只做常规/时间/属性。
- **格式化与分区**：v0.5，v0.4 的磁盘右键里灰置。
- **OneDrive 占位状态**：v0.5（涉及 `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`）。
- **设为默认文件管理器**：M5 之后单独评估（涉及注册表写入与卸载清理），不进 v0.4 范围。
- **发版节奏**：M1/M2/M3 各出一个 alpha 预发布，M5 出正式版。

## 3. 工作流任务表

### W1 位置抽象与「此电脑」页面 ★M1

| # | 任务 | 验收 |
|---|---|---|
| W1.1 | `Location` 抽象（`fs:` / `thispc:` / `recycle:` / `search:`），`TabbedDirectory` 持有 Location | fs 行为零回归；debug `state` 带 `location` |
| W1.2 | `EntrySource` 接口 + `FsSource`，`DirectoryModel` 不再直连 `FindFirstFileExW` | 10 万项目录打开 ≤ 900 ms |
| W1.3 | `ThisPcSource`：文件夹（KnownFolder）、设备和驱动器（容量/文件系统/卷标）、网络位置 | 与 Explorer 此电脑逐项一致 |
| W1.4 | 此电脑专属列（类型/总大小/可用空间/占用条）与图标视图容量环 | 占用条 ≥85% 变色，数值与 Explorer 一致 |
| W1.5 | 此电脑右键菜单（打开/属性/弹出/新标签/新分栏/固定） | 与 Explorer 磁盘右键对照 |
| W1.6 | 面包屑与地址栏支持 `thispc:` 与 `\server\share` | 三种输入命中正确位置 |
| W1.7 | 会话恢复支持虚拟位置 | 重开回到 `thispc:` 不崩 |

### W2 文件操作引擎 ★M2

| # | 任务 | 验收 |
|---|---|---|
| W2.1 | `IFileOperation` 替换 `SHFileOperation`，支持长路径 | 300 字符路径可复制 |
| W2.2 | 进度浮层（文件名/进度/速度/剩余/暂停/取消） | 5 GB 复制进度与 Explorer 一致 ±5% |
| W2.3 | 冲突对话框（覆盖/跳过/保留两者 + 全部应用 + 大小时间对照） | 逐项对照 Explorer |
| W2.4 | 错误汇总（拒绝访问/过长/盘满/占用） | 四类错误各有正确提示 |
| W2.5 | 操作队列（串行 + 合并进度 + 关窗提示） | 连点三次粘贴合并为一条 |
| W2.6 | 撤销栈（20 步：粘贴/移动/改名/删除还原/新建） | Ctrl+Z 逐级回退 |
| W2.7 | 批量重命名（模式化）+ 扩展名保护 | 50 个文件一次成功且可撤销 |

### W3 导航与浏览 ★M3

| # | 任务 | 验收 |
|---|---|---|
| W3.1 | 导航树（懒加载，与当前路径联动） | 展开 3 层不卡，当前目录自动可见 |
| W3.2 | 5 种视图（大/中/小图标、列表、详细信息、内容） | 与 Explorer 同尺寸对照 |
| W3.3 | 每文件夹视图记忆 + 应用到所有文件夹 | 重启保留 |
| W3.4 | 排序/分组（自然排序、类型/大小/时间分组） | 前 20 项与 Explorer 一致 |
| W3.5 | 列管理（显示/隐藏/宽度记忆） | 重启保留 |
| W3.6 | 快速访问固定/取消固定 | 重启保留 |
| W3.7 | 回收站视图（浏览/还原/清空/原位置列） | 删除→还原回原位 |
| W3.8 | 网络位置（UNC、映射盘、凭据提示） | 有共享可进，无共享不崩 |
| W3.9 | 长路径/UNC 全链路（含图标、缩略图、拖放） | 300 字符路径下全功能正常 |

### W4 应用内 Shell 能力 ★M4

属性对话框（常规/时间/属性勾选/文件夹大小）、打开方式、复制路径、发送到、压缩解压、创建快捷方式、
与 Explorer 双向剪贴板。

### W5 输入、状态与可访问性 ★M4

- **删除语义（本轮补充）**：
  - `Delete` → 移入回收站（可撤销），多选时按选中项整体执行；
  - `Shift+Delete` → **永久删除**，必须弹确认对话框（列出数量与样本路径，默认焦点在「取消」），
    结果不可撤销；
  - `Ctrl+Z` 只能还原走回收站的那一类；永久删除的项目在撤销栈里标为不可撤销；
- 快捷键表（F2/F5/Alt+Enter/Ctrl+Z/Ctrl+Shift+N/Ctrl+L/F6/Tab/Backspace/Delete/Shift+Delete）；
- 方向键联动选择、Shift 扩选、Home/End/PageUp/PageDown、字母快速定位；
- 状态栏（项目数/选中数/总大小/剩余空间）；
- 空状态与错误状态、高 DPI 多显示器、可访问性（焦点顺序与朗读）。

### W6 性能与稳定性 ★M4

10 万项目录、缩略图限流、8 小时句柄/内存基线、`--self-test` 用例扩展到 ≥40 条。

### W7 打磨 ★M5

页签拖拽与重开、拖放落点增强、完成/错误 toast、主题与强调色。

### W8 工程 ★M1–M5

ADR 0010/0011/0012、持久化 schema 迁移、CI 扩展、`notes-navigation.md` / `notes-fileops.md`、README 更新。

## 4. 架构要点

```
TabbedDirectory
  └─ Location { scheme, path, displayName }
       └─ EntrySource
            ├─ FsSource      FindFirstFileExW + 长路径前缀
            ├─ ThisPcSource  KnownFolder + 逻辑驱动器 + WNet 枚举
            ├─ RecycleSource 回收站
            └─ SearchSource  Everything 结果

FileOperationQueue (COM STA 线程)
  ├─ Job { kind, items, options }
  ├─ IFileOperation + IFileOperationProgressSink → 进度/冲突信号 → QML
  └─ UndoStack（记录逆操作；删除走回收站可还原，永久删除不可还原）
```

## 5. 风险

| 风险 | 对策 |
|---|---|
| `IFileOperation` sink 跨线程 | 操作线程自有消息泵，QML 只收信号；先做最小 demo 验证 |
| 长路径与 Shell API 混用 | 统一 `toLongPath()/fromLongPath()` 边界层，W3.9 提前 |
| 虚拟条目与 `DirectoryModel` 假设冲突 | W1.2 接口先落地，再迁移调用点 |
| 三层状态（导航树/分栏/页签）爆炸 | 单一 `WorkspaceState` + debug 序列化 |
| 范围膨胀 | 可砍项：W4.3 压缩、W7.2 拖放增强 |
