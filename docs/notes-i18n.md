# 界面国际化接入

## 工作区与验证

- 设置 → 外观 → 界面语言：设置 `appearance.language`，默认 `system`（跟随系统），也可以选受支持的具体语言。新工作区和没有独立语言的旧工作区跟随全局设置。
- 跟随系统读取 Windows 当前用户默认 locale（`GetUserDefaultLocaleName`）：精确匹配受支持 locale；同语言的其他地区版本映射到该语言的受支持 locale（如 `de-AT`→`de-DE`、`zh-Hant-HK`→`zh-TW`）；无法匹配时 fallback `en-US`。解析函数在 `i18n.rs` 的 `resolve_system_locale`，读取封装在 `bosun-win::locale`。
- 右键工作区标签 → 界面语言：直接保存该工作区的选择。「跟随全局设置」清除独立偏好。
- 右键工作区标签 → 自定义工作区 → 界面语言：保存后生效，取消丢弃草稿。

三个入口共用 `language_picker.rs`，支持按语言自称或代码搜索、方向键移动、Enter 选择、Esc 收起。首批提供 `zh-CN`（默认源语言）、`zh-TW`、`en-US`、`ja-JP`、`ko-KR`、`de-DE`、`es-ES`、`fr-FR`、`ru-RU`、`it-IT`、`pt-BR`、`id-ID` 共 12 个 locale；未填充的内容显示调用处的中文。

当前已迁移全部 UI 模块：`workspace` 的 56 条语义 key，以及其余 28 个模块的 1211 条原文 key（每个 locale 共 1267 条）（menu、面板、设置、归档、环境变量、下载、Git、状态栏等），并在新增语言目录中提供对应译文。未翻译的调用点仍回退原文。

`workspaces.json` 中 `entries[i].locale` 是可选的语言标签。调试管道 `state.workspaces.globalLocale` 是解析后的生效全局语言，`state.workspaces.locale` 是生效语言，`state.workspaces.locales` 按工作区顺序列出独立偏好（`null` 表示继承），`state.windowPage.locale` 是正在编辑的草稿。`--path` 隔离工作区会话，全局设置仍会写入开发版设置文件。

## 按模块分工

1. 每个会话负责一个模块，例如 `workspace`、`filePanel`、`settings`。在 `crates/bosun-ui/locales/<语言标签>/<模块>.json` 维护 UTF-8 JSON 对象，值为字符串。文件名自动成为键前缀，文件里只写剩余部分。例如 `workspace.save` 对应 `workspace.json` 中的 `"save"`。可用 `"menu.open"` 这样的扁平键继续分组。每个键只定义一次。
2. 在 `bosun-ui` 调用 `crate::i18n::tr` 或 `tr_args`，保留现有中文作为回退。其他依赖 `bosun-ui` 的入口可用 `bosun_ui::i18n`。优先在渲染、构建菜单或显示消息时查询。静态定义保存键和原文，避免将译文放入一次初始化后不更新的缓存。
3. 新语言只需增加目录及 `_name.json`（内容是一个 JSON 字符串，表示语言自称）。采用规范语言标签，例如 `zh-CN`。不需要修改 Rust 枚举或安装脚本。运行 `.\scripts\rust-build.ps1` 重新编译。

```rust
use crate::i18n::{tr, tr_args};

let label = tr("workspace.save", "保存");
let message = tr_args("workspace.saveError", "无法保存工作区设置：{error}", &[("error", &error)]);
```

`tr` 返回 `&'static str`，`tr_args` 返回 `String`。参数使用 `{name}`，可重排或重复；缺少参数、引用未知参数时回退到原文。参数值按原样插入，路径中的花括号不会被再次解析。使用完整句子，避免拼接多个片段。工作线程需要固定语言时，从 UI 线程捕获 `i18n::current()`，在工作线程使用 `locale.text(key, fallback)`。

仅翻译用户可见文案。命令 ID、快捷键匹配、文件名、用户数据、序列化字段、调试协议和系统返回的文字保持原样。当前接口只处理文案与命名参数，复数、日期和数字格式需要另行设计。

## 原文 key 的自动迁移约定

- 已在 `workspace` 等手工命名场景之外，为大量 UI 文案使用原文 key：`tr_src!("filePanel", "已创建 {arg0}")` 对应 `locales/<tag>/filePanel.json` 的 `"已创建 {arg0}"`，最终 lookup key 是 `filePanel.已创建 {arg0}`。
- 带格式参数的调用用 `tr_src_args!("module", "原模板", "归一化为 {name} 的模板", &[("name", &value)])`；译文必须使用归一化模板中的占位符名，不能保留 `{}`。
- const 表（菜单命令、列定义、补全候选）无法调用运行期函数：原文保留在 const 表中，在显示边界用 `i18n::lookup_dynamic("module", 原文)` 查词典。菜单 label、列头设置、列宽提示、补全说明、侧栏/底部页签已接入。
- 文件名、命令 id、调试字段、匹配逻辑用的字面量（例如 Shell 菜单分类、`text.contains("取消")`）保持原样，不参与显示翻译。
- `i18n.rs` 的目录完整性测试校验 12 个 locale：名称非空、全部模块 key 顺序一致、每条值非空且 `{placeholder}` 多重集与原语言一致。初稿由开放翻译端点生成，首批 11 个目标语言均经独立复审轮修正常见误译、术语、大小写与占位语序；后续人工校对只改 `locales/<tag>/*.json` 的 value，不动 key 或占位符。
