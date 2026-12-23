"use strict";

const host = window.chrome.webview;
const stage = document.querySelector("#stage");
const actions = document.querySelector("#actions");
const status = document.querySelector("#status");
const detail = document.querySelector("#detail");
const color = matchMedia("(prefers-color-scheme: light)");
let documentData, editor, model, baseline, saving, saveButton, discardButton;
let selectedEncoding = "";
let monacoReady;
let diffEditor, diffModels = [], releasePreview;
let loading = false, pendingDiskChange = false, applyingDiskText = false, assetRevision = 0;

function hasEdits() {
  return model && model.getAlternativeVersionId() !== baseline;
}

function refreshFromDisk() {
  if (!pendingDiskChange || loading || saving) return;
  if (hasEdits()) {
    status.textContent = "磁盘文件已更改 · 本地编辑仍保留";
    status.title = "放弃修改可以重新读取磁盘版本。";
    return;
  }
  boot(true);
}

function post(type, data = {}) {
  host.postMessage({ type, ...data });
}

function action(text, onClick, primary = false) {
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = text;
  if (primary) button.classList.add("primary");
  button.addEventListener("click", onClick);
  actions.append(button);
  return button;
}

function command(name) {
  post("webCommand", { command: name, paths: [documentData.path] });
}

function notice(text) {
  const element = document.createElement("div");
  element.className = "notice";
  element.textContent = text;
  stage.className = "centered";
  stage.replaceChildren(element);
}

function localUrl(route, path) {
  return "/" + route + "/" + encodeURIComponent(path) + "?v=" + assetRevision;
}

function visualStage(element, kind, size) {
  const content = document.createElement("div");
  content.className = "visual-content";
  content.classList.toggle("document-page", kind === "pdf");
  content.append(element);
  stage.className = "visual-stage";
  stage.replaceChildren(content);
  let zoom = 1;
  let actual = false;
  const fit = () => {
    const natural = size();
    if (!natural.width) return;
    const width = Math.max(1, stage.clientWidth - 24);
    const height = Math.max(1, stage.clientHeight - 24);
    const ratio = actual ? 1 : Math.min(1, width / natural.width,
      kind === "pdf" || !natural.height ? Infinity : height / natural.height);
    element.style.width = (natural.width * ratio * zoom) + "px";
    if (natural.height) element.style.height = (natural.height * ratio * zoom) + "px";
  };
  const resize = new ResizeObserver(fit);
  resize.observe(stage);
  const wheel = (event) => {
    if (!event.ctrlKey || !event.deltaY) return;
    event.preventDefault();
    const before = element.getBoundingClientRect();
    if (!before.width || !before.height) return;
    const x = (event.clientX - before.left) / before.width;
    const y = (event.clientY - before.top) / before.height;
    zoom = Math.min(5, Math.max(0.25, zoom * (event.deltaY < 0 ? 1.15 : 1 / 1.15)));
    fit();
    const after = element.getBoundingClientRect();
    stage.scrollLeft += after.left + x * after.width - event.clientX;
    stage.scrollTop += after.top + y * after.height - event.clientY;
  };
  stage.addEventListener("wheel", wheel, { passive: false });
  fit();
  return {
    fit,
    setActual(value) {
      actual = value;
      zoom = 1;
      fit();
    },
    dispose() {
      resize.disconnect();
      stage.removeEventListener("wheel", wheel);
    },
  };
}

function reportAssetReady(started) {
  stage.dataset.assetReadyMs = String(Math.round(performance.now() - started));
}

