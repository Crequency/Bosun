# Material Icon Theme 子集（Bosun 文件类型图标）

## 来源

- 上游：[material-extensions/vscode-material-icon-theme](https://github.com/material-extensions/vscode-material-icon-theme)（MIT）
- 版本：npm 包 [material-icon-theme@5.41.0](https://www.npmjs.com/package/material-icon-theme)
- 取法：cdn.jsdelivr.net 的 \`icons/<name>.svg\` 与 \`dist/material-icons.json\`（仓库的 dist/ 不入库，只能从 npm 包拿）
- 裁剪：上游 1261 个图标定义 / 1393 个扩展名里**只取 34 个图标**（约 15 KB 文本），
  再按"每类一两个代表"收窄扩展名与文件名映射，生成 \`mapping.json\`。
  不是全量拷贝，也不打算全量拷贝：没被映射到的类型落 \`file.svg\`。

## 文件

| 文件 | 说明 |
|---|---|
| \`mapping.json\` | 本子集的映射表（defaults / fileNames / fileExtensions / shellWhitelist）+ 上游版本号 |
| \`*.svg\` | 34 个图标，保留上游配色与 viewBox（16/24/32 混排，渲染按目标尺寸等比重采样） |
| \`LICENSE\` | 上游 MIT 许可证原文 |

## 与 Shell 图标的分工

- 类型图标（详情行 16px、网格 32–88px）：Material；
- 内容预览（图片/视频/PDF/Office 首帧）：仍走 \`bosun-win::shell_icons\` 的缩略图；
- \`shellWhitelist\`（exe/lnk/msi/scr/cpl/url）：这些只有 Shell 知道真实图标，保留 Shell 图标。

## 扩充子集

1. 从上游 \`dist/material-icons.json\` 找到扩展名/文件名对应的图标名；
2. 下载 \`icons/<name>.svg\` 放进本目录；
3. 在 \`crates/bosun-ui/src/file_icons.rs\` 的 \`ICON_NAMES\` 与 \`svg_bytes()\` 各加一行
   （SVG 走 \`include_bytes!\` 编进二进制，漏了这一步映射会被当成未收录而落默认图标）；
4. 往 \`mapping.json\` 补扩展名/文件名；
5. \`cargo test -p bosun-ui\` 会检查"每个映射图标都有 SVG、且以 <svg 开头"。
