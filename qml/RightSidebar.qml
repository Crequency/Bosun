import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

/// 右侧工具边栏：内容区（可收起）+ 常驻右边缘的工具图标栏。
///
/// 图标栏**常驻**是刻意的：收起/展开只做内容区，图标本身就是开关——
/// 点已激活的工具图标收起，点别的工具图标切换并展开。这样不需要额外的开关按钮，
/// 收起后也还有地方把面板点回来。
///
/// 工具按数组注册，内容区用 StackLayout 保活（预览宿主进程、缩略图缓存都挂在里面），
/// 以后加属性/版本历史/终端只要往 tools 里追一项、再往 StackLayout 里加一个内容项。
Pane {
    id: sidebar

    /// 当前工具 id，取值来自 tools[].id。
    property string activeTool: "preview"
    /// 要在预览里显示的文件，由 Main.qml 绑定活动窗格的选中项。
    property string previewPath: ""
    /// 预览的对象集合（同一选中集，多选聚合与图片查看器要用）：单路径表达不了"已选 N 项"。
    property var previewPaths: []
    /// 选择集条目（path/name/isDir/size）：多类型混选分区预览用，来自模型内存，不 stat。
    property var previewEntries: []
    /// 混选分区与汇总（验收断言用）。
    readonly property var previewSections: preview.sectionsState
    readonly property var previewSummary: preview.summaryState
    readonly property bool previewSectionsMode: preview.sectionsMode
    /// 图片组缩略图的加载状态与 URL（验收断言用）。
    readonly property var previewThumbStatus: preview.imageThumbState(8).statuses
    readonly property var previewThumbUrls: preview.imageThumbState(3).urls
    /// 分组模式：每组当前项 + 聚焦组 + 原生宿主状态（验收断言用）。
    readonly property var previewSectionsTool: preview.sectionsToolState
    readonly property string previewSectionFocus: preview.sectionFocus
    readonly property string previewPdfHostStatus: preview.pdfHostStatus
    readonly property string previewPdfHostStatusText: preview.pdfHostStatusText
    /// 单文件原生预览（PDF/Office）状态：ready 判定看 Active，失败原因看 statusText。
    readonly property bool previewNativeActive: preview.nativeActive
    readonly property bool previewNativeFailed: preview.nativeFailed
    readonly property string previewNativeStatus: preview.nativeStatus
    /// 工具栈：每段高度/展开态 + 图片旋转镜像（state 断言用）。
    readonly property var previewTools: preview.toolsState
    readonly property string previewExpandedKind: preview.expandedKind
    readonly property int previewImageRotation: preview.imageRotation
    readonly property bool previewImageFlipH: preview.imageFlipH
    readonly property bool previewImageFlipV: preview.imageFlipV
    /// PDF 工具：位图渲染状态（loading/ok/failed）与当前文件页数（验收断言用）。
    readonly property string previewPdfRenderStatus: preview.pdfRenderStatus
    readonly property string previewPdfRenderError: preview.pdfRenderError
    readonly property int previewPdfPageCount: preview.pdfPageCount
    /// DEV ONLY：切某组前后项（与左右键同一条函数）。
    function previewStepSection(kind, delta) { preview.stepSection(String(kind), Number(delta)) }
    /// DEV ONLY：分组视图滚到底/顶（截图排查用），返回 contentY/max。
    function previewScrollSectionsTo(where) { return preview.devScrollSectionsTo(String(where)) }
    /// 工具段：改高度 / 切换展开 / 图片变换（探针与按钮同一条函数）。
    function previewToolResize(kind, delta) { return preview.resizeTool(String(kind), Number(delta)) }
    function previewToolExpand(kind) { return preview.toggleToolExpand(String(kind)) }
    function previewImageTransform(op, value) { return preview.transformImage(String(op), value) }
    /// Web 页面回传（command / accelerator）：探针与真实信号进同一条函数。
    function previewWebCommand(name, payload) { return preview.handleWebCommand(String(name), payload) }
    function previewWebAccelerator(name) { preview.handleWebAccelerator(String(name)) }

    signal previewSelectRequested(string path)
    signal previewOpenRequested(string path)
    /// web 页面回传：复制路径 / 打开设置 / 快捷键 / 未知命令（由 Main 落地）。
    signal previewCopyPathRequested(string path)
    signal previewSettingsRequested()
    signal previewAcceleratorRequested(string name)
    signal previewWebCommandFailed(string name)
    /// 内容区是否展开。收起时整条边栏只剩右侧图标栏。
    property bool expanded: true

    readonly property var tools: [
        { "id": "preview", "icon": "preview", "title": qsTr("预览") }
    ]

    /// 图标栏宽度。收起状态下整条边栏就是这个宽度。
    readonly property int stripWidth: 36

    /// 预览后端（web/native）与 Web 状态、命令计数（state 断言用）。
    readonly property bool previewWebBackend: preview.webBackend
    readonly property bool previewWebFallback: preview.webFallback
    readonly property string previewWebState: preview.webState
    readonly property var previewWebBounds: preview.webBounds
    readonly property int previewWebCommandCount: preview.webCommandCount
    /// 活动窗格当前目录（Web allowedRoots 的基准）。
    property string previewRootDir: ""

    /// 预览面板当前真正在显示的文件，供调试接口断言（选中清空后它应为空）。
    readonly property string activePreviewPath: preview.activePath

    padding: 0
    clip: true
    /// 与文件面板同一种底：Mica 开启时共用 surfaceAlpha，整窗透出同一层系统背景。
    background: Rectangle { color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b" }

    RowLayout {
        anchors.fill: parent
        spacing: 0

        StackLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            visible: sidebar.expanded
            currentIndex: 0

            PreviewPanel {
                id: preview
                Layout.fillWidth: true
                Layout.fillHeight: true
                filePath: sidebar.previewPath
                previewPaths: sidebar.previewPaths
                previewEntries: sidebar.previewEntries
                rootDir: sidebar.previewRootDir
                onSelectPathRequested: function (path) { sidebar.previewSelectRequested(path) }
                onOpenPathRequested: function (path) { sidebar.previewOpenRequested(path) }
                onCopyPathRequested: function (path) { sidebar.previewCopyPathRequested(path) }
                onSettingsRequested: sidebar.previewSettingsRequested()
                onAcceleratorRequested: function (name) { sidebar.previewAcceleratorRequested(name) }
                onWebCommandFailed: function (name) { sidebar.previewWebCommandFailed(name) }
            }
        }

        /// 工具图标栏：贴窗口右边缘一条，宽度固定，比内容区略深一档。
        Rectangle {
            Layout.preferredWidth: sidebar.stripWidth
            Layout.fillHeight: true
            color: Qt.rgba(0, 0, 0, 0.14)

            Column {
                anchors.horizontalCenter: parent.horizontalCenter
                anchors.top: parent.top
                anchors.topMargin: 8
                spacing: 2

                Repeater {
                    model: sidebar.tools

                    delegate: Item {
                        required property var modelData

                        width: 30
                        height: 30

                        // 选中态画在按钮外面：IconButton 的 checkable 会自己翻转 checked
                        // 并把绑定打断，这里用"外框高亮 + 纯按钮"绕开那套状态机。
                        Rectangle {
                            anchors.fill: parent
                            radius: 4
                            color: sidebar.expanded && sidebar.activeTool === modelData.id ? "#2b3a4d"
                                                                                          : "transparent"
                        }

                        IconButton {
                            anchors.fill: parent
                            iconName: modelData.icon
                            iconSize: 15
                            toolTip: sidebar.activeTool === modelData.id
                                     ? (sidebar.expanded ? qsTr("收起边栏") : qsTr("展开边栏"))
                                     : modelData.title
                            focusPolicy: Qt.NoFocus
                            onClicked: {
                                if (sidebar.activeTool === modelData.id) {
                                    sidebar.expanded = !sidebar.expanded
                                } else {
                                    sidebar.activeTool = modelData.id
                                    sidebar.expanded = true
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