function renderMedia(kind, started) {
  const media = document.createElement(kind === "image" ? "img" : kind);
  media.className = "media";
  if (kind === "image") {
    media.alt = documentData.name;
  } else {
    media.controls = true;
    // Decode the first frame for the dedicated viewer. The sidebar only needs metadata.
    media.preload = kind === "video" ? "auto" : "metadata";
  }
  const surface = visualStage(media, kind, () => ({
    width: media.naturalWidth || media.videoWidth || (kind === "audio" ? 640 : 0),
    height: media.naturalHeight || media.videoHeight || 0,
  }));
  media.addEventListener(kind === "image" ? "load" : "loadedmetadata", surface.fit);
  media.addEventListener(kind === "image" ? "load" : kind === "video" ? "loadeddata" : "loadedmetadata",
    () => { if (media.isConnected) reportAssetReady(started); }, { once: true });
  if (kind === "image") {
    let actual = false;
    action("实际大小", (event) => {
      actual = !actual;
      surface.setActual(actual);
      event.currentTarget.textContent = actual ? "适应窗口" : "实际大小";
    });
  }
  const url = localUrl("file", documentData.path);
  const onError = () => {
    if (media.isConnected) notice("无法播放或显示此格式，请使用外部程序打开。");
  };
  const release = kind === "image" ? undefined : BosunMedia.attach(media, url, documentData.name, onError);
  if (kind === "image") {
    media.addEventListener("error", onError);
    media.src = url;
  }
  releasePreview = () => {
    surface.dispose();
    release?.();
  };
}

async function renderPdf(started) {
  const path = documentData.path;
  // The rendered first page already contains the document's metadata.
  // Request both together so WinRT opens the PDF only once on startup.
  const width = Math.max(512, Math.min(1600,
    Math.ceil((stage.clientWidth || 800) * devicePixelRatio / 256) * 256));
  const pageUrl = (page) => localUrl("pdfthumb", path) + "&page=" + page + "&w=" + width;
  let pages, firstPage;
  try {
    const response = await fetch(pageUrl(0), { cache: "no-store" });
    if (!response.ok) throw new Error();
    pages = Number(response.headers.get("X-Bosun-Pdf-Pages"));
    if (!(pages > 0)) throw new Error();
    firstPage = URL.createObjectURL(await response.blob());
  } catch {
    notice("无法读取 PDF。");
    return;
  }
  let page = 0;
  const image = document.createElement("img");
  image.className = "pdf-page";
  const surface = visualStage(image, "pdf", () => ({ width: image.naturalWidth, height: image.naturalHeight }));
  releasePreview = () => {
    surface.dispose();
    URL.revokeObjectURL(firstPage);
  };
  image.addEventListener("load", surface.fit);
  image.addEventListener("load", () => { if (image.isConnected) reportAssetReady(started); }, { once: true });
  image.addEventListener("error", () => { if (image.isConnected) status.textContent = "无法读取此页"; });
  const previous = action("上一页", () => show(page - 1));
  const next = action("下一页", () => show(page + 1));
  function show(index) {
    page = Math.max(0, Math.min(index, pages - 1));
    status.textContent = "第 " + (page + 1) + " / " + pages + " 页";
    image.alt = status.textContent;
    image.src = page === 0 ? firstPage : pageUrl(page);
    previous.disabled = page === 0;
    next.disabled = page === pages - 1;
    stage.scrollTop = 0;
  }
  show(0);
}

function editorTheme() {
  return color.matches ? "bosun-mica-light" : "bosun-mica-dark";
}

function defineEditorThemes(monaco) {
  const transparent = "#00000000";
  const colors = {
    "editor.background": transparent,
    "editorGutter.background": transparent,
    "editor.lineHighlightBackground": transparent,
    "editor.lineHighlightBorder": transparent,
    "editorOverviewRuler.background": transparent,
    "editorOverviewRuler.border": transparent,
    "editorStickyScroll.background": transparent,
    "editorStickyScrollHover.background": transparent,
    "editorStickyScroll.shadow": transparent,
    "editorWidget.background": transparent,
    "editorSuggestWidget.background": transparent,
    "editorHoverWidget.background": transparent,
    "editorHoverWidget.statusBarBackground": transparent,
    "minimap.background": transparent,
    "scrollbar.shadow": transparent,
  };
  for (const [theme, base] of [["bosun-mica-light", "vs"], ["bosun-mica-dark", "vs-dark"]]) {
    monaco.editor.defineTheme(theme, { base, inherit: true, rules: [], colors });
  }
}

