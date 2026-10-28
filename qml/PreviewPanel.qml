import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window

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
        applyTarget(paths.length > 0 ? paths[index] : "")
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
        if (target.length === 0 || aggregateMode || !wantsNative(target)) {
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

    onFilePathChanged: refresh()
    onPreviewPathsChanged: refresh()
    onPreviewIndexChanged: refresh()

    onVisibleChanged: {
        if (!visible) {
            // 面板被折叠/窗口被隐藏时立刻拆掉原生子窗口，否则它会残留在屏幕上。
            nativeHost.detach()
            nativePath = ""
        } else if (componentReady) {
            tryNative()
        }
    }

    Component.onCompleted: {
        componentReady = true
        refresh()
    }

    Component.onDestruction: nativeHost.detach()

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
                visible: !preview.nativeActive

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

                        /// 视频帧：provider 未注册或编码不受支持时 videoFrameFailed 置位，改给一行说明。
                        Image {
                            Layout.fillWidth: true
                            Layout.preferredHeight: Math.min(180, details.width * 0.56)
                            visible: preview.videoFile && !preview.videoFrameFailed && preview.videoFrameEnabled
                            source: visible ? "image://videoframe/" + encodeURIComponent(preview.activePath) : ""
                            fillMode: Image.PreserveAspectFit
                            asynchronous: true
                            cache: false
                            onStatusChanged: if (status === Image.Error && preview.videoFile) {
                                preview.videoFrameFailed = true
                            }
                        }

                        Label {
                            Layout.fillWidth: true
                            visible: preview.videoFile && preview.videoFrameFailed
                            text: qsTr("视频帧不可用（编码可能不受支持）")
                            font.pixelSize: 10
                            color: "#7f868c"
                            wrapMode: Text.Wrap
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
    }
}
