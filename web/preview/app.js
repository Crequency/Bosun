/* Bosun 预览窗格前端：工具栈是唯一布局。
 * 数据来源两套：WebView2 (chrome.webview) 或 ?mock=1 的假数据。
 * 所有状态都能通过 window.__bosunTest.getState() 读出来——它是 debug-pipe 探针的唯一断言依据。
 */
(function () {
  "use strict";

  const KIND_ORDER = ["image", "video", "audio", "text", "pdf", "office", "folder", "executable", "other"];
  const KIND_TITLE = {
    info: "文件信息", image: "图片", video: "视频", audio: "音频", text: "文本", pdf: "PDF",
    office: "Office 文档", folder: "文件夹", executable: "程序", other: "其他"
  };
  const MIN_HEIGHT = 96;
  const DEFAULT_HEIGHT = { info: 240, image: 220, video: 220, audio: 96, text: 170, pdf: 220, office: 140, folder: 120, executable: 120, other: 120 };
  const INFO_ROW_LIMIT = 40;
  const TEXT_BYTES = 128 * 1024;
  const TEXT_LINES = 2048;

  const state = {
    items: [],
    heights: {},      // kind -> px（会话级记忆）
    indexes: {},      // kind -> 当前第几项
    expanded: "",     // 展开的 kind；空串 = 无
    focused: "",      // 聚焦的 kind：←/→ 归它
    collapsed: new Set(),
    wrapText: true,
    revision: 0,
    image: { rotation: 0, flipH: false, flipV: false, zoom: 1, x: 0, y: 0 },
    /// PDF：fullscreen 是"预览窗格内覆盖层"，不是浏览器全屏；embed 只在打开时才创建。
    pdf: { fullscreen: false, pages: 0 }
  };

  /// 资源请求计数：我们自己"写 src"的次数（精确），外加浏览器资源条目数做交叉验证。
  const requests = { srcSets: 0, pdfSrcSets: 0, log: [] };
  /// 每个 kind 的媒体元素缓存：跨多次 render 复用同一个 DOM 节点，
  /// 这样即使外层容器重建，<embed>/<img>/<video> 还是原来那个，Chromium 不会重新拉文件。
  const media = {};
  const nodes = Object.create(null);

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

  const fileVersions = new Map();
  function contentVersion(item) { return fileVersions.get(item.path) || 0; }
  function contentKey(item) { return itemKey(item) + "#" + contentVersion(item); }

  /// PDF 封面图与页数端点（宿主提供；mock 下走本地占位）。
  function coverUrl(item) {
    if (item.coverSrc) { return item.coverSrc; }
    const path = String(item.path || "");
    const suffix = "/pdfthumb/" + encodeURIComponent(path) + "?page=0&w=360&v=" + contentVersion(item);
    return BASE ? BASE + suffix : suffix;
  }

  function infoUrl(item) {
    const path = String(item.path || "");
    const suffix = "/pdfinfo/" + encodeURIComponent(path) + "?v=" + contentVersion(item);
    return BASE ? BASE + suffix : suffix;
  }

  function fileUrl(item) {
    // 宿主给的 src 优先（mock 的 data URI / 本地 http 也都走这里）；否则按 BASE 拼。
    if (item.src) { return item.src; }
    const url = assetUrl(item.path);
    const version = contentVersion(item);
    return version ? url + "?v=" + version : url;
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
    const summary = state.items[0];
    if (summary?.archiveSummary) {
      return [{ kind: "info", count: summary.selectionTotal, index: 0, height: state.heights.info || 128,
        expanded: state.expanded === "info", info: { total: summary.selectionTotal, size: summary.selectionBytes,
          folders: summary.folders, archiveSummary: true } }];
    }
    const buckets = groupItems();
    const total = state.items[0]?.selectionTotal || state.items.length;
    const totalSize = state.items[0]?.selectionBytes ?? state.items.reduce(function (sum, item) { return sum + (Number(item.size) || 0); }, 0);
    const kinds = Object.keys(buckets).filter(function (kind) { return buckets[kind].length > 0; });
    const distribution = KIND_ORDER.filter(function (k) { return kinds.includes(k); })
      .map(function (k) { return KIND_TITLE[k] + " × " + buckets[k].length; }).join(" · ");

    const list = [{
      kind: "info", count: total, index: 0,
      height: state.heights.info || (total === 1 ? 158 : Math.min(228, 82 + total * 16)),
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

  const controls = {
    previous: ["上一项", "M13 4l-6 6 6 6"],
    next: ["下一项", "M7 4l6 6-6 6"],
    close: ["关闭", "M4 4l12 12M16 4L4 16"],
    collapse: ["收起", "M4 8h4V4m8 8h-4v4M8 8L3 3m9 9 5 5"],
    view: ["在内容区查看", "M2 10q8-11 16 0-8 11-16 0zM13 10a3 3 0 1 0-6 0 3 3 0 1 0 6 0z"],
    expand: ["展开", "M3 8V3h5m9 9v5h-5M3 3l6 6m2 2 6 6"],
    rotate: ["旋转 90°", "M16 7a7 7 0 1 0 .5 5M16 2v5h-5"],
    flipH: ["左右镜像", "M10 2v16M7 5l-5 10h5zM13 5l5 10h-5z"],
    flipV: ["上下镜像", "M2 10h16M5 7l10-5v5zM5 13l10 5v-5z"]
  };

  function iconButton(cls, name) {
    const [label, d] = controls[name];
    const button = el("button", cls);
    button.title = label;
    button.setAttribute("aria-label", label);
    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("viewBox", "0 0 20 20");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", d);
    path.setAttribute("stroke", "currentColor");
    path.setAttribute("stroke-width", "1.6");
    path.setAttribute("stroke-linecap", "round");
    path.setAttribute("stroke-linejoin", "round");
    path.setAttribute("fill", "none");
    svg.appendChild(path);
    button.appendChild(svg);
    return button;
  }

  function el(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) { node.className = cls; }
    if (text !== undefined) { node.textContent = text; }
    return node;
  }

  function applyImageTransform() {
    const img = media.image && media.image.node;
    if (!img) { return; }
    const rotation = state.image.rotation;
    const x = state.image.flipH ? -state.image.zoom : state.image.zoom;
    const y = state.image.flipV ? -state.image.zoom : state.image.zoom;
    const stage = img.parentElement;
    if (stage?.isConnected) {
      const rotated = rotation % 180 !== 0;
      const limitX = Math.max(0, ((rotated ? img.offsetHeight : img.offsetWidth) * state.image.zoom - stage.clientWidth) / 2);
      const limitY = Math.max(0, ((rotated ? img.offsetWidth : img.offsetHeight) * state.image.zoom - stage.clientHeight) / 2);
      state.image.x = Math.max(-limitX, Math.min(limitX, state.image.x));
      state.image.y = Math.max(-limitY, Math.min(limitY, state.image.y));
      img.classList.toggle("pannable", limitX > 0 || limitY > 0);
    }
    img.style.transform = `translate(${state.image.x}px, ${state.image.y}px) rotate(${rotation}deg) scale(${x}, ${y})`;
    const level = stack.querySelector(".image-zoom-level");
    if (level) { level.textContent = Math.round(state.image.zoom * 100) + "%"; }
  }

  function syncEscape() {
    const host = window.chrome && window.chrome.webview;
    if (host) { host.postMessage({ type: "previewEsc", local: !!state.expanded || state.pdf.fullscreen }); }
  }

  function postAction(command, item) {
    const host = window.chrome && window.chrome.webview;
    if (host && item && item.path) {
      host.postMessage({ type: "webCommand", command: command, paths: [item.path] });
    }
  }

  function renderImageBody(tool) {
    const wrap = el("div", "image-stage");
    const item = tool.items[tool.index];
    let img = media.image && media.image.node;
    if (!img) {
      img = el("img");
      img.draggable = false;
      img.addEventListener("load", () => {
        img.classList.remove("loading", "load-failed");
        applyImageTransform();
      });
      img.addEventListener("error", () => {
        img.classList.remove("loading");
        img.classList.add("load-failed");
      });
      let drag;
      img.addEventListener("pointerdown", event => {
        if (event.button !== 0 || !img.classList.contains("pannable")) return;
        img.setPointerCapture(event.pointerId);
        drag = { x: event.clientX - state.image.x, y: event.clientY - state.image.y };
        img.classList.add("panning");
      });
      img.addEventListener("pointermove", event => {
        if (!drag || !img.hasPointerCapture(event.pointerId)) return;
        state.image.x = event.clientX - drag.x;
        state.image.y = event.clientY - drag.y;
        applyImageTransform();
      });
      img.addEventListener("lostpointercapture", () => { drag = null; img.classList.remove("panning"); });
      img.addEventListener("dblclick", () => transform("reset"));
      const observer = new ResizeObserver(applyImageTransform);
      observer.observe(img);
      media.image = { node: img, path: "", dispose() { observer.disconnect(); img.removeAttribute("src"); } };
    }
    img.alt = item.name;
    const imageKey = contentKey(item);
    if (media.image.path !== imageKey) {
      media.image.path = imageKey;
      transform("reset");
      img.classList.remove("load-failed");
      img.classList.add("loading");
      assignSrc(img, fileUrl(item), "image");
    }
    wrap.appendChild(img);
    wrap.appendChild(el("div", "image-error", item.archiveMember ? "无法预览图片，请解压后查看" : "无法预览图片，可用默认程序打开"));
    wrap.appendChild(el("div", "image-loading", "正在读取图片…"));
    applyImageTransform();
    return wrap;
  }

  function renderPlaybackBody(tool) {
    const item = tool.items[tool.index];
    const kind = tool.kind;
    const wrap = el("div", kind + "-wrap");
    let preview = media[kind];
    if (!preview) {
      const node = el(kind);
      node.controls = true;
      node.preload = "metadata";
      preview = media[kind] = { node, path: "" };
    }
    const bar = el("div", "video-bar", item.name);
    const key = contentKey(item);
    if (preview.path !== key) {
      preview.dispose?.();
      preview.path = key;
      preview.node.style.removeProperty("--preview-scale");
      requests.srcSets += 1;
      preview.failed = false;
      bar.textContent = "正在读取媒体信息…";
      preview.node.onloadedmetadata = () => {
        if (preview.path === key && !preview.failed) preview.bar.textContent = item.name;
      };
      preview.dispose = BosunMedia.attach(preview.node, fileUrl(item), item.name, () => {
        preview.failed = true;
        if (preview.bar) preview.bar.textContent = item.archiveMember ? "无法播放此编码，请解压后查看" : "无法播放此编码，可用默认程序打开";
      });
    }
    preview.bar = bar;
    if (preview.failed) bar.textContent = item.archiveMember ? "无法播放此编码，请解压后查看" : "无法播放此编码，可用默认程序打开";
    const viewport = el("div", "playback-viewport");
    viewport.append(preview.node);
    wrap.append(viewport, bar);
    return wrap;
  }

  // 限量读取文件开头。切换文件时取消旧请求，避免快速浏览堆积读盘。
  let textRequest;
  function renderTextBody(tool) {
    const item = tool.items[tool.index];
    const wrap = el("div", "text-wrap");
    const show = function (text) {
      wrap.replaceChildren();
      if (!text) { wrap.textContent = "空文件"; return; }
      const lines = text.split(/\r?\n/);
      lines.slice(0, TEXT_LINES).forEach(function (line, index) {
        const row = el("div");
        row.appendChild(el("span", "ln", String(index + 1)));
        row.appendChild(el("span", "code", line));
        wrap.appendChild(row);
      });
      if (item.size > TEXT_BYTES || lines.length > TEXT_LINES) {
        wrap.appendChild(el("div", "text-limit", "已截取文件开头，打开文件可查看全文"));
      }
    };
    wrap.classList.toggle("wrap-lines", state.wrapText);
    if (item.text !== undefined || item.size === 0) {
      show(item.text || "");
      return wrap;
    }
    const request = new AbortController();
    textRequest = request;
    wrap.textContent = "正在读取…";
    fetch(fileUrl(item), { headers: { Range: "bytes=0-" + (TEXT_BYTES - 1) }, signal: request.signal })
      .then(function (response) {
        if (!response.ok || (response.status !== 206 && item.size > TEXT_BYTES)) {
          request.abort();
          throw new Error("读取失败");
        }
        return response.arrayBuffer();
      })
      .then(function (data) {
        const bytes = new Uint8Array(data);
        const encoding = bytes[0] === 255 && bytes[1] === 254 ? "utf-16le"
          : bytes[0] === 254 && bytes[1] === 255 ? "utf-16be" : "utf-8";
        const options = { stream: item.size > bytes.length };
        try {
          show(new TextDecoder(encoding, { fatal: encoding === "utf-8" }).decode(bytes, options));
        } catch {
          show(new TextDecoder("gb18030").decode(bytes, options));
        }
      })
      .catch(function (error) {
        if (error.name !== "AbortError") { wrap.textContent = "无法读取文本预览"; }
      });
    return wrap;
  }

  /// PDF 封面入口直接打开中央预览页签。
  /// <embed> 默认**不创建**（省内存，也避免没点开就拉整份 PDF）。
  function buildPdfCard(node, tool) {
    const item = tool.items[tool.index];
    const card = el("button", "pdf-card");
    card.type = "button";
    const cover = el("img", "pdf-cover");
    cover.alt = item.name || "";
    cover.addEventListener("load", function () {
      cover.classList.remove("placeholder-cover");
      state.pdf.coverState = "ok";
      card.querySelector(".pdf-hint").textContent = node.pdf?.item.archiveMember ? "在预览窗格中阅读" : "在内容区查看";
    });
    cover.addEventListener("error", function () {
      cover.classList.add("placeholder-cover");
      state.pdf.coverState = "failed";
      card.querySelector(".pdf-hint").textContent = "封面加载失败，点击尝试阅读";
    });
    card.appendChild(cover);

    const meta = el("div", "pdf-meta");
    const name = el("div", "name", item.name || "");
    const sub = el("div", "sub", prettySize(item.size) + (item.pages ? " · " + item.pages + " 页" : ""));
    meta.appendChild(name);
    meta.appendChild(sub);
    card.appendChild(meta);
    card.appendChild(el("div", "pdf-hint", "在内容区查看"));

    card.addEventListener("click", () => {
      if (node.pdf?.item.archiveMember) openPdfFullscreen();
      else postAction("view", node.pdf?.item);
    });
    node.body.appendChild(card);

    // 覆盖层：结构先建好，<embed> 等打开时才塞进去。
    const overlay = el("div", "pdf-fs");
    const bar = el("div", "pdf-fs-bar");
    const barName = el("span", "name", item.name || "");
    const pager = el("div", "pager");
    const prev = iconButton("", "previous");
    const label = el("span", "", "");
    const next = iconButton("", "next");
    prev.addEventListener("click", function (event) { event.stopPropagation(); step("pdf", -1); });
    next.addEventListener("click", function (event) { event.stopPropagation(); step("pdf", 1); });
    pager.appendChild(prev);
    pager.appendChild(label);
    pager.appendChild(next);
    const closeBtn = iconButton("icon-btn", "close");
    closeBtn.title = "关闭全屏预览（Esc）";
    closeBtn.addEventListener("click", function (event) { event.stopPropagation(); closePdfFullscreen(); });
    bar.appendChild(barName);
    bar.appendChild(pager);
    bar.appendChild(closeBtn);
    const fsBody = el("div", "pdf-fs-body");
    overlay.appendChild(bar);
    overlay.appendChild(fsBody);
    node.body.appendChild(overlay);

    node.pdf = { card: card, cover: cover, name: name, sub: sub, overlay: overlay,
                 barName: barName, pagerLabel: label, prev: prev, next: next,
                 fsBody: fsBody, embed: null, path: "" };
    updatePdfCard(node, tool);
    return card;
  }

  /// 更新封面卡片（只在当前文件变化时换 src / 文本）。
  function updatePdfCard(node, tool) {
    const item = tool.items[tool.index];
    const pdf = node.pdf;
    if (!pdf) { return; }
    const key = contentKey(item);
    pdf.item = item;
    if (pdf.path !== key) {
      pdf.card.querySelector(".pdf-hint").textContent = "正在读取 PDF…";
      pdf.path = key;
      pdf.cover.style.removeProperty("--preview-scale");
      state.pdf.coverState = "loading";
      pdf.cover.classList.remove("placeholder-cover");
      assignSrc(pdf.cover, coverUrl(item), "pdf-cover");
      pdf.metadataRequest?.abort();
      state.pdf.pages = 0;
      if (BASE && !item.pages) {
        const metadata = new AbortController();
        pdf.metadataRequest = metadata;
        fetch(infoUrl(item), { signal: metadata.signal }).then(response => response.ok ? response.json() : null)
          .then(info => {
            if (info && pdf.path === key && !metadata.signal.aborted) {
              state.pdf.pages = Number(info.pages || info.pageCount) || 0;
              updatePdfCard(node, tool);
            }
          }).catch(() => {});
      }
      if (pdf.embed) { assignSrc(pdf.embed, fileUrl(item), "pdf"); }
      pdf.name.textContent = item.name || "";
      pdf.barName.textContent = item.name || "";
    }
    const pages = item.pages ? String(item.pages) + " 页" : (state.pdf.pages > 0 ? state.pdf.pages + " 页" : "");
    const sub = prettySize(item.size) + (pages ? " · " + pages : "");
    if (pdf.sub.textContent !== sub) { pdf.sub.textContent = sub; }
    pdf.pagerLabel.textContent = (tool.index + 1) + " / " + tool.count;
    pdf.prev.disabled = tool.index <= 0;
    pdf.next.disabled = tool.index >= tool.count - 1;
  }

  /// 打开"窗格内全屏"：这时才创建 <embed> 交给 Chromium 阅读器。
  function openPdfFullscreen() {
    const node = nodes.pdf;
    if (!node || !node.pdf) { return false; }
    const tool = tools().find(function (entry) { return entry.kind === "pdf"; });
    if (!tool) { return false; }
    const item = tool.items[tool.index];
    const pdf = node.pdf;
    if (!pdf.embed) {
      pdf.embed = document.createElement("embed");
      pdf.embed.type = "application/pdf";
      pdf.fsBody.appendChild(pdf.embed);
    }
    assignSrc(pdf.embed, fileUrl(item), "pdf");
    pdf.overlay.classList.add("open");
    state.pdf.fullscreen = true;
    syncEscape();
    return true;
  }

  /// 关闭并**销毁** embed（释放 Chromium 阅读器占的内存）。
  function closePdfFullscreen() {
    const node = nodes.pdf;
    const wasOpen = state.pdf.fullscreen;
    state.pdf.fullscreen = false;
    if (wasOpen) { syncEscape(); }
    if (!node || !node.pdf) { return false; }
    const pdf = node.pdf;
    pdf.overlay.classList.remove("open");
    if (pdf.embed) {
      pdf.embed.removeAttribute("src");
      if (pdf.embed.parentNode) { pdf.embed.parentNode.removeChild(pdf.embed); }
      pdf.embed = null;
    }
    return true;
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
    if (info.archiveSummary) {
      wrap.appendChild(el("div", "info-summary", `包内已选 ${info.total} 项`));
      wrap.appendChild(el("div", "info-dist", `文件 ${info.total - info.folders} 个 · 文件夹 ${info.folders} 个`));
      wrap.appendChild(el("div", "info-dist", `文件大小 ${prettySize(info.size)}（不含文件夹内容）`));
      return wrap;
    }
    if (info.total === 0) {
      wrap.appendChild(el("div", "info-empty-title", "选择文件以查看预览"));
      wrap.appendChild(el("p", "info-empty", "图片、视频、文本和 PDF 会在这里显示。"));
      return wrap;
    }
    if (info.total === 1) {
      const item = state.items[0];
      wrap.appendChild(el("div", "info-filename", item.name || item.path));
      const meta = el("dl", "info-meta");
      [
        ["类型", KIND_TITLE[kindOf(item)]],
        ["大小", kindOf(item) === "folder" ? "—" : prettySize(item.size)],
        ["修改时间", item.modified || "—"],
        item.archiveMember ? ["包内路径", item.archiveMember] : ["路径", item.path]
      ].forEach(function ([label, value]) {
        meta.appendChild(el("dt", "", label));
        meta.appendChild(el("dd", "", value));
      });
      wrap.appendChild(meta);
      return wrap;
    }
    const partial = info.total > state.items.length;
    const size = partial && state.items[0].selectionBytes == null ? "" : " · " + prettySize(info.size);
    wrap.appendChild(el("div", "info-summary", info.total + " 项" + size));
    if (info.distribution) {
      const scope = partial ? `预览其中 ${state.items.length} 项：` : "";
      wrap.appendChild(el("div", "info-dist", scope + info.distribution));
    }
    const rows = el("div", "info-rows");
    const shown = Math.min(state.items.length, INFO_ROW_LIMIT);
    for (let i = 0; i < shown; i += 1) {
      const item = state.items[i];
      const row = el("div", "info-row");
      row.appendChild(el("span", "", kindOf(item) === "folder" ? "📁" : "📄"));
      const name = el("span", "name", item.name || item.path);
      name.title = item.path;
      row.appendChild(name);
      row.appendChild(el("span", "size", kindOf(item) === "folder" ? "" : prettySize(item.size)));
      rows.appendChild(row);
    }
    wrap.appendChild(rows);
    if (info.total > INFO_ROW_LIMIT) {
      wrap.appendChild(el("div", "info-more", "还有 " + (info.total - INFO_ROW_LIMIT) + " 项"));
    }
    return wrap;
  }

  function bodyFor(tool) {
    if (tool.kind === "info") { return renderInfoBody(tool); }
    if (tool.kind === "image") { return renderImageBody(tool); }
    if (tool.kind === "video" || tool.kind === "audio") { return renderPlaybackBody(tool); }
    if (tool.kind === "text") { return renderTextBody(tool); }
    if (tool.kind === "office") { return renderPlaceholder("Office 预览暂用系统预览器", "📄"); }
    return renderIconBody(tool);
  }

  function makePager(tool) {
    const pager = el("div", "pager");
    if (tool.kind === "info" || tool.count <= 1) { return pager; }
    const prev = iconButton("", "previous");
    prev.disabled = tool.index <= 0;
    prev.addEventListener("click", function (event) { event.stopPropagation(); step(tool.kind, -1); });
    const label = el("span", "", pagerLabelText(tool.index, tool.count));
    const next = iconButton("", "next");
    next.disabled = tool.index >= tool.count - 1;
    next.addEventListener("click", function (event) { event.stopPropagation(); step(tool.kind, 1); });
    pager.appendChild(prev);
    pager.appendChild(label);
    pager.appendChild(next);
    return pager;
  }

  function textButton(label, title, action) {
    const button = el("button", "preview-action", label);
    button.type = "button";
    button.title = title;
    button.setAttribute("aria-label", title);
    button.addEventListener("click", action);
    return button;
  }

  function makeImageControls() {
    const controls = el("div", "media-controls");
    controls.appendChild(textButton("−", "缩小图片", function () { transform("zoomOut"); }));
    const level = textButton(Math.round(state.image.zoom * 100) + "%", "重置图片", function () { transform("reset"); });
    level.classList.add("image-zoom-level");
    controls.appendChild(level);
    controls.appendChild(textButton("+", "放大图片", function () { transform("zoomIn"); }));
    ["rotate", "flipH", "flipV"].forEach(function (action) {
      const button = iconButton("icon-btn", action);
      button.addEventListener("click", function () { transform(action); });
      controls.appendChild(button);
    });
    return controls;
  }

  function makeToolActions(tool) {
    const item = tool.kind === "info" && tool.count === 1 ? state.items[0] : tool.items && tool.items[tool.index];
    if (!item) { return null; }
    const actions = el("div", "tool-actions");
    if (tool.kind === "image") { actions.appendChild(makeImageControls()); }
    if (tool.kind === "text") {
      const wrap = textButton("换行", "切换文本自动换行", function () {
        state.wrapText = !state.wrapText;
        wrap.setAttribute("aria-pressed", String(state.wrapText));
        nodes.text.body.querySelector(".text-wrap")?.classList.toggle("wrap-lines", state.wrapText);
      });
      wrap.setAttribute("aria-pressed", String(state.wrapText));
      actions.appendChild(wrap);
    }
    if (item.archiveMember) return actions.childElementCount ? actions : null;
    const file = el("div", "file-actions");
    file.appendChild(textButton("打开", "用默认程序打开", function () { postAction("open", item); }));
    file.appendChild(textButton("定位", "在资源管理器中定位", function () { postAction("reveal", item); }));
    file.appendChild(textButton("复制路径", "复制此项目的路径", function () { postAction("copyPath", item); }));
    actions.appendChild(file);
    return actions;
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

  function makeSection(kind) {
    const section = el("section", "tool");
    section.dataset.kind = kind;
    const head = el("div", "tool-head");
    const body = el("div", "tool-body");
    const splitter = el("div", "splitter");
    splitter.appendChild(el("div", "handle"));
    const node = { section, head, body, splitter, headerKey: "", bodyKey: "", actions: null };
    attachSplitter(splitter, kind, body);
    body.addEventListener("wheel", (event) => {
      if (!event.ctrlKey || !event.deltaY) return;
      if (kind === "image") {
        event.preventDefault();
        transform(event.deltaY < 0 ? "zoomIn" : "zoomOut");
        return;
      }
      const visual = kind === "pdf" ? node.pdf?.cover : media[kind]?.node;
      if (!visual || !["pdf", "video", "audio"].includes(kind)) return;
      event.preventDefault();
      const current = Number(visual.style.getPropertyValue("--preview-scale")) || 1;
      const zoom = Math.min(4, Math.max(0.25, current * (event.deltaY < 0 ? 1.15 : 1 / 1.15)));
      visual.style.setProperty("--preview-scale", zoom);
    }, { passive: false });
    section.append(head, body, splitter);
    section.addEventListener("focusin", function () { focusTool(kind); });
    section.addEventListener("pointerdown", function () { focusTool(kind); });
    return node;
  }

  function renderHeader(node, tool) {
    const collapsed = state.collapsed.has(tool.kind);
    const disclosure = iconButton("icon-btn disclosure", collapsed ? "next" : "previous");
    disclosure.title = collapsed ? "展开" : "折叠";
    disclosure.setAttribute("aria-label", disclosure.title + KIND_TITLE[tool.kind]);
    disclosure.setAttribute("aria-expanded", String(!collapsed));
    disclosure.addEventListener("click", function () {
      toggleCollapsed(tool.kind);
      nodes[tool.kind].head.querySelector(".disclosure")?.focus();
    });
    const item = tool.kind === "info" && tool.count === 1 ? state.items[0] : tool.items?.[tool.index];
    const view = item && item.path && !item.archiveMember ? iconButton("icon-btn", "view") : null;
    if (view) view.addEventListener("click", () => {
      const current = tools().find((entry) => entry.kind === tool.kind);
      postAction("view", current?.kind === "info" ? state.items[0] : current?.items?.[current.index]);
    });
    node.head.replaceChildren(disclosure, el("span", "tool-title", KIND_TITLE[tool.kind]),
      el("span", "tool-count", tool.count + " 项"), el("div", "spacer"), makePager(tool));
    if (view) node.head.append(view);
  }

  let geometryTools = [];
  function render() {
    const width = applyWidthClasses();
    const list = tools();
    geometryTools = list;
    const kinds = new Set(list.map(tool => tool.kind));
    Object.keys(nodes).forEach(function (kind) {
      if (kinds.has(kind)) { return; }
      media[kind]?.dispose?.();
      if (kind === "pdf") { closePdfFullscreen(); nodes.pdf.pdf?.metadataRequest?.abort(); }
      if (kind === "text" && textRequest) { textRequest.abort(); textRequest = null; }
      nodes[kind].section.remove();
      delete nodes[kind];
      delete media[kind];
    });
    list.forEach(function (tool, index) {
      const node = nodes[tool.kind] || (nodes[tool.kind] = makeSection(tool.kind));
      const collapsed = state.collapsed.has(tool.kind);
      const hidden = !!state.expanded && !tool.expanded;
      node.section.classList.toggle("hidden", hidden);
      node.section.classList.toggle("focused", state.focused === tool.kind);
      node.section.classList.toggle("collapsed", collapsed);
      const headerKey = [collapsed, tool.count, tool.index, tool.expanded, width < 220, !!state.items[0]?.archiveMember].join(":");
      if (node.headerKey !== headerKey) {
        node.headerKey = headerKey;
        renderHeader(node, tool);
      }
      const item = tool.items && tool.items[tool.index];
      const key = item ? JSON.stringify([contentKey(item), item.size, item.modified, item.text]) : String(state.revision);
      if (!collapsed && !hidden && node.bodyKey !== key) {
        if (tool.kind === "pdf") {
          if (!node.pdf) { buildPdfCard(node, tool); }
          else { updatePdfCard(node, tool); }
        } else {
          if (tool.kind === "text" && textRequest) { textRequest.abort(); textRequest = null; }
          node.body.replaceChildren(bodyFor(tool));
        }
        node.actions?.remove();
        node.actions = makeToolActions(tool);
        if (node.actions) { node.section.insertBefore(node.actions, node.splitter); }
        node.bodyKey = key;
      } else if (tool.kind === "pdf" && node.pdf && !hidden && !collapsed) {
        updatePdfCard(node, tool);
      }
      if ((hidden || collapsed) && (tool.kind === "video" || tool.kind === "audio")) { media[tool.kind]?.node.pause(); }
      const slot = stack.children[index] || null;
      if (slot !== node.section) { stack.insertBefore(node.section, slot); }
    });
    updateGeometry();
  }

  function updateGeometry() {
    const list = geometryTools;
    // 窗口与工具高度变化时只改布局；保持媒体、选择区和滚动位置。
    list.forEach(function (tool, index) {
      const node = nodes[tool.kind];
      if (!node) { return; }
      const h = tool.expanded ? Math.max(MIN_HEIGHT, stack.clientHeight - 86) : clampHeight(tool.kind, state.heights[tool.kind] || tool.height);
      node.body.style.height = h + "px";
      node.splitter.hidden = index === list.length - 1 || !!state.expanded || state.collapsed.has(tool.kind);
      node.splitter.setAttribute("aria-valuenow", String(h));
    });
  }

  function attachSplitter(splitter, kind, body) {
    splitter.tabIndex = 0;
    splitter.setAttribute("role", "separator");
    splitter.setAttribute("aria-orientation", "horizontal");
    splitter.setAttribute("aria-label", "调整" + KIND_TITLE[kind] + "高度");
    let drag = null;
    splitter.addEventListener("pointerdown", function (event) {
      if (event.button !== 0) { return; }
      event.preventDefault();
      splitter.setPointerCapture(event.pointerId);
      drag = { y: event.clientY, height: body.getBoundingClientRect().height };
      splitter.classList.add("dragging");
    });
    splitter.addEventListener("pointermove", function (event) {
      if (drag) { resizeTool(kind, drag.height + event.clientY - drag.y); }
    });
    splitter.addEventListener("lostpointercapture", function () {
      drag = null;
      splitter.classList.remove("dragging");
    });
    splitter.addEventListener("dblclick", function () { resizeTool(kind, DEFAULT_HEIGHT[kind]); });
    splitter.addEventListener("keydown", function (event) {
      if (event.key === "ArrowUp" || event.key === "ArrowDown") {
        event.preventDefault();
        resizeTool(kind, body.getBoundingClientRect().height + (event.key === "ArrowUp" ? -16 : 16));
      }
    });
  }

  function toggleCollapsed(kind) {
    if (state.collapsed.has(kind)) { state.collapsed.delete(kind); }
    else {
      state.collapsed.add(kind);
      if (state.expanded === kind) { state.expanded = ""; syncEscape(); }
      if (kind === "pdf") { closePdfFullscreen(); }
    }
    render();
  }

  // ---- 交互与 API ----

  function focusTool(kind) {
    state.focused = kind;
    Object.values(nodes).forEach(function (node) {
      node.section.classList.toggle("focused", node.section.dataset.kind === kind);
    });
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
    updateGeometry();
    return next;
  }

  function expandTool(kind) {
    state.expanded = state.expanded === kind ? "" : kind;
    if (state.expanded) { state.collapsed.delete(kind); }
    if (state.expanded !== "pdf") { closePdfFullscreen(); }
    state.focused = kind;
    syncEscape();
    render();
    return state.expanded;
  }

  function transform(action) {
    if (action === "rotate") { state.image.rotation = (state.image.rotation + 90) % 360; }
    else if (action === "flipH") { state.image.flipH = !state.image.flipH; }
    else if (action === "flipV") { state.image.flipV = !state.image.flipV; }
    else if (action === "zoomIn") { state.image.zoom = Math.min(4, state.image.zoom * 1.25); }
    else if (action === "zoomOut") { state.image.zoom = Math.max(0.25, state.image.zoom / 1.25); }
    else { state.image.rotation = 0; state.image.flipH = false; state.image.flipV = false; state.image.zoom = 1; state.image.x = state.image.y = 0; }
    applyImageTransform();
    return Object.assign({}, state.image);
  }

  function setSelection(items, activeIndex) {
    const next = Array.isArray(items) ? items.slice() : [];
    const same = JSON.stringify(next) === JSON.stringify(state.items);
    if (same && (!Number.isInteger(activeIndex) || activeIndex === state.activeIndex)) {
      return state.items.length;
    }
    const previous = new Map(tools().filter(tool => tool.items)
      .map(tool => [tool.kind, itemKey(tool.items[tool.index])]));
    state.activeIndex = activeIndex;
    state.items = next;
    const selectedPaths = new Set(next.map(item => item.path));
    for (const path of fileVersions.keys()) {
      if (!selectedPaths.has(path)) fileVersions.delete(path);
    }
    state.revision += 1;
    state.indexes = {};
    const current = next[activeIndex];
    if (current) { previous.set(kindOf(current), itemKey(current)); }
    let focus = "";
    for (const tool of tools()) {
      if (!tool.items) { continue; }
      const index = tool.items.findIndex(item => itemKey(item) === previous.get(tool.kind));
      if (index >= 0) { state.indexes[tool.kind] = index; }
      if (current && tool.kind === kindOf(current)) { focus = tool.kind; }
    }
    if (!next.some(item => itemKey(item) === previous.get("pdf"))) { closePdfFullscreen(); }
    if (state.expanded && !tools().some(tool => tool.kind === state.expanded)) { state.expanded = ""; syncEscape(); }
    state.focused = focus || (tools().some(tool => tool.kind === state.focused) ? state.focused : "");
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
    if (event.key === "Escape" && state.pdf.fullscreen) { closePdfFullscreen(); event.preventDefault(); return; }
    if (event.key === "Escape" && state.expanded) { expandTool(state.expanded); event.preventDefault(); return; }
    if (!event.ctrlKey && !event.altKey && !event.metaKey && !event.target.closest?.("video, input, textarea")
      && (event.key === "ArrowLeft" || event.key === "ArrowRight") && state.focused) {
      const handled = step(state.focused, event.key === "ArrowRight" ? 1 : -1);
      if (handled) { event.preventDefault(); }
    }
  });

  window.__bosunTest = { getState: getState, step: step, resizeTool: resizeTool, expandTool: expandTool,
                         transform: transform, setSelection: setSelection,
                         getRequestCount: getRequestCount, resetRequestCount: resetRequestCount,
                         getLayout: getLayout,
                         toggleCollapsed: toggleCollapsed,
                         openPdfFullscreen: openPdfFullscreen, closePdfFullscreen: closePdfFullscreen };

  let viewportFrame = 0;
  let compactPager = null;
  function queueViewportLayout() {
    if (viewportFrame) { return; }
    viewportFrame = requestAnimationFrame(function () {
      viewportFrame = 0;
      const compact = applyWidthClasses() < 220;
      if (compactPager !== compact) {
        compactPager = compact;
        render();
      } else {
        updateGeometry();
      }
    });
  }
  window.addEventListener("resize", queueViewportLayout);
  if (typeof ResizeObserver !== "undefined") {
    new ResizeObserver(queueViewportLayout).observe(stack);
  }

  // ---- 宿主接线：WebView2 优先，其次 ?mock=1，最后空状态 ----
  function boot() {
    const host = window.chrome && window.chrome.webview;
    if (host) {
      host.addEventListener("message", function (event) {
        const data = event.data || {};
        if (data.type === "selection") { setSelection(data.items || [], Number(data.index)); }
        if (data.type === "motion") {
          document.documentElement.style.setProperty("--bosun-quick-motion",
            Math.max(0, Number(data.durationMs) || 0) + "ms");
        }
        if (data.type === "filesChanged") {
          const affected = new Set(data.paths || []);
          for (const item of state.items) {
            if (affected.has(item.path)) fileVersions.set(item.path, contentVersion(item) + 1);
          }
          render();
        }
      });
      render();
      host.postMessage({ type: "pageReady" });
      // pageReady 用于重放选择；再给浏览器一次绘制机会才展示原生窗口。
      requestAnimationFrame(() => requestAnimationFrame(() => {
        host.postMessage({ type: "previewPainted" });
      }));
    }
    // 只有 **非宿主**（mock / 直接打开页面）才用假数据初始化。
    // 宿主模式绝不能在这里 setSelection([])：宿主可能在脚本执行时就已经把 selection 消息排队并送达，
    // 这一行会把刚渲染好的选择集清空（页面显示 0 项，但 /file/ 请求已经发出去了）。
    if (!host) {
      const mock = isMock() ? window.BOSUN_MOCK : null;
      setSelection(mock ? mock.items : []);
      if (!state.items.length) { render(); }
    }
  }

  boot();
})();