function loadMonaco() {
  return new Promise((resolve, reject) => {
    const loader = document.createElement("script");
    loader.src = "/app/monaco/vs/loader.js";
    loader.onerror = reject;
    loader.onload = () => {
      require.config({ paths: { vs: new URL("/app/monaco/vs", location.origin).href } });
      require(["vs/editor/editor.main"], () => {
        defineEditorThemes(window.monaco);
        post("monacoReady");
        resolve(window.monaco);
      }, reject);
    };
    document.head.append(loader);
  });
}

function updateDirty() {
  const dirty = model.getAlternativeVersionId() !== baseline;
  document.querySelector("#name").textContent = documentData.name + (dirty ? " •" : "");
  if (saveButton) saveButton.disabled = !dirty || Boolean(saving);
  if (discardButton) discardButton.disabled = !dirty || Boolean(saving);
  post("editorDirty", { dirty });
}

function save() {
  if (!model || documentData.readOnly || saving || model.getAlternativeVersionId() === baseline) return;
  const text = model.getValue();
  if (new TextEncoder().encode(text).byteLength > 4 * 1024 * 1024) {
    status.textContent = "文本超过 4 MiB";
    return;
  }
  saving = model.getAlternativeVersionId();
  updateDirty();
  status.textContent = "正在保存…";
  post("saveText", { text, version: saving });
}

host.addEventListener("message", ({ data }) => {
  if (data.type === "filesChanged") {
    pendingDiskChange = true;
    refreshFromDisk();
    return;
  }
  if (data.type !== "saved" || data.version !== saving) return;
  if (data.ok) baseline = saving;
  saving = undefined;
  updateDirty();
  status.textContent = data.ok ? "已保存" : data.error || "保存失败";
  status.title = status.textContent;
  refreshFromDisk();
});

function showInitialText() {
  const text = document.createElement("pre");
  text.className = "initial-text";
  text.textContent = documentData.text.slice(0, 32768);
  stage.className = "";
  stage.replaceChildren(text);
}

async function renderText() {
  detail.textContent = documentData.encoding;
  status.textContent = "正在加载 Monaco…";
  const initialText = setTimeout(showInitialText, 80);
  try {
    const monaco = await (monacoReady ||= loadMonaco());
    model = monaco.editor.createModel(documentData.text, undefined, monaco.Uri.file(documentData.path));
    stage.className = "editor";
    stage.replaceChildren();
    editor = monaco.editor.create(stage, {
      model, theme: editorTheme(), readOnly: documentData.readOnly,
      automaticLayout: true, fontFamily: '"Cascadia Mono", Consolas, monospace',
      fontSize: 14, mouseWheelZoom: true, padding: { top: 8 }, minimap: { enabled: false },
      scrollBeyondLastLine: false, renderWhitespace: "selection",
    });
    editor.render();
    baseline = model.getAlternativeVersionId();
    model.onDidChangeContent(() => {
      if (applyingDiskText) return;
      updateDirty();
      if (!saving) status.textContent = hasEdits() ? "未保存" : "";
      queueMicrotask(refreshFromDisk);
    });
    editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, save);
    if (!documentData.readOnly) {
      saveButton = action("保存", save, true);
      saveButton.title = "Ctrl+S";
      discardButton = action("放弃修改", () => {
        if (!confirm("放弃未保存的修改并重新读取文件？")) return;
        boot();
      });
    }
    updateDirty();
    status.textContent = documentData.readOnly ? "只读" : model.getLanguageId();
  } catch {
    showInitialText();
    status.textContent = "Monaco 无法加载 · 只读预览";
  } finally {
    clearTimeout(initialText);
  }
}

