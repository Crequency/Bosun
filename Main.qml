import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Bosun

ApplicationWindow {
    id: root

    width: 1440
    height: 880
    visible: true
    title: "Bosun"

    // 必须铺满整窗：header/footer 有内边距，最外几像素若没有绘制，Mica 会从缝里透出浅色带；
    // 分层窗口按 alpha 命中，透明边缘还会让鼠标点穿（右边框拖不动）。
    background: Rectangle {
        anchors.fill: parent
        // Mica 模式下这一层必须完全透明：它会垫在所有面板下面，任何不透明都会和面板的
        // 半透明叠加（0.9 + 0.8×0.1 ≈ 0.98），Mica 就彻底看不见了。
        color: micaEnabled ? "transparent" : "#1b1b1b"
    }

    /// 默认自绘标题栏（frameless）：只有它会让 Qt 建分层窗口，Mica 才能透到客户区。
    /// --native-frame 保留原生标题栏作为对照与异常回退。
    // 注意：这里必须保留 Qt.Window——只写 FramelessWindowHint 会把窗口变成工具窗口，
    // 任务栏没有按钮、也抢不回前台，用户会以为程序没启动。
    flags: framelessWindow ? (Qt.Window | Qt.FramelessWindowHint) : Qt.Window

    /// Mica 开启时窗口必须真正透明（分层窗口）；关闭时用固定的深色底——此时窗口不透明，
    /// DWM 才会给最小化/最大化播原生过渡动画。
    color: micaEnabled ? "transparent" : "#1b1b1b"

    WindowChrome {
        id: titleChrome
    }

    property var activePane: leftPane
    /// 窗口是否真的处于激活态：由 titleChrome 从 WM_ACTIVATE/WM_NCACTIVATE 跟踪，
    /// 比 QWindow::active 可靠（子类化 WndProc 后 Qt 的 active 会滞后）。
    readonly property bool windowActive: titleChrome.windowActive
    property bool showHidden: false
    /// 右侧工具边栏：可见性、宽度、当前工具都要进会话。
    property bool sidebarVisible: true
    property int sidebarWidth: 280
    property string sidebarTool: "preview"
    /// 首帧布局会把子项先摆到最小宽度再摆到 preferredWidth，期间 width 会跳变；
    /// 在那之前写回 sidebarWidth 会把"最小值"当成用户拖动结果，从此锁死在最窄。
    property bool sidebarWidthReady: false
    property string toastText: ""
    property bool toastOk: true
    property bool sessionReady: false

    SessionStore {
        id: session
    }

    DebugBridge {
        id: debugBridge
    }

    SearchIndex {
        id: fileIndex
        onStateChanged: if (searchPopup.visible && state === SearchIndex.Ready) root.refreshSearchResults()
    }

    /// --debug-pipe：把窗口与状态暴露给应用内调试接口（自动化验证用，不抢系统鼠标）。
    function startDebugBridge() {
        if (debugPipe.length === 0) {
            return
        }
        debugBridge.attach(root)
        debugBridge.setStateProvider(function () {
            const pane = root.activePane
            return {
                "path": pane ? pane.currentPath : "",
                "viewMode": pane ? pane.viewMode : "",
                "selectedCount": pane ? pane.selectedCount : 0,
                "selected": pane ? pane.selectedPaths() : [],
                "search": searchField.text,
                "searchResults": root.searchResults.length,
                "showHidden": root.showHidden,
                "previewPath": sidebar.activePreviewPath,
                "sidebarVisible": root.sidebarVisible,
                "sidebarWidth": root.sidebarWidth,
                "sidebarGeometry": [sidebar.x, sidebar.width],
                "activePaneIsLeft": root.activePane === leftPane
            }
        })
        debugBridge.start(debugPipe)
    }

    Component.onCompleted: {
        root.startDebugBridge()
        // --path 用于自动化测试：固定到临时目录，且不读也不写用户会话。
        if (bootPath.length > 0) {
            leftPane.navigate(bootPath)
            rightPane.navigate(bootPath)
            fileIndex.setRoots([bootPath])
            root.sessionReady = true
            root.applyDemoSearch()
            return
        }
        const saved = session.load()
        if (saved.leftTabs && saved.leftTabs.length > 0) {
            leftPane.restoreTabs(saved.leftTabs)
        } else {
            leftPane.initDefaultPath()
        }
        if (saved.rightTabs && saved.rightTabs.length > 0) {
            rightPane.restoreTabs(saved.rightTabs)
        } else {
            rightPane.initDefaultPath()
        }
        if (saved.showHidden !== undefined) {
            root.showHidden = saved.showHidden
        }
        if (saved.sidebar) {
            if (saved.sidebar.visible !== undefined) {
                root.sidebarVisible = saved.sidebar.visible
            }
            if (saved.sidebar.width !== undefined) {
                root.sidebarWidth = saved.sidebar.width
            }
            if (saved.sidebar.tool !== undefined) {
                root.sidebarTool = saved.sidebar.tool
            }
        }
        if (saved.width !== undefined) {
            root.width = saved.width
        }
        if (saved.height !== undefined) {
            root.height = saved.height
        }
        root.sessionReady = true
        root.persistSession()
        root.applyDemoSearch()
    }

    // 会话恢复是在首帧之后才把宽高改成上次保存的值，DWM 不会跟着补画窗口框架，
    // 最外一圈会停在旧色（用户看到的"灰圈"），要等下一次拖拽 resize 才消失。
    // 这里等尺寸生效后让系统重取一帧：只刷帧、不改几何，启动流程不受影响。
    Timer {
        interval: 260
        running: root.sessionReady
        repeat: false
        onTriggered: titleChrome.requestRepaint()
    }

    Timer {
        interval: 700
        running: root.sessionReady
        repeat: false
        onTriggered: root.sidebarWidthReady = true
    }

    // 关闭过渡：自绘窗口上系统不给播关闭动画（Qt 直接销毁窗口），这里先淡出 130ms 再真正关闭。
    // 用窗口自身的 opacity（分层窗口上走 SetLayeredWindowAttributes，效果就是整窗淡出）；
    // 第二次 close() 时 closingFadeDone 已经是 true，直接放行。
    property bool closingFadeDone: false
    onClosing: function (close) {
        root.persistSession()
        if (root.closingFadeDone) {
            return
        }
        close.accepted = false
        closingFade.start()
    }

    NumberAnimation {
        id: closingFade
        target: root
        property: "opacity"
        to: 0
        duration: 130
        easing.type: Easing.InQuad
        onFinished: {
            root.closingFadeDone = true
            root.close()
        }
    }

    Timer {
        interval: 20000
        running: true
        repeat: true
        onTriggered: root.persistSession()
    }

    function persistSession() {
        if (!root.sessionReady || bootPath.length > 0) {
            return
        }
        session.save({
            "leftTabs": leftPane.serializeTabs(),
            "rightTabs": rightPane.serializeTabs(),
            "showHidden": root.showHidden,
            "width": root.width,
            "height": root.height,
            "activeLeft": root.activePane === leftPane,
            "sidebar": {
                "visible": root.sidebarVisible,
                "width": root.sidebarWidth,
                "tool": root.sidebarTool
            }
        })
    }

    onShowHiddenChanged: {
        if (leftPane) { leftPane.showHidden = showHidden }
        if (rightPane) { rightPane.showHidden = showHidden }
    }

    onActivePaneChanged: {
        if (activePane) {
            activePane.forceActiveFocus()
        }
    }

    function focusPane(p) {
        activePane = p
    }

    /// 文本输入框聚焦时，窗口级快捷键要让路，否则 Enter / Ctrl+A 会被抢走。
    function textInputFocused() {
        const item = root.activeFocusItem
        return item !== null && item !== undefined && item.text !== undefined
    }

    function toast(text, ok) {
        root.toastText = text
        root.toastOk = ok
        toastTimer.restart()
    }

    function copySelection(cut) {
        const paths = root.activePane ? root.activePane.selectedPaths() : []
        if (paths.length === 0) {
            root.toast(qsTr("未选中任何项目"), false)
            return
        }
        clip.setFiles(paths, cut)
        root.toast(cut ? qsTr("已剪切 %1 项").arg(paths.length)
                       : qsTr("已复制 %1 项").arg(paths.length), true)
    }

    function pasteSelection() {
        const files = clip.files()
        if (files.length === 0) {
            root.toast(qsTr("剪贴板没有文件"), false)
            return
        }
        const target = root.activePane ? root.activePane.currentPath : ""
        if (!target) {
            return
        }
        if (clip.isCut()) {
            fileOps.moveTo(files, target)
            clip.clear()
        } else {
            fileOps.copyTo(files, target)
        }
    }

    function handleDrop(pane, paths) {
        if (!pane || !paths || paths.length === 0) {
            return
        }
        fileOps.copyTo(paths, pane.currentPath)
    }

    function deleteSelection() {
        const paths = root.activePane ? root.activePane.selectedPaths() : []
        if (paths.length === 0) {
            root.toast(qsTr("未选中任何项目"), false)
            return
        }
        fileOps.trash(paths)
    }

    function beginRename() {
        const paths = root.activePane ? root.activePane.selectedPaths() : []
        if (paths.length === 0) {
            root.toast(qsTr("请先选中一个项目"), false)
            return
        }
        if (paths.length > 1) {
            root.toast(qsTr("重命名一次只能处理一个项目"), false)
            return
        }
        renameField.text = root.activePane.selectedName()
        renameDialog.targetPath = paths[0]
        renameDialog.open()
        renameField.forceActiveFocus()
        renameField.selectAll()
    }

    /// --demo-search：启动即填好搜索词并展开结果，方便无人值守验证搜索/定位链路。
    function applyDemoSearch() {
        if (demoSearch.length > 0) {
            searchField.text = demoSearch
            root.runSearch()
        }
    }

    property var searchResults: []

    function refreshSearchResults() {
        const text = searchField.text.trim()
        if (text.length === 0) {
            root.searchResults = []
            return
        }
        root.searchResults = fileIndex.query(text, 300)
    }

    function runSearch() {
        const text = searchField.text.trim()
        if (text.length === 0) {
            searchPopup.close()
            return
        }
        if (fileIndex.state === SearchIndex.Idle || fileIndex.state === SearchIndex.Failed) {
            fileIndex.build()
        }
        searchPopup.open()
        searchDebounce.restart()
    }

    function revealSearchResult(path) {
        if (!path) {
            return
        }
        if (root.activePane) {
            root.activePane.revealPath(path)
        }
        searchPopup.close()
    }

    Timer {
        id: searchDebounce
        interval: 180
        onTriggered: root.refreshSearchResults()
    }

    Timer {
        interval: 700
        running: searchPopup.visible && fileIndex.state === SearchIndex.Building
        repeat: true
        onTriggered: root.refreshSearchResults()
    }

    function beginNewFolder() {
        if (!root.activePane) {
            return
        }
        newFolderField.text = qsTr("新建文件夹")
        newFolderDialog.targetDir = root.activePane.currentPath
        newFolderDialog.open()
        newFolderField.forceActiveFocus()
        newFolderField.selectAll()
    }

    Timer {
        id: toastTimer
        interval: 2800
        onTriggered: root.toastText = ""
    }

    FileOperations {
        id: fileOps
        onOperationFinished: function (summary, ok) {
            root.toast(summary, ok)
            if (root.activePane) {
                root.activePane.reload()
            }
        }
        onErrorOccurred: function (message) {
            root.toast(message, false)
        }
    }

    ClipboardHelper {
        id: clip
    }

    Shortcut { sequences: [StandardKey.Copy]; onActivated: root.copySelection(false) }
    Shortcut { sequences: [StandardKey.Cut]; onActivated: root.copySelection(true) }
    Shortcut { sequences: [StandardKey.Paste]; onActivated: root.pasteSelection() }
    Shortcut { sequences: [StandardKey.Delete]; onActivated: root.deleteSelection() }
    Shortcut { sequences: [StandardKey.Refresh]; onActivated: if (root.activePane) root.activePane.reload() }
    Shortcut { sequences: ["F2"]; onActivated: root.beginRename() }
    Shortcut { sequences: [StandardKey.AddTab]; onActivated: if (root.activePane) root.activePane.addTab(root.activePane.currentPath) }
    Shortcut { sequences: [StandardKey.Close]; onActivated: if (root.activePane) root.activePane.closeCurrentTab() }
    Shortcut { sequences: ["Ctrl+Shift+N"]; onActivated: root.beginNewFolder() }
    Shortcut { sequences: ["Backspace"]; onActivated: if (root.activePane) root.activePane.goUp() }
    Shortcut { sequences: [StandardKey.SelectAll]; enabled: !root.textInputFocused(); onActivated: if (root.activePane) root.activePane.selectAllRows() }
    Shortcut { sequences: [StandardKey.Find]; onActivated: searchField.forceActiveFocus() }
    Shortcut { sequences: ["Escape"]; onActivated: if (root.activePane) root.activePane.clearSelection() }
    Shortcut { sequences: ["Ctrl+Alt+P"]; onActivated: root.sidebarVisible = !root.sidebarVisible }
    Shortcut { sequences: ["Return"]; enabled: !root.textInputFocused(); onActivated: {
        if (root.activePane && root.activePane.selectedIsDir()) {
            root.activePane.navigate(root.activePane.selectedPath())
        }
    } }

    /// 自绘标题栏：拖动、双击最大化、最小化/最大化/关闭都在这里。
    /// 只有 --native-frame 时系统才另外画一条原生标题栏，这块 UI 仍然保留（搜索框在这里）。
    header: ToolBar {
        id: titleBar
        padding: 0

        // ToolBar 的隐式高度来自样式自己的 background；一旦换成我们自己的 Rectangle，
        // 高度就会塌到 contentItem 的隐式高度，标题栏被内容侵占。这里把高度写死成
        // 与 WindowChrome 的 kTitleBarHeightDip（48）一致，三键命中区才对得上。
        implicitHeight: 48

        // ToolBar 默认不画背景，整条标题栏只有窗口的半透明底，Mica 会在最上沿透出一圈亮边。
        // 这里给它一条与侧栏同色的底，让标题栏和其余面板一致。
        background: Rectangle {
            implicitHeight: 48
            // 与侧栏/文件面板同一个 alpha：整窗均匀透出 Mica，不会只有边缘一圈变色。
            // surfaceAlpha 由壁纸平均亮度自适应（wallpaper_tone.cpp）。
            color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b"
        }

        contentItem: Item {
            // 拖动区放在底层：按钮和输入框优先收事件，空白处的按下交给系统移动窗口。
            MouseArea {
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton
                onPressed: titleChrome.startSystemMove(root)
                onDoubleClicked: titleChrome.toggleMaximize(root)
            }

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 12
                anchors.rightMargin: 150   // 3 x 46 的原生 caption 按钮 + 余量
                spacing: 8

                // Logo + 标题合成一个可点击的圆角区域，点击弹出关于面板。
                Rectangle {
                    id: brandArea
                    // 热区撑满整条 48 DIP 标题栏：ToolBar 的 contentItem 被样式上下各内缩 8 DIP，
                    // 这里用负 margin 补回来，与三个窗口按钮的可点区域同高。
                    // （原来只有 24 高，鼠标稍微偏一点就点不中。）
                    Layout.fillHeight: true
                    Layout.topMargin: -8
                    Layout.bottomMargin: -8
                    Layout.preferredWidth: brandRow.implicitWidth + 24
                    radius: 8
                    color: brandMouse.containsMouse ? "#1affffff" : "transparent"

                    Row {
                        id: brandRow
                        anchors.centerIn: parent
                        spacing: 6

                        Image {
                            source: "qrc:/qt/qml/Bosun/assets/logo/bosun-64.png"
                            sourceSize.width: 18
                            sourceSize.height: 18
                            width: 18
                            height: 18
                            anchors.verticalCenter: parent.verticalCenter
                            fillMode: Image.PreserveAspectFit
                            smooth: true
                        }
                        Label {
                            text: "Bosun"
                            font.pixelSize: 12
                            font.bold: true
                            opacity: 0.8
                            anchors.verticalCenter: parent.verticalCenter
                        }
                    }

                    MouseArea {
                        id: brandMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: aboutDialog.open()
                    }
                }

                Item { Layout.fillWidth: true }

                TextField {
                    id: searchField
                    Layout.preferredWidth: 260
                    placeholderText: qsTr("全盘搜索…  Ctrl+F")
                    font.pixelSize: 12
                    onTextChanged: root.runSearch()
                    onAccepted: {
                        root.refreshSearchResults()
                        if (root.searchResults.length > 0) {
                            root.revealSearchResult(root.searchResults[0].path)
                        }
                    }
                    Keys.onEscapePressed: {
                        searchPopup.close()
                        text = ""
                    }
                }

                // 工具边栏开关：紧挨着搜索框，和右侧三键留出 150 的原生命中区。
                IconButton {
                    iconName: "panel-right"
                    iconFilled: root.sidebarVisible
                    size: 26
                    iconSize: 14
                    toolTip: qsTr("工具边栏  Ctrl+Alt+P")
                    focusPolicy: Qt.NoFocus
                    onClicked: root.sidebarVisible = !root.sidebarVisible
                }

            }

            // 三个窗口按钮：贴窗口右上角 46x32 无缝隙，与原生 NC 命中区重合。
            // 用 anchors 抵消 Fluent header 内容区的 8 DIP 内边距，不依赖 C++ 返回的坐标偏移。
            Row {
                anchors.top: parent.top
                anchors.right: parent.right
                anchors.topMargin: -8
                anchors.rightMargin: -8
                // 按钮铺满整条标题栏（contentItem 被 8 DIP 上下 padding 收窄过，这里补回来）
                height: 48
                spacing: 0

                CaptionButton {
                    height: 48
                    glyph: "\uE921"
                    systemHover: titleChrome.hoveredCaptionButton === "minimize"
                }
                CaptionButton {
                    height: 48
                    glyph: root.visibility === Window.Maximized ? "\uE923" : "\uE922"
                    systemHover: titleChrome.hoveredCaptionButton === "maximize"
                }
                CaptionButton {
                    height: 48
                    glyph: "\uE8BB"
                    danger: true
                    systemHover: titleChrome.hoveredCaptionButton === "close"
                }
            }
        }
    }

    SplitView {
        anchors.fill: parent

        NavigationSidebar {
            SplitView.preferredWidth: 190
            SplitView.minimumWidth: 150
            SplitView.maximumWidth: 320
            onNavigateRequested: function (path) {
                if (root.activePane) {
                    root.activePane.navigate(path)
                }
            }
        }

        SplitView {
            SplitView.fillWidth: true

            FilePane {
                id: leftPane
                SplitView.preferredWidth: 420
                SplitView.minimumWidth: 300
                title: qsTr("左窗格")
                initialPath: "D:\\Projects\\Crequency\\Bosun"
                activePane: root.activePane === leftPane && root.windowActive
                onActivated: root.focusPane(leftPane)
                onFilesDropped: function (paths) {
                    root.handleDrop(leftPane, paths)
                }
                onCopyRequested: function (cut) { root.focusPane(leftPane); root.copySelection(cut) }
                onPasteRequested: { root.focusPane(leftPane); root.pasteSelection() }
                onRenameRequested: { root.focusPane(leftPane); root.beginRename() }
                onDeleteRequested: { root.focusPane(leftPane); root.deleteSelection() }
                onNewFolderRequested: { root.focusPane(leftPane); root.beginNewFolder() }
            }

            FilePane {
                id: rightPane
                SplitView.preferredWidth: 420
                SplitView.minimumWidth: 300
                title: qsTr("右窗格")
                initialPath: "D:\\Projects"
                activePane: root.activePane === rightPane && root.windowActive
                onActivated: root.focusPane(rightPane)
                onFilesDropped: function (paths) {
                    root.handleDrop(rightPane, paths)
                }
                onCopyRequested: function (cut) { root.focusPane(rightPane); root.copySelection(cut) }
                onPasteRequested: { root.focusPane(rightPane); root.pasteSelection() }
                onRenameRequested: { root.focusPane(rightPane); root.beginRename() }
                onDeleteRequested: { root.focusPane(rightPane); root.deleteSelection() }
                onNewFolderRequested: { root.focusPane(rightPane); root.beginNewFolder() }
            }
        }

        /// 右侧工具边栏。关掉时把可见性与三个宽度约束一起收成 0，SplitView 才不会
        /// 留下一条空的分隔条。宽度拖动结果写回 root.sidebarWidth 供下次启动恢复。
        RightSidebar {
            id: sidebar
            visible: root.sidebarVisible
            SplitView.preferredWidth: root.sidebarVisible ? root.sidebarWidth : 0
            SplitView.minimumWidth: root.sidebarVisible ? 200 : 0
            SplitView.maximumWidth: root.sidebarVisible ? 420 : 0
            activeTool: root.sidebarTool
            previewPath: root.activePane ? root.activePane.selectionPath : ""
            onActiveToolChanged: root.sidebarTool = activeTool
            onWidthChanged: {
                if (root.sidebarWidthReady && root.sidebarVisible && Math.abs(root.sidebarWidth - width) >= 1) {
                    root.sidebarWidth = width
                }
            }
        }
    }

    footer: ToolBar {
        // 同 header：footer 也要自己的底，否则窗口最下沿同样会透出一圈 Mica 亮边；
        // 同样要把高度补回来（状态栏一行文字 30 DIP 足够）。
        implicitHeight: 30

        background: Rectangle {
            implicitHeight: 30
            color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b"
        }

        RowLayout {
            spacing: 12

            Label {
                text: root.toastText
                visible: root.toastText.length > 0
                color: root.toastOk ? "#6fcf97" : "#e06c75"
                font.pixelSize: 11
            }

            Label {
                text: root.activePane ? root.activePane.currentPath : ""
                elide: Text.ElideMiddle
                Layout.fillWidth: true
                font.pixelSize: 11
                opacity: 0.55
            }
            Label {
                text: "Bosun " + Qt.application.version + " · Qt " + qtVersion
                font.pixelSize: 11
                opacity: 0.4
            }
        }
    }

    AboutDialog {
        id: aboutDialog
    }

    Popup {
        id: searchPopup
        parent: searchField
        x: -width + searchField.width
        y: searchField.height + 4
        width: 620
        height: 400
        padding: 0
        modal: false
        dim: false
        focus: false
        closePolicy: Popup.NoAutoClose

        background: Rectangle {
            color: "#1f1f1f"
            border.color: "#3a3a3a"
            radius: 6
        }

        contentItem: ColumnLayout {
            spacing: 0

            Label {
                Layout.fillWidth: true
                Layout.margins: 8
                font.pixelSize: 11
                color: "#9aa0a6"
                elide: Text.ElideRight
                text: (fileIndex.statusText.length > 0 ? fileIndex.statusText : qsTr("索引未建立"))
                      + (root.searchResults.length > 0 ? qsTr(" · %1 条结果").arg(root.searchResults.length) : "")
            }

            ListView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                model: root.searchResults

                delegate: Rectangle {
                    required property var modelData
                    width: ListView.view.width
                    height: 40
                    color: hitArea.containsMouse ? "#2a2a2a" : "transparent"

                    Column {
                        anchors.fill: parent
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        anchors.verticalCenter: parent.verticalCenter
                        spacing: 2

                        Label {
                            text: modelData.name
                            font.pixelSize: 12
                            color: "#e6e6e6"
                            elide: Text.ElideRight
                            width: parent.width
                        }
                        Label {
                            text: modelData.path
                            font.pixelSize: 10
                            color: "#7f868c"
                            elide: Text.ElideMiddle
                            width: parent.width
                        }
                    }

                    MouseArea {
                        id: hitArea
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.revealSearchResult(modelData.path)
                    }
                }
            }
        }
    }
    Dialog {
        id: renameDialog
        title: qsTr("重命名")
        modal: true
        anchors.centerIn: Overlay.overlay
        width: 460
        property string targetPath: ""
        standardButtons: Dialog.NoButton

        contentItem: ColumnLayout {
            spacing: 12
            TextField {
                id: renameField
                Layout.fillWidth: true
                Layout.preferredWidth: 420
                selectByMouse: true
                onAccepted: {
                    if (fileOps.rename(renameDialog.targetPath, renameField.text)) {
                        renameDialog.close()
                    }
                }
            }
            RowLayout {
                Layout.fillWidth: true
                Item { Layout.fillWidth: true }
                Button {
                    text: qsTr("取消")
                    onClicked: renameDialog.close()
                }
                Button {
                    text: qsTr("确定")
                    highlighted: true
                    onClicked: {
                        if (fileOps.rename(renameDialog.targetPath, renameField.text)) {
                            renameDialog.close()
                        }
                    }
                }
            }
        }
    }

    Dialog {
        id: newFolderDialog
        title: qsTr("新建文件夹")
        modal: true
        anchors.centerIn: Overlay.overlay
        width: 460
        property string targetDir: ""
        standardButtons: Dialog.NoButton

        contentItem: ColumnLayout {
            spacing: 12
            TextField {
                id: newFolderField
                Layout.fillWidth: true
                Layout.preferredWidth: 420
                selectByMouse: true
                onAccepted: {
                    if (fileOps.createFolder(newFolderDialog.targetDir, newFolderField.text)) {
                        newFolderDialog.close()
                    }
                }
            }
            RowLayout {
                Layout.fillWidth: true
                Item { Layout.fillWidth: true }
                Button {
                    text: qsTr("取消")
                    onClicked: newFolderDialog.close()
                }
                Button {
                    text: qsTr("创建")
                    highlighted: true
                    onClicked: {
                        if (fileOps.createFolder(newFolderDialog.targetDir, newFolderField.text)) {
                            newFolderDialog.close()
                        }
                    }
                }
            }
        }
    }
}
