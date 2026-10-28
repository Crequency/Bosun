import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

/// 「此电脑」页面：Explorer 的平铺（tiles）布局。
///
/// 版式对齐资源管理器：每个驱动器一块约 260×96 的平铺块——左边 48 DIP 图标，右边卷标、
/// 4 DIP 容量条、一行「X 可用，共 Y」；文件夹是更矮的小块（图标 + 名字）。三组固定顺序：
/// 文件夹 → 设备和驱动器 → 网络位置，组之间留 16 DIP。
///
/// 为什么不再用「列表 + 专属列」：列宽在窄窗格里必然打架（总大小/可用空间被挤成
/// "122 TB"），而 Explorer 自己也不用列——容量用条 + 一行文字更省地方、也更像"磁盘"。
/// 因此这个页面**统一用平铺、忽略 viewMode**，等 W3.2 做真正的视图切换时再分叉。
///
/// 分组的取法：数据层的 folderCount()/deviceCount() 没暴露成 Q_INVOKABLE，这里按路径形态
/// 归类（UNC → 网络、盘符根 → 设备、其余 → 文件夹），与源的行区间完全一致。
///
/// 每组的块由「遍历整个模型 + visible 过滤」的 Repeater 产生：Flow 会跳过不可见项，
/// 于是三组各排各的。代价是每个条目被创建三次（十来个条目量级，可接受）；
/// 等数据层暴露 groupAt() 之后可以换成三个子模型。
Item {
    id: view

    /// 所属 FilePane：导航、开标签、开分栏、配色都走它。
    property var pane: null
    /// thispc: 位置的模型（DirectoryModel，来自 ThisPcSource）。
    property var model: pane ? pane.fileModel : null

    // ---- 平铺尺寸 --------------------------------------------------------
    //
    // 260×96 是照 Explorer 量的：48 图标 + 8 间距 + 200 的内容区，
    // 内容区正好放下「200 宽的容量条」与「586 GB 可用，共 1.81 TB」这一行。
    readonly property int tileWidth: 260
    readonly property int tileHeight: 96
    readonly property int tileIconSize: 48
    readonly property int barWidth: 200
    readonly property int barHeight: 4
    /// 文件夹块：只要图标 + 名字，矮一半。
    readonly property int folderTileWidth: 220
    readonly property int folderTileHeight: 44
    readonly property int groupSpacing: 16

    /// 强调色与网络盘绿色（Explorer 的约定：网络位置用绿色容量条）。
    readonly property color accentColor: "#4c9aff"
    readonly property color networkColor: "#30a46c"
    readonly property color warningColor: "#e9a23b"
    readonly property color criticalColor: "#e5484d"

    property int selectedRow: -1

    // ---- 分组判定 --------------------------------------------------------

    function groupTitle(groupId) {
        if (groupId === "folders") {
            return qsTr("文件夹")
        }
        if (groupId === "devices") {
            return qsTr("设备和驱动器")
        }
        if (groupId === "network") {
            return qsTr("网络位置")
        }
        return ""
    }

    /// 某一行属于哪个组——**只用数据层给的判定**，不按 path 形态猜。
    ///
    /// 为什么不能猜：映射盘在数据层里 path 是 UNC（\\NAS-OMV-001\Storage）、
    /// navigateTarget 才是 fs:E:/，"盘符根 vs UNC"这种形态判断会把映射盘分错组。
    /// ThisPcSource 为此提供了 isNetworkLocationAt(row) / isMappingDriveAt(row)。
    function groupOfRow(row) {
        const source = view.model ? view.model.source : null
        if (!source || row < 0 || row >= view.model.count) {
            return "folders"
        }
        if (source.isNetworkLocationAt && source.isNetworkLocationAt(row)) {
            return "network"
        }
        // 有盘符就是「设备和驱动器」里的设备（网络组里无盘符的 UNC 已在上面的分支返回）。
        if (source.driveLetterAt) {
            const letter = String(source.driveLetterAt(row))
            if (letter.length > 0) {
                return "devices"
            }
        }
        return "folders"
    }

    /// 某组有多少条目。空组整组不显示（连标题一起）。
    function countOfGroup(groupId) {
        const total = view.model ? view.model.count : 0
        let count = 0
        for (let i = 0; i < total; ++i) {
            if (view.groupOfRow(i) === groupId) {
                count += 1
            }
        }
        return count
    }

    /// 非空组数：状态栏与调试断言用。
    readonly property int groupCount: {
        const total = view.model ? view.model.count : 0
        let groups = 0
        let last = ""
        for (let i = 0; i < total; ++i) {
            const id = view.groupOfRow(i)
            if (id !== last) {
                groups += 1
                last = id
            }
        }
        return groups
    }

    // ---- 容量显示 --------------------------------------------------------

    /// 字节 → 人类可读。规则与 C++ 的 formatSize 对齐（<1024 用 B；<10 两位小数、
    /// <100 一位、其余取整），保证这里和侧栏、属性面板报的是同一套数字。
    function formatBytes(bytes) {
        const value = Number(bytes)
        if (!isFinite(value) || value < 0) {
            return ""
        }
        if (value < 1024) {
            return Math.round(value) + " B"
        }
        const units = ["KB", "MB", "GB", "TB", "PB"]
        let scaled = value / 1024
        let unit = 0
        while (scaled >= 1024 && unit < units.length - 1) {
            scaled /= 1024
            unit += 1
        }
        const decimals = scaled < 10 ? 2 : (scaled < 100 ? 1 : 0)
        return scaled.toFixed(decimals) + " " + units[unit]
    }

    /// 已用比例；拿不到容量返回 -1（不画"0% 的假条"）。
    function usedRatio(totalSize, freeSize) {
        const total = Number(totalSize)
        const free = Number(freeSize)
        if (!(total > 0) || !(free >= 0)) {
            return -1
        }
        return Math.max(0, Math.min(1, (total - free) / total))
    }

    /// 容量条颜色：先看占用档位（85% 琥珀 / 95% 红，与 C++ platform::usageLevel 同阈值），
    /// 再看位置类型（网络绿、本地强调色）。
    function barColor(groupId, ratio) {
        if (ratio >= 0.95) {
            return view.criticalColor
        }
        if (ratio >= 0.85) {
            return view.warningColor
        }
        return groupId === "network" ? view.networkColor : view.accentColor
    }

    /// 容量文字。拿不到容量时按位置类型给一句人话：
    /// 未格式化卷说"未格式化"，空光驱说"请插入磁盘"，网络位置说"网络位置"。
    function capacityText(groupId, typeText, totalSize, freeSize) {
        const ratio = view.usedRatio(totalSize, freeSize)
        if (ratio >= 0) {
            return view.formatBytes(Number(freeSize)) + qsTr(" 可用，共 ") + view.formatBytes(Number(totalSize))
        }
        if (String(typeText) === qsTr("未格式化")) {
            return qsTr("未格式化")
        }
        if (groupId === "network") {
            return qsTr("网络位置")
        }
        return qsTr("请插入磁盘")
    }

    /// 驱动器图标：按真实路径取 Shell 图标（U 盘/光驱/网络盘的图标各不相同）。
    ///
    /// 网络位置特殊：数据层里映射盘的 path 是 UNC（\\server\share），拿它去问 Shell 只会得到
    /// 文件夹图标；带盘符的映射盘改用盘符根（"E:/"）取，才能拿到资源管理器里那个驱动器图标。
    function iconSource(row, path, groupId) {
        if (groupId === "folders") {
            return "image://shell-icon/folder"
        }
        let target = String(path || "")
        const source = view.model ? view.model.source : null
        if (groupId === "network" && source && source.driveLetterAt) {
            const letter = String(source.driveLetterAt(row))
            if (letter.length > 0) {
                target = letter + "/"
            }
        }
        return "image://shell-icon-path/" + encodeURIComponent(target)
    }

    function activate(index, target) {
        if (!view.pane || index < 0) {
            return
        }
        const next = target && target.length > 0 ? target : view.model.pathAt(index)
        view.pane.navigate(next)
    }

    // ---- 页面 ------------------------------------------------------------

    Icons {
        id: icons
    }


    Flickable {
        id: page
        anchors.fill: parent
        clip: true
        contentWidth: width
        contentHeight: pageColumn.implicitHeight + 16
        boundsBehavior: Flickable.StopAtBounds

        Column {
            id: pageColumn
            width: page.width
            y: 8
            spacing: view.groupSpacing

            // ---------------- 文件夹 ----------------
            Column {
                width: parent.width
                spacing: 6
                visible: view.countOfGroup("folders") > 0

                Row {
                    x: 12
                    spacing: 4
                    Label {
                        anchors.verticalCenter: parent.verticalCenter
                        text: icons.glyph("chevron-down")
                        font.family: icons.fontFamily
                        font.pixelSize: 10
                        color: "#a8aeb4"
                    }
                    Label {
                        anchors.verticalCenter: parent.verticalCenter
                        text: view.groupTitle("folders")
                        font.pixelSize: 12
                        font.bold: true
                        color: "#d8dde2"
                    }
                }

                Flow {
                    x: 12
                    width: parent.width - 24
                    spacing: 8

                    Repeater {
                        model: view.model
                        delegate: folderTile
                    }
                }
            }

            // ---------------- 设备和驱动器 ----------------
            Column {
                width: parent.width
                spacing: 6
                visible: view.countOfGroup("devices") > 0

                Row {
                    x: 12
                    spacing: 4
                    Label {
                        anchors.verticalCenter: parent.verticalCenter
                        text: icons.glyph("chevron-down")
                        font.family: icons.fontFamily
                        font.pixelSize: 10
                        color: "#a8aeb4"
                    }
                    Label {
                        anchors.verticalCenter: parent.verticalCenter
                        text: view.groupTitle("devices")
                        font.pixelSize: 12
                        font.bold: true
                        color: "#d8dde2"
                    }
                }

                Flow {
                    x: 12
                    width: parent.width - 24
                    spacing: 12

                    Repeater {
                        model: view.model
                        delegate: driveTile
                    }
                }
            }

            // ---------------- 网络位置 ----------------
            Column {
                width: parent.width
                spacing: 6
                visible: view.countOfGroup("network") > 0

                Row {
                    x: 12
                    spacing: 4
                    Label {
                        anchors.verticalCenter: parent.verticalCenter
                        text: icons.glyph("chevron-down")
                        font.family: icons.fontFamily
                        font.pixelSize: 10
                        color: "#a8aeb4"
                    }
                    Label {
                        anchors.verticalCenter: parent.verticalCenter
                        text: view.groupTitle("network")
                        font.pixelSize: 12
                        font.bold: true
                        color: "#d8dde2"
                    }
                }

                Flow {
                    x: 12
                    width: parent.width - 24
                    spacing: 12

                    Repeater {
                        model: view.model
                        delegate: networkTile
                    }
                }
            }
        }
    }

    WheelHandler {
        acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
        onWheel: function (event) {
            if (!pageScroll.scrollable) {
                return
            }
            pageScroll.stepBy(-event.angleDelta.y * pageScroll.wheelStep)
            event.accepted = true
        }
    }

    SmoothScrollBar {
        id: pageScroll
        target: page
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.right: parent.right
    }

    // ---- 平铺块 ----------------------------------------------------------
    //
    // 三个组各有一个 delegate Component，靠 visible 过滤：Flow 不排不可见的子项，
    // 于是"遍历整个模型"也能得到按组分栏的效果。
    //
    // **平铺块刻意不挂 ToolTip。**
    // 块里已经把要说的话写全了（名称 / 容量条 / "X 可用，共 Y" 或「请插入磁盘」），
    // 再加一层浮层只会挡住内容，而且 ToolTip 是窗口级单例，容易出现"鼠标没过去却浮着
    // 一张卡片"的幽灵提示。要让用户看到更多信息就改块内的排版，不要再加浮层。

    Component {
        id: folderTile

        Item {
            width: view.folderTileWidth
            height: view.folderTileHeight
            visible: view.groupOfRow(index) === "folders"

                /// 只画选中态，**不画 hover 底色**：
                /// 平铺块是一整块 260×96 的深色圆角矩形，指针恰好停在某块上时（比如窗口刚打开、
                /// 系统光标就在那儿）它看起来就像一张"自己弹出来的浮层"——本次验收里被当成幽灵 ToolTip。
                /// 悬停反馈改为只换光标形状；选中态才是需要长期可见的状态。
            Rectangle {
                anchors.fill: parent
                radius: 4
                color: view.selectedRow === index
                       ? ((view.pane && view.pane.activePane) ? "#2f4d76" : "#3a3a3a")
                       : "transparent"
            }

            Row {
                anchors.fill: parent
                anchors.leftMargin: 6
                anchors.rightMargin: 6
                spacing: 8

                Image {
                    anchors.verticalCenter: parent.verticalCenter
                    width: 24
                    height: 24
                    sourceSize.width: 32
                    sourceSize.height: 32
                    fillMode: Image.PreserveAspectFit
                    source: "image://shell-icon/folder"
                }
                Label {
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.folderTileWidth - 44
                    text: model.name
                    elide: Text.ElideRight
                    font.pixelSize: 12
                    color: "#e6e6e6"
                }
            }

            MouseArea {
                id: folderMouse
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                cursorShape: Qt.PointingHandCursor

                onPressed: function (mouse) {
                    view.selectedRow = index
                    if (mouse.button === Qt.RightButton) {
                        view.openMenu(index, model.navigateTarget, model.path, false, false,
                                      folderMouse.mapToItem(view, mouse.x, mouse.y))
                    }
                }
                onDoubleClicked: view.activate(index, model.navigateTarget)
            }
        }
    }

    Component {
        id: driveTile

        Item {
            id: driveItem
            width: view.tileWidth
            height: view.tileHeight
            visible: view.groupOfRow(index) === "devices"

            /// 这一块的容量比例，条和颜色共用。
            readonly property real tileRatio: view.usedRatio(model.totalSize, model.freeSize)

                /// 只画选中态，**不画 hover 底色**：
                /// 平铺块是一整块 260×96 的深色圆角矩形，指针恰好停在某块上时（比如窗口刚打开、
                /// 系统光标就在那儿）它看起来就像一张"自己弹出来的浮层"——本次验收里被当成幽灵 ToolTip。
                /// 悬停反馈改为只换光标形状；选中态才是需要长期可见的状态。
            Rectangle {
                anchors.fill: parent
                radius: 4
                color: view.selectedRow === index
                       ? ((view.pane && view.pane.activePane) ? "#2f4d76" : "#3a3a3a")
                       : "transparent"
            }

            Row {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                spacing: 8

                Image {
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.tileIconSize
                    height: view.tileIconSize
                    sourceSize.width: 64
                    sourceSize.height: 64
                    fillMode: Image.PreserveAspectFit
                    source: view.iconSource(index, model.path, "devices")
                }

                Column {
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.barWidth
                    spacing: 4

                    Label {
                        width: parent.width
                        text: model.name
                        elide: Text.ElideRight
                        font.pixelSize: 13
                        color: "#e6e6e6"
                    }

                    /// 容量条：只有拿得到容量的盘才画（空光驱/未格式化不画假条）。
                    Rectangle {
                        width: view.barWidth
                        height: view.barHeight
                        radius: view.barHeight / 2
                        visible: driveItem.tileRatio >= 0
                        color: Qt.rgba(1, 1, 1, 0.12)

                        Rectangle {
                            width: Math.round(parent.width * Math.max(0, Math.min(1, driveItem.tileRatio)))
                            height: parent.height
                            radius: parent.radius
                            color: view.barColor("devices", driveItem.tileRatio)
                        }
                    }

                    Label {
                        width: parent.width
                        text: view.capacityText("devices", model.typeText, model.totalSize, model.freeSize)
                        elide: Text.ElideRight
                        font.pixelSize: 11
                        /// 容量行是这一页的主信息（够不够用全看它），不能用"次要文字"的灰：
                        /// Mica 把面板提亮之后 #c8ccd0 会糊成灰雾，这里用接近正文的亮度。
                        color: "#e6e6e6"
                    }
                }
            }

            MouseArea {
                id: driveMouse
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                cursorShape: Qt.PointingHandCursor

                onPressed: function (mouse) {
                    view.selectedRow = index
                    if (mouse.button === Qt.RightButton) {
                        view.openMenu(index, model.navigateTarget, model.path, true,
                                      String(model.typeText) === qsTr("可移动磁盘"),
                                      driveMouse.mapToItem(view, mouse.x, mouse.y))
                    }
                }
                onDoubleClicked: view.activate(index, model.navigateTarget)
            }
        }
    }

    Component {
        id: networkTile

        Item {
            width: view.tileWidth
            height: view.tileHeight
            visible: view.groupOfRow(index) === "network"

                /// 只画选中态，**不画 hover 底色**：
                /// 平铺块是一整块 260×96 的深色圆角矩形，指针恰好停在某块上时（比如窗口刚打开、
                /// 系统光标就在那儿）它看起来就像一张"自己弹出来的浮层"——本次验收里被当成幽灵 ToolTip。
                /// 悬停反馈改为只换光标形状；选中态才是需要长期可见的状态。
            Rectangle {
                anchors.fill: parent
                radius: 4
                color: view.selectedRow === index
                       ? ((view.pane && view.pane.activePane) ? "#2f4d76" : "#3a3a3a")
                       : "transparent"
            }

            Row {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                spacing: 8

                Image {
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.tileIconSize
                    height: view.tileIconSize
                    sourceSize.width: 64
                    sourceSize.height: 64
                    fillMode: Image.PreserveAspectFit
                    source: view.iconSource(index, model.path, "network")
                }

                Column {
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.barWidth
                    spacing: 4

                    Label {
                        width: parent.width
                        text: model.name
                        elide: Text.ElideRight
                        font.pixelSize: 12
                        color: "#e6e6e6"
                    }

                    Rectangle {
                        width: view.barWidth
                        height: view.barHeight
                        radius: view.barHeight / 2
                        visible: view.usedRatio(model.totalSize, model.freeSize) >= 0
                        color: Qt.rgba(1, 1, 1, 0.12)

                        Rectangle {
                            width: Math.round(parent.width
                                              * Math.max(0, Math.min(1,
                                                    view.usedRatio(model.totalSize, model.freeSize))))
                            height: parent.height
                            radius: parent.radius
                            color: view.barColor("network",
                                                 view.usedRatio(model.totalSize, model.freeSize))
                        }
                    }

                    Label {
                        width: parent.width
                        text: view.capacityText("network", model.typeText, model.totalSize, model.freeSize)
                        elide: Text.ElideRight
                        font.pixelSize: 11
                        /// 与设备组同一亮度：网络盘的可用量同样是主信息。
                        color: "#e6e6e6"
                    }
                }
            }

            MouseArea {
                id: networkMouse
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                cursorShape: Qt.PointingHandCursor

                onPressed: function (mouse) {
                    view.selectedRow = index
                    if (mouse.button === Qt.RightButton) {
                        view.openMenu(index, model.navigateTarget, model.path, false, false,
                                      networkMouse.mapToItem(view, mouse.x, mouse.y))
                    }
                }
                onDoubleClicked: view.activate(index, model.navigateTarget)
            }
        }
    }

    // ---- 右键菜单 --------------------------------------------------------

    property string menuTarget: ""
    property bool menuIsDrive: false
    property bool menuIsRemovable: false

    /// 在按下点弹菜单。isRemovable 由 delegate 按 typeText 判定后带进来——
    /// 数据层没有“驱动器类型”的可调用入口，typeText 是目前唯一的可用信号。
    function openMenu(index, target, path, isDrive, isRemovable, point) {
        view.selectedRow = index
        view.menuTarget = target && target.length > 0 ? target : path
        view.menuIsDrive = isDrive
        view.menuIsRemovable = isDrive && isRemovable
        pcMenu.x = point ? point.x : (view.width - 240) / 2
        pcMenu.y = point ? point.y : 120
        pcMenu.open()
    }

    Menu {
        id: pcMenu

        MenuItem {
            text: qsTr("打开")
            onTriggered: view.activate(view.selectedRow, view.menuTarget)
        }
        MenuItem {
            text: qsTr("在新标签打开")
            onTriggered: if (view.pane) {
                view.pane.addTab(view.menuTarget)
            }
        }
        MenuItem {
            text: qsTr("在新分栏打开")
            onTriggered: if (view.pane) {
                view.pane.openInNewPaneRequested(view.menuTarget, "row")
            }
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("属性")
            /// v0.4 不做属性对话框（计划 §2：常规/时间/属性页在 W4）。
            enabled: false
        }
        MenuItem {
            visible: view.menuIsRemovable
            text: qsTr("弹出")
            /// 真弹出要 IOCTL_STORAGE_EJECT_MEDIA，属于 W4 的应用内 Shell 能力。
            enabled: false
        }
        MenuItem {
            /// 格式化在 v0.4 明确不做（计划 §2 留到 v0.5），这里保留灰置项。
            text: qsTr("格式化…")
            enabled: false
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("刷新")
            onTriggered: if (view.model && view.model.source && view.model.source.refresh) {
                view.model.source.refresh()
            }
        }
    }
}
