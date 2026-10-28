import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

/// 左侧导航：资源管理器风格的文件树。
///
/// 结构上的取舍：
///  - 树默认展开到「此电脑」这一层，磁盘全部可见（不展开磁盘里的目录）；
///  - 系统文件夹是叶子，「快速访问」只在有固定项时出现在最上方（未做落盘，见 navTree）；
///  - 「网络」默认折叠，展开只显示 ThisPcSource 枚举到的网络位置；
///  - 行高固定 28 DIP、文本一律 ElideRight：盘名/目录名一长就换行会让整列高度抖动。
///
/// 交互全部走 NavigationTreeModel，本文件只负责把节点语义翻译成信号：
/// 单击 → 活动窗格导航；双击 → 新页签；右键 → 菜单；箭头 → 展开/折叠。
/// 键盘 ↑↓ 移行、←→ 折叠/展开、Enter 导航，焦点在点击侧栏后才进入（不抢文件列表焦点）。
Pane {
    id: sidebar

    property string currentPath: ""
    /// 当前活动窗格的 Location URI（"fs:C:/Windows" / "thispc:"）。
    /// 树靠它自动展开祖先链并高亮，fs 路径与虚拟位置走同一个入口。
    property string currentLocationUri: ""

    signal navigateRequested(string path)
    signal openInNewTabRequested(string target)
    signal openInNewPaneRequested(string target)

    /// 键盘焦点行的节点 id：rows 重建（展开/折叠）后用它把 currentIndex 放回原行。
    property int focusedRowId: 0
    /// 上一次自动滚动到的当前路径行 id：只在"当前路径换了一行"时滚，用户展开别的
    /// 目录时不会把视图拽回去。
    property int scrolledCurrentRowId: 0

    padding: 0
    /// 窗口 frameless 后没有兜底底色，面板自己给；Mica 开启时带 20% alpha 让系统背景透出。
    background: Rectangle { color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b" }

    NavigationTreeModel {
        id: navTree
    }

    onCurrentLocationUriChanged: syncCurrentLocation()
    Component.onCompleted: syncCurrentLocation()

    function syncCurrentLocation() {
        navTree.setCurrentLocation(sidebar.currentLocationUri)
    }

    /// 供 Main.qml 的 debug state 断言：行文本、行数、当前高亮行。
    function navTreeSnapshot() {
        const rows = navTree.rows
        const names = []
        let current = ""
        for (let i = 0; i < rows.length; ++i) {
            names.push(rows[i].name)
            if (rows[i].current === true && current.length === 0) {
                current = rows[i].name
            }
        }
        return {
            "count": rows.length,
            "rows": names,
            "current": current,
            "currentUri": navTree.currentUri
        }
    }

    /// 行点击：uri 非空的节点导航（或开新页签），分组节点只切换展开。
    function activateRow(data, newTab) {
        if (!data) {
            return
        }
        focusedRowId = data.id
        if (newTab && data.uri && data.uri.length > 0) {
            sidebar.openInNewTabRequested(data.uri)
            return
        }
        if (data.uri && data.uri.length > 0) {
            sidebar.navigateRequested(data.uri)
            return
        }
        if (data.expandable === true) {
            navTree.toggle(data.id)
        }
    }

    function toggleRow(rowId) {
        navTree.toggle(rowId)
    }

    function showContextMenu(data, localPoint) {
        if (!data) {
            return
        }
        contextMenu.target = data
        contextMenu.x = localPoint ? localPoint.x : 0
        contextMenu.y = localPoint ? localPoint.y : 0
        contextMenu.open()
    }

    // ---- 键盘导航 ----

    function rowAt(index) {
        const rows = navTree.rows
        return index >= 0 && index < rows.length ? rows[index] : null
    }

    function focusRowAt(index) {
        const rows = navTree.rows
        if (index < 0 || index >= rows.length) {
            return
        }
        treeView.currentIndex = index
        focusedRowId = rows[index].id
        treeView.forceActiveFocus()
    }

    function moveCurrent(delta) {
        const rows = navTree.rows
        if (rows.length === 0) {
            return
        }
        const base = treeView.currentIndex >= 0 ? treeView.currentIndex : (delta > 0 ? -1 : rows.length)
        focusRowAt(Math.max(0, Math.min(rows.length - 1, base + delta)))
    }

    function collapseOrParent() {
        const rows = navTree.rows
        const index = treeView.currentIndex
        const current = rowAt(index)
        if (!current) {
            return
        }
        if (current.expanded === true) {
            navTree.collapse(current.id)
            restoreKeyboardRow()
            return
        }
        for (let i = index - 1; i >= 0; --i) {
            if (rows[i].depth < current.depth) {
                focusRowAt(i)
                return
            }
        }
    }

    function expandOrChild() {
        const rows = navTree.rows
        const index = treeView.currentIndex
        const current = rowAt(index)
        if (!current) {
            return
        }
        if (current.expandable === true && current.expanded !== true) {
            navTree.expand(current.id)
            restoreKeyboardRow()
            return
        }
        if (current.expanded === true && index + 1 < rows.length && rows[index + 1].depth > current.depth) {
            focusRowAt(index + 1)
        }
    }

    function activateCurrent() {
        const current = rowAt(treeView.currentIndex)
        if (current) {
            activateRow(current, false)
        }
    }

    /// 当前路径行变了就把它滚进可视区：自动展开的祖先链可能有好几屏，
    /// 不滚的话高亮行会停在看不见的地方（与资源管理器一致）。
    function scrollToCurrentRow() {
        const rows = navTree.rows
        for (let i = 0; i < rows.length; ++i) {
            if (rows[i].current !== true) {
                continue
            }
            if (rows[i].id !== scrolledCurrentRowId) {
                scrolledCurrentRowId = rows[i].id
                treeView.positionViewAtIndex(i, ListView.Contain)
            }
            return
        }
        scrolledCurrentRowId = 0
    }

    function restoreKeyboardRow() {
        if (focusedRowId <= 0) {
            return
        }
        const index = navTree.rowIndexOf(focusedRowId)
        if (index >= 0) {
            treeView.currentIndex = index
        }
    }

    Connections {
        target: navTree
        function onRowsChanged() {
            sidebar.restoreKeyboardRow()
            sidebar.scrollToCurrentRow()
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Item { Layout.fillWidth: true; Layout.preferredHeight: 6 }

        ListView {
            id: treeView
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            model: navTree.rows
            delegate: NavTreeRow {}
            focus: false
            keyNavigationEnabled: false
            reuseItems: true
            /// NavTreeRow 通过它拿侧栏入口（行组件不能直接引用本文件里的 id）。
            property var navSidebar: sidebar
            ScrollBar.vertical: ScrollBar {}

            Keys.onUpPressed: function (event) {
                sidebar.moveCurrent(-1)
                event.accepted = true
            }
            Keys.onDownPressed: function (event) {
                sidebar.moveCurrent(1)
                event.accepted = true
            }
            Keys.onLeftPressed: function (event) {
                sidebar.collapseOrParent()
                event.accepted = true
            }
            Keys.onRightPressed: function (event) {
                sidebar.expandOrChild()
                event.accepted = true
            }
            Keys.onReturnPressed: function (event) {
                sidebar.activateCurrent()
                event.accepted = true
            }
            Keys.onEnterPressed: function (event) {
                sidebar.activateCurrent()
                event.accepted = true
            }
        }
    }

    Menu {
        id: contextMenu

        property var target: null

        MenuItem {
            text: qsTr("在新分栏打开")
            enabled: contextMenu.target !== null && contextMenu.target.uri.length > 0
            onTriggered: sidebar.openInNewPaneRequested(contextMenu.target.uri)
        }
        MenuItem {
            text: qsTr("在新标签打开")
            enabled: contextMenu.target !== null && contextMenu.target.uri.length > 0
            onTriggered: sidebar.openInNewTabRequested(contextMenu.target.uri)
        }
        MenuSeparator {}
        MenuItem {
            text: contextMenu.target !== null && contextMenu.target.pinned === true
                  ? qsTr("从快速访问取消固定")
                  : qsTr("固定到快速访问")
            enabled: contextMenu.target !== null && contextMenu.target.uri.length > 0
            onTriggered: {
                if (contextMenu.target === null) {
                    return
                }
                if (contextMenu.target.pinned === true) {
                    navTree.unpinFromQuickAccess(contextMenu.target.id)
                } else {
                    navTree.pinToQuickAccess(contextMenu.target.id)
                }
            }
        }
    }
}
