/* Bosun 预览窗格前端：工具栈是唯一布局。
 * 数据来源两套：WebView2 (chrome.webview) 或 ?mock=1 的假数据。
 * 所有状态都能通过 window.__bosunTest.getState() 读出来——它是 debug-pipe 探针的唯一断言依据。
 */
(function () {
  "use strict";

  const KIND_ORDER = ["image", "video", "text", "pdf", "office", "folder", "executable", "other"];
  const KIND_TITLE = {
    info: "文件信息", image: "图片", video: "视频", text: "文本", pdf: "PDF",
    office: "Office 文档", folder: "文件夹", executable: "程序", other: "其他"
  };
  const MIN_HEIGHT = 96;
  const DEFAULT_HEIGHT = { info: 240, image: 220, video: 220, text: 170, pdf: 220, office: 140, folder: 120, executable: 120, other: 120 };
  const INFO_ROW_LIMIT = 12;

  const state = {
    items: [],
    heights: {},      // kind -> px（会话级记忆）
    indexes: {},      // kind -> 当前第几项
    expanded: "",     // 展开的 kind；空串 = 无
    focused: "",      // 聚焦的 kind：←/→ 归它
    image: { rotation: 0, flipH: false, flipV: false, zoom: 1 }
  };

  /// 资源请求计数：我们自己"写 src"的次数（精确），外加浏览器资源条目数做交叉验证。
  const requests = { srcSets: 0, pdfSrcSets: 0, log: [] };
  /// 每个 kind 的媒体元素缓存：跨多次 render 复用同一个 DOM 节点，
  /// 这样即使外层容器重建，<embed>/<img>/<video> 还是原来那个，Chromium 不会重新拉文件。
  const media = {};

  function itemKey(item) { return String(item.path || item.name || ""); }

  /// 只在 URL 真的变了时才写 src（这是"不重复请求"的根本）。
  function assignSrc(node, url, kind) {
    if (!node || !url) { return false; }
    if (node.getAttribute("data-src") === url) { return false; }
    node.setAttribute("data-src", url);
    node.setAttribute("src", url);
    requests.srcSets += 1;
    if (kind === "pdf") { requests.pdfSrcSets += 1; }
    requests.log.push({ kind: kind, url: url });
    if (requests.log.length > 100) { requests.log.shift(); }
    return true;
  }

  function getRequestCount(filter) {
    const entries = performance.getEntriesByType("resource").filter(function (entry) {
      return entry.name.includes("/file/") || entry.name.indexOf(".pdf") >= 0;
    });
    return {
      srcSets: requests.srcSets,
      pdfSrcSets: requests.pdfSrcSets,
      browser: entries.length,
      browserPdf: entries.filter(function (entry) { return entry.name.indexOf(".pdf") >= 0; }).length,
      filtered: filter ? entries.filter(function (entry) { return entry.name.indexOf(filter) >= 0; }).length : entries.length,
      log: requests.log.slice(-10)
    };
  }

  function resetRequestCount() { requests.srcSets = 0; requests.pdfSrcSets = 0; requests.log = []; }

  const stack = document.getElementById("stack");

  function isMock() { return new URLSearchParams(location.search).get("mock") === "1"; }

  /// 资源基址。WebView2 宿主会注入 window.__bosunConfig.baseUrl（虚拟主机 https://bosun.local），
  /// 因为 WebView2 拒绝未注册的自定义 scheme，// 走 https 虚拟主机才是 secure context。
  /// 本地开发（?mock=1）时没有宿主，退成空串 = 相对当前页面，配合本地 http 静态服务即可。
  const CONFIG = window.__bosunConfig || {};
  const BASE = CONFIG.baseUrl || (isMock() ? "" : "https://bosun.local");

  function assetUrl(path) {
    const text = String(path || "");
    if (/^[a-z]+:\/\//i.test(text) || text.startsWith("data:")) { return text; }
    const suffix = "/file/" + encodeURIComponent(text);
    return BASE ? BASE + suffix : suffix;
  }

  function kindOf(item) {
    if (item.kind) { return item.kind; }
    const name = String(item.name || item.path || "");
    const dot = name.lastIndexOf(".");
    const ext = dot > 0 ? name.slice(dot + 1).toLowerCase() : "";
    if (["png", "jpg", "jpeg", "bmp", "gif", "webp", "svg", "avif"].includes(ext)) { return "image"; }
    if (["mp4", "mkv", "mov", "webm", "avi", "m4v"].includes(ext)) { return "video"; }
    if (["txt", "md", "json", "xml", "log", "csv", "ini", "yaml", "yml"].includes(ext)) { return "text"; }
    if (ext === "pdf") { return "pdf"; }
    if (["doc", "docx", "xls", "xlsx", "ppt", "pptx", "rtf", "odt"].includes(ext)) { return "office"; }
    if (["exe", "dll", "msi", "lnk", "bat", "ps1", "cmd"].includes(ext)) { return "executable"; }
    return "other";
  }

  function prettySize(bytes) {
    const value = Number(bytes) || 0;
    if (value < 1024) { return value + " 字节"; }
    const units = ["KB", "MB", "GB", "TB"];
    let scaled = value / 1024;
    let unit = 0;
    while (scaled >= 1024 && unit < units.length - 1) { scaled /= 1024; unit += 1; }
    return (scaled >= 100 ? scaled.toFixed(0) : scaled.toFixed(1)) + " " + units[unit];
  }

  function fileUrl(item) {
    // 宿主给的 src 优先（mock 的 data URI / 本地 http 也都走这里）；否则按 BASE 拼。
    if (item.src) { return item.src; }
    return assetUrl(item.path);
  }

  function groupItems() {
    const buckets = {};
    state.items.forEach(function (item) {
      const kind = kindOf(item);
      if (!buckets[kind]) { buckets[kind] = []; }
      buckets[kind].push(item);
    });
    Object.keys(buckets).forEach(function (kind) {
      buckets[kind].sort(function (a, b) { return String(a.name || "").localeCompare(String(b.name || "")); });
    });
    return buckets;
  }

  /// 当前的工具列表：第一段永远是 info（空选也显示），其余按固定顺序。
  function tools() {
    const buckets = groupItems();
    const total = state.items.length;
    const totalSize = state.items.reduce(function (sum, item) { return sum + (Number(item.size) || 0); }, 0);
    const kinds = Object.keys(buckets).filter(function (kind) { return buckets[kind].length > 0; });
    const distribution = KIND_ORDER.filter(function (k) { return kinds.includes(k); })
      .map(function (k) { return KIND_TITLE[k] + " × " + buckets[k].length; }).join(" · ");

    const list = [{
      kind: "info", count: total, index: 0,
      height: state.heights.info || DEFAULT_HEIGHT.info,
      expanded: state.expanded === "info",
      info: { total: total, size: totalSize, kindCount: kinds.length, distribution: distribution }
    }];
    KIND_ORDER.forEach(function (kind) {
      const items = buckets[kind];
      if (!items || items.length === 0) { return; }
      const index = Math.min(state.indexes[kind] || 0, items.length - 1);
      list.push({
        kind: kind, count: items.length, index: index,
        height: state.heights[kind] || DEFAULT_HEIGHT[kind] || 140,
        expanded: state.expanded === kind,
        items: items
      });
    });
    return list;
  }

  function clampHeight(kind, px) {
    const viewport = stack.clientHeight || window.innerHeight;
    const max = Math.max(MIN_HEIGHT, viewport - MIN_HEIGHT);
    return Math.max(MIN_HEIGHT, Math.min(max, Math.round(px)));
  }

  // ---- 渲染 ----

  function el(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) { node.className = cls; }
    if (text !== undefined) { node.textContent = text; }
    return node;
  }

  function renderImageBody(tool) {
    const wrap = el("div", "image-stage");
    const item = tool.items[tool.index];
    let img = media.image && media.image.node;
    if (!img) {
      img = el("img");
      media.image = { node: img, path: "" };
    }
    img.alt = item.name;
    const imageKey = itemKey(item);
    if (media.image.path !== imageKey) {
      media.image.path = imageKey;
      assignSrc(img, fileUrl(item), "image");
    }
    const rotation = state.image.rotation;
    const scaleX = state.image.flipH ? -1 : 1;
    const scaleY = state.image.flipV ? -1 : 1;
    img.style.transform = "rotate(" + rotation + "deg) scale(" + (scaleX * state.image.zoom) + ", " + (scaleY * state.image.zoom) + ")";
    wrap.appendChild(img);
    return wrap;
  }

  function renderVideoBody(tool) {
    const item = tool.items[tool.index];
    const wrap = el("div", "video-wrap");
    let video = media.video && media.video.node;
    if (!video) {
      video = el("video");
      video.controls = true;
      video.preload = "metadata";
      media.video = { node: video, path: "" };
    }
    const videoKey = itemKey(item);
    if (media.video.path !== videoKey) {
      media.video.path = videoKey;
      assignSrc(video, fileUrl(item), "video");
    }
    wrap.appendChild(video);
    const bar = el("div", "video-bar");
    bar.appendChild(el("span", "", item.name));
    wrap.appendChild(bar);
    return wrap;
  }

  function renderTextBody(tool) {
    const item = tool.items[tool.index];
    const wrap = el("div", "text-wrap");
    const lines = String(item.text || "").split("\n").slice(0, 10);
    lines.forEach(function (line, index) {
      const row = el("div");
      row.appendChild(el("span", "ln", String(index + 1)));
      row.appendChild(el("span", "code", line));
      wrap.appendChild(row);
    });
    return wrap;
  }

  /// PDF：复用同一个 <embed> 节点，只在当前文件真的换了的时候写 src。
  /// 为什么：每次 render 新建 embed / 重设 src，Chromium 会把整份 PDF 重新拉一遍
  /// （实测过选 3 个 pdf 被请求 60+ 次）。
  function renderPdfBody(tool) {
    const item = tool.items[tool.index];
    if (item.noEmbed) {
      return renderPlaceholder("PDF 由 Chromium 内置阅读器渲染（需要宿主提供资源地址）", "📕");
    }
    let embed = media.pdf && media.pdf.node;
    if (!embed) {
      embed = document.createElement("embed");
      embed.type = "application/pdf";
      media.pdf = { node: embed, path: "" };
    }
    const key = itemKey(item);
    if (media.pdf.path !== key) {
      media.pdf.path = key;
      assignSrc(embed, fileUrl(item), "pdf");
    }
    const wrap = el("div", "embed-wrap");
    wrap.appendChild(embed);
    return wrap;
  }

  function renderPlaceholder(text, glyph) {
    const wrap = el("div", "placeholder");
    wrap.appendChild(el("div", "big", glyph || "📄"));
    wrap.appendChild(el("div", "", text));
    return wrap;
  }

  function renderIconBody(tool) {
    const item = tool.items[tool.index];
    const wrap = el("div", "icon-wrap");
    wrap.appendChild(el("div", "glyph", tool.kind === "folder" ? "📁" : tool.kind === "executable" ? "⚙" : "📄"));
    wrap.appendChild(el("div", "", item.name));
    wrap.appendChild(el("div", "", prettySize(item.size) + " · " + KIND_TITLE[tool.kind]));
    return wrap;
  }

  function renderInfoBody(tool) {
    const wrap = el("div", "info-wrap");
    const info = tool.info || { total: 0, size: 0, kindCount: 0, distribution: "" };
    if (info.total === 0) {
      wrap.appendChild(el("div", "info-empty", "未选择文件"));
      return wrap;
    }
    wrap.appendChild(el("div", "info-summary", info.total + " 项 · " + prettySize(info.size) + " · " + info.kindCount + " 种类型"));
    wrap.appendChild(el("div", "info-dist", info.distribution || ""));
    const rows = el("div", "info-rows");
    const shown = Math.min(state.items.length, INFO_ROW_LIMIT);
    for (let i = 0; i < shown; i += 1) {
      const item = state.items[i];
      const row = el("div", "info-row");
      row.appendChild(el("span", "", kindOf(item) === "folder" ? "📁" : "📄"));
      row.appendChild(el("span", "name", item.name || item.path));
      row.appendChild(el("span", "size", kindOf(item) === "folder" ? "" : prettySize(item.size)));
      rows.appendChild(row);
    }
    wrap.appendChild(rows);
    if (state.items.length > INFO_ROW_LIMIT) {
      wrap.appendChild(el("div", "info-more", "还有 " + (state.items.length - INFO_ROW_LIMIT) + " 项"));
    }
    return wrap;
  }

  function bodyFor(tool) {
    if (tool.kind === "info") { return renderInfoBody(tool); }
    if (tool.kind === "image") { return renderImageBody(tool); }
    if (tool.kind === "video") { return renderVideoBody(tool); }
    if (tool.kind === "text") { return renderTextBody(tool); }
    if (tool.kind === "pdf") { return renderPdfBody(tool); }
    if (tool.kind === "office") { return renderPlaceholder("Office 预览暂用系统预览器", "📄"); }
    return renderIconBody(tool);
  }

  function makePager(tool) {
    const pager = el("div", "pager");
    if (tool.kind === "info" || tool.count <= 1) { return pager; }
    const prev = el("button", "", "‹");
    prev.disabled = tool.index <= 0;
    prev.addEventListener("click", function (event) { event.stopPropagation(); step(tool.kind, -1); });
    const label = el("span", "", pagerLabelText(tool.index, tool.count));
    const next = el("button", "", "›");
    next.disabled = tool.index >= tool.count - 1;
    next.addEventListener("click", function (event) { event.stopPropagation(); step(tool.kind, 1); });
    pager.appendChild(prev);
    pager.appendChild(label);
    pager.appendChild(next);
    return pager;
  }

  function makeImageControls() {
    const wrap = el("div", "pager");
    const buttons = [
      { label: "⟳", title: "旋转 90°", action: function () { transform("rotate"); } },
      { label: "⇋", title: "左右镜像", action: function () { transform("flipH"); } },
      { label: "⇅", title: "上下镜像", action: function () { transform("flipV"); } }
    ];
    buttons.forEach(function (spec) {
      const button = el("button", "", spec.label);
      button.title = spec.title;
      button.addEventListener("click", function (event) { event.stopPropagation(); spec.action(); });
      wrap.appendChild(button);
    });
    return wrap;
  }

  /// 窄宽度分档（按 tool-head 的可用宽度）：260 隐藏「· Chromium 阅读器」后缀，
  /// 220 把「‹ 1 / 3 ›」收成 1/3，180 只留展开按钮。类挂在 .stack 上，render 重建 head 也不用重打。
  function applyWidthClasses() {
    const width = stack.clientWidth || window.innerWidth;
    stack.classList.toggle("narrow-hint", width < 260);
    stack.classList.toggle("narrow-pager", width < 220);
    stack.classList.toggle("narrow-expand", width < 180);
    return width;
  }

  function pagerLabelText(index, count) {
    const width = stack.clientWidth || window.innerWidth;
    return width < 220 ? (index + 1) + "/" + count : (index + 1) + " / " + count;
  }

  function getLayout() {
    const width = stack.clientWidth || window.innerWidth;
    const head = document.querySelector(".tool .tool-head");
    const pager = head ? head.querySelector(".pager") : null;
    const pagerButtons = pager ? Array.from(pager.querySelectorAll("button")) : [];
    const hint = head ? head.querySelector(".tool-hint") : null;
    const expand = head ? head.querySelector(".icon-btn") : null;
    return {
      width: width,
      headHeight: head ? Math.round(head.getBoundingClientRect().height) : 0,
      headScrollHeight: head ? head.scrollHeight : 0,
      hintVisible: !!(hint && hint.offsetParent !== null && hint.getBoundingClientRect().width > 0),
      pagerVisible: !!(pager && pager.getBoundingClientRect().width > 0),
      pagerButtonsVisible: pagerButtons.filter(function (button) { return button.offsetParent !== null; }).length,
      expandVisible: !!(expand && expand.offsetParent !== null),
      horizontalScroll: document.documentElement.scrollWidth > document.documentElement.clientWidth,
      classes: stack.className
    };
  }

  function render() {
    applyWidthClasses();
    const list = tools();
    stack.innerHTML = "";
    list.forEach(function (tool, index) {
      const section = el("section", "tool");
      section.dataset.kind = tool.kind;
      if (state.focused === tool.kind) { section.classList.add("focused"); }
      if (state.expanded && state.expanded !== tool.kind) { section.classList.add("hidden"); }

      const head = el("div", "tool-head");
      head.appendChild(el("span", "tool-title", KIND_TITLE[tool.kind]));
      head.appendChild(el("span", "tool-count", tool.count + " 项"));
      if (tool.kind === "pdf") { head.appendChild(el("span", "tool-hint", "· Chromium 阅读器")); }
      head.appendChild(el("div", "spacer"));
      if (tool.kind === "image") { head.appendChild(makeImageControls()); }
      head.appendChild(makePager(tool));
      const expandBtn = el("button", "icon-btn", tool.expanded ? "⤡" : "⤢");
      expandBtn.title = tool.expanded ? "还原（Esc）" : "展开占满";
      expandBtn.addEventListener("click", function (event) { event.stopPropagation(); expandTool(tool.kind); });
      head.appendChild(expandBtn);
      section.appendChild(head);

      const body = el("div", "tool-body");
      const height = tool.expanded ? Math.max(MIN_HEIGHT, stack.clientHeight - 34) : tool.height;
      body.style.height = height + "px";
      body.appendChild(bodyFor(tool));
      section.appendChild(body);

      if (index < list.length - 1 && !state.expanded) {
        const splitter = el("div", "splitter");
        splitter.appendChild(el("div", "handle"));
        attachSplitter(splitter, tool.kind);
        section.appendChild(splitter);
      }

      section.addEventListener("mousedown", function () { focusTool(tool.kind); });
      stack.appendChild(section);
    });
  }

  function attachSplitter(splitter, kind) {
    splitter.addEventListener("mousedown", function (event) {
      event.preventDefault();
      event.stopPropagation();
      splitter.classList.add("dragging");
      const startY = event.clientY;
      const startHeight = state.heights[kind] || DEFAULT_HEIGHT[kind] || 140;
      function onMove(moveEvent) {
        const next = clampHeight(kind, startHeight + (moveEvent.clientY - startY));
        state.heights[kind] = next;
        render();
      }
      function onUp() {
        document.removeEventListener("mousemove", onMove);
        document.removeEventListener("mouseup", onUp);
        render();
      }
      document.addEventListener("mousemove", onMove);
      document.addEventListener("mouseup", onUp);
    });
  }

  // ---- 交互与 API ----

  function focusTool(kind) {
    state.focused = kind;
    render();
  }

  function step(kind, delta) {
    const list = tools();
    const tool = list.find(function (entry) { return entry.kind === kind; });
    if (!tool || tool.kind === "info" || tool.count <= 1) { return false; }
    const current = tool.index;
    const next = Math.max(0, Math.min(tool.count - 1, current + Math.sign(delta)));
    if (next === current) { return false; }
    state.indexes[kind] = next;
    state.focused = kind;
    render();
    return true;
  }

  function resizeTool(kind, px) {
    if (kind === "info" && state.expanded) { return state.heights.info; }
    const next = clampHeight(kind, Number(px));
    state.heights[kind] = next;
    render();
    return next;
  }

  function expandTool(kind) {
    state.expanded = state.expanded === kind ? "" : kind;
    state.focused = kind;
    render();
    return state.expanded;
  }

  function transform(action) {
    if (action === "rotate") { state.image.rotation = (state.image.rotation + 90) % 360; }
    else if (action === "flipH") { state.image.flipH = !state.image.flipH; }
    else if (action === "flipV") { state.image.flipV = !state.image.flipV; }
    else if (action === "zoomIn") { state.image.zoom = Math.min(4, state.image.zoom * 1.25); }
    else if (action === "zoomOut") { state.image.zoom = Math.max(0.25, state.image.zoom / 1.25); }
    else { state.image.rotation = 0; state.image.flipH = false; state.image.flipV = false; state.image.zoom = 1; }
    render();
    return Object.assign({}, state.image);
  }

  function setSelection(items) {
    const next = Array.isArray(items) ? items.slice() : [];
    // 相同集合（逐项 path/name/size 一致）直接返回：不重建 DOM、不重设任何 src。
    const same = next.length === state.items.length && next.every(function (item, index) {
      const old = state.items[index];
      return old && itemKey(old) === itemKey(item) && old.size === item.size;
    });
    if (same) { return state.items.length; }
    state.items = next;
    state.indexes = {};
    if (state.expanded && !tools().some(function (tool) { return tool.kind === state.expanded; })) {
      state.expanded = "";
    }
    render();
    return state.items.length;
  }

  function getState() {
    const list = tools();
    const info = list[0].info || { total: 0, size: 0, kindCount: 0 };
    return {
      tools: list.map(function (tool) {
        return { kind: tool.kind, count: tool.count, index: tool.index, height: tool.height, expanded: tool.expanded };
      }),
      info: { total: info.total, size: info.size, kindCount: info.kindCount },
      focused: state.focused,
      expandedKind: state.expanded,
      image: Object.assign({}, state.image),
      total: state.items.length
    };
  }

  document.addEventListener("keydown", function (event) {
    if (event.key === "Escape" && state.expanded) { expandTool(state.expanded); event.preventDefault(); return; }
    if ((event.key === "ArrowLeft" || event.key === "ArrowRight") && state.focused) {
      const handled = step(state.focused, event.key === "ArrowRight" ? 1 : -1);
      if (handled) { event.preventDefault(); }
    }
  });

  window.__bosunTest = { getState: getState, step: step, resizeTool: resizeTool, expandTool: expandTool,
                         transform: transform, setSelection: setSelection,
                         getRequestCount: getRequestCount, resetRequestCount: resetRequestCount,
                         getLayout: getLayout };

  window.addEventListener("resize", function () { render(); });

  /// 窗格宽度变化（不是窗口 resize）也要重排：宿主把 WebView2 拉窄时 window.resize 不一定发。
  if (typeof ResizeObserver !== "undefined") {
    new ResizeObserver(function () { applyWidthClasses(); render(); }).observe(stack);
  }

  // ---- 宿主接线：WebView2 优先，其次 ?mock=1，最后空状态 ----
  function boot() {
    const host = window.chrome && window.chrome.webview;
    if (host) {
      host.addEventListener("message", function (event) {
        const data = event.data || {};
        if (data.type === "selection") { setSelection(data.items || []); }
      });
      host.postMessage({ type: "ready" });
    }
    // 只有 **非宿主**（mock / 直接打开页面）才用假数据初始化。
    // 宿主模式绝不能在这里 setSelection([])：宿主可能在脚本执行时就已经把 selection 消息排队并送达，
    // 这一行会把刚渲染好的选择集清空（页面显示 0 项，但 /file/ 请求已经发出去了）。
    if (!host) {
      const mock = isMock() ? window.BOSUN_MOCK : null;
      setSelection(mock ? mock.items : []);
    }
  }

  boot();
})();