async function renderDiff() {
  try {
    const monaco = await (monacoReady ||= loadMonaco());
    const file = monaco.Uri.file(documentData.path);
    const original = monaco.editor.createModel(documentData.original, undefined, file.with({ scheme: "git-original" }));
    const modified = monaco.editor.createModel(documentData.modified, original.getLanguageId(), file.with({ scheme: "git-modified" }));
    diffModels = [original, modified];

    const headings = document.createElement("div");
    headings.className = "diff-headings";
    for (const text of [documentData.originalLabel, documentData.modifiedLabel]) {
      const heading = document.createElement("span");
      heading.textContent = text;
      headings.append(heading);
    }
    const surface = document.createElement("div");
    surface.className = "diff-surface";
    stage.className = "editor diff";
    stage.replaceChildren(headings, surface);
    monaco.editor.setTheme(editorTheme());
    diffEditor = monaco.editor.createDiffEditor(surface, {
      readOnly: true, originalEditable: false, automaticLayout: true,
      renderSideBySide: true, useInlineViewWhenSpaceIsLimited: false,
      renderMarginRevertIcon: false, renderOverviewRuler: false,
      ignoreTrimWhitespace: false, minimap: { enabled: false },
      fontFamily: '"Cascadia Mono", Consolas, monospace', fontSize: 14, mouseWheelZoom: true,
      scrollBeyondLastLine: false,
    });
    diffEditor.setModel({ original, modified });
    status.textContent = "Git 差异 · 只读";
    action("重新读取", () => boot());
  } catch {
    notice("Monaco 差异查看器无法加载。");
  }
}

async function readMember(name) {
  const response = await fetch("/app/viewer-member?name=" + encodeURIComponent(name));
  if (!response.ok) throw new Error(await response.text());
  const xml = new DOMParser().parseFromString(await response.text(), "application/xml");
  if (xml.querySelector("parsererror")) throw new Error("文档的 XML 无法解析");
  return xml;
}

function elements(node, name) {
  return Array.from(node.getElementsByTagNameNS("*", name));
}

function renderList(items, icon = "•") {
  const list = document.createElement("ul");
  list.className = "member-list";
  for (const name of items) {
    const row = document.createElement("li");
    row.textContent = icon + "  " + name;
    list.append(row);
  }
  stage.className = "";
  stage.replaceChildren(list);
}

function renderParagraphs(xml, odf) {
  const body = document.createElement("article");
  const paragraphs = odf
    ? Array.from(xml.querySelectorAll("*")).filter((node) => ["p", "h"].includes(node.localName))
    : elements(xml, "p");
  for (const node of paragraphs.slice(0, 3000)) {
    const paragraph = document.createElement(node.localName === "h" ? "h2" : "p");
    paragraph.textContent = odf ? node.textContent : elements(node, "t").map((text) => text.textContent).join("");
    if (paragraph.textContent.trim()) body.append(paragraph);
  }
  if (!body.childElementCount) {
    notice("此页没有可提取的文字。");
    return;
  }
  stage.className = "";
  stage.replaceChildren(body);
}

function renderSheet(xml, strings) {
  const table = document.createElement("table");
  const rows = elements(xml, "row");
  for (const row of rows.slice(0, 160)) {
    const tr = table.insertRow();
    let cursor = 0;
    for (const cell of elements(row, "c")) {
      const letters = cell.getAttribute("r")?.match(/^[A-Z]+/)?.[0];
      const index = letters ? [...letters].reduce((sum, letter) => sum * 26 + letter.charCodeAt(0) - 64, 0) - 1 : cursor;
      if (index >= 32) break;
      while (cursor <= index) {
        tr.insertCell();
        cursor++;
      }
      const value = elements(cell, "v")[0]?.textContent || "";
      tr.lastElementChild.textContent = cell.getAttribute("t") === "s" ? strings[Number(value)] || ""
        : cell.getAttribute("t") === "inlineStr" ? elements(cell, "t").map((node) => node.textContent).join("") : value;
    }
  }
  stage.className = "";
  stage.replaceChildren(table);
}

