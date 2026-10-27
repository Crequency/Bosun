# ADR 0009 — 搜索强依赖 Everything，移除本地索引

- 状态：已接受（取代 [ADR 0007](0007-search-backends.md)）
- 日期：2026-10-28
- 关联：ADR 0007（双后端 + 本地回退）

## 背景

ADR 0007 的形态是"能连 Everything 就用，否则回退本地 MFT/USN 索引"。上线后暴露两个问题：

1. **语义被本地过滤破坏**：拿 Everything 的结果后还要本地按"子串包含"再筛一遍（为了收紧根边界、沿用本地排序），
   于是 `*.pdf` 这类通配符查询——Everything 明明返回了结果——被本地 `indexOf("*.pdf")` 全部丢掉。
   用户看到的现象是"`*.pdf` 搜不出来，`.pdf` 才行"。
2. **两套语义 = 两份维护成本**：本地索引的匹配规则、排序规则和 Everything 天生不同，同一句话在两个后端结果不一样，
   用户无从预期。

## 决策

**不做本地索引，搜索强依赖 Everything 服务**：

- 删除 `search_storage.{h,cpp}`、`usn_journal.{h,cpp}`、`fs_walker.{h,cpp}`（只被搜索链路使用）；
- `SearchIndex` 退化成薄客户端：探测 → `Ready`/`Failed`、**原样转发查询**、结果映射；
- 查询文本不转义、不改写、不本地过滤、不重排——语法完全由 Everything 决定
  （`*.pdf`、`ext:pdf`、`path:"..."`、`!` 排除、空格 AND、正则都直接可用）；
- 根目录限制仍保留，但只在 `roots` 非空时用 Everything 自己的 `path:"..."` 语法拼接（多根用 `|`），
  不再在本地做前缀过滤；
- Everything 不可用时 `state = Failed` + 可行动文案（"未检测到 Everything 服务…"），**不回退**；
  运行期掉线同样置 Failed，Everything 重启后下次探测自愈（探测失败有 5s 冷却）。

## 后果

- 搜索行为与在 Everything 里敲同一句话完全一致，`*.pdf` / `ext:pdf` / `!` 这些立刻可用；
- 没有 Everything 的机器上全盘搜索不可用，界面必须明说（placeholder、弹窗状态都改成依赖提示 + 语法提示）；
- 首次搜索几乎没有"建索引"等待（Everything 早已建好，本机 730 万项 query 20~70ms）；
- `SearchIndex` 从 125/791 行降到 83/151 行，少了两套并行语义；
- 遗留：Everything < 1.4.1 只有 QUERYW 协议（拿不到文件大小）；运行期杀 Everything 再拉起的自愈链路未实测。
