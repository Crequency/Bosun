import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Pane {
    id: pane

    property string title: qsTr("窗格")
    property string initialPath: ""
    property bool activePane: false
    property bool showHidden: false
    property string viewMode: startupView

    readonly property string currentPath: tabbed.currentPath
    readonly property bool canGoBack: tabbed.canGoBack
    readonly property bool canGoForward: tabbed.canGoForward
    readonly property var fileModel: tabbed.current
    readonly property string selectionPath: privateState.selectionPath
    readonly property var crumbs: tabbed.breadcrumbs
    readonly property int selectedCount: privateState.selectedCount
    property string pendingReveal: ""
    property int revealAttempts: 0

    signal activated()
    signal filesDropped(var paths)
    signal copyRequested(bool cut)
    signal pasteRequested()
    signal renameRequested()
    signal deleteRequested()
    signal newFolderRequested()

    padding: 0
    background: Rectangle { color: "transparent" }

    DirectoryModel {
        id: dirModel
    }

    TabbedDirectory {
        id: tabbed
    }

    QtObject {
        id: privateState
        property string selectionPath: ""
        property var selection: ({})
        property int anchorIndex: -1
        property int selectedCount: 0
    }

    onShowHiddenChanged: {
        if (tabbed.current) {
            tabbed.current.showHidden = showHidden
        }
    }

    onViewModeChanged: updateSelection()

    Connections {
        target: tabbed
        function onCurrentChanged() {
            if (tabbed.current) {
                tabbed.current.showHidden = pane.showHidden
            }
            pane.clearSelection()
            pane.updateSelection()
        }
    }

    Connections {
        target: list
        function onCurrentIndexChanged() { pane.updateSelection() }
    }

    Connections {
        target: tabbed.current
        ignoreUnknownSignals: true
        function onCountChanged() { pane.autoSelect() }
        function onModelReset() { pane.pruneSelection(); pane.updateSelection() }
    }

    function navigate(target) { tabbed.navigate(target) }
    function goBack() { tabbed.goBack() }
    function goForward() { tabbed.goForward() }
    function goUp() { tabbed.goUp() }
    function reload() { tabbed.reload() }
    function addTab(target) { tabbed.addTab(target === undefined ? tabbed.currentPath : target) }
    function closeCurrentTab() { tabbed.closeTab(tabbed.currentIndex) }
    function serializeTabs() { return tabbed.serialize() }
    function restoreTabs(state) { if (state && state.length > 0) { tabbed.restore(state) } }
    function initDefaultPath() { if (initialPath.length > 0) { tabbed.navigate(initialPath) } }

    /// 跳到某个文件所在目录并选中它（搜索结果点击用）。目录枚举是异步的，所以轮询等模型就绪。
    function revealPath(target) {
        if (!target) {
            return
        }
        const cut = Math.max(target.lastIndexOf("/"), target.lastIndexOf("\\"))
        if (cut <= 0) {
            return
        }
        pendingReveal = target
        revealAttempts = 0
        navigate(target.substring(0, cut))
        revealPoll.restart()
    }

    Timer {
        id: revealPoll
        interval: 150
        repeat: true
        onTriggered: {
            if (++pane.revealAttempts > 25) {
                stop()
                pane.pendingReveal = ""
                return
            }
            if (!tabbed.current || pane.pendingReveal.length === 0) {
                return
            }
            const index = tabbed.current.indexOfPath(pane.pendingReveal)
            if (index >= 0) {
                stop()
                pane.setCurrentIndex(index)
                pane.selectOnly(index)
                const view = pane.viewMode === "icons" ? iconGrid : list
                view.positionViewAtIndex(index, ListView.Contain)
                pane.pendingReveal = ""
            }
        }
    }

    function currentIndex() {
        return pane.viewMode === "icons" ? iconGrid.currentIndex : list.currentIndex
    }

    function setCurrentIndex(index) {
        if (pane.viewMode === "icons") {
            iconGrid.currentIndex = index
        } else {
            list.currentIndex = index
        }
        updateSelection()
    }

    function isRowSelected(index) {
        if (!tabbed.current || index < 0 || index >= tabbed.current.count) {
            return false
        }
        return privateState.selection[tabbed.current.pathAt(index)] === true
    }

    function selectedPaths() {
        const paths = []
        if (!tabbed.current) {
            return paths
        }
        for (let i = 0; i < tabbed.current.count; ++i) {
            const path = tabbed.current.pathAt(i)
            if (privateState.selection[path] === true) {
                paths.push(path)
            }
        }
        return paths
    }

    function syncSelectionCount() {
        let count = 0
        for (const key in privateState.selection) {
            if (privateState.selection[key] === true) {
                ++count
            }
        }
        privateState.selectedCount = count
    }

    function clearSelection() {
        if (privateState.selectedCount === 0 && privateState.anchorIndex < 0) {
            return
        }
        privateState.selection = ({})
        privateState.anchorIndex = -1
        privateState.selectedCount = 0
    }

    function selectOnly(index) {
        const map = ({})
        if (tabbed.current && index >= 0 && index < tabbed.current.count) {
            map[tabbed.current.pathAt(index)] = true
        }
        privateState.selection = map
        privateState.anchorIndex = index
        syncSelectionCount()
    }

    function toggleRow(index) {
        if (!tabbed.current || index < 0 || index >= tabbed.current.count) {
            return
        }
        const path = tabbed.current.pathAt(index)
        const map = ({})
        for (const key in privateState.selection) {
            if (privateState.selection[key] === true && key !== path) {
                map[key] = true
            }
        }
        if (privateState.selection[path] !== true) {
            map[path] = true
        }
        privateState.selection = map
        privateState.anchorIndex = index
        syncSelectionCount()
    }

    function selectRangeTo(index, additive) {
        if (!tabbed.current || index < 0 || index >= tabbed.current.count) {
            return
        }
        const anchor = privateState.anchorIndex >= 0 ? privateState.anchorIndex : index
        const map = ({})
        if (additive) {
            for (const key in privateState.selection) {
                if (privateState.selection[key] === true) {
                    map[key] = true
                }
            }
        }
        for (let i = Math.min(anchor, index); i <= Math.max(anchor, index); ++i) {
            map[tabbed.current.pathAt(i)] = true
        }
        privateState.selection = map
        syncSelectionCount()
    }

    function selectAllRows() {
        if (!tabbed.current) {
            return
        }
        const map = ({})
        for (let i = 0; i < tabbed.current.count; ++i) {
            map[tabbed.current.pathAt(i)] = true
        }
        privateState.selection = map
        privateState.anchorIndex = 0
        syncSelectionCount()
    }

    function selectRowsInRect(rect, additive) {
        const view = pane.viewMode === "icons" ? iconGrid : list
        if (!tabbed.current) {
            return
        }
        const map = ({})
        if (additive) {
            for (const key in privateState.selection) {
                if (privateState.selection[key] === true) {
                    map[key] = true
                }
            }
        }
        for (let i = 0; i < tabbed.current.count; ++i) {
            const item = view.itemAtIndex(i)
            if (!item) {
                continue
            }
            const topLeft = item.mapToItem(view, 0, 0)
            const separated = topLeft.x > rect.x + rect.width
                              || topLeft.x + item.width < rect.x
                              || topLeft.y > rect.y + rect.height
                              || topLeft.y + item.height < rect.y
            if (!separated) {
                map[tabbed.current.pathAt(i)] = true
            }
        }
        privateState.selection = map
        syncSelectionCount()
    }

    function pruneSelection() {
        if (!tabbed.current) {
            clearSelection()
            return
        }
        const map = ({})
        let changed = false
        for (const key in privateState.selection) {
            if (privateState.selection[key] === true) {
                if (tabbed.current.indexOfPath(key) >= 0) {
                    map[key] = true
                } else {
                    changed = true
                }
            }
        }
        if (changed) {
            privateState.selection = map
            syncSelectionCount()
        }
    }

    function handleRowPress(index, modifiers) {
        const ctrl = (modifiers & Qt.ControlModifier) !== 0
        const shift = (modifiers & Qt.ShiftModifier) !== 0
        if (shift) {
            selectRangeTo(index, ctrl)
        } else if (ctrl) {
            toggleRow(index)
        } else {
            selectOnly(index)
        }
        setCurrentIndex(index)
    }

    function selectedPath() {
        const paths = selectedPaths()
        return paths.length > 0 ? paths[0] : ""
    }

    function selectedName() {
        const index = tabbed.current ? tabbed.current.indexOfPath(selectedPath()) : -1
        return index >= 0 ? tabbed.current.nameAt(index) : ""
    }

    /// 只有"恰好选中一项且它是目录"才算目录选中：与 selectedPath() 同源，避免两者指向不同行。
    function selectedIsDir() {
        const paths = selectedPaths()
        if (!tabbed.current || paths.length !== 1) {
            return false
        }
        const index = tabbed.current.indexOfPath(paths[0])
        return index >= 0 && tabbed.current.isDirAt(index)
    }

    function openRow(row) {
        if (tabbed.current && tabbed.current.isDirAt(row)) {
            navigate(tabbed.current.pathAt(row))
        }
    }

    function updateSelection() {
        const index = currentIndex()
        if (!tabbed.current || index < 0 || index >= tabbed.current.count) {
            privateState.selectionPath = ""
        } else {
            privateState.selectionPath = tabbed.current.pathAt(index)
        }
    }

    function autoSelect() {
        if (!tabbed.current || tabbed.current.count <= 0) {
            return
        }
        if (screenshotMode) {
            for (let i = 0; i < tabbed.current.count; ++i) {
                if (!tabbed.current.isDirAt(i)) {
                    setCurrentIndex(i)
                    selectOnly(i)
                    return
                }
            }
        }
        if (currentIndex() < 0) {
            setCurrentIndex(0)
            selectOnly(0)
        }
    }

    QtObject {
        id: palette
        readonly property color text: "#e6e6e6"
        readonly property color dim: "#9aa0a6"
        readonly property color accent: "#4c9aff"
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        TabBar {
            id: tabBar
            Layout.fillWidth: true
            currentIndex: tabbed.currentIndex
            onCurrentIndexChanged: {
                if (tabbed.currentIndex !== currentIndex) {
                    tabbed.currentIndex = currentIndex
                }
            }

            Repeater {
                model: tabbed.count

                TabButton {
                    text: tabbed.titles.length > index ? tabbed.titles[index] : qsTr("新标签")
                    width: Math.max(96, Math.min(200, implicitWidth))
                    font.pixelSize: 12
                    onClicked: tabbed.currentIndex = index
                    onDoubleClicked: tabbed.closeTab(index)
                }
            }

            TabButton {
                text: "+"
                width: 34
                font.pixelSize: 14
                onClicked: pane.addTab(tabbed.currentPath)
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: 30
            Layout.leftMargin: 8
            Layout.rightMargin: 8
            spacing: 4

            Item {
                Layout.fillWidth: true
                Layout.preferredHeight: 24
                clip: true

                Row {
                    id: crumbRow
                    anchors.verticalCenter: parent.verticalCenter
                    spacing: 0

                    Repeater {
                        model: pane.crumbs

                        Row {
                            spacing: 0

                            Label {
                                id: crumbLabel
                                text: modelData.label
                                font.pixelSize: 11
                                padding: 4
                                color: crumbMouse.containsMouse ? "#8ec0ff" : "#b8bdc2"

                                MouseArea {
                                    id: crumbMouse
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: pane.navigate(modelData.path)
                                }
                            }
                            Label {
                                text: "›"
                                font.pixelSize: 11
                                color: "#5a5f64"
                                anchors.verticalCenter: parent.verticalCenter
                                visible: index < tabbed.breadcrumbs.length - 1
                            }
                        }
                    }
                }
            }

            TextField {
                Layout.preferredWidth: 110
                Layout.maximumWidth: 140
                placeholderText: qsTr("筛选…")
                font.pixelSize: 11
                text: tabbed.current ? tabbed.current.filter : ""
                onTextChanged: if (tabbed.current) tabbed.current.filter = text
            }

            ToolButton {
                text: "☰"
                font.pixelSize: 12
                checkable: true
                checked: pane.viewMode === "details"
                onClicked: pane.viewMode = "details"
            }
            ToolButton {
                text: "▦"
                font.pixelSize: 12
                checkable: true
                checked: pane.viewMode === "icons"
                onClicked: pane.viewMode = "icons"
            }
        }

        Label {
            Layout.fillWidth: true
            Layout.leftMargin: 10
            Layout.topMargin: 2
            Layout.bottomMargin: 4
            text: tabbed.current ? (tabbed.current.loading ? qsTr("加载中…") : tabbed.current.count + qsTr(" 项")) : ""
            font.pixelSize: 11
            color: tabbed.current && tabbed.current.errorString.length > 0 ? "#e06c75" : palette.dim
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: pane.viewMode === "details" ? 26 : 0
            visible: pane.viewMode === "details"
            color: pane.activePane ? "#262626" : "#1e1e1e"

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 30
                spacing: 8

                Label {
                    Layout.fillWidth: true
                    font.pixelSize: 11
                    color: palette.dim
                    text: qsTr("名称") + (tabbed.current && tabbed.current.sortKey === "name" ? (tabbed.current.sortDescending ? " ↓" : " ↑") : "")
                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: if (tabbed.current) {
                            tabbed.current.sortBy("name", tabbed.current.sortKey === "name" ? !tabbed.current.sortDescending : false)
                        }
                    }
                }
                Label {
                    Layout.preferredWidth: 70
                    horizontalAlignment: Text.AlignRight
                    font.pixelSize: 11
                    color: palette.dim
                    text: qsTr("大小") + (tabbed.current && tabbed.current.sortKey === "size" ? (tabbed.current.sortDescending ? " ↓" : " ↑") : "")
                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: if (tabbed.current) {
                            tabbed.current.sortBy("size", tabbed.current.sortKey === "size" ? !tabbed.current.sortDescending : true)
                        }
                    }
                }
                Label {
                    Layout.preferredWidth: 108
                    font.pixelSize: 11
                    color: palette.dim
                    text: qsTr("修改时间") + (tabbed.current && tabbed.current.sortKey === "modified" ? (tabbed.current.sortDescending ? " ↓" : " ↑") : "")
                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: if (tabbed.current) {
                            tabbed.current.sortBy("modified", tabbed.current.sortKey === "modified" ? !tabbed.current.sortDescending : true)
                        }
                    }
                }
                Label {
                    Layout.preferredWidth: 62
                    font.pixelSize: 11
                    color: palette.dim
                    text: qsTr("类型") + (tabbed.current && tabbed.current.sortKey === "type" ? (tabbed.current.sortDescending ? " ↓" : " ↑") : "")
                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: if (tabbed.current) {
                            tabbed.current.sortBy("type", tabbed.current.sortKey === "type" ? !tabbed.current.sortDescending : false)
                        }
                    }
                }
            }
        }

        Item {
            visible: pane.viewMode === "details"
            Layout.fillWidth: true
            Layout.fillHeight: true

            // 空白区域：左键拉框选择，右键弹目录背景菜单。
            // 必须声明在 ListView 之前（z 序更低），否则会把行上的点击全部吃掉。
            MouseArea {
                id: detailsEmpty
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton | Qt.RightButton

                property real originX: 0
                property real originY: 0
                property bool banding: false

                onPressed: function (mouse) {
                    if (mouse.button === Qt.RightButton) {
                        pane.clearSelection()
                        const globalPoint = detailsEmpty.mapToGlobal(mouse.x, mouse.y)
                        if (!shellMenu.showForFolder(pane, pane.currentPath, globalPoint.x, globalPoint.y)) {
                            contextMenu.targetIndex = -1
                            contextMenu.onEmpty = true
                            contextMenu.popup()
                        }
                        return
                    }
                    pane.activated()
                    pane.clearSelection()
                    originX = mouse.x
                    originY = mouse.y
                    banding = true
                    band.x = mouse.x
                    band.y = mouse.y
                    band.width = 0
                    band.height = 0
                    band.visible = true
                }
                onPositionChanged: function (mouse) {
                    if (!banding) {
                        return
                    }
                    band.x = Math.min(originX, mouse.x)
                    band.y = Math.min(originY, mouse.y)
                    band.width = Math.abs(mouse.x - originX)
                    band.height = Math.abs(mouse.y - originY)
                }
                onReleased: function (mouse) {
                    if (!banding) {
                        return
                    }
                    banding = false
                    band.visible = false
                    if (band.width >= 3 || band.height >= 3) {
                        pane.selectRowsInRect(Qt.rect(band.x, band.y, band.width, band.height),
                                              (mouse.modifiers & Qt.ControlModifier) !== 0)
                    }
                }
            }

            WheelHandler {
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: function (event) {
                    const span = list.contentHeight - list.height
                    if (span <= 0) {
                        return
                    }
                    list.contentY = Math.max(0, Math.min(span, list.contentY - event.angleDelta.y * 0.7))
                    event.accepted = true
                }
            }

            ListView {
                id: list
                anchors.fill: parent
                clip: true
                model: tabbed.current
                currentIndex: -1
                interactive: false
                ScrollBar.vertical: ScrollBar {}

            delegate: Rectangle {
                id: row

                required property int index
                required property string name
                required property string path
                required property string sizeText
                required property string modifiedText
                required property string typeText
                required property string extension
                required property bool isDir
                required property bool hidden

                width: list.width
                height: 30
                color: privateState.selection[path] === true
                       ? (pane.activePane ? "#2f4d76" : "#3a3a3a")
                       : (rowMouse.containsMouse ? "#242424" : "transparent")

                Rectangle {
                    width: 3
                    height: parent.height
                    color: list.currentIndex === index && pane.activePane ? "#4c9aff" : "transparent"
                }

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 10
                    anchors.rightMargin: 30
                    spacing: 8

                    Image {
                        source: "image://shell-icon/" + (isDir ? "folder" : (extension.length > 0 ? extension : "file"))
                        sourceSize.width: 16
                        sourceSize.height: 16
                        Layout.preferredWidth: 18
                        Layout.preferredHeight: 18
                        fillMode: Image.PreserveAspectFit
                        smooth: true
                        opacity: hidden ? 0.55 : 1.0
                    }
                    Label {
                        text: name
                        elide: Text.ElideRight
                        Layout.fillWidth: true
                        color: hidden ? "#8a8a8a" : "#e6e6e6"
                    }
                    Label {
                        text: sizeText
                        color: hidden ? "#777777" : "#9aa0a6"
                        Layout.preferredWidth: 70
                        horizontalAlignment: Text.AlignRight
                    }
                    Label {
                        text: modifiedText
                        color: hidden ? "#777777" : "#9aa0a6"
                        Layout.preferredWidth: 108
                    }
                    Label {
                        text: typeText
                        color: hidden ? "#6e6e6e" : "#7f868c"
                        Layout.preferredWidth: 62
                        elide: Text.ElideRight
                    }
                }

                MouseArea {
                    id: rowMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    acceptedButtons: Qt.LeftButton | Qt.RightButton

                    property real pressX: 0
                    property real pressY: 0
                    property bool dragStarted: false

                    onPressed: function (mouse) {
                        if (mouse.button === Qt.RightButton) {
                            if (!pane.isRowSelected(row.index)) {
                                pane.selectOnly(row.index)
                            }
                            pane.setCurrentIndex(row.index)
                            pane.activated()
                            const globalPoint = row.mapToGlobal(mouse.x, mouse.y)
                            shellMenu.show(pane, pane.selectedPaths(), globalPoint.x, globalPoint.y)
                            return
                        }
                        pane.handleRowPress(row.index, mouse.modifiers)
                        pane.activated()
                        pressX = mouse.x
                        pressY = mouse.y
                        dragStarted = false
                    }
                    onPositionChanged: function (mouse) {
                        if (!pressed || dragStarted) {
                            return
                        }
                        if (Math.abs(mouse.x - pressX) < 5 && Math.abs(mouse.y - pressY) < 5) {
                            return
                        }
                        dragStarted = true
                        if (!pane.isRowSelected(row.index)) {
                            pane.selectOnly(row.index)
                        }
                        pane.setCurrentIndex(row.index)
                        pane.activated()
                        dragHelper.startFileDrag(row, pane.selectedPaths(), false)
                    }
                    onDoubleClicked: {
                        pane.activated()
                        pane.openRow(row.index)
                    }
                }
            }
            }

            Rectangle {
                id: band
                visible: false
                color: "#3a4c9aff"
                border.color: "#4c9aff"
                border.width: 1
            }
        }

        Item {
            visible: pane.viewMode === "icons"
            Layout.fillWidth: true
            Layout.fillHeight: true

            MouseArea {
                id: iconsEmpty
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton | Qt.RightButton

                property real originX: 0
                property real originY: 0
                property bool banding: false

                onPressed: function (mouse) {
                    if (mouse.button === Qt.RightButton) {
                        pane.clearSelection()
                        const globalPoint = iconsEmpty.mapToGlobal(mouse.x, mouse.y)
                        if (!shellMenu.showForFolder(pane, pane.currentPath, globalPoint.x, globalPoint.y)) {
                            contextMenu.targetIndex = -1
                            contextMenu.onEmpty = true
                            contextMenu.popup()
                        }
                        return
                    }
                    pane.activated()
                    pane.clearSelection()
                    originX = mouse.x
                    originY = mouse.y
                    banding = true
                    iconBand.x = mouse.x
                    iconBand.y = mouse.y
                    iconBand.width = 0
                    iconBand.height = 0
                    iconBand.visible = true
                }
                onPositionChanged: function (mouse) {
                    if (!banding) {
                        return
                    }
                    iconBand.x = Math.min(originX, mouse.x)
                    iconBand.y = Math.min(originY, mouse.y)
                    iconBand.width = Math.abs(mouse.x - originX)
                    iconBand.height = Math.abs(mouse.y - originY)
                }
                onReleased: function (mouse) {
                    if (!banding) {
                        return
                    }
                    banding = false
                    iconBand.visible = false
                    if (iconBand.width >= 3 || iconBand.height >= 3) {
                        pane.selectRowsInRect(Qt.rect(iconBand.x, iconBand.y, iconBand.width, iconBand.height),
                                              (mouse.modifiers & Qt.ControlModifier) !== 0)
                    }
                }
            }

            WheelHandler {
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: function (event) {
                    const span = iconGrid.contentHeight - iconGrid.height
                    if (span <= 0) {
                        return
                    }
                    iconGrid.contentY = Math.max(0, Math.min(span, iconGrid.contentY - event.angleDelta.y * 0.7))
                    event.accepted = true
                }
            }

            GridView {
                id: iconGrid
                anchors.fill: parent
                clip: true
                model: tabbed.current
                currentIndex: -1
                interactive: false
                cellWidth: 116
                cellHeight: 104
                ScrollBar.vertical: ScrollBar {}

            delegate: Item {
                id: cell

                required property int index
                required property string name
                required property string path
                required property string extension
                required property bool isDir
                required property bool isImage
                required property bool hidden

                width: iconGrid.cellWidth
                height: iconGrid.cellHeight

                Rectangle {
                    anchors.fill: parent
                    anchors.margins: 3
                    radius: 4
                    color: privateState.selection[path] === true
                           ? (pane.activePane ? "#2f4d76" : "#3a3a3a")
                           : (cellMouse.containsMouse ? "#242424" : "transparent")
                }

                Column {
                    anchors.fill: parent
                    anchors.margins: 8
                    spacing: 4

                    Image {
                        id: cellIcon
                        anchors.horizontalCenter: parent.horizontalCenter
                        width: 48
                        height: 48
                        source: cell.isImage
                                ? ("image://thumbnail/" + encodeURIComponent(cell.path))
                                : ("image://shell-icon/" + (cell.isDir ? "folder" : (cell.extension.length > 0 ? cell.extension : "file")))
                        sourceSize.width: cell.isImage ? 96 : 32
                        sourceSize.height: cell.isImage ? 96 : 32
                        fillMode: Image.PreserveAspectFit
                        smooth: true
                        asynchronous: true
                        cache: false
                        opacity: cell.hidden ? 0.55 : 1.0
                        onStatusChanged: {
                            // 缩略图提取失败时回退到类型图标
                            if (status === Image.Error && cell.isImage
                                    && source.toString().indexOf("thumbnail") >= 0) {
                                source = "image://shell-icon/" + (cell.extension.length > 0 ? cell.extension : "file")
                            }
                        }
                    }
                    Label {
                        width: parent.width
                        text: cell.name
                        horizontalAlignment: Text.AlignHCenter
                        elide: Text.ElideRight
                        maximumLineCount: 2
                        wrapMode: Text.Wrap
                        font.pixelSize: 11
                        color: cell.hidden ? "#8a8a8a" : "#e6e6e6"
                    }
                }

                MouseArea {
                    id: cellMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    acceptedButtons: Qt.LeftButton | Qt.RightButton

                    property real pressX: 0
                    property real pressY: 0
                    property bool dragStarted: false

                    onPressed: function (mouse) {
                        if (mouse.button === Qt.RightButton) {
                            if (!pane.isRowSelected(cell.index)) {
                                pane.selectOnly(cell.index)
                            }
                            pane.setCurrentIndex(cell.index)
                            pane.activated()
                            const globalPoint = cell.mapToGlobal(mouse.x, mouse.y)
                            shellMenu.show(pane, pane.selectedPaths(), globalPoint.x, globalPoint.y)
                            return
                        }
                        pane.handleRowPress(cell.index, mouse.modifiers)
                        pane.activated()
                        pressX = mouse.x
                        pressY = mouse.y
                        dragStarted = false
                    }
                    onPositionChanged: function (mouse) {
                        if (!pressed || dragStarted) {
                            return
                        }
                        if (Math.abs(mouse.x - pressX) < 5 && Math.abs(mouse.y - pressY) < 5) {
                            return
                        }
                        dragStarted = true
                        if (!pane.isRowSelected(cell.index)) {
                            pane.selectOnly(cell.index)
                        }
                        pane.setCurrentIndex(cell.index)
                        pane.activated()
                        dragHelper.startFileDrag(cell, pane.selectedPaths(), false)
                    }
                    onDoubleClicked: {
                        pane.activated()
                        pane.openRow(cell.index)
                    }
                }
            }
            }

            Rectangle {
                id: iconBand
                visible: false
                color: "#3a4c9aff"
                border.color: "#4c9aff"
                border.width: 1
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 24
            color: "#1b1b1b"

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 10
                spacing: 10

                Label {
                    text: tabbed.currentPath.length > 0 ? tabbed.currentPath : qsTr("(未选择)")
                    elide: Text.ElideMiddle
                    Layout.fillWidth: true
                    font.pixelSize: 11
                    color: palette.dim
                }
                Label {
                    text: pane.selectedCount > 1 ? qsTr("%1 项已选").arg(pane.selectedCount) : ""
                    font.pixelSize: 11
                    color: palette.accent
                }
                Label {
                    text: tabbed.current && tabbed.current.errorString.length > 0 ? tabbed.current.errorString : ""
                    font.pixelSize: 11
                    color: "#e06c75"
                }
            }
        }
    }

    FileInspector {
        id: inspector
    }

    ShellContextMenu {
        id: shellMenu
        onCommandTriggered: function (action, paths) {
            if (action === "copy-path") {
                shellMenu.setClipboardText(paths.join("\n"))
            } else if (action === "reveal") {
                if (paths.length > 0) {
                    inspector.revealInExplorer(paths[0])
                }
            } else if (action === "menu-closed") {
                refreshTimer.restart()
            }
        }
    }

    Timer {
        id: refreshTimer
        interval: 450
        onTriggered: pane.reload()
    }

    // 调试用：--demo-menu 启动时自动弹出一次原生菜单，便于截图验证
    Timer {
        interval: 3000
        running: demoMenuMode
        repeat: false
        onTriggered: {
            let paths = pane.selectedPaths()
            if (paths.length === 0 && tabbed.current && tabbed.current.count > 0) {
                paths = [tabbed.current.pathAt(0)]
            }
            console.log("[Bosun] demo menu trigger, paths:", paths.length)
            if (paths.length > 0) {
                shellMenu.show(pane, paths, 420, 320)
            }
        }
    }

    Menu {
        id: contextMenu

        property int targetIndex: -1
        property bool onEmpty: true

        MenuItem {
            text: qsTr("打开")
            enabled: !contextMenu.onEmpty && tabbed.current && tabbed.current.isDirAt(contextMenu.targetIndex)
            onTriggered: pane.openRow(contextMenu.targetIndex)
        }
        MenuItem {
            text: qsTr("用默认程序打开")
            enabled: !contextMenu.onEmpty && !pane.selectedIsDir()
            onTriggered: inspector.openWithDefault(pane.selectedPath())
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("复制")
            enabled: !contextMenu.onEmpty
            onTriggered: pane.copyRequested(false)
        }
        MenuItem {
            text: qsTr("剪切")
            enabled: !contextMenu.onEmpty
            onTriggered: pane.copyRequested(true)
        }
        MenuItem {
            text: qsTr("粘贴到当前目录")
            onTriggered: pane.pasteRequested()
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("重命名")
            enabled: !contextMenu.onEmpty
            onTriggered: pane.renameRequested()
        }
        MenuItem {
            text: qsTr("删除到回收站")
            enabled: !contextMenu.onEmpty
            onTriggered: pane.deleteRequested()
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("新建文件夹")
            onTriggered: pane.newFolderRequested()
        }
        MenuItem {
            text: qsTr("刷新")
            onTriggered: pane.reload()
        }
        MenuItem {
            text: qsTr("在资源管理器中显示")
            enabled: !contextMenu.onEmpty
            onTriggered: inspector.revealInExplorer(pane.selectedPath())
        }
    }

    DragHelper {
        id: dragHelper
    }

    DropArea {
        id: dropArea
        anchors.fill: parent
        keys: ["text/uri-list"]

        Rectangle {
            anchors.fill: parent
            visible: dropArea.containsDrag
            color: "#1f4c9aff"
            border.color: "#4c9aff"
            border.width: 2

            Label {
                anchors.centerIn: parent
                text: qsTr("释放以复制到此处")
                font.pixelSize: 13
                color: "#dbe8ff"
            }
        }

        onEntered: function (drag) {
            if (drag.hasUrls) {
                drag.accept(Qt.CopyAction)
            }
        }
        onDropped: function (drop) {
            if (!drop.hasUrls) {
                return
            }
            const paths = dragHelper.toLocalPaths(drop.urls)
            if (paths.length > 0) {
                drop.accept(Qt.CopyAction)
                pane.filesDropped(paths)
            }
        }
    }
}
