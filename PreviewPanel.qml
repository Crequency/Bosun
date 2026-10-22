import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Pane {
    id: preview

    property string filePath: ""
    property var fileInfo: ({})
    property string textContent: ""
    property bool imageFile: false
    property bool textFile: false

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

    /// --demo-preview 只服务于开发期"启动即预览"：给了它就以它为准，
    /// 否则永远被文件窗格自动选中的第一行顶掉，命令行验证就失去意义。
    readonly property string demoPath: typeof demoPreviewPath === "string" ? demoPreviewPath : ""

    /// 真正在预览的文件。由 refresh() 显式写入而不是绑定计算：
    /// filePath 的变更信号可能先于派生绑定刷新，绑定会读到上一帧的值。
    property string activePath: ""

    /// 已经交给原生宿主的路径：与 activePath 相同时不重建处理器，避免重复 DoPreview。
    property string nativePath: ""
    property int attachAttempts: 0
    property bool componentReady: false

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

    function refresh() {
        var target = demoPath.length > 0 ? demoPath : filePath
        activePath = target

        if (target.length === 0) {
            fileInfo = ({})
            textContent = ""
            imageFile = false
            textFile = false
            nativeHost.detach()
            nativePath = ""
            return
        }

        fileInfo = inspector.info(target)
        imageFile = inspector.isImage(target)
        textFile = inspector.isText(target)
        textContent = textFile ? inspector.readTextPreview(target) : ""
        tryNative()
    }

    function tryNative() {
        var target = activePath
        if (target.length === 0 || !wantsNative(target)) {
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

    onFilePathChanged: refresh()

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

            // 降级内容：文本 / 图片 / 属性。原生预览接管时整体隐藏，免得子窗口下漏出旧像素。
            Item {
                id: fallback
                anchors.fill: parent
                visible: !preview.nativeActive

                Image {
                    id: imagePreview
                    visible: preview.imageFile
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.margins: 8
                    height: preview.imageFile ? Math.min(320, parent.height * 0.45) : 0
                    source: preview.imageFile ? "file:///" + preview.activePath.replace(/\\/g, "/") : ""
                    fillMode: Image.PreserveAspectFit
                    asynchronous: true
                    cache: false
                }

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

                ColumnLayout {
                    visible: !preview.textFile
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: imagePreview.visible ? imagePreview.bottom : parent.top
                    anchors.leftMargin: 12
                    anchors.rightMargin: 12
                    anchors.topMargin: 12
                    spacing: 8

                    Label {
                        Layout.fillWidth: true
                        text: preview.fileInfo.name ? preview.fileInfo.name : qsTr("未选中文件")
                        elide: Text.ElideMiddle
                        font.pixelSize: 13
                        wrapMode: Text.Wrap
                    }

                    GridLayout {
                        Layout.fillWidth: true
                        columns: 2
                        columnSpacing: 10
                        rowSpacing: 6
                        visible: !!preview.fileInfo.name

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
