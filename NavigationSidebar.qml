import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Pane {
    id: sidebar

    property string currentPath: ""

    signal navigateRequested(string path)

    padding: 0
    /// 窗口 frameless 后没有兜底底色，面板自己给；Mica 开启时带 20% alpha 让系统背景透出。
    background: Rectangle { color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b" }

    SystemPlaces {
        id: places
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
                height: 1
                color: "#2b2b2b"
            }

            Label {
                Layout.leftMargin: 12
                Layout.bottomMargin: 4
                text: qsTr("此电脑")
                font.pixelSize: 11
                color: "#7f868c"
            }

            Repeater {
                model: places.drives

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
                            source: "image://shell-icon/drive"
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

            Item { Layout.fillHeight: true; Layout.minimumHeight: 12 }
        }
    }
}
