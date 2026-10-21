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

    property var activePane: leftPane
    property bool showHidden: false
    property string toastText: ""
    property bool toastOk: true
    property bool sessionReady: false

    SessionStore {
        id: session
    }

    Component.onCompleted: {
        // --path 用于自动化测试：固定到临时目录，且不读也不写用户会话。
        if (bootPath.length > 0) {
            leftPane.navigate(bootPath)
            rightPane.navigate(bootPath)
            root.sessionReady = true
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
        if (saved.width !== undefined) {
            root.width = saved.width
        }
        if (saved.height !== undefined) {
            root.height = saved.height
        }
        root.sessionReady = true
        root.persistSession()
        // 会话恢复会在绑定建立前后多次改路径，这里补一次对齐，避免地址栏停在旧路径。
        Qt.callLater(function () {
            addressField.text = root.activePane ? root.activePane.currentPath : ""
        })
    }

    onClosing: root.persistSession()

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
            "activeLeft": root.activePane === leftPane
        })
    }

    onShowHiddenChanged: {
        if (leftPane) { leftPane.showHidden = showHidden }
        if (rightPane) { rightPane.showHidden = showHidden }
    }

    onActivePaneChanged: {
        if (activePane) {
            addressField.text = activePane.currentPath
            addressField.cursorPosition = 0
        }
    }

    function focusPane(p) {
        activePane = p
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
    Shortcut { sequences: [StandardKey.SelectAll]; onActivated: if (root.activePane) root.activePane.selectAllRows() }
    Shortcut { sequences: ["Escape"]; onActivated: if (root.activePane) root.activePane.clearSelection() }
    Shortcut { sequences: ["Return"]; onActivated: {
        if (root.activePane && root.activePane.selectedIsDir()) {
            root.activePane.navigate(root.activePane.selectedPath())
        }
    } }

    header: ToolBar {
        RowLayout {
            spacing: 6

            ToolButton {
                text: "◀"
                font.pixelSize: 11
                enabled: root.activePane ? root.activePane.canGoBack : false
                onClicked: root.activePane.goBack()
            }
            ToolButton {
                text: "▶"
                font.pixelSize: 11
                enabled: root.activePane ? root.activePane.canGoForward : false
                onClicked: root.activePane.goForward()
            }
            ToolButton {
                text: "↑"
                font.pixelSize: 13
                onClicked: root.activePane.goUp()
            }

            TextField {
                id: addressField
                Layout.fillWidth: true
                Layout.maximumWidth: 720
                font.family: "Cascadia Mono"
                font.pixelSize: 12
                cursorPosition: 0
                text: root.activePane ? root.activePane.currentPath : ""
                onAccepted: {
                    if (root.activePane) {
                        root.activePane.navigate(text.trim())
                    }
                    addressField.text = root.activePane ? root.activePane.currentPath : ""
                }
                Connections {
                    target: root.activePane
                    ignoreUnknownSignals: true
                    function onCurrentPathChanged() {
                        addressField.text = root.activePane ? root.activePane.currentPath : ""
                        addressField.cursorPosition = 0
                    }
                }
            }

            ToolButton {
                text: qsTr("刷新")
                onClicked: if (root.activePane) root.activePane.reload()
            }
            ToolButton {
                text: qsTr("新建")
                onClicked: root.beginNewFolder()
            }
            ToolButton {
                text: qsTr("隐藏项")
                checkable: true
                checked: root.showHidden
                onToggled: root.showHidden = checked
            }
            Item { Layout.fillWidth: true }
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
                activePane: root.activePane === leftPane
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
                activePane: root.activePane === rightPane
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

        PreviewPanel {
            SplitView.preferredWidth: 280
            SplitView.minimumWidth: 200
            filePath: root.activePane ? root.activePane.selectionPath : ""
        }
    }

    footer: ToolBar {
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
