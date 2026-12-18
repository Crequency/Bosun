# Third-party notices

Bosun is distributed under GPL-3.0-or-later (see [LICENSE](LICENSE)). It includes or links
against the following third-party components; those components remain under their own
licenses:

| Component | License | Copyright | Where |
|---|---|---|---|
| GPUI 0.3.0 / gpui_platform 0.3.0 | Apache-2.0 | Copyright 2022-2025 Zed Industries, Inc. | Rust dependency (crates.io) |
| mpegts.js | Apache-2.0 | see the LICENSE file | `web/preview/mpegts/` |
| Monaco Editor | MIT | Copyright (c) 2016 - present Microsoft Corporation | `web/preview/monaco/` |
| Material Icon Theme | MIT | Copyright (c) 2025 Material Extensions | `assets/icons/material/` |
| Fluent System Icons | MIT | Copyright (c) 2020 Microsoft Corporation | `assets/fonts/` |
| WebView2Loader.dll (WebView2 SDK) | Microsoft WebView2 SDK license (redistributable with an application) | Copyright (c) Microsoft Corporation | `third_party/webview2/x64/` |

- **Apache-2.0** components: the full Apache License 2.0 text is reproduced in
  `web/preview/mpegts/LICENSE`; GPUI's license is in the `gpui` crate (`LICENSE-APACHE`).
- **MIT** components: the full license text ships next to each component
  (`web/preview/monaco/LICENSE`, `assets/icons/material/LICENSE`,
  `assets/fonts/LICENSE-FluentSystemIcons.txt`).
- **WebView2**: the preview and editor surfaces are rendered by the Microsoft Edge WebView2
  Runtime, which must be installed on the user's machine. `WebView2Loader.dll` is redistributed
  under the Microsoft WebView2 SDK license.
- Binary packages include the vendored license texts under `licenses/`, along with an
  inventory of Windows-target Cargo dependencies and their available upstream license and
  notice files under `licenses/cargo/`. `BUILD.txt` records the corresponding source commit.
  The WebView2 Runtime is a separately installed Windows component.

If you modify or redistribute these components, follow the terms of their own licenses.
