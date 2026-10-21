import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Pane {
    id: preview

    property string filePath: ""
    property var fileInfo: ({})
    property string textContent: ""
    property bool imageFile: false
    property bool textFile: false

    padding: 0
    background: Rectangle { color: "#1b1b1b" }

    FileInspector {
        id: inspector
    }

    function refresh() {
        if (filePath.length === 0) {
            fileInfo = ({})
            textContent = ""
            imageFile = false
            textFile = false
            return
        }

        fileInfo = inspector.info(filePath)
        imageFile = inspector.isImage(filePath)
        textFile = inspector.isText(filePath)
        textContent = textFile ? inspector.readTextPreview(filePath) : ""
    }

    onFilePathChanged: refresh()

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        Label {
            Layout.fillWidth: true
            Layout.margins: 12
            Layout.bottomMargin: 6
            text: qsTr("预览")
            font.pixelSize: 11
            color: "#7f868c"
        }

        Image {
            id: imagePreview
            visible: preview.imageFile
            Layout.fillWidth: true
            Layout.preferredHeight: preview.imageFile ? Math.min(320, preview.height * 0.45) : 0
            Layout.margins: 8
            source: preview.imageFile ? "file:///" + preview.filePath.replace(/\\/g, "/") : ""
            fillMode: Image.PreserveAspectFit
            asynchronous: true
            cache: false
        }

        Flickable {
            id: textFlickable
            visible: preview.textFile
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.margins: 8
            clip: true
            flickableDirection: Flickable.HorizontalAndVerticalFlick
            contentWidth: codeText.implicitWidth
            contentHeight: codeText.implicitHeight
            ScrollBar.vertical: ScrollBar {}
            ScrollBar.horizontal: ScrollBar {}

            TextEdit {
                id: codeText
                width: Math.max(textFlickable.width, implicitWidth)
                text: preview.textContent
                textFormat: TextEdit.PlainText
                readOnly: true
                wrapMode: TextEdit.NoWrap
                selectByMouse: true
                font.family: "Cascadia Mono"
                font.pixelSize: 11
                color: "#d8d8d8"
                leftPadding: 6
                topPadding: 4
            }
        }

        ColumnLayout {
            visible: !preview.textFile
            Layout.fillWidth: true
            Layout.margins: 12
            spacing: 8

            Label {
                Layout.fillWidth: true
                text: preview.fileInfo.name ? preview.fileInfo.name : qsTr("未选中文件")
                elide: Text.ElideMiddle
                font.pixelSize: 13
                wrapMode: Text.Wrap
            }

            GridLayout {
                Layout.fillWidth: true
                columns: 2
                columnSpacing: 10
                rowSpacing: 6
                visible: !!preview.fileInfo.name

                Label { text: qsTr("类型"); font.pixelSize: 11; color: "#7f868c" }
                Label { text: preview.fileInfo.typeText || ""; font.pixelSize: 11 }
                Label { text: qsTr("大小"); font.pixelSize: 11; color: "#7f868c" }
                Label { text: preview.fileInfo.isDir ? qsTr("—") : (preview.fileInfo.size || 0) + qsTr(" 字节"); font.pixelSize: 11 }
                Label { text: qsTr("修改"); font.pixelSize: 11; color: "#7f868c" }
                Label { text: preview.fileInfo.modified ? Qt.formatDateTime(preview.fileInfo.modified, "yyyy-MM-dd HH:mm") : ""; font.pixelSize: 11 }
                Label { text: qsTr("路径"); font.pixelSize: 11; color: "#7f868c" }
                Label {
                    text: preview.fileInfo.path || ""
                    font.pixelSize: 11
                    wrapMode: Text.WrapAnywhere
                    Layout.fillWidth: true
                }
            }
        }

        Item {
            Layout.fillHeight: true
            visible: !preview.textFile
        }
    }
}