async function renderContainer(kind) {
  const members = documentData.members || [];
  if (!members.length) {
    notice("文档没有可预览的内容。");
    return;
  }
  if (kind === "zip") {
    renderList(members);
    status.textContent = (documentData.truncated ? "已显示前 " : "") + members.length + " 项";
    return;
  }
  let sheets = members.map((path, index) => ({ path, label: (kind === "pptx" ? "幻灯片 " : "工作表 ") + (index + 1) }));
  let strings = [];
  if (kind === "xlsx") {
    try {
      const workbook = await readMember("xl/workbook.xml");
      const links = await readMember("xl/_rels/workbook.xml.rels");
      const mapping = new Map(elements(links, "Relationship").map((rel) => {
        const target = rel.getAttribute("Target") || "";
        return [rel.getAttribute("Id"), target.startsWith("/") ? target.slice(1) : "xl/" + target];
      }));
      const ordered = elements(workbook, "sheet").map((sheet) => ({
        label: sheet.getAttribute("name"),
        path: mapping.get(sheet.getAttribute("r:id")),
      })).filter((sheet) => members.includes(sheet.path));
      if (ordered.length) sheets = ordered;
    } catch { /* Member names are available when the workbook metadata cannot be read. */ }
    try {
      const shared = await readMember("xl/sharedStrings.xml");
      strings = elements(shared, "si").map((node) => elements(node, "t").map((text) => text.textContent).join(""));
    } catch { /* Shared strings are optional when worksheets use inline values. */ }
  }
  let renderRequest = 0;
  async function show(path) {
    const request = ++renderRequest;
    try {
      const xml = await readMember(path);
      if (request !== renderRequest) return;
      if (kind === "xlsx") renderSheet(xml, strings);
      else renderParagraphs(xml, kind === "odf");
    } catch (error) {
      if (request === renderRequest) notice(error.message);
    }
  }
  if (kind === "xlsx" || kind === "pptx") {
    const selector = document.createElement("select");
    selector.setAttribute("aria-label", kind === "xlsx" ? "工作表" : "幻灯片");
    for (const sheet of sheets) selector.add(new Option(sheet.label, sheet.path));
    selector.addEventListener("change", () => show(selector.value));
    actions.append(selector);
    await show(selector.value);
  } else {
    await show(members[0]);
  }
  status.textContent = kind === "xlsx" ? "数据预览 · 每张表最多 160 行 × 32 列" : "文字预览";
}

function encodingPicker() {
  const selector = document.createElement("select");
  selector.title = "使用指定编码重新读取文本";
  selector.setAttribute("aria-label", selector.title);
  for (const [value, label] of [
    ["", "自动编码"], ["gb18030", "简体中文 GB18030"], ["big5", "繁体中文 Big5"],
    ["shift_jis", "日文 Shift_JIS"], ["windows-1252", "西欧 Windows-1252"],
  ]) selector.add(new Option(label, value, false, value === selectedEncoding));
  selector.addEventListener("change", () => {
    if (saving || (model && model.getAlternativeVersionId() !== baseline &&
        !confirm("放弃未保存的修改并切换文件编码？"))) {
      selector.value = selectedEncoding;
      return;
    }
    selectedEncoding = selector.value;
    boot();
  });
  actions.append(selector);
}

async function boot(preserveEditor = false) {
  if (loading) return;
  loading = true;
  pendingDiskChange = false;
  const header = document.querySelector("header");
  const restoreFocus = preserveEditor && editor?.hasTextFocus();
  header.inert = true;
  stage.inert = true;
  try {
    await loadDocument(preserveEditor);
  } catch {
    status.textContent = "无法加载文件信息。";
    if (!editor) notice(status.textContent);
  } finally {
    loading = false;
    header.inert = false;
    stage.inert = false;
    requestAnimationFrame(() => requestAnimationFrame(() => post("viewerContentReady")));
    if (restoreFocus && document.hasFocus()) editor?.focus();
    refreshFromDisk();
  }
}

