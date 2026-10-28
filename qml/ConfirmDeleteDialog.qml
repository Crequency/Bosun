import QtQuick
import QtQuick.Controls
import QtQuick.Effects
import QtQuick.Layouts

/// 「永久删除」的确认框。
///
/// 为什么自绘而不用系统 MessageBox：系统框的按钮顺序、默认焦点、文案都不受控，而永久删除
/// 是整个应用里唯一一个不可撤销的破坏性操作，它的默认焦点必须在「取消」上——这一点只能由
/// 我们自己保证，不能交给系统对话框。
///
/// 安全约束（改之前先想清楚）：
/// - 打开时焦点固定落在「取消」，所以 Enter 只会取消；
/// - 「永久删除」只有在它自己拿到焦点（Tab 过去）时才响应 Enter；
/// - Esc 等价于取消；点遮罩不关闭（误触的代价太高）。
/// - 对话框只负责"拿确认"，真正调用删除的是 Main.qml —— 这里不碰文件系统。
Dialog {
    id: dialog

    /// 待删除的绝对路径列表；只用于显示样本数与样本名。
    property var targetPaths: []
    readonly property int itemCount: targetPaths ? targetPaths.length : 0
    /// 正文最多列几个名字：列满一屏没人看，超出部分用"…等 N 项"收口。
    readonly property int nameLimit: 5

    /// 用户按下「永久删除」时发出；对话框自己关闭，真正的删除由调用方执行。
    signal confirmed()

    /// 当前拿到键盘焦点的按钮名（"cancel" / "confirm" / 空）。
    /// 它存在的唯一目的是让 --debug-pipe 的 state 能断言"默认焦点在取消上"——
    /// 这一条是安全要求，不能只靠肉眼。
    readonly property string focusedButton: cancelButton.activeFocus ? "cancel"
                                        : confirmButton.activeFocus ? "confirm" : ""

    /// 打开且焦点确实落在「取消」上——state 用它断言"默认焦点不在危险按钮上"。
    /// 用绑定而不是一次性标志：焦点可能被后续操作（Tab）挪走，这个值要跟着走。
    readonly property bool focusReady: dialog.visible && cancelButton.activeFocus

    // 不设 title：Fluent 样式会把 Dialog 的 header（标题）画在 contentItem 之外，
    // 卡片的圆角之外凭空多一行字。标题已经写在卡片里了。
    // 也不能在 Dialog 上挂 Accessible 附加属性——Popup 既不是 Item 也不是 Action，
    // 运行时会刷一条 "Accessible must be attached to an Item or an Action"。
    modal: true
    focus: true
    closePolicy: Popup.CloseOnEscape
    padding: 0
    width: 440
    anchors.centerIn: Overlay.overlay

    /// 背后要做模糊的主工作区 item，由 Main.qml 传进来（与 AboutDialog 同一套做法）。
    property var backdropSource: null
    /// 是否有 GPU 渲染；false 时不做模糊，直接不透明底。
    property bool gpuBlur: true

    Overlay.modal: Item {
        ShaderEffectSource {
            id: backdropTexture
            anchors.fill: parent
            sourceItem: dialog.backdropSource
            hideSource: dialog.gpuBlur
            live: true
            visible: false
        }

        MultiEffect {
            anchors.fill: parent
            visible: dialog.gpuBlur
            source: backdropTexture
            autoPaddingEnabled: false
            blurEnabled: true
            blur: 1.0
            blurMax: 48
            saturation: 0.9
        }

        Rectangle {
            anchors.fill: parent
            color: dialog.gpuBlur ? "#4d000000" : "#f21b1b1e"
        }
    }

    /// 卡片自己画在 contentItem 里，所以 background 什么都不画，免得多一层圆角描边。
    background: Item {}

    contentItem: Rectangle {
        implicitHeight: body.implicitHeight + 40
        radius: 12
        color: dialog.gpuBlur ? "#F51E1E20" : "#FF1E1E20"
        border.width: 1
        border.color: "#26FFFFFF"

        ColumnLayout {
            id: body
            anchors.fill: parent
            anchors.margins: 20
            spacing: 10

            Label {
                Layout.fillWidth: true
                text: qsTr("要永久删除 %1 个项目吗？").arg(dialog.itemCount)
                font.pixelSize: 16
                font.weight: Font.DemiBold
                color: "#F5F5F7"
                wrapMode: Text.Wrap
            }

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 2

                Repeater {
                    model: Math.min(dialog.itemCount, dialog.nameLimit)

                    Label {
                        required property int index
                        Layout.fillWidth: true
                        text: "· " + dialog.fileNameAt(index)
                        font.pixelSize: 12
                        color: "#C7C7CC"
                        elide: Text.ElideMiddle
                    }
                }

                Label {
                    Layout.fillWidth: true
                    visible: dialog.itemCount > dialog.nameLimit
                    text: qsTr("…等 %1 项").arg(dialog.itemCount)
                    font.pixelSize: 12
                    color: "#98989D"
                }
            }

            Rectangle {
                Layout.fillWidth: true
                Layout.topMargin: 2
                Layout.preferredHeight: 1
                color: "#1FFFFFFF"
            }

            Label {
                Layout.fillWidth: true
                text: qsTr("此操作不可撤销，不会进入回收站。")
                font.pixelSize: 12
                color: "#e06c75"
                wrapMode: Text.Wrap
            }

            RowLayout {
                Layout.fillWidth: true
                Layout.topMargin: 8
                spacing: 8

                Item { Layout.fillWidth: true }

                Button {
                    id: cancelButton
                    objectName: "deleteCancelButton"
                    // 声明式默认焦点：Popup 的焦点作用域拿到焦点时会把它转给这个子项。
                    focus: true
                    implicitWidth: 88
                    implicitHeight: 30
                    text: qsTr("取消")
                    // Enter 只会走到这里：对话框打开时焦点固定在取消上。
                    Keys.onReturnPressed: dialog.close()
                    Keys.onEnterPressed: dialog.close()
                    onClicked: dialog.close()

                    background: Rectangle {
                        radius: 6
                        color: cancelButton.down ? "#3a3a3a" : cancelButton.hovered ? "#333333" : "#2b2b2b"
                        border.width: 1
                        border.color: cancelButton.visualFocus ? "#4c9aff" : "#3d3d3d"
                    }
                    contentItem: Label {
                        text: cancelButton.text
                        color: "#e6e6e6"
                        font.pixelSize: 12
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                }

                Button {
                    id: confirmButton
                    objectName: "deleteConfirmButton"
                    implicitWidth: 104
                    implicitHeight: 30
                    text: qsTr("永久删除")
                    Keys.onReturnPressed: dialog.requestConfirm()
                    Keys.onEnterPressed: dialog.requestConfirm()
                    onClicked: dialog.requestConfirm()

                    background: Rectangle {
                        radius: 6
                        color: confirmButton.down ? "#a4262c" : confirmButton.hovered ? "#c94035" : "#C42B1C"
                        border.width: confirmButton.visualFocus ? 1 : 0
                        border.color: "#ffffff"
                    }
                    contentItem: Label {
                        text: confirmButton.text
                        color: "white"
                        font.pixelSize: 12
                        horizontalAlignment: Text.AlignHCenter
                        verticalAlignment: Text.AlignVCenter
                    }
                }
            }
        }
    }

    /// 第 index 个待删项的文件名（整条绝对路径放进对话框会把卡片撑爆）。
    function fileNameAt(index) {
        if (!dialog.targetPaths || index < 0 || index >= dialog.targetPaths.length) {
            return ""
        }
        const path = dialog.targetPaths[index]
        const cut = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"))
        return cut >= 0 ? path.substring(cut + 1) : path
    }

    /// 正文里实际展示出来的文件名（给调试 state 断言用）。
    function sampleNames() {
        const names = []
        for (let i = 0; i < Math.min(dialog.itemCount, dialog.nameLimit); ++i) {
            names.push(dialog.fileNameAt(i))
        }
        return names
    }

    function requestConfirm() {
        dialog.confirmed()
        dialog.close()
    }

    /// 把焦点钉在「取消」上。
    ///
    /// 只调一次 forceActiveFocus 不够：Popup 的焦点作用域是在 opened 之后才把活动焦点
    /// 收到容器上的，会把我们这一次请求盖掉。所以这里补一次重试，并在拿到焦点后置
    /// focusReady 供 state 断言（默认焦点在哪是安全要求，不靠肉眼）。
    function claimCancelFocus() {
        cancelButton.forceActiveFocus(Qt.PopupFocusReason)
        if (!cancelButton.activeFocus) {
            cancelFocusRetry.restart()
        }
    }

    Timer {
        id: cancelFocusRetry
        interval: 40
        repeat: false
        onTriggered: cancelButton.forceActiveFocus(Qt.PopupFocusReason)
    }

    onOpened: Qt.callLater(dialog.claimCancelFocus)
}
