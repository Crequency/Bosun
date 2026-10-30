/* 开发模式假数据：直接用 Edge 打开 index.html?mock=1 就能自测。
   真实宿主会用 postMessage 下发 selection，这里只负责"没有宿主时也有东西看"。 */
(function () {
  function svgData(label, color) {
    const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200">'
      + '<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">'
      + '<stop offset="0" stop-color="' + color + '"/><stop offset="1" stop-color="#1b1b1b"/></linearGradient></defs>'
      + '<rect width="320" height="200" fill="url(#g)"/>'
      + '<text x="16" y="110" fill="#ffffff" font-family="Segoe UI" font-size="26">' + label + '</text></svg>';
    return 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg);
  }

  const pdfUrl = new URLSearchParams(location.search).get("pdf") || "";

  function coverPdf(label) {
    const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="240" height="320">'
      + '<rect width="240" height="320" fill="#2b2b2b"/>'
      + '<rect x="16" y="16" width="208" height="288" fill="#f4f4f4"/>'
      + '<text x="28" y="70" fill="#333" font-family="Segoe UI" font-size="18">' + label + '</text>'
      + '<text x="28" y="110" fill="#666" font-family="Segoe UI" font-size="12">mock thumbnail</text></svg>';
    return 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg);
  }
  const base = "D:/Temp/Bosun-Test/preview-mix/";
  const items = [
    { name: "photo-00.png", size: 741, kind: "image", url: svgData("photo 00", "#e2603f") },
    { name: "photo-01.png", size: 682, kind: "image", url: svgData("photo 01", "#3f7fe2") },
    { name: "photo-02.png", size: 712, kind: "image", url: svgData("photo 02", "#3fa860") },
    { name: "clip-01.mp4", size: 3145728, kind: "video", url: "" },
    { name: "clip-02.mp4", size: 4194304, kind: "video", url: "" },
    { name: "notes-a.txt", size: 159, kind: "text", text: "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10" },
    { name: "notes-b.txt", size: 18, kind: "text", text: "second text file" },
    /* PDF：本地开发时用 ?pdf=<url> 指定真实文件（例如本地 http 服务的 pdf-large.pdf），
       没给才退回占位说明——不带协议的 "bosun://" 在普通浏览器里解析不了。 */
    { name: "real-01.pdf", size: 5629667, kind: "pdf", src: pdfUrl, pages: 3, coverSrc: coverPdf("PDF cover 1") },
    { name: "real-02.pdf", size: 1668474, kind: "pdf", src: pdfUrl, pages: 5, coverSrc: coverPdf("PDF cover 2") },
    { name: "real-03.pdf", size: 5629667, kind: "pdf", src: pdfUrl, pages: 2, coverSrc: coverPdf("PDF cover 3") },
    { name: "subdir", size: 0, kind: "folder" },
    { name: "setup.exe", size: 1048576, kind: "executable" }
  ];
  items.forEach(function (item) {
    item.path = base + item.name;
    if (!item.src) { item.src = item.url ? item.url : ""; }
  });
  window.BOSUN_MOCK = { items: items };
})();