async function loadDocument(preserveEditor) {
  const started = performance.now();
  delete stage.dataset.assetReadyMs;
  const response = await fetch("/app/viewer-data?encoding=" + encodeURIComponent(selectedEncoding), { cache: "no-store" });
  if (!response.ok) throw new Error();
  const next = await response.json();
  assetRevision++;
  if (preserveEditor && editor && next.kind === "text" && typeof next.text === "string"
      && next.readOnly === documentData.readOnly && next.encoding === documentData.encoding) {
    const changed = next.text !== documentData.text;
    documentData = next;
    if (changed && model.getValue() !== next.text) {
      const viewState = editor.saveViewState();
      applyingDiskText = true;
      try {
        model.setValue(next.text);
        baseline = model.getAlternativeVersionId();
        editor.restoreViewState(viewState);
      } finally {
        applyingDiskText = false;
      }
    }
    updateDirty();
    if (changed) status.textContent = "已从磁盘刷新";
    status.title = status.textContent;
    return;
  }
  documentData = next;
  releasePreview?.();
  releasePreview = undefined;
  diffEditor?.dispose();
  for (const side of diffModels) side.dispose();
  diffEditor = undefined;
  diffModels = [];
  editor?.dispose();
  model?.dispose();
  model = editor = saveButton = discardButton = undefined;
  actions.replaceChildren();
  post("editorDirty", { dirty: false });
  status.textContent = "";
  const { kind, name, path, size, error, reason } = documentData;
  document.body.classList.toggle("text-viewer", kind === "diff" || (kind === "text" && typeof documentData.text === "string"));
  document.querySelector("#name").textContent = name;
  document.querySelector("#path").textContent = path;
  document.querySelector("#path").title = path;
  const sizeText = size === undefined || kind === "folder" ? "" : new Intl.NumberFormat("zh-HK").format(size) + " B";
  detail.textContent = sizeText;
  if (error) {
    notice(error);
  } else if (kind === "diff") {
    await renderDiff();
  } else if (kind === "text" && typeof documentData.text === "string") {
    await renderText();
  } else if (kind === "pdf") {
    await renderPdf(started);
  } else if (["image", "video", "audio"].includes(kind)) {
    renderMedia(kind, started);
  } else if (kind === "folder") {
    if (documentData.members?.length) renderList(documentData.members, "");
    else notice("文件夹");
    action("浏览目录", () => command("browse"), true);
  } else if (["zip", "docx", "xlsx", "pptx", "odf"].includes(kind)) {
    await renderContainer(kind);
  } else {
    notice(reason || "此文件格式暂时没有内置预览，也可以尝试指定文本编码。");
  }
  if (["text", "other", "executable", "office"].includes(kind) && !error && size <= 4 * 1024 * 1024) {
    encodingPicker();
  }
  if (kind !== "diff") {
    if (kind !== "folder") action("外部打开", () => command("open"));
    action("复制路径", () => command("copyPath"));
  }
}

color.addEventListener("change", () => window.monaco?.editor.setTheme(editorTheme()));
document.body.addEventListener("pointerdown", () => post("viewerFocus"));
if (document.body.hasAttribute("data-warm-monaco")) {
  monacoReady = loadMonaco();
  monacoReady.catch(() => { monacoReady = undefined; });
}
if (document.body.hasAttribute("data-await-source")) {
  let waiting = true;
  host.addEventListener("message", ({ data }) => {
    if (waiting && data?.type === "viewerTarget") {
      waiting = false;
      boot();
    }
  });
  post("pageReady");
} else {
  boot();
}
