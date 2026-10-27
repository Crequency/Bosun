import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

/// 左侧导航：常用位置 + 带容量条的「此电脑」磁盘列表。
///
/// 结构上的取舍：
///  - 「此电脑」做成可收起分组。容量行比普通条目高一倍（两行文本 + 进度条），
///    而多数时间用户只点那几个固定位置，应该能一键收掉。
///  - 收起时不渲染容量细节，也不再刷新：磁盘容量是"要看才查"的数据，不是每帧状态。
///  - 宽度由 Main.qml 的 SplitView 约束在 150–320 DIP（默认 190）。这里所有文本一律
///    ElideRight + NoWrap，宁可截断也不换行——盘名一长，换行会让整列高度抖动。
Pane {
    id: sidebar

    property string currentPath: ""

    signal navigateRequested(string path)

    /// 「此电脑」分组是否展开。展开才拉取容量。
    property bool drivesExpanded: true

    /// 档位（0 正常 / 1 偏高 / 2 告急）→ 进度条与百分比颜色。
    /// 阈值本身在 C++（platform/drive_info.h 的 usageLevel），这里只管配色。
    function usageColor(level) {
        if (level >= 2) {
            return "#e5484d"
        }
        if (level >= 1) {
            return "#e9a23b"
        }
        return places.accentColor
    }

    padding: 0
    /// 窗口 frameless 后没有兜底底色，面板自己给；Mica 开启时带 20% alpha 让系统背景透出。
    background: Rectangle { color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b" }

    Icons {
        id: icons
    }

    SystemPlaces {
        id: places
    }

    /// 展开那一下就该看到新数据，不必等 30 s 的兜底定时器。
    /// refreshDrives() 在查询进行中会合并请求，所以这里和定时器同时触发也不会重复查。
    onDrivesExpandedChanged: if (drivesExpanded) places.refreshDrives()

    /// 展开期间的兜底刷新：拷贝大文件时用户能看着进度条动，但一分钟也就两次查询。
    Timer {
        interval: 30000
        repeat: true
        running: sidebar.drivesExpanded
        onTriggered: places.refreshDrives()
    }

    ScrollView {
        anchors.fill: parent
        clip: true

        ColumnLayout {
            width: sidebar.width
            spacing: 1

            Label {
                Layout.leftMargin: 12
                Layout.topMargin: 10
                Layout.bottomMargin: 4
                text: qsTr("快速访问")
                font.pixelSize: 11
                color: "#7f868c"
            }

            Repeater {
                model: places.places

                ItemDelegate {
                    Layout.fillWidth: true
                    height: 30
                    onClicked: sidebar.navigateRequested(modelData.path)

                    RowLayout {
                        anchors.fill: parent
                        anchors.leftMargin: 12
                        anchors.rightMargin: 8
                        spacing: 8

                        Image {
                            source: "image://shell-icon/folder"
                            sourceSize.width: 16
                            sourceSize.height: 16
                            Layout.preferredWidth: 16
                            Layout.preferredHeight: 16
                            fillMode: Image.PreserveAspectFit
                        }
                        Label {
                            text: modelData.name
                            elide: Text.ElideRight
                            Layout.fillWidth: true
                            font.pixelSize: 12
                        }
                    }
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.topMargin: 8
                Layout.bottomMargin: 4
                Layout.leftMargin: 12
                Layout.rightMargin: 12
                Layout.preferredHeight: 1
                color: "#2b2b2b"
            }

            /// 「此电脑」分组标题：整行可点，箭头随展开状态切换（Fluent 的
            /// ChevronRight=收起 / ChevronDown=展开）。
            ItemDelegate {
                id: groupHeader

                Layout.fillWidth: true
                implicitHeight: 26
                leftPadding: 10
                rightPadding: 10
                topPadding: 0
                bottomPadding: 0
                hoverEnabled: true
                onClicked: sidebar.drivesExpanded = !sidebar.drivesExpanded

                ToolTip.visible: groupHeader.hovered
                ToolTip.text: sidebar.drivesExpanded ? qsTr("收起磁盘列表") : qsTr("展开磁盘列表")
                ToolTip.delay: 600

                contentItem: RowLayout {
                    spacing: 4

                    Label {
                        text: icons.glyph(sidebar.drivesExpanded ? "chevron-down" : "chevron-right")
                        font.family: icons.fontFamily
                        font.pixelSize: 10
                        color: groupHeader.hovered ? "#b8bdc2" : "#7f868c"
                    }
                    Label {
                        Layout.fillWidth: true
                        text: qsTr("此电脑")
                        elide: Text.ElideRight
                        font.pixelSize: 11
                        color: groupHeader.hovered ? "#b8bdc2" : "#7f868c"
                    }
                }
            }

            /// 磁盘列表：收起时整块不渲染（也就不占布局高度）。
            ColumnLayout {
                id: driveList

                Layout.fillWidth: true
                spacing: 1
                visible: sidebar.drivesExpanded

                Repeater {
                    model: places.drives

                    ItemDelegate {
                        id: driveRow

                        Layout.fillWidth: true
                        /// 没有容量的盘（空光驱、离线网络盘）只占一行，不留空白条。
                        implicitHeight: modelData.capacityKnown ? 48 : 30
                        leftPadding: 12
                        rightPadding: 10
                        topPadding: 3
                        bottomPadding: 5
                        hoverEnabled: true
                        onClicked: sidebar.navigateRequested(modelData.path)

                        ToolTip.visible: driveRow.hovered
                        /// 链式 arg：QML 的 String.arg 只接受最多三个参数的多参形式，
                        /// 一次传四个会报 "Invalid arguments"。
                        ToolTip.text: modelData.capacityKnown
                                      ? qsTr("%1：已用 %2 / 共 %3（%4）")
                                            .arg(modelData.name)
                                            .arg(modelData.usedText)
                                            .arg(modelData.totalText)
                                            .arg(modelData.percentText)
                                      : modelData.name
                        ToolTip.delay: 600

                        contentItem: RowLayout {
                            spacing: 8

                            Image {
                                source: "image://shell-icon/" + modelData.icon
                                sourceSize.width: 16
                                sourceSize.height: 16
                                Layout.preferredWidth: 16
                                Layout.preferredHeight: 16
                                Layout.alignment: Qt.AlignVCenter
                                fillMode: Image.PreserveAspectFit
                            }

                            ColumnLayout {
                                Layout.fillWidth: true
                                spacing: 2

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 6

                                    Label {
                                        text: modelData.letter
                                        font.pixelSize: 11
                                        color: "#9aa0a6"
                                    }
                                    Label {
                                        Layout.fillWidth: true
                                        text: modelData.label
                                        elide: Text.ElideRight
                                        wrapMode: Text.NoWrap
                                        font.pixelSize: 12
                                        color: "#e6e6e6"
                                    }
                                }

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 6
                                    visible: modelData.capacityKnown

                                    Label {
                                        Layout.fillWidth: true
                                        text: modelData.usedText + " / " + modelData.totalText
                                        elide: Text.ElideRight
                                        wrapMode: Text.NoWrap
                                        font.pixelSize: 10
                                        color: "#9aa0a6"
                                    }
                                    Label {
                                        text: modelData.percentText
                                        font.pixelSize: 10
                                        color: sidebar.usageColor(modelData.usageLevel)
                                    }
                                }

                                Rectangle {
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: 3
                                    radius: 1.5
                                    visible: modelData.capacityKnown
                                    color: Qt.rgba(1, 1, 1, 0.12)

                                    Rectangle {
                                        width: Math.round(parent.width
                                                          * Math.min(1, Math.max(0, modelData.usedRatio)))
                                        height: parent.height
                                        radius: parent.radius
                                        color: sidebar.usageColor(modelData.usageLevel)
                                    }
                                }
                            }
                        }
                    }
                }
            }

            Item { Layout.fillHeight: true; Layout.minimumHeight: 12 }
        }
    }
}