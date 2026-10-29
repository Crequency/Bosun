import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window
// 视频段用 MediaPlayer/VideoOutput（video-frame 的任务）。缺这行会报 "MediaPlayer is not a type"。
import QtMultimedia

/// 右侧预览面板：单文件属性 / 文本 / 图片查看器 / 多选聚合。
///
/// 输入只有一个——选择集（previewPaths），面板内部只维护"正在看第几项"（previewIndex）。
/// 这条界线是刻意的：查看器左右翻图属于预览态，一旦顺手改掉文件列表的选中集，
/// 用户翻两张图就把原本的多选弄丢了。当前预览项通过 activePath 往上报，
/// 文件列表据此在左侧 gutter 上画眼睛标记。
Pane {
    id: preview

    /// 预览的对象集合：活动窗格的选中集，顺序与文件列表一致。
    property var previewPaths: []
    /// 集合里正在看的那一项。查看器翻页只动它，不动选中集，也不改文件列表的 currentIndex。
    property int previewIndex: 0

    /// 单路径入口：previewPaths 为空时才生效（--demo-preview 与只传 filePath 的调用点）。
    property string filePath: ""

    property var fileInfo: ({})
    property string textContent: ""
    property bool imageFile: false
    property bool textFile: false
    property bool videoFile: false
    /// 视频帧抽不出来（provider 未注册 / 编码不支持）时置位，退回属性视图而不是留一块空白。
    property bool videoFrameFailed: false
    /// 是否允许用 provider 抽帧：设置 settings.preview.videoFrames 关闭时直接不请求
    /// image://videoframe/，也就不会因为一张缩略图去起 ffmpeg。
    readonly property bool videoFrameEnabled: SettingsStore.videoFrames
    /// 自带图标资源的文件（可执行文件 / DLL / 图标 / 快捷方式 / 安装包）。它们既不是图片
    /// 也不是文本，属性视图里给一张按路径问 Shell 要回来的大图标，比通用文档图标有信息量。
    property bool iconFile: false
    /// 大图标取不到（shell 不认这个文件、provider 没注册）时置位，退回纯文字属性。
    property bool iconFailed: false

    /// refresh() 解析出的集合快照。其余派生状态都从它算，避免每个绑定各扫一遍选择集。
    property var collection: []
    /// 集合是否"全是图片"且规模在查看器扛得住的范围内。
    property bool allImages: false
    /// 多选汇总（数量 / 合计大小 / 类型分布 / 前几项名称），单选时为空对象。
    property var summary: ({})
    /// 每段工具的自定义高度（kind → 像素）。拖拽段间把手后写入；会话级，不落盘。
    property var toolHeights: ({})
    /// 临时展开的工具 kind（空串 = 正常布局）：该段占满视口，其它段隐藏。
    property string expandedKind: ""
    /// 图片工具的旋转（0/90/180/270）与左右/上下镜像；切文件、换选择集时复位。
    property int imageRotation: 0
    property bool imageFlipH: false
    property bool imageFlipV: false
    /// 预览后端：web（WebView2 渲染面）/ native（内置 QML 工具栈，回退路径）。
    /// web 失败时 backendState 以 "failed:" 开头 → 自动回退 native，并记一条日志（不静默）。
    readonly property bool webBackend: SettingsStore.previewBackend === "web"
    property bool webFallback: false
    readonly property bool webActive: preview.webBackend && !preview.webFallback
    property string webState: ""
    property int webCommandCount: 0
    property var webBounds: []
    /// 当前目录（allowedRoots 的基准）：RightSidebar 从活动窗格传下来。
    property string rootDir: ""

    readonly property bool multiSelection: collection.length > 1
    /// 全图片即查看器模式；单张图片也走它，索引条按需出现，大图渲染只有一套。
    readonly property bool viewerMode: allImages
    /// 既不是查看器也不是单选：走聚合视图。它没有"那一个文件"，所以不挂原生预览。
    readonly property bool aggregateMode: multiSelection && !allImages

    /// 需要系统预览处理器才能显示的文档/媒体后缀。文本和图片继续用面板自带的渲染：
    /// 它们已经够快够准，再为它们拉起一个跨进程预览处理器只会更慢、更难看。
    readonly property var nativeExtensions: [
        "pdf", "doc", "docx", "docm", "dot", "dotx", "rtf", "odt",
        "xls", "xlsx", "xlsm", "xlsb", "ods", "csv",
        "ppt", "pptx", "pptm", "odp",
        "vsd", "vsdx", "msg", "eml", "epub",
        "mp4", "m4v", "mkv", "avi", "wmv", "mov", "webm", "mp3", "wav", "m4a", "flac",
        "svg", "heic"
    ]

    /// 视频帧预览：交给 image://videoframe/<路径> 抽一帧。与原生处理器不冲突——
    /// 原生宿主接管时本层整体隐藏，只有原生不可用时这帧才露出来。
    readonly property var videoExtensions: ["mp4", "m4v", "mkv", "avi", "wmv", "mov", "webm"]

    /// 图标资源后缀：这些文件的"本体"就是它的图标，按路径取 256px 大图最直观。
    /// .ico 也列在这里：它的确是图片，但按图片打开只能看到某个内嵌尺寸，
    /// 走图标路径拿到的是系统挑出的最佳尺寸（通常 256），对小图标文件更友好。
    readonly property var iconExtensions: ["exe", "dll", "ico", "lnk", "msi"]

    /// --demo-preview 只服务于开发期"启动即预览"：给了它就以它为准，
    /// 否则永远被文件窗格自动选中的第一行顶掉，命令行验证就失去意义。
    readonly property string demoPath: typeof demoPreviewPath === "string" ? demoPreviewPath : ""

    /// 判定"全图片"的上限：几千项选中时逐项探类型会把主线程顶住，
    /// 而真正会一张张翻的集合远小于这个数，超过就老老实实按多选汇总显示。
    readonly property int viewerLimit: 64
    /// 多选汇总的采样上限：每项一次 QFileInfo，超大选择集只统计前面这一段并注明。
    readonly property int summaryLimit: 200
    /// 汇总里最多列几项名称。
    readonly property int nameLimit: 8

    /// 真正在预览的文件。由 refresh() 显式写入而不是绑定计算：
    /// 选择集的变更信号可能先于派生绑定刷新，绑定会读到上一帧的值。
    property string activePath: ""

    /// 已经交给原生宿主的路径：与 activePath 相同时不重建处理器，避免重复 DoPreview。
    property string nativePath: ""
    property int attachAttempts: 0
    property bool componentReady: false
    /// refresh() 会夹住 previewIndex，而 previewIndex 的变更又回触发 refresh；
    /// 用它收敛成一次，别让两级刷新互相踩。
    property bool refreshing: false

    readonly property bool nativeActive: nativeHost.state === PreviewHost.Previewing
    readonly property bool nativeFailed: nativeHost.state === PreviewHost.Failed
    readonly property string nativeStatus: nativeHost.statusText
    readonly property bool nativeHintVisible: !nativeActive && activePath.length > 0
                                             && wantsNative(activePath) && nativeStatus.length > 0

    padding: 0
    clip: true
    /// 窗口 frameless 后没有兜底底色，面板自己给；Mica 开启时带 20% alpha 让系统背景透出。
    background: Rectangle { color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b" }

    // ---- 多类型混选：按"预览类型"纵向堆叠各类型的预览工具 ----------------
    //
    // 分组键是**预览类型**而不是扩展名：png/jpg/webp 都是 image，docx/xlsx 都是 office。
    // 输入优先用 Main 传进来的 previewEntries（来自模型内存，带 isDir/size，**不 stat**），
    // 缺失时才退回按扩展名推断——1000 项混选时这条区别就是"秒开"和"卡住"。
    //
    // **原生预览宿主（IPreviewHandler）在混选模式下整块不用。** 一个窗口只有一个原生子窗口，
    // 把它塞进某一个 section 会让那个 section 的滚动/尺寸与其余 section 不一致，而且切换分组时
    // 会出现原生窗口抢焦点的观感问题。所以混选里 pdf/office 一律退化为「图标 + 名称」，
    // 并在标题行注明原因；单选/全同类型多选仍走原来的单文件预览与图片查看器（回归红线）。

    /// Main 提供的选择集条目：{ path, name, isDir, size }。
    property var previewEntries: []

    /// 固定组顺序（也是堆叠顺序）。
    readonly property var sectionKinds: ["image", "video", "text", "pdf", "office", "folder", "executable", "other"]

    /// 每组最多渲染几项：缩略图要真的解码，所以图片 8、视频 4，其余按名称条 6。
    readonly property var sectionLimits: ({ "image": 8, "video": 4, "text": 1, "pdf": 6,
                                             "office": 6, "folder": 6, "executable": 6, "other": 6 })

    readonly property var imageExtensions: ["png", "jpg", "jpeg", "bmp", "gif", "webp", "svg",
                                            "tif", "tiff", "heic", "avif"]
    readonly property var textExtensions: ["txt", "md", "markdown", "json", "xml", "yaml", "yml",
                                           "ini", "log", "csv", "tsv", "c", "h", "cpp", "hpp",
                                           "cs", "js", "ts", "py", "rs", "go", "java", "sh", "bat", "ps1"]
    readonly property var pdfExtensions: ["pdf"]
    readonly property var officeExtensions: ["doc", "docx", "xls", "xlsx", "ppt", "pptx", "rtf", "odt", "ods", "odp"]

    /// 文本 section 的片段（≤10 行）：只在混选且存在文本组时读一次。
    property string sectionTextSnippet: ""
    property string sectionTextPath: ""

    /// 纯函数：条目 → 预览类型。isDir 优先（文件夹没有扩展名语义）。
    function previewKindOf(path, isDir) {
        if (isDir === true) {
            return "folder"
        }
        const extension = extensionOf(path)
        if (imageExtensions.indexOf(extension) >= 0) {
            return "image"
        }
        if (videoExtensions.indexOf(extension) >= 0) {
            return "video"
        }
        if (textExtensions.indexOf(extension) >= 0) {
            return "text"
        }
        if (pdfExtensions.indexOf(extension) >= 0) {
            return "pdf"
        }
        if (officeExtensions.indexOf(extension) >= 0) {
            return "office"
        }
        if (iconExtensions.indexOf(extension) >= 0) {
            return "executable"
        }
        return "other"
    }

    function sectionTitle(kind) {
        if (kind === "image") {
            return qsTr("图片")
        }
        if (kind === "video") {
            return qsTr("视频")
        }
        if (kind === "text") {
            return qsTr("文本")
        }
        if (kind === "pdf") {
            return qsTr("PDF")
        }
        if (kind === "office") {
            return qsTr("Office 文档")
        }
        if (kind === "folder") {
            return qsTr("文件夹")
        }
        if (kind === "executable") {
            return qsTr("程序")
        }
        return qsTr("其他")
    }

    /// 分组用的条目：优先用 Main 给的（不 stat），否则按路径现推。
    readonly property var groupingEntries: {
        if (previewEntries && previewEntries.length > 0) {
            return previewEntries
        }
        const out = []
        for (let i = 0; i < collection.length; ++i) {
            const path = collection[i]
            out.push({ "path": path, "name": baseName(path), "isDir": false, "size": 0 })
        }
        return out
    }

    /// 纵向堆叠的 section：固定顺序、组内按文件名排序、记录 shown/overflow。
    readonly property var sections: {
        const entries = groupingEntries
        // 工具栈是**唯一**布局：没有选中时也走这里——内容段为空，只剩第一段「文件信息」
        // （它的 count=0，正文由渲染层显示"未选中文件"）。
        const buckets = ({})
        for (let i = 0; i < entries.length; ++i) {
            const entry = entries[i]
            const kind = previewKindOf(entry.path, entry.isDir === true)
            if (buckets[kind] === undefined) {
                buckets[kind] = []
            }
            buckets[kind].push(entry)
        }
        const kinds = []
        for (let k = 0; k < sectionKinds.length; ++k) {
            if (buckets[sectionKinds[k]] !== undefined) {
                kinds.push(sectionKinds[k])
            }
        }
        // 只有一种类型也照样出工具栈（图片工具内部仍是大图查看器 + 翻页），
        // 不再退回"独立查看器 / 聚合摘要"三态。
        // 第一段固定是「文件信息」：只在**已经进入分组模式**时存在，
        // 所以不会把单类型多选也变成分组（图片查看器/聚合摘要的回归红线不动）。
        const infoItems = []
        const infoLimit = 12
        for (let i = 0; i < entries.length && i < infoLimit; ++i) {
            const entry = entries[i]
            const info = inspector.info(entry.path)
            infoItems.push({
                "path": entry.path,
                "name": entry.name,
                "size": info && info.size !== undefined ? info.size : 0,
                "isDir": entry.isDir === true
            })
        }
        const distribution = []
        for (let k = 0; k < kinds.length; ++k) {
            distribution.push(sectionTitle(kinds[k]) + " × " + buckets[kinds[k]].length)
        }
        const out = [{
            "kind": "info",
            "title": qsTr("文件信息"),
            "count": entries.length,
            "shown": infoItems.length,
            "overflow": Math.max(0, entries.length - infoItems.length),
            "items": infoItems,
            "nativeHint": false,
            "paged": false,
            "distribution": distribution.join(" · "),
            "totalSize": summary && summary.totalSize !== undefined ? summary.totalSize : 0,
            "kindCount": kinds.length
        }]
        for (let k = 0; k < kinds.length; ++k) {
            const kind = kinds[k]
            const items = buckets[kind]
            items.sort(function (left, right) {
                return String(left.name).toLowerCase() < String(right.name).toLowerCase() ? -1 : 1
            })
            const limit = sectionLimits[kind] === undefined ? 6 : sectionLimits[kind]
            out.push({
                "kind": kind,
                "title": sectionTitle(kind),
                "count": items.length,
                "shown": Math.min(items.length, limit),
                "overflow": Math.max(0, items.length - limit),
                "items": items.slice(0, limit),
                "nativeHint": (kind === "pdf" || kind === "office")
            })
        }
        return out
    }

    /// 混选模式：多于一种预览类型时才纵向堆叠。
    /// 工具栈永远是预览侧的唯一布局（没有选中时由外层显示"未选中"）。
    readonly property bool sectionsMode: true

    /// 验收用：每组 { kind, count, shown, overflow }。
    readonly property var sectionsState: {
        const out = []
        for (let i = 0; i < sections.length; ++i) {
            const section = sections[i]
            out.push({ "kind": section.kind, "count": section.count,
                       "shown": section.shown, "overflow": section.overflow })
        }
        return out
    }

    /// 验收用：顶部汇总 { total, totalSize, kindCount }。
    readonly property var summaryState: {
        const entries = groupingEntries
        // 合计大小沿用既有的采样统计（summary.totalSize，最多 200 项）：为了这一行去 stat
        // 1000 个文件不值得，宁可少而准。
        let totalSize = summary && summary.totalSize !== undefined ? summary.totalSize : 0
        const kinds = ({})
        for (let i = 0; i < entries.length; ++i) {
            const entry = entries[i]
            if (totalSize === 0 && entry.size > 0) {
                totalSize += entry.size
            }
            kinds[previewKindOf(entry.path, entry.isDir === true)] = true
        }
        let kindCount = 0
        for (const key in kinds) {
            kindCount += 1
        }
        return ({ "total": entries.length, "totalSize": totalSize, "kindCount": kindCount })
    }

    /// 图片组缩略图的 Image.status（0 Null / 1 Ready / 2 Loading / 3 Error）。
    /// 缩略图走 image://thumbnail/<percent-encoded path>——这是 main.cpp 里注册的 provider 名，
    /// 之前写成 shell-thumb-path 是空白的直接原因（provider 不存在，Image 永远拿不到图）。
    property var thumbStatus: ({})
    property var thumbUrls: []

    function thumbUrl(path) {
        return "image://thumbnail/" + encodeURIComponent(String(path || ""))
    }

    function reportThumbStatus(path, status) {
        const next = ({})
        for (const key in thumbStatus) {
            next[key] = thumbStatus[key]
        }
        next[path] = status
        thumbStatus = next
    }

    /// 验收用：图片组前 N 个缩略图的状态与 URL（顺序与组内一致）。
    function imageThumbState(limit) {
        const statuses = []
        const urls = []
        for (let i = 0; i < sections.length; ++i) {
            if (sections[i].kind !== "image") {
                continue
            }
            const items = sections[i].items
            for (let k = 0; k < items.length && k < limit; ++k) {
                const path = items[k].path
                statuses.push(thumbStatus[path] === undefined ? 0 : thumbStatus[path])
                urls.push(thumbUrl(path))
            }
            break
        }
        return { "statuses": statuses, "urls": urls }
    }

    // ---- 每组的"当前文件"（分组模式 = 每组一个完整预览工具）----------------

    /// kind → 当前显示第几个（0 基）。每组独立：图片翻到第 3 张不影响 PDF 翻到第 2 个。
    property var sectionIndexes: ({})
    /// 当前聚焦的组（kind）。为空时左右键维持原来的全局语义。
    property string sectionFocus: ""
    /// 原生宿主状态：pending（还没挂）/ ready（已挂上）/ failed（宿主报错）。
    property string pdfHostStatus: "pending"
    /// 宿主给的人话状态（文件不存在 / 没有该扩展的处理器 / 启动失败 0x…）。
    property string pdfHostStatusText: ""
    /// PDF 工具：位图渲染状态（loading / ok / failed）与当前文件的页数。
    /// 与 pdfHostStatus 不是一回事：PDF 已改成 PdfRender 位图（image://pdfpage），不再走宿主。
    property string pdfRenderStatus: "loading"
    property string pdfRenderError: ""
    property int pdfPageCount: 0
    /// path → 当前页（多页 PDF 的页内翻页；切文件重置到 0）。
    property var pdfPages: ({})

    /// 把某个 PDF/Office section 的容器挂到宿主池槽位上。
    /// 槽位由 section 自己 acquire（每 section 一个 IPreviewHandler + 独立子窗口），
    /// 这里只负责"切文件时 detach 旧路径再 attach 新路径"。
    function attachNative(slotId, container, path) {
        if (slotId <= 0 || !container || String(path).length === 0) {
            return
        }
        previewHostPool.detach(slotId)
        if (previewHostPool.attach(slotId, container, String(path))) {
            pdfHostStatus = "ready"
        } else {
            pdfHostStatus = "failed"
        }
        pdfHostStatusText = previewHostPool.statusTextOf(slotId)
    }

    function releaseNative(slotId) {
        if (slotId > 0) {
            previewHostPool.release(slotId)
        }
    }

    function sectionIndexOf(kind) {
        const size = sectionSize(kind)
        const raw = sectionIndexes[kind]
        const index = raw === undefined ? 0 : Number(raw)
        if (!(index >= 0)) {
            return 0
        }
        return size > 0 ? Math.min(index, size - 1) : 0
    }

    /// 某组有多少项（sections 已经是"分组后"的结果）。
    function sectionSize(kind) {
        for (let i = 0; i < sections.length; ++i) {
            if (sections[i].kind === kind) {
                return sections[i].items.length
            }
        }
        return 0
    }

    /// 各组当前项（文件）的路径。
    function sectionCurrentPath(kind) {
        for (let i = 0; i < sections.length; ++i) {
            const section = sections[i]
            if (section.kind !== kind) {
                continue
            }
            const index = sectionIndexOf(kind)
            return section.items.length > index ? section.items[index].path : ""
        }
        return ""
    }

    /// 内容区高度：图片/PDF/Office 给足（≥220），文本/文件夹/视频紧凑一些。
    function sectionBodyHeight(kind) {
        if (kind === "info") {
            return 260
        }
        if (kind === "image" || kind === "pdf" || kind === "office") {
            return 220
        }
        if (kind === "text") {
            // 10 行等宽小字 + 文件名，120 装不下会压到下一组标题上。
            return 156
        }
        if (kind === "video") {
            // 控制条 28 + 画面：150 只剩 122，16:9 只能瞄一眼；200 给到 172 才够看。
            return 200
        }
        return 120
    }

    /// 工具段的最小/最大高度：最大留 96 给其它段，避免一段把整块面板吃光。
    function toolMinHeight() {
        return 96
    }

    function toolMaxHeight() {
        return Math.max(toolMinHeight(), preview.height - 96)
    }

    /// 工具段的实际正文高度：默认 sectionBodyHeight(kind)，拖拽过就用记忆值并夹取。
    function toolHeight(kind) {
        const stored = toolHeights[kind]
        const base = stored === undefined ? sectionBodyHeight(kind) : Number(stored)
        const wanted = isFinite(base) && base > 0 ? base : sectionBodyHeight(kind)
        return Math.max(toolMinHeight(), Math.min(toolMaxHeight(), wanted))
    }

    /// 改某段高度的唯一入口（拖拽把手、toolResize 探针都走它）：next 是绝对像素值。
    function applyToolHeight(kind, next) {
        const name = String(kind || "")
        if (name.length === 0) {
            return ({ "ok": false })
        }
        const clampMin = toolMinHeight()
        const clampMax = toolMaxHeight()
        const value = Math.max(clampMin, Math.min(clampMax, Math.round(Number(next) || 0)))
        const map = ({})
        for (const key in toolHeights) {
            map[key] = toolHeights[key]
        }
        map[name] = value
        toolHeights = map
        return ({ "kind": name, "height": value, "min": clampMin, "max": clampMax })
    }

    /// 相对当前高度增减（toolResize 探针用；与拖拽共用 applyToolHeight 的夹取）。
    function resizeTool(kind, delta) {
        return applyToolHeight(kind, toolHeight(kind) + Number(delta || 0))
    }

    /// 展开/还原某段：展开时该段占满视口、其它段隐藏；Esc 与标题行按钮都走这里。
    function toggleToolExpand(kind) {
        const target = String(kind || "")
        expandedKind = expandedKind === target ? "" : target
        return ({ "expandedKind": expandedKind })
    }

    /// 展开段的正文高度：视口减去标题行/间距/边距，段内滚动仍然可用。
    function expandedBodyHeight() {
        return Math.max(toolMinHeight(), sectionsFlick.height - 34)
    }

    /// 图片旋转/镜像的唯一入口：标题行按钮与 imageTransform 探针都走它。
    function transformImage(op, value) {
        const action = String(op || "")
        if (action === "rotate") {
            const step = Math.round(Number(value) || 90)
            imageRotation = ((imageRotation + step) % 360 + 360) % 360
        } else if (action === "flipH") {
            imageFlipH = !imageFlipH
        } else if (action === "flipV") {
            imageFlipV = !imageFlipV
        } else if (action === "reset") {
            imageRotation = 0
            imageFlipH = false
            imageFlipV = false
        }
        return ({ "rotation": imageRotation, "flipH": imageFlipH, "flipV": imageFlipV })
    }

    function resetImageTransform() {
        imageRotation = 0
        imageFlipH = false
        imageFlipV = false
    }

    /// PDF 当前页（path → 页号）。
    function pdfPageOf(path) {
        const page = pdfPages[String(path)]
        return page === undefined ? 0 : Number(page)
    }

    /// 设置某 PDF 的当前页（夹到 [0, pageCount-1]）。
    function setPdfPage(path, page) {
        const name = String(path)
        if (name.length === 0) {
            return 0
        }
        const total = Math.max(1, pdfPageCount)
        const next = Math.max(0, Math.min(total - 1, Math.round(Number(page) || 0)))
        const map = ({})
        for (const key in pdfPages) {
            map[key] = pdfPages[key]
        }
        map[name] = next
        pdfPages = map
        return next
    }

    /// PDF 位图状态入口：Image.status 变化时调用。
    /// ok 时向 C++ 问一次 renderPageInfo 拿页数（缓存命中 0–2ms）；failed 时把 error 文案存下来。
    function updatePdfRenderState(path, page, width, imageStatus) {
        if (String(path).length === 0) {
            pdfRenderStatus = "loading"
            pdfRenderError = ""
            pdfPageCount = 0
            return
        }
        if (imageStatus === Image.Loading || imageStatus === Image.Null) {
            pdfRenderStatus = "loading"
            return
        }
        if (imageStatus === Image.Error) {
            const failed = pdfRender.renderPageInfo(String(path), Number(page) || 0,
                                                    Math.max(64, Math.round(Number(width) || 0)))
            pdfRenderStatus = "failed"
            pdfRenderError = failed && failed.error ? String(failed.error) : qsTr("PDF 渲染失败")
            return
        }
        const info = pdfRender.renderPageInfo(String(path), Number(page) || 0,
                                              Math.max(640, Math.round(Number(width) || 0)))
        if (!info || info.ok !== true) {
            pdfRenderStatus = "failed"
            pdfRenderError = info && info.error ? String(info.error) : qsTr("PDF 渲染失败")
            if (info && info.pageCount !== undefined) {
                pdfPageCount = Number(info.pageCount) || 0
            }
            return
        }
        pdfRenderStatus = "ok"
        pdfRenderError = ""
        pdfPageCount = Number(info.pageCount) || 1
    }

    /// 验收用：每段 { kind, height, expanded }（toolResize/toolExpand 的直接断言依据）。
    readonly property var toolsState: {
        const out = []
        for (let i = 0; i < sections.length; ++i) {
            const kind = sections[i].kind
            out.push({ "kind": kind,
                       "height": preview.toolHeight(kind),
                       "expanded": preview.expandedKind === kind })
        }
        return out
    }

    /// DEV ONLY：把分组视图滚到底/顶（截图排查用，纯设置 contentY，不模拟输入事件）。
    function devScrollSectionsTo(where) {
        if (!sectionsView.visible) {
            return ({ "ok": false, "visible": false })
        }
        const max = Math.max(0, sectionsFlick.contentHeight - sectionsFlick.height)
        const target = String(where) === "bottom" ? max
                     : (String(where) === "mid" ? Math.round(max / 2) : 0)
        sectionsFlick.contentY = target
        return ({ "ok": true, "contentY": sectionsFlick.contentY, "max": max })
    }

    /// 切某一组的前后一项。**翻页按钮、左右键、DEV 探针都走这一个函数。**
    function stepSection(kind, delta) {
        if (String(kind) === "image" || String(kind) === "pdf") {
            // 组内翻页也是"换文件"：旋转/镜像复位，避免角度错位到下一张。
            resetImageTransform()
        }
        // PDF 多页：左右键先在页内翻页，到首/末页再切文件（与阅读器语义一致）。
        // 页数来自 renderPageInfo；单页 PDF 或未知页数时直接走"切文件"。
        if (String(kind) === "pdf") {
            const path = sectionCurrentPath("pdf")
            const total = Math.max(1, pdfPageCount)
            const current = pdfPageOf(path)
            const target = current + Math.sign(delta)
            if (path.length > 0 && total > 1 && target >= 0 && target < total) {
                setPdfPage(path, target)
                focusSection("pdf")
                return
            }
            if (path.length > 0) {
                setPdfPage(path, 0)
            }
        }
        const size = sectionSize(kind)
        if (size <= 1) {
            return
        }
        const next = Math.max(0, Math.min(size - 1, sectionIndexOf(kind) + Math.sign(delta)))
        if (next === sectionIndexOf(kind)) {
            return
        }
        const map = ({})
        for (const key in sectionIndexes) {
            map[key] = sectionIndexes[key]
        }
        map[kind] = next
        sectionIndexes = map
        sectionFocus = kind
        if (kind === "text") {
            const path = sectionCurrentPath("text")
            if (path !== sectionTextPath) {
                sectionTextPath = path
                sectionTextSnippet = path.length > 0 ? inspector.readTextPreview(path) : ""
            }
        }
        focusSection(kind)
    }

    function focusSection(kind) {
        sectionFocus = kind
    }

    /// 验收用：每组 {kind,count,index,currentName}。
    readonly property var sectionsToolState: {
        const out = []
        for (let i = 0; i < sections.length; ++i) {
            const section = sections[i]
            const index = sectionIndexOf(section.kind)
            const items = section.items
            out.push({
                "kind": section.kind,
                "count": section.count,
                "index": index,
                "currentName": items.length > index ? items[index].name : ""
            })
        }
        return out
    }

    /// 分组模式下左右键由**聚焦的那一组**响应；没聚焦时返回 false，
    /// 让全局（图片查看器）的 Left/Right 继续生效。
    readonly property bool sectionKeysActive: sectionsMode && sectionFocus.length > 0

    Shortcut {
        sequence: "Left"
        enabled: preview.sectionKeysActive
        onActivated: preview.stepSection(preview.sectionFocus, -1)
    }

    Shortcut {
        sequence: "Right"
        enabled: preview.sectionKeysActive
        onActivated: preview.stepSection(preview.sectionFocus, 1)
    }

    /// 展开态的退出口：Esc 与标题行按钮走同一个 toggleToolExpand。
    Shortcut {
        sequence: "Escape"
        enabled: preview.expandedKind.length > 0
        onActivated: preview.toggleToolExpand(preview.expandedKind)
    }

    /// 点条目 = 选中该文件（同步主列表）；双击 = 系统默认程序打开。
    signal selectPathRequested(string path)
    signal openPathRequested(string path)
    /// web 页面回传的复制路径 / 打开设置页 / 快捷键 / 未知命令：
    /// PreviewPanel 只发信号，剪贴板、设置窗口、窗口级动作都由 Main 落地。
    signal copyPathRequested(string path)
    signal settingsRequested()
    signal acceleratorRequested(string name)
    signal webCommandFailed(string name)

    FileInspector {
        id: inspector
    }

    PreviewHost {
        id: nativeHost
    }

    function extensionOf(path) {
        var dot = path.lastIndexOf(".")
        var backSlash = path.lastIndexOf("\\")
        var slash = path.lastIndexOf("/")
        if (dot < 0 || dot < backSlash || dot < slash) {
            return ""
        }
        return path.substring(dot + 1).toLowerCase()
    }

    function wantsNative(path) {
        return nativeExtensions.indexOf(extensionOf(path)) >= 0
    }

    function baseName(path) {
        const cut = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"))
        return cut >= 0 ? path.substring(cut + 1) : path
    }

    /// 逐段编码：文件名里的空格与 # 直接拼进 URL 会被当成片段/锚点；
    /// 盘符里的冒号必须原样留着，否则 file:///D%3A/... 不是合法的本地 URL。
    function fileUrl(path) {
        const segments = path.replace(/\\/g, "/").split("/")
        return "file:///" + segments.map(function (segment, index) {
            return (index === 0 && segment.length === 2 && segment.charAt(1) === ":")
                   ? segment : encodeURIComponent(segment)
        }).join("/")
    }

    function formatSize(bytes) {
        if (bytes < 1024) {
            return bytes + qsTr(" 字节")
        }
        const units = ["KB", "MB", "GB", "TB"]
        let value = bytes / 1024
        let unit = 0
        while (value >= 1024 && unit < units.length - 1) {
            value /= 1024
            unit += 1
        }
        return (value >= 100 ? value.toFixed(0) : value.toFixed(1)) + " " + units[unit]
    }

    /// 选择集的来源优先级：--demo-preview → 文件窗格的选中集 → 单路径入口。
    function resolveTargets() {
        if (demoPath.length > 0) {
            return [demoPath]
        }
        if (previewPaths && previewPaths.length > 0) {
            return previewPaths.slice()
        }
        return filePath.length > 0 ? [filePath] : []
    }

    /// 图标资源虽然也算图片（.ico），但不进查看器：查看器会把内嵌的小尺寸直接放大，
    /// 而图标预览块拿到的是系统给的 256 大图，两者并存只会让同一批文件有两种观感。
    function everyImage(paths) {
        for (let i = 0; i < paths.length; ++i) {
            const path = paths[i]
            if (!inspector.isImage(path) || iconExtensions.indexOf(extensionOf(path)) >= 0) {
                return false
            }
        }
        return true
    }

    /// 多选汇总。名称直接取自路径（不 stat），体积与类型按 summaryLimit 采样：
    /// 宁可明确写"仅统计前 N 项"，也不要给一个看起来完整、实际只是前一段的错数。
    function summarize(paths) {
        const scanned = Math.min(paths.length, summaryLimit)
        const kinds = ({})
        let totalSize = 0
        for (let i = 0; i < scanned; ++i) {
            const info = inspector.info(paths[i])
            if (!info || info.name === undefined) {
                continue
            }
            if (!info.isDir) {
                totalSize += info.size || 0
            }
            const kind = info.isDir
                       ? qsTr("文件夹")
                       : (info.extension.length > 0 ? info.extension.toUpperCase() : qsTr("无扩展名"))
            kinds[kind] = (kinds[kind] || 0) + 1
        }

        const entries = []
        for (const kind in kinds) {
            entries.push({ "kind": kind, "count": kinds[kind] })
        }
        entries.sort(function (left, right) { return right.count - left.count })
        const parts = []
        for (let i = 0; i < Math.min(entries.length, 3); ++i) {
            parts.push(entries[i].kind + " ×" + entries[i].count)
        }
        if (entries.length > 3) {
            parts.push("…")
        }

        const names = []
        const shown = Math.min(paths.length, nameLimit)
        for (let i = 0; i < shown; ++i) {
            names.push(baseName(paths[i]))
        }

        return ({
            "count": paths.length,
            "scanned": scanned,
            // 数值版合计：混选汇总行要用数字而不是"3.2 KB"这样的字符串。
            "totalSize": totalSize,
            "sizeText": formatSize(totalSize),
            "typeText": parts.join("  ·  "),
            "names": names,
            "more": paths.length - shown
        })
    }

    function refresh() {
        if (refreshing) {
            return
        }
        refreshing = true
        const paths = resolveTargets()
        collection = paths
        if (previewIndex < 0 || previewIndex >= paths.length) {
            // 集合变小（取消选中 / 换目录）时把序号夹回来；赋相同的值不会再次触发刷新。
            previewIndex = 0
        }
        const index = (previewIndex >= 0 && previewIndex < paths.length) ? previewIndex : 0
        allImages = paths.length > 0 && paths.length <= viewerLimit && everyImage(paths)
        summary = multiSelection ? summarize(paths) : ({})
        // 选择集变了就重挂缩略图：状态表清空，等新的 Image 各自回报。
        thumbStatus = ({})
        // 混选里的文本组只读第一个文本文件，且只读一次（sectionTextPath 不变就不重复读盘）。
        if (sectionsMode) {
            let firstText = ""
            for (let i = 0; i < sections.length; ++i) {
                if (sections[i].kind === "text" && sections[i].items.length > 0) {
                    firstText = sections[i].items[0].path
                    break
                }
            }
            if (firstText !== sectionTextPath) {
                sectionTextPath = firstText
                sectionTextSnippet = firstText.length > 0 ? inspector.readTextPreview(firstText) : ""
            }
        } else if (sectionTextPath.length > 0) {
            sectionTextPath = ""
            sectionTextSnippet = ""
        }
        applyTarget(paths.length > 0 ? paths[index] : "")
        // 换选择集就复位图片旋转/镜像：上一张的角度不该带到下一张。
        resetImageTransform()
        refreshing = false
    }

    /// 把某个路径装进面板状态：属性、文本内容、原生宿主都按它重置。
    function applyTarget(target) {
        activePath = target
        videoFrameFailed = false
        iconFailed = false

        if (target.length === 0) {
            fileInfo = ({})
            textContent = ""
            imageFile = false
            textFile = false
            videoFile = false
            iconFile = false
            nativeHost.detach()
            nativePath = ""
            return
        }

        fileInfo = inspector.info(target)
        imageFile = inspector.isImage(target)
        // 多选聚合时"第一项的文本内容"没有意义，别让文本视图抢掉汇总的位置。
        textFile = !imageFile && !aggregateMode && inspector.isText(target)
        videoFile = videoExtensions.indexOf(extensionOf(target)) >= 0
        iconFile = !aggregateMode && fileInfo.isDir !== true
                   && iconExtensions.indexOf(extensionOf(target)) >= 0
        textContent = textFile ? inspector.readTextPreview(target) : ""
        tryNative()
    }

    function tryNative() {
        const target = activePath
        // web 后端接管时原生宿主一律不挂：原生子窗口永远盖在 Qt 场景之上，会压住 webHost。
        if (preview.webActive) {
            nativeHost.detach()
            nativePath = ""
            return
        }
        // sectionsMode（多类型混选）也一律不挂原生宿主：见文件头的"只有一个原生子窗口"说明。
        if (target.length === 0 || aggregateMode || sectionsMode || !wantsNative(target)) {
            nativeHost.detach()
            nativePath = ""
            return
        }
        if (nativeHost.state === PreviewHost.Previewing && nativePath === target) {
            return
        }
        // 面板刚创建时布局还没跑完，容器是 0×0；等真有了尺寸再挂宿主。
        if (nativeArea.width < 1 || nativeArea.height < 1) {
            if (attachAttempts < 20) {
                attachAttempts += 1
                layoutRetry.restart()
            }
            return
        }
        attachAttempts = 0
        nativePath = nativeHost.attach(nativeArea, target) ? target : ""
    }

    /// 选择集/目录变化后下发给 Web 后端。防抖：连续选多项/快速导航只发最后一次。
    function queueWebSync() {
        if (!preview.webActive) {
            return
        }
        webSyncTimer.restart()
    }

    function syncWebSelection() {
        if (!preview.webActive || typeof webSurface === "undefined" || !webSurface) {
            return
        }
        const roots = []
        if (preview.rootDir.length > 0) {
            roots.push(preview.rootDir)
        }
        const items = []
        const paths = preview.resolveTargets()
        for (let i = 0; i < paths.length; ++i) {
            const path = String(paths[i])
            if (path.length === 0) {
                continue
            }
            const info = inspector.info(path)
            const isDir = info && info.isDir === true
            items.push({ "path": path,
                         "name": info && info.name !== undefined && String(info.name).length > 0
                                 ? String(info.name) : preview.baseName(path),
                         "size": info && info.size !== undefined ? Number(info.size) : 0,
                         "kind": preview.previewKindOf(path, isDir) })
            const cut = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"))
            const dir = cut > 0 ? path.substring(0, cut) : ""
            if (dir.length > 0 && roots.indexOf(dir) < 0) {
                roots.push(dir)
            }
        }
        webSurface.setAllowedRoots(roots)
        webSurface.setSelection(items)
        preview.refreshWebState()
    }

    /// Web 后端状态：failed: 开头就回退原生工具栈（记日志，不静默）。
    function refreshWebState() {
        if (typeof webSurface === "undefined" || !webSurface) {
            return
        }
        preview.webState = String(webSurface.backendState)
        const report = webSurface.probeReport()
        if (report && report.bounds !== undefined) {
            preview.webBounds = report.bounds
        }
        if (preview.webState === "ready") {
            // 页面 ready 之前 post 过去的 selection 可能被丢：ready 后补发一次
            // （setSelection 不触发导航/ready，不会自激）。
            preview.queueWebSync()
        }
        if (preview.webState.indexOf("failed:") === 0 && !preview.webFallback) {
            preview.webFallback = true
            console.warn("[preview] web backend failed, falling back to native:", preview.webState)
            webSurface.destroySurface()
            preview.refresh()
        }
    }

    /// 页面 → 宿主命令：映射到现有动作；未知命令记日志并回 ok=false（页面据此提示）。
    function handleWebCommand(name, payload) {
        preview.webCommandCount += 1
        const path = payload && payload.path !== undefined && String(payload.path).length > 0
                     ? String(payload.path) : String(preview.activePath)
        if (name === "open") {
            if (path.length > 0) {
                preview.openPathRequested(path)
                return true
            }
        } else if (name === "reveal") {
            if (path.length > 0) {
                preview.selectPathRequested(path)
                return true
            }
        } else if (name === "copyPath") {
            if (path.length > 0) {
                preview.copyPathRequested(path)
                return true
            }
        } else if (name === "openSettingsPage") {
            preview.settingsRequested()
            return true
        }
        console.warn("[preview] unknown web command:", name)
        preview.webCommandFailed(String(name))
        return false
    }

    /// 页面 → 宿主快捷键：复用窗口级同一套逻辑（Main 里 switch 到现有函数）。
    function handleWebAccelerator(name) {
        if (String(name).length === 0) {
            return
        }
        preview.acceleratorRequested(String(name))
    }

    /// 在查看器里前后翻一项。只移动预览序号，绝不碰文件列表的选中集。
    function step(delta) {
        if (collection.length < 2) {
            return
        }
        previewIndex = (previewIndex + delta + collection.length) % collection.length
    }

    /// 与 Main.qml 的 textInputFocused() 同一判据：带 text 属性的焦点项就是输入框。
    function textInputFocused() {
        const window = Window.window
        const item = window ? window.activeFocusItem : null
        return item !== null && item !== undefined && item.text !== undefined
    }

    /// Shortcut 是窗口级、不看焦点的，所以必须自己避让输入框：
    /// 查看器开着的时候，地址栏和搜索框里的光标移动不能被 ←/→ 吃掉。
    readonly property bool navKeysActive: viewerMode && collection.length > 1 && !textInputFocused()

    Shortcut {
        sequence: "Left"
        enabled: preview.navKeysActive
        onActivated: preview.step(-1)
    }

    Shortcut {
        sequence: "Right"
        enabled: preview.navKeysActive
        onActivated: preview.step(1)
    }

    /// Web 选择集下发防抖：连续多选/快速导航只发最后一次。
    Timer {
        id: webSyncTimer
        interval: 90
        repeat: false
        onTriggered: preview.syncWebSelection()
    }

    /// Web 后端信号：页面命令 / 快捷键 / 状态（failed: 时回退 native）。
    Connections {
        target: typeof webSurface !== "undefined" ? webSurface : null
        ignoreUnknownSignals: true
        function onCommand(name, payload) {
            preview.handleWebCommand(String(name), payload)
        }
        function onAccelerator(name) {
            preview.handleWebAccelerator(String(name))
        }
        function onStateChanged() {
            preview.refreshWebState()
        }
    }

    /// 后端切换（设置里改 preview.backend）时：挂上/拆掉 Web 表面，并让 native 工具栈按新路径重建。
    onWebActiveChanged: {
        if (preview.webActive) {
            if (typeof webSurface !== "undefined" && webSurface && webHost) {
                if (!webSurface.attach(webHost)) {
                    preview.webFallback = true
                    console.warn("[preview] web backend attach failed, falling back to native")
                    return
                }
                webSurface.navigatePreview()
            }
            preview.queueWebSync()
        } else if (typeof webSurface !== "undefined" && webSurface) {
            webSurface.destroySurface()
            preview.refresh()
        }
    }

    onFilePathChanged: refresh()
    onPreviewPathsChanged: {
        refresh()
        preview.queueWebSync()
    }
    onPreviewEntriesChanged: preview.queueWebSync()
    onRootDirChanged: preview.queueWebSync()
    onPreviewIndexChanged: refresh()

    onVisibleChanged: {
        if (!visible) {
            // 面板被折叠/窗口被隐藏时立刻拆掉原生子窗口，否则它会残留在屏幕上。
            nativeHost.detach()
            nativePath = ""
        } else if (componentReady) {
            tryNative()
            // 面板重新可见：把选择集补给页面（首次展示也走这里）。
            preview.queueWebSync()
        }
    }

    Component.onCompleted: {
        componentReady = true
        refresh()
    }

    Component.onDestruction: {
        nativeHost.detach()
        if (typeof webSurface !== "undefined" && webSurface) {
            webSurface.destroySurface()
        }
    }

    Timer {
        id: layoutRetry
        interval: 40
        repeat: false
        onTriggered: preview.tryNative()
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Label {
            Layout.fillWidth: true
            Layout.leftMargin: 12
            Layout.rightMargin: 12
            Layout.topMargin: 12
            Layout.bottomMargin: 6
            text: qsTr("预览")
            font.pixelSize: 11
            color: "#7f868c"
        }

        Item {
            id: contentArea
            Layout.fillWidth: true
            Layout.fillHeight: true

            /// Web 预览后端：WebView2 原生子窗口铺在这个 Item 上。几何/显隐由 C++ 跟随容器，
            /// QML 不手算坐标；面板折叠/分栏变化都由 attach 内部处理。
            Item {
                id: webHost
                anchors.fill: parent
                visible: preview.webActive
                Component.onCompleted: {
                    if (preview.webBackend && typeof webSurface !== "undefined" && webSurface) {
                        if (!webSurface.attach(webHost)) {
                            // 创建/绑定失败（没有 WebView2 运行时等）：不静默，直接回退原生工具栈。
                            preview.webFallback = true
                            console.warn("[preview] web backend attach failed, falling back to native")
                            return
                        }
                        webSurface.navigatePreview()
                        preview.queueWebSync()
                    }
                }
            }

            // 原生预览的落点。预览处理器把子窗口塞进这个矩形，永远盖在 Qt 场景之上；
            // 所以它只覆盖内容区，绝不跨越面板标题，也不在这块区域上画任何 QML 浮层。
            Item {
                id: nativeArea
                anchors.fill: parent
            }

            // 降级内容：查看器 / 文本 / 属性或汇总。原生预览接管时整体隐藏，免得子窗口下漏出旧像素。
            Item {
                id: fallback
                anchors.fill: parent
                visible: !preview.nativeActive && !preview.webActive

                /// —— 图片查看器：选择集里全是图片时的聚合视图 ——
                Item {
                    id: viewer
                    anchors.fill: parent
                    visible: preview.viewerMode
                    /// 多张才需要索引条；单张只留文件名那一行。
                    readonly property bool paged: preview.collection.length > 1

                    Image {
                        id: viewerImage
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.top: parent.top
                        anchors.bottom: viewerBar.top
                        anchors.margins: 8
                        source: preview.viewerMode ? preview.fileUrl(preview.activePath) : ""
                        fillMode: Image.PreserveAspectFit
                        asynchronous: true
                        cache: false
                    }

                    Rectangle {
                        id: viewerBar
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        height: 30
                        color: "transparent"

                        RowLayout {
                            anchors.fill: parent
                            anchors.leftMargin: 8
                            anchors.rightMargin: 8
                            spacing: 2

                            IconButton {
                                visible: viewer.paged
                                iconName: "chevron-right"
                                rotation: 180
                                size: 22
                                iconSize: 12
                                toolTip: qsTr("上一张  ←")
                                focusPolicy: Qt.NoFocus
                                onClicked: preview.step(-1)
                            }

                            Label {
                                visible: viewer.paged
                                text: (preview.previewIndex + 1) + " / " + preview.collection.length
                                font.pixelSize: 11
                                color: "#d8d8d8"
                            }

                            IconButton {
                                visible: viewer.paged
                                iconName: "chevron-right"
                                size: 22
                                iconSize: 12
                                toolTip: qsTr("下一张  →")
                                focusPolicy: Qt.NoFocus
                                onClicked: preview.step(1)
                            }

                            Label {
                                Layout.fillWidth: true
                                Layout.leftMargin: viewer.paged ? 6 : 0
                                text: preview.fileInfo.name || ""
                                elide: Text.ElideMiddle
                                font.pixelSize: 11
                                color: "#9aa0a6"
                            }

                            Label {
                                visible: preview.fileInfo.isDir === false
                                text: preview.formatSize(preview.fileInfo.size || 0)
                                font.pixelSize: 11
                                color: "#7f868c"
                            }
                        }
                    }
                }

                /// —— 文本 ——
                Flickable {
                    id: textFlickable
                    visible: preview.textFile
                    anchors.fill: parent
                    anchors.margins: 8
                    clip: true
                    flickableDirection: Flickable.HorizontalAndVerticalFlick
                    contentWidth: codeText.implicitWidth
                    contentHeight: codeText.implicitHeight
                    ScrollBar.vertical: ScrollBar {}
                    ScrollBar.horizontal: ScrollBar {}

                    TextEdit {
                        id: codeText
                        width: Math.max(textFlickable.width, implicitWidth)
                        text: preview.textContent
                        textFormat: TextEdit.PlainText
                        readOnly: true
                        wrapMode: TextEdit.NoWrap
                        selectByMouse: true
                        font.family: "Cascadia Mono"
                        font.pixelSize: 11
                        color: "#d8d8d8"
                        leftPadding: 6
                        topPadding: 4
                    }
                }

                /// —— 属性（单选）/ 汇总（多选）——
                Flickable {
                    id: propsFlick
                    visible: !preview.viewerMode && !preview.textFile
                    anchors.fill: parent
                    anchors.margins: 12
                    clip: true
                    contentWidth: width
                    contentHeight: details.implicitHeight
                    ScrollBar.vertical: ScrollBar {}

                    ColumnLayout {
                        id: details
                        width: propsFlick.width
                        spacing: 6

                        /// 视频：交给 VideoPreviewTool（自带 MediaPlayer + 控制条 + 失败降级）。
                        /// 与分组视频段的 Loader 互斥 active：同一时刻只解一路视频。
                        Item {
                            Layout.fillWidth: true
                            Layout.preferredHeight: Math.min(260, details.width * 0.62)
                            visible: preview.videoFile && !preview.sectionsMode
                            Loader {
                                anchors.fill: parent
                                active: preview.videoFile && !preview.sectionsMode
                                sourceComponent: Component {
                                    VideoPreviewTool { currentPath: preview.activePath }
                                }
                            }
                        }

                        /// —— 图标资源（.exe/.dll/.ico/.lnk/.msi）：按路径问 Shell 要 256 的大图标 ——
                        /// 与视频帧同一套降级约定：provider 未注册或这个文件取不到图标就置位，
                        /// 退回文字属性，绝不留一块黑底。
                        Image {
                            id: iconPreview
                            readonly property real side: Math.min(256, details.width)
                            Layout.alignment: Qt.AlignHCenter
                            Layout.preferredWidth: side
                            Layout.preferredHeight: side
                            visible: preview.iconFile && !preview.iconFailed
                            source: visible
                                    ? "image://shell-icon-path/" + encodeURIComponent(preview.activePath)
                                      + "?badge=1"
                                    : ""
                            sourceSize.width: 256
                            sourceSize.height: 256
                            fillMode: Image.PreserveAspectFit
                            asynchronous: true
                            cache: false
                            onStatusChanged: if (status === Image.Error) preview.iconFailed = true
                        }

                        Label {
                            Layout.fillWidth: true
                            visible: preview.iconFile && preview.iconFailed
                            text: qsTr("图标不可用")
                            font.pixelSize: 10
                            color: "#7f868c"
                            wrapMode: Text.Wrap
                        }

                        Label {
                            Layout.fillWidth: true
                            text: preview.multiSelection
                                  ? qsTr("已选 %1 项").arg(preview.summary.length === undefined
                                                          ? preview.collection.length : preview.summary.count)
                                  : (preview.fileInfo.name ? preview.fileInfo.name : qsTr("未选中文件"))
                            elide: Text.ElideMiddle
                            font.pixelSize: 13
                            wrapMode: Text.Wrap
                        }

                        /// 单选：文件属性。
                        GridLayout {
                            Layout.fillWidth: true
                            columns: 2
                            columnSpacing: 10
                            rowSpacing: 6
                            visible: !preview.multiSelection && !!preview.fileInfo.name

                            Label { text: qsTr("类型"); font.pixelSize: 11; color: "#7f868c" }
                            Label { text: preview.fileInfo.typeText || ""; font.pixelSize: 11 }
                            Label { text: qsTr("大小"); font.pixelSize: 11; color: "#7f868c" }
                            Label { text: preview.fileInfo.isDir ? qsTr("—") : (preview.fileInfo.size || 0) + qsTr(" 字节"); font.pixelSize: 11 }
                            Label { text: qsTr("修改"); font.pixelSize: 11; color: "#7f868c" }
                            Label { text: preview.fileInfo.modified ? Qt.formatDateTime(preview.fileInfo.modified, "yyyy-MM-dd HH:mm") : ""; font.pixelSize: 11 }
                            Label { text: qsTr("路径"); font.pixelSize: 11; color: "#7f868c" }
                            Label {
                                text: preview.fileInfo.path || ""
                                font.pixelSize: 11
                                wrapMode: Text.WrapAnywhere
                                Layout.fillWidth: true
                            }
                        }

                        /// 多选：合计大小 + 类型分布 + 前几项名称。
                        GridLayout {
                            Layout.fillWidth: true
                            columns: 2
                            columnSpacing: 10
                            rowSpacing: 6
                            visible: preview.multiSelection

                            Label { text: qsTr("合计"); font.pixelSize: 11; color: "#7f868c" }
                            Label {
                                Layout.fillWidth: true
                                text: (preview.summary.sizeText || "") + (preview.summary.scanned < preview.summary.count
                                        ? qsTr("（仅统计前 %1 项）").arg(preview.summary.scanned) : "")
                                font.pixelSize: 11
                                wrapMode: Text.Wrap
                            }
                            Label { text: qsTr("类型"); font.pixelSize: 11; color: "#7f868c" }
                            Label {
                                Layout.fillWidth: true
                                text: preview.summary.typeText || ""
                                font.pixelSize: 11
                                wrapMode: Text.Wrap
                            }
                            Label {
                                text: qsTr("名称")
                                font.pixelSize: 11
                                color: "#7f868c"
                                Layout.alignment: Qt.AlignTop
                            }
                            ColumnLayout {
                                Layout.fillWidth: true
                                spacing: 0

                                Label {
                                    Layout.fillWidth: true
                                    text: (preview.summary.names || []).join("\n")
                                    font.pixelSize: 11
                                    wrapMode: Text.WrapAnywhere
                                }
                                Label {
                                    visible: preview.summary.more > 0
                                    text: qsTr("…还有 %1 项").arg(preview.summary.more || 0)
                                    font.pixelSize: 10
                                    color: "#7f868c"
                                }
                            }
                        }
                    }
                }

                /// 原生预览不可用时给出原因：Failed 是红色错误，Unsupported 是灰色说明。
                /// 没有它用户只会看到"预览区是空的"，分不清是格式不支持还是处理器坏了。
                Label {
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.bottom: parent.bottom
                    anchors.margins: 12
                    visible: preview.nativeHintVisible
                    text: preview.nativeStatus
                    color: preview.nativeFailed ? "#e06c75" : "#7f868c"
                    font.pixelSize: 10
                    wrapMode: Text.Wrap
                }
            }
        }
    }    /// 多类型混选：纵向堆叠**完整的预览工具**（每组一个），不是缩略图网格。
    ///
    /// 用户要的是"同时看见两个预览工具"：PDF 工具里左右翻 PDF，图片工具里左右翻图片。
    /// 所以每个 section 自带一份 {index}，标题行右侧是「‹ 2 / 5 ›」，内容只实例化**当前那一个**
    /// 文件（1000 项混选时也只渲染每组的当前项）。
    ///
    /// 键盘：点进某个 section 让它聚焦（sectionFocus），左右键作用于它；焦点为空时左右键维持
    /// 原来的全局语义（图片查看器翻页），互不抢键。
    ///
    /// PDF/Office 需要 C++ 多实例原生宿主（task-53）。宿主接口未就绪时这里显示占位卡片
    /// （图标 + 名称 +「原生预览未就绪」），接口到了把占位换成 PreviewHost 即可。
    Item {
        id: sectionsView
        anchors.fill: parent
        z: 5
        visible: preview.sectionsMode && !preview.webActive

        Rectangle {
            anchors.fill: parent
            /// 完全不透明：否则下面的聚合摘要（N 项 / 类型分布 / 文件名列表）会透上来和分组标题叠字。
            color: "#1b1b1b"
        }

        ColumnLayout {
            anchors.fill: parent
            anchors.margins: 10
            spacing: 8

            Label {
                Layout.fillWidth: true
                text: qsTr("%1 项 · %2 · %3 种类型").arg(preview.summaryState.total)
                      .arg(preview.formatSize(preview.summaryState.totalSize))
                      .arg(preview.summaryState.kindCount)
                font.pixelSize: 11
                color: "#a8aeb4"
                elide: Text.ElideRight
            }

            Flickable {
                id: sectionsFlick
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                contentWidth: width
                contentHeight: sectionsColumn.implicitHeight
                boundsBehavior: Flickable.StopAtBounds

                Column {
                    id: sectionsColumn
                    width: sectionsFlick.width
                    spacing: 12

                    Repeater {
                        model: preview.sections

                        Column {
                            id: sectionColumn
                            required property var modelData
                            width: sectionsColumn.width
                            spacing: 4

                            readonly property var section: modelData
                            readonly property string kind: modelData.kind
                            readonly property int index: preview.sectionIndexOf(modelData.kind)
                            readonly property bool focused: preview.sectionFocus === modelData.kind
                            /// 只有 Office 还用宿主池槽位（PDF 改成 PdfRender 位图，滚动天然跟随，
                            /// 不再 acquire 原生子窗口——那是"PDF 滚动不跟随"的根因）。
                            readonly property bool needsNative: modelData.kind === "office"
                            property int slotId: 0
                            /// 展开某段时其它段整体隐藏（Column 里 invisible 不占位）。
                            visible: preview.expandedKind.length === 0
                                     || preview.expandedKind === modelData.kind

                            /// 把当前文件挂到本 section 的槽位上。
                            /// **首次创建时必须显式调一次**：currentPath 是初始值，不会发 onCurrentPathChanged，
                            /// 只在信号里 attach 会导致"永远 pending"。
                            function scheduleNativeAttach() {
                                if (!needsNative || slotId <= 0 || currentPath.length === 0) {
                                    return
                                }
                                // 等本帧布局跑完再挂：容器还是 0×0 时宿主会挂出一个空窗口。
                                // 把要用的值先捕获下来：展开/隐藏段、换选择集都会销毁 delegate，
                                // 延迟回调可能在那之后才跑，届时作用域链里的 preview/nativeSlot
                                // 已失效（stderr 会刷 "preview is not defined"）。
                                const owner = preview
                                const slot = slotId
                                const path = currentPath
                                const container = nativeSlot
                                Qt.callLater(function () {
                                    if (!owner || slot <= 0 || path.length === 0) {
                                        return
                                    }
                                    try {
                                        owner.attachNative(slot, container, path)
                                    } catch (error) {
                                        // delegate 已销毁：这次挂载作废，槽位随 onDestruction 释放。
                                    }
                                })
                            }

                            Component.onCompleted: {
                                if (needsNative) {
                                    slotId = previewHostPool.acquire()
                                    scheduleNativeAttach()
                                }
                            }
                            Component.onDestruction: preview.releaseNative(slotId)

                            /// 兜底：槽位号或"是否需要原生"晚到时（布局/分组重算）再挂一次。
                            onSlotIdChanged: scheduleNativeAttach()
                            onNeedsNativeChanged: scheduleNativeAttach()
                            /// 切文件（左右键 / pager / 切选择集）时重挂：detach 旧路径再 attach 新路径。
                            onCurrentPathChanged: scheduleNativeAttach()
                            readonly property string currentName: {
                                const items = modelData.items
                                const index = preview.sectionIndexOf(modelData.kind)
                                return items.length > 0 && index < items.length ? items[index].name : ""
                            }
                            readonly property string currentPath: {
                                const items = modelData.items
                                const index = preview.sectionIndexOf(modelData.kind)
                                return items.length > 0 && index < items.length ? items[index].path : ""
                            }

                            /// 标题行：类型 + N 项（左），翻页控件（右）。点整行的空白处让本组聚焦。
                            Item {
                                width: parent.width
                                height: 22

                                Row {
                                    anchors.left: parent.left
                                    anchors.verticalCenter: parent.verticalCenter
                                    spacing: 6

                                    Label {
                                        text: sectionColumn.section.title
                                        font.pixelSize: 12
                                        font.bold: true
                                        color: "#d8dde2"
                                    }
                                    Label {
                                        text: qsTr("%1 项").arg(sectionColumn.section.count)
                                        font.pixelSize: 10
                                        color: "#a8aeb4"
                                        anchors.verticalCenter: parent.verticalCenter
                                    }
                                    Label {
                                        visible: sectionColumn.kind === "pdf" || sectionColumn.kind === "office"
                                        /// PDF 是位图渲染（pdfRenderStatus），Office 仍走原生宿主（pdfHostStatus）——
                                        /// 两套状态别混：PDF 段再显示"原生预览未就绪"就和画面自相矛盾了。
                                        text: sectionColumn.kind === "pdf"
                                              ? (preview.pdfRenderStatus === "ok"
                                                 ? qsTr("· 位图渲染")
                                                 : (preview.pdfRenderStatus === "failed"
                                                    ? qsTr("· 渲染失败")
                                                    : qsTr("· 渲染中")))
                                              : (preview.pdfHostStatus === "ready"
                                                 ? qsTr("· 原生预览") : qsTr("· 原生预览未就绪（占位）"))
                                        font.pixelSize: 10
                                        color: (sectionColumn.kind === "pdf"
                                                ? preview.pdfRenderStatus === "ok"
                                                : preview.pdfHostStatus === "ready")
                                               ? "#8a9096" : "#e9a23b"
                                        anchors.verticalCenter: parent.verticalCenter
                                    }
                                }

                                /// 翻页：‹ 2 / 5 ›。按钮与左右键走同一条 stepSection()。
                                Row {
                                    anchors.right: parent.right
                                    anchors.verticalCenter: parent.verticalCenter
                                    spacing: 4
                                    visible: sectionColumn.section.paged !== false
                                             && sectionColumn.section.count > 1

                                    IconButton {
                                        iconName: "chevron-left"
                                        size: 20
                                        iconSize: 10
                                        iconFilled: false
                                        enabled: sectionColumn.index > 0
                                        toolTip: qsTr("上一项（←）")
                                        focusPolicy: Qt.NoFocus
                                        onClicked: preview.stepSection(sectionColumn.kind, -1)
                                    }
                                    Label {
                                        text: (sectionColumn.index + 1) + " / " + sectionColumn.section.count
                                        font.pixelSize: 10
                                        color: sectionColumn.focused ? "#dbe8ff" : "#a8aeb4"
                                    }
                                    IconButton {
                                        iconName: "chevron-right"
                                        size: 20
                                        iconSize: 10
                                        enabled: sectionColumn.index < sectionColumn.section.count - 1
                                        toolTip: qsTr("下一项（→）")
                                        focusPolicy: Qt.NoFocus
                                        onClicked: preview.stepSection(sectionColumn.kind, 1)
                                    }
                                    /// 图片段专属：旋转 90° / 左右镜像 / 上下镜像 / 复位。
                                    /// 四个按钮与 imageTransform 探针走同一个 transformImage()。
                                    IconButton {
                                        visible: sectionColumn.kind === "image"
                                        iconName: "refresh"
                                        size: 20
                                        iconSize: 11
                                        iconFilled: false
                                        toolTip: qsTr("旋转 90°")
                                        focusPolicy: Qt.NoFocus
                                        onClicked: preview.transformImage("rotate", 90)
                                    }
                                    IconButton {
                                        visible: sectionColumn.kind === "image"
                                        iconName: "chevron-left"
                                        size: 20
                                        iconSize: 11
                                        iconFilled: false
                                        toolTip: qsTr("左右镜像")
                                        focusPolicy: Qt.NoFocus
                                        onClicked: preview.transformImage("flipH", 0)
                                    }
                                    IconButton {
                                        visible: sectionColumn.kind === "image"
                                        iconName: "chevron-up"
                                        size: 20
                                        iconSize: 11
                                        iconFilled: false
                                        toolTip: qsTr("上下镜像")
                                        focusPolicy: Qt.NoFocus
                                        onClicked: preview.transformImage("flipV", 0)
                                    }
                                    IconButton {
                                        visible: sectionColumn.kind === "image"
                                        iconName: "dismiss"
                                        size: 20
                                        iconSize: 11
                                        iconFilled: false
                                        toolTip: qsTr("复位旋转/镜像")
                                        focusPolicy: Qt.NoFocus
                                        onClicked: preview.transformImage("reset", 0)
                                    }
                                    /// 展开/还原：该段占满视口，其它段隐藏（Esc 走同一个函数）。
                                    IconButton {
                                        iconName: preview.expandedKind === sectionColumn.kind
                                                  ? "restore" : "maximize"
                                        size: 20
                                        iconSize: 11
                                        iconFilled: false
                                        toolTip: preview.expandedKind === sectionColumn.kind
                                                 ? qsTr("还原（Esc）") : qsTr("展开占满")
                                        focusPolicy: Qt.NoFocus
                                        onClicked: preview.toggleToolExpand(sectionColumn.kind)
                                    }
                                }

                                /// 聚焦热区：点标题行任意空白处，本组接管左右键。
                                MouseArea {
                                    anchors.fill: parent
                                    acceptedButtons: Qt.LeftButton
                                    z: -1
                                    onClicked: preview.focusSection(sectionColumn.kind)
                                }
                            }

                            /// 段间分隔条：6 DIP 透明轨道 + 居中 28×4 圆角把手，配色与工作区分隔条一致。
                            /// preventStealing 是关键：不加它，拖到一半事件会被外层 Flickable 抢走变成滚动。
                            Item {
                                width: parent.width
                                height: 6
                                visible: preview.expandedKind.length === 0

                                Rectangle {
                                    id: toolSplitHandle
                                    anchors.centerIn: parent
                                    width: 28
                                    height: 4
                                    radius: 2
                                    color: toolSplitMouse.dragActive ? "#4c9aff"
                                           : (toolSplitMouse.containsMouse ? "#5a5a5a" : "#3a3a3a")
                                }

                                MouseArea {
                                    id: toolSplitMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    preventStealing: true
                                    cursorShape: Qt.SplitVCursor

                                    property bool dragActive: false
                                    property real pressY: 0
                                    property real startHeight: 0

                                    onPressed: function (mouse) {
                                        dragActive = true
                                        pressY = mouse.y
                                        startHeight = preview.toolHeight(sectionColumn.kind)
                                    }
                                    onPositionChanged: function (mouse) {
                                        if (!dragActive) {
                                            return
                                        }
                                        preview.applyToolHeight(sectionColumn.kind,
                                                                startHeight + (mouse.y - pressY))
                                    }
                                    onReleased: dragActive = false
                                    onCanceled: dragActive = false
                                }
                            }

                            /// 内容：每组只渲染当前那一个文件。
                            Item {
                                id: sectionBody
                                width: parent.width
                                /// 展开态：该段占满视口（其它段隐藏）；正常态：用拖拽后的高度。
                                height: preview.expandedKind === sectionColumn.kind
                                        ? preview.expandedBodyHeight()
                                        : preview.toolHeight(sectionColumn.kind)
                                /// 裁掉任何越界子项：宁可少画，也不许图标/文字跑到别的卡片上。
                                clip: true

                                Rectangle {
                                    anchors.fill: parent
                                    radius: 6
                                    color: sectionColumn.focused ? "#14FFFFFF" : "#0AFFFFFF"
                                    border.width: 1
                                    border.color: sectionColumn.focused ? "#4c9aff" : "#1AFFFFFF"
                                }

                                /// 「文件信息」：汇总 + 类型分布 + 前 12 行（图标 + 名称 + 大小）。这一段不翻页。
                                Column {
                                    anchors.fill: parent
                                    anchors.margins: 10
                                    spacing: 4
                                    visible: sectionColumn.kind === "info"

                                    Label {
                                        width: parent.width
                                        text: qsTr("%1 项 · %2 · %3 种类型")
                                              .arg(sectionColumn.section.count)
                                              .arg(preview.formatSize(sectionColumn.section.totalSize || 0))
                                              .arg(sectionColumn.section.kindCount || 0)
                                        font.pixelSize: 11
                                        color: "#e6e6e6"
                                    }
                                    Label {
                                        width: parent.width
                                        text: sectionColumn.section.distribution || ""
                                        font.pixelSize: 10
                                        color: "#a8aeb4"
                                        elide: Text.ElideRight
                                    }

                                    Repeater {
                                        model: sectionColumn.section.items

                                        Row {
                                            required property var modelData
                                            width: sectionColumn.width - 24
                                            height: 17
                                            spacing: 6

                                            Image {
                                                width: 14
                                                height: 14
                                                anchors.verticalCenter: parent.verticalCenter
                                                sourceSize.width: 32
                                                sourceSize.height: 32
                                                asynchronous: true
                                                source: "image://shell-icon-path/" + encodeURIComponent(modelData.path)
                                            }
                                            Label {
                                                width: parent.width - 150
                                                anchors.verticalCenter: parent.verticalCenter
                                                text: modelData.name
                                                font.pixelSize: 10
                                                color: "#e6e6e6"
                                                elide: Text.ElideMiddle
                                            }
                                            Label {
                                                width: 80
                                                horizontalAlignment: Text.AlignRight
                                                anchors.verticalCenter: parent.verticalCenter
                                                text: modelData.isDir ? "" : preview.formatSize(modelData.size || 0)
                                                font.pixelSize: 10
                                                color: "#a8aeb4"
                                            }
                                        }
                                    }

                                    Label {
                                        visible: sectionColumn.section.overflow > 0
                                        text: qsTr("还有 %1 项").arg(sectionColumn.section.overflow)
                                        font.pixelSize: 10
                                        color: "#a8aeb4"
                                    }
                                }

                                /// 图片：大图 + 旋转/镜像。旋转 90/270 时把 Image 的宽高对调：
                                /// Rotation 只改绘制不改布局，不对调的话旋转后的包围盒会超出卡片被裁掉。
                                Item {
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    visible: sectionColumn.kind === "image"

                                    readonly property bool quarterTurn: preview.imageRotation === 90
                                                                       || preview.imageRotation === 270

                                    Image {
                                        id: imageView
                                        anchors.centerIn: parent
                                        width: parent.quarterTurn ? parent.height : parent.width
                                        height: parent.quarterTurn ? parent.width : parent.height
                                        fillMode: Image.PreserveAspectFit
                                        asynchronous: true
                                        cache: false
                                        sourceSize.width: 1024
                                        sourceSize.height: 1024
                                        source: sectionColumn.kind === "image" && sectionColumn.currentPath.length > 0
                                                ? preview.fileUrl(sectionColumn.currentPath) : ""
                                        transform: [
                                            Rotation {
                                                origin.x: imageView.width / 2
                                                origin.y: imageView.height / 2
                                                angle: preview.imageRotation
                                            },
                                            Scale {
                                                origin.x: imageView.width / 2
                                                origin.y: imageView.height / 2
                                                xScale: preview.imageFlipH ? -1 : 1
                                                yScale: preview.imageFlipV ? -1 : 1
                                            }
                                        ]
                                    }
                                }

                                /// PDF：PdfRender 把当前页渲染成位图，作为普通 QML Image 显示——
                                /// 滚动天然跟随，不再挂原生子窗口（那是"PDF 滚动不跟随"的根因）。
                                /// 旋转/镜像与图片工具共用 imageRotation/imageFlipH/imageFlipV；
                                /// 90/270 时宽高对调，避免旋转后的包围盒超出卡片。
                                Item {
                                    id: pdfView
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    visible: sectionColumn.kind === "pdf"

                                    readonly property bool quarterTurn: preview.imageRotation === 90
                                                                       || preview.imageRotation === 270
                                    /// 位图宽度：容器宽 × dpr，封顶 1600（再高只是白烧 CPU/内存）。
                                    readonly property int targetWidth: Math.min(1600, Math.max(64,
                                        Math.round((quarterTurn ? height : width)
                                                   * (Screen.devicePixelRatio || 1))))
                                    readonly property int pageIndex: preview.pdfPageOf(sectionColumn.currentPath)
                                    /// 必须判 kind：Image 的 source 不受 visible 约束，不加判断时
                                    /// info/image 段也会拿自己的 currentPath 去请求 image://pdfpage/，
                                    /// 于是 photo-00.png 被当成 PDF 丢进 WinRT 渲染器直接崩溃。
                                    readonly property string sourceUrl: sectionColumn.kind === "pdf"
                                        && sectionColumn.currentPath.length > 0
                                        ? "image://pdfpage/" + encodeURIComponent(sectionColumn.currentPath)
                                          + "?page=" + pageIndex + "&width=" + targetWidth
                                        : ""

                                    Image {
                                        id: pdfImage
                                        anchors.centerIn: parent
                                        width: pdfView.quarterTurn ? pdfView.height : pdfView.width
                                        height: pdfView.quarterTurn ? pdfView.width : pdfView.height
                                        fillMode: Image.PreserveAspectFit
                                        asynchronous: true
                                        cache: false
                                        source: pdfView.sourceUrl
                                        transform: [
                                            Rotation {
                                                origin.x: pdfImage.width / 2
                                                origin.y: pdfImage.height / 2
                                                angle: preview.imageRotation
                                            },
                                            Scale {
                                                origin.x: pdfImage.width / 2
                                                origin.y: pdfImage.height / 2
                                                xScale: preview.imageFlipH ? -1 : 1
                                                yScale: preview.imageFlipV ? -1 : 1
                                            }
                                        ]
                                        onStatusChanged: preview.updatePdfRenderState(
                                                            sectionColumn.currentPath,
                                                            pdfView.pageIndex,
                                                            pdfView.targetWidth,
                                                            status)
                                    }

                                    /// 加载中：页号 + 一句人话（PDF 首渲染可能要几十 ms）。
                                    Label {
                                        anchors.centerIn: parent
                                        visible: sectionColumn.kind === "pdf"
                                                 && preview.pdfRenderStatus === "loading"
                                        text: qsTr("正在渲染 PDF 第 %1 页…").arg(pdfView.pageIndex + 1)
                                        font.pixelSize: 10
                                        color: "#a8aeb4"
                                    }

                                    /// 失败：兜底图标 + renderPageInfo 给的 error 文案。
                                    Column {
                                        anchors.centerIn: parent
                                        spacing: 6
                                        width: parent.width - 24
                                        visible: sectionColumn.kind === "pdf"
                                                 && preview.pdfRenderStatus === "failed"

                                        Image {
                                            anchors.horizontalCenter: parent.horizontalCenter
                                            width: 32
                                            height: 32
                                            sourceSize.width: 64
                                            sourceSize.height: 64
                                            asynchronous: true
                                            source: "image://shell-icon-path/"
                                                    + encodeURIComponent(sectionColumn.currentPath)
                                        }
                                        Label {
                                            anchors.horizontalCenter: parent.horizontalCenter
                                            width: parent.width
                                            horizontalAlignment: Text.AlignHCenter
                                            text: preview.pdfRenderError.length > 0
                                                  ? preview.pdfRenderError : qsTr("PDF 渲染失败")
                                            font.pixelSize: 10
                                            color: "#e9a23b"
                                            wrapMode: Text.Wrap
                                            maximumLineCount: 3
                                            elide: Text.ElideRight
                                        }
                                    }
                                }

                                /// 视频：VideoPreviewTool 的第二个落点（分组模式下每个视频段一份实例）。
                                /// 单文件属性区那个 Loader 带 !sectionsMode，两边互斥，不会同时解两路。
                                Item {
                                    anchors.fill: parent
                                    anchors.margins: 6
                                    visible: sectionColumn.kind === "video"
                                    Loader {
                                        anchors.fill: parent
                                        active: sectionColumn.kind === "video"
                                        sourceComponent: Component {
                                            VideoPreviewTool { currentPath: sectionColumn.currentPath }
                                        }
                                    }
                                }

                                /// 文本：当前文件的片段（≤10 行）
                                Column {
                                    anchors.fill: parent
                                    anchors.margins: 8
                                    spacing: 2
                                    visible: sectionColumn.kind === "text"

                                    Label {
                                        text: sectionColumn.currentName
                                        font.pixelSize: 10
                                        color: "#a8aeb4"
                                        elide: Text.ElideMiddle
                                        width: parent.width
                                    }
                                    Label {
                                        width: parent.width
                                        text: {
                                            const lines = String(preview.sectionTextSnippet).split("\n")
                                            return lines.slice(0, 10).join("\n")
                                        }
                                        font.family: "Consolas"
                                        font.pixelSize: 10
                                        color: "#d0d0d0"
                                        maximumLineCount: 10
                                        elide: Text.ElideRight
                                    }
                                }

                                /// PDF / Office：真正的原生预览容器（宿主池把子窗口铺在这个矩形上）
                                Rectangle {
                                    id: nativeSlot
                                    anchors.fill: parent
                                    anchors.margins: 6
                                    visible: sectionColumn.needsNative
                                    color: "transparent"
                                    radius: 4
                                    clip: true
                                }

                                /// 未就绪/失败时的占位：图标 + 名称 + 宿主给的人话状态
                                Column {
                                    anchors.centerIn: sectionBody
                                    spacing: 6
                                    visible: sectionColumn.needsNative && preview.pdfHostStatus !== "ready"

                                    Image {
                                        anchors.horizontalCenter: parent.horizontalCenter
                                        width: 32
                                        height: 32
                                        sourceSize.width: 64
                                        sourceSize.height: 64
                                        asynchronous: true
                                        source: "image://shell-icon-path/" + encodeURIComponent(sectionColumn.currentPath)
                                    }
                                    Label {
                                        anchors.horizontalCenter: parent.horizontalCenter
                                        text: sectionColumn.currentName
                                        font.pixelSize: 11
                                        color: "#e6e6e6"
                                    }
                                    Label {
                                        anchors.horizontalCenter: parent.horizontalCenter
                                        text: preview.pdfHostStatusText.length > 0
                                              ? preview.pdfHostStatusText
                                              : qsTr("原生预览未就绪（等待多实例宿主）")
                                        font.pixelSize: 10
                                        color: "#e9a23b"
                                    }
                                }

                                /// 文件夹 / 程序 / 其他：图标 + 名称
                                Column {
                                    anchors.centerIn: sectionBody
                                    spacing: 6
                                    /// 必须排除 "info"：信息组有自己的列表（上面那段 Column），
                                    /// 这个通用占位只服务 info/image/video/text/pdf/office 之外的组。
                                    /// 漏掉 info 时，它会用信息组的 currentName（列表第一项）在本卡片正中
                                    /// 画一对图标+文件名——就是那条「PDF 图标 + photo-00.png」游离元素。
                                    visible: sectionColumn.kind !== "info" && sectionColumn.kind !== "image"
                                             && sectionColumn.kind !== "video"
                                             && sectionColumn.kind !== "text" && sectionColumn.kind !== "pdf"
                                             && sectionColumn.kind !== "office"

                                    Image {
                                        anchors.horizontalCenter: parent.horizontalCenter
                                        width: 32
                                        height: 32
                                        sourceSize.width: 64
                                        sourceSize.height: 64
                                        asynchronous: true
                                        source: "image://shell-icon-path/" + encodeURIComponent(sectionColumn.currentPath)
                                    }
                                    Label {
                                        anchors.horizontalCenter: parent.horizontalCenter
                                        text: sectionColumn.currentName
                                        font.pixelSize: 11
                                        color: "#e6e6e6"
                                    }
                                }

                                /// 点内容区：聚焦本组（并在双击时打开当前文件）
                                MouseArea {
                                    anchors.fill: parent
                                    acceptedButtons: Qt.LeftButton
                                    onClicked: preview.focusSection(sectionColumn.kind)
                                    onDoubleClicked: preview.openPathRequested(sectionColumn.currentPath)
                                }
                            }
                        }
                    }
                }
            }

            SmoothScrollBar {
                target: sectionsFlick
                Layout.preferredWidth: 8
            }
        }

        WheelHandler {
            acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
            onWheel: function (event) {
                sectionsFlick.contentY = Math.max(0,
                                                  Math.min(sectionsFlick.contentHeight - sectionsFlick.height,
                                                           sectionsFlick.contentY - event.angleDelta.y * 0.5))
                event.accepted = true
            }
        }
    }
}
