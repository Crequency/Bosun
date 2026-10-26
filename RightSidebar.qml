import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

/// 右侧边栏：贴窗口右边缘的一条竖直工具图标栏 + 工具内容区。
///
/// 现在只有"预览"一个工具，但宿主按"数组注册 + StackLayout 切换"写：以后加
/// 属性/版本历史/终端，只要往 tools 里追一项、再往 StackLayout 里加一个内容项。
/// 用 StackLayout 而不是 Loader，是因为这些面板要保活——预览宿主进程和缩略图
/// 缓存都挂在里面，切走再切回不该重建。
Pane {
    id: sidebar

    /// 当前工具 id，取值来自 tools[].id。
    property string activeTool: "preview"
    /// 要在预览里显示的文件，由 Main.qml 绑定活动窗格的选中项。
    property string previewPath: ""

    readonly property var tools: [
        { "id": "preview", "icon": "preview", "title": qsTr("预览") }
    ]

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
            currentIndex: 0

            PreviewPanel {
                id: preview
                Layout.fillWidth: true
                Layout.fillHeight: true
                filePath: sidebar.previewPath
            }
        }

        /// 工具图标栏：宽度固定 36，比内容区略深一档，让"这条是导航"读得出来。
        Rectangle {
            Layout.preferredWidth: 36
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
                            color: sidebar.activeTool === modelData.id ? "#2b3a4d" : "transparent"
                        }

                        IconButton {
                            anchors.fill: parent
                            iconName: modelData.icon
                            iconSize: 15
                            toolTip: modelData.title
                            focusPolicy: Qt.NoFocus
                            onClicked: sidebar.activeTool = modelData.id
                        }
                    }
                }
            }
        }
    }
}
