import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

/// 导航树的一行。
///
/// 为什么自绘（而不是 ItemDelegate）：整行只有"图标 + 文本"两段布局，但缩进、8 DIP 箭头、
/// 20 DIP 图标、当前路径高亮、键盘焦点行这四层状态要同时正确；Item + 一个 MouseArea 能
/// 把左右键语义（点箭头=展开、点行=导航、双击=新页签、右键=菜单）都收在一处判定。
///
/// 约束：只从 NavigationSidebar 的 ListView 里实例化，通过 ListView.view.navSidebar
/// 拿到侧栏入口；行数据来自 modelData（NavigationTreeModel.rows 的扁平行）。
Item {
    id: row

    required property int index
    required property var modelData

    readonly property var treeView: ListView.view
    readonly property var nav: treeView ? treeView.navSidebar : null
    readonly property int depth: Number(modelData.depth)
    readonly property bool current: modelData.current === true
    readonly property bool keyboardFocus: ListView.isCurrentItem && treeView && treeView.activeFocus

    width: treeView ? treeView.width : 0
    height: 28

    /// 把键盘焦点放到这一行。点击行时调用，保证 ←→↑↓ 接着作用在刚点的节点上。
    function focusRow() {
        if (!treeView) {
            return
        }
        treeView.currentIndex = row.index
        treeView.forceActiveFocus()
    }

    /// 箭头命中区：缩进后的前 8 DIP，向左右各放宽几像素，免得必须精确瞄。
    function arrowContains(px) {
        const left = 8 + row.depth * 16
        return px >= left - 4 && px <= left + 8 + 6
    }

    Rectangle {
        anchors.fill: parent
        radius: 4
        color: row.current ? "#2b3a4d"
                           : (rowMouse.containsMouse ? "#242424"
                                                     : (row.keyboardFocus ? "#1f1f1f" : "transparent"))
    }

    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 8 + row.depth * 16
        anchors.rightMargin: 8
        spacing: 6

        /// 8 DIP 展开箭头：没有子项时不显示（懒加载下由模型探测好再置 expandable）。
        Item {
            Layout.preferredWidth: 8
            Layout.preferredHeight: 8
            Layout.alignment: Qt.AlignVCenter

            Label {
                anchors.centerIn: parent
                visible: row.modelData.expandable === true
                text: icons.glyph("chevron-right")
                font.family: icons.fontFamily
                font.pixelSize: 8
                color: rowMouse.containsMouse ? "#c8ccd0" : "#8a9096"
                rotation: row.modelData.expanded === true ? 90 : 0
                Behavior on rotation {
                    NumberAnimation { duration: 120; easing.type: Easing.OutCubic }
                }
            }
        }

        /// 20 DIP 图标：真实路径能取 Shell 图标就用它（系统文件夹/磁盘/目录各不相同），
        /// 取不到（离线网络位置等）或虚拟分组节点回落到 Icons 字形。
        Item {
            Layout.preferredWidth: 20
            Layout.preferredHeight: 20
            Layout.alignment: Qt.AlignVCenter

            Image {
                id: nodeIcon
                anchors.centerIn: parent
                width: 20
                height: 20
                sourceSize.width: 20
                sourceSize.height: 20
                fillMode: Image.PreserveAspectFit
                smooth: true
                asynchronous: true
                source: row.modelData.iconPath ? ("image://shell-icon-path/" + encodeURIComponent(row.modelData.iconPath)) : ""
                visible: source.toString().length > 0 && status !== Image.Error
            }
            Label {
                anchors.centerIn: parent
                visible: !nodeIcon.visible
                text: icons.glyph(row.modelData.iconGlyph ? row.modelData.iconGlyph : "folder")
                font.family: icons.fontFamily
                font.pixelSize: 16
                color: "#b8bdc2"
            }
        }

        Label {
            Layout.fillWidth: true
            text: row.modelData.name
            elide: Text.ElideRight
            font.pixelSize: 12
            color: row.current ? "#dbe8ff" : (rowMouse.containsMouse ? "#c8ccd0" : "#b8bdc2")
        }
    }

    Icons {
        id: icons
    }

    MouseArea {
        id: rowMouse
        anchors.fill: parent
        hoverEnabled: true
        acceptedButtons: Qt.LeftButton | Qt.RightButton

        onClicked: function (mouse) {
            if (!row.nav) {
                return
            }
            row.focusRow()
            if (mouse.button === Qt.RightButton) {
                row.nav.showContextMenu(row.modelData)
                return
            }
            if (row.modelData.expandable === true && row.arrowContains(mouse.x)) {
                row.nav.toggleRow(row.modelData.id)
            } else {
                row.nav.activateRow(row.modelData, false)
            }
        }
        onDoubleClicked: function (mouse) {
            if (!row.nav || mouse.button === Qt.RightButton) {
                return
            }
            row.nav.activateRow(row.modelData, true)
        }
    }
}
