import QtQuick
import QtQuick.Controls

/// 标题栏右上角的窗口按钮，刻意对齐 Windows 11 默认 caption button（46x32、10px 字形、
/// 关闭按钮悬停变红），所以看起来就是系统自带的工具箱，而不是自绘圆角按钮。
///
/// 字形直接用系统字体 Segoe Fluent Icons（Win11）/ Segoe MDL2 Assets（Win10 回退），
/// 不引入第三方图标资源——这本来就是 Windows 自己画 caption button 用的那套字形。
AbstractButton {
    id: control

    property string glyph: ""
    property bool danger: false

    implicitWidth: 46
    implicitHeight: 32
    hoverEnabled: true
    padding: 0
    focusPolicy: Qt.NoFocus

    contentItem: Label {
        text: control.glyph
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        font.family: control.danger ? "Segoe Fluent Icons" : "Segoe Fluent Icons"
        font.pixelSize: 10
        color: control.danger && control.hovered ? "#ffffff" : (root && root.palette ? root.palette.text : "#e6e6e6")
    }

    background: Rectangle {
        color: control.down
               ? (control.danger ? "#c42b1c" : "#1a1a1a")
               : control.hovered
                 ? (control.danger ? "#c42b1c" : "#1affffff")
                 : "transparent"
    }
}
