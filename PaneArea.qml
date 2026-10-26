import QtQuick

/// 工作区：把分栏树摆成一群绝对定位的窗格 + 分隔条。
///
/// 为什么不用嵌套 SplitView：QML 不允许组件直接或间接实例化自己（拆成
/// SplitNode / SplitBranch 两个文件照样会被判成 cyclic dependency），而分栏树天然是递归的。
/// 这里把递归收进 JS：一次遍历算出所有矩形，再用 Repeater + 绝对定位摆放。
/// 换来的两个好处是默认 SplitView 给不了的——分隔条宽度可控（6 DIP 才抓得住）、
/// 分隔条双击均分。
Item {
    id: area

    /// 分栏树根节点：{ kind: "pane", paneId } 或 { kind: "split", ... }
    property var model
    /// 当前活动窗格 id。
    property string activePaneId
    /// Main.qml 根对象。
    property var host

    /// 分隔条宽度：默认 SplitView 只有 1~2 DIP，鼠标几乎抓不住。
    readonly property int handleSize: 6
    /// 单格最小尺寸，拖动分隔条时按它夹取。
    readonly property int minimumPaneWidth: 240
    readonly property int minimumPaneHeight: 180
    /// 4 格上限 → 最多 3 条分隔条。delegate 数量写死，拖动时才不会重建。
    readonly property int maxSplitters: 3

    /// 叶子窗格 id 列表，直接作为窗格 Repeater 的 model。
    readonly property var leafIds: {
        area.model
        return area.leavesOf(area.model)
    }

    /// 分隔条矩形，由 relayout() 产出。
    property var splitterRects: []

    function leavesOf(node) {
        if (!node) {
            return []
        }
        if (node.kind === "pane") {
            return [node.paneId]
        }
        return area.leavesOf(node.first).concat(area.leavesOf(node.second))
    }

    function computeRects(node, x, y, w, h, out) {
        if (!node) {
            return
        }
        if (node.kind === "pane") {
            out.panes[node.paneId] = ({ "x": x, "y": y, "w": w, "h": h })
            return
        }
        const horizontal = node.orientation === "row"
        const span = horizontal ? w : h
        const usable = Math.max(0, span - area.handleSize)
        let first = Math.round(usable * node.ratio)
        first = Math.min(Math.max(first, 0), usable)
        if (horizontal) {
            area.computeRects(node.first, x, y, first, h, out)
            out.splitters.push(({ "node": node, "x": x + first, "y": y,
                                  "width": area.handleSize, "height": h,
                                  "horizontal": true, "origin": x, "span": span }))
            area.computeRects(node.second, x + first + area.handleSize, y, usable - first, h, out)
        } else {
            area.computeRects(node.first, x, y, w, first, out)
            out.splitters.push(({ "node": node, "x": x, "y": y + first,
                                  "width": w, "height": area.handleSize,
                                  "horizontal": false, "origin": y, "span": span }))
            area.computeRects(node.second, x, y + first + area.handleSize, w, usable - first, out)
        }
    }

    function relayout() {
        const out = ({ "panes": ({}), "splitters": [] })
        area.computeRects(area.model, 0, 0, width, height, out)
        for (let i = 0; i < paneRepeater.count; ++i) {
            const item = paneRepeater.itemAt(i)
            if (!item) {
                continue
            }
            const rect = out.panes[item.paneId]
            if (!rect) {
                continue
            }
            item.x = rect.x
            item.y = rect.y
            item.width = rect.w
            item.height = rect.h
        }
        area.splitterRects = out.splitters
    }

    onWidthChanged: relayout()
    onHeightChanged: relayout()
    onModelChanged: Qt.callLater(area.relayout)
    Component.onCompleted: relayout()

    Repeater {
        id: paneRepeater
        model: area.leafIds

        delegate: PaneHost {
            required property string modelData

            paneId: modelData
            owner: area.host
            active: area.activePaneId === modelData
        }

        onItemAdded: Qt.callLater(area.relayout)
        onItemRemoved: Qt.callLater(area.relayout)
    }

    /// 分隔条：自带 MouseArea，不再靠"覆盖整个工作区的空隙层"接管指针。
    /// 那层 MouseArea 虽然只在 6 DIP 的空隙里命中，但它一直处于 hover 状态，
    /// 会把分割光标留到文件列表上；交给分隔条自己以后，窗格区域的光标回归普通箭头。
    ///
    /// delegate 数量固定（4 格上限 = 3 条），拖动过程中 relayout() 只是换一份
    /// splitterRects 数组、几何重新绑定，正在拖的那个 MouseArea 不会被销毁。
    Repeater {
        model: area.maxSplitters

        delegate: Item {
            required property int index

            readonly property var rect: area.splitterRects[index]
            readonly property bool active: rect !== undefined && rect !== null

            visible: active
            x: active ? rect.x : 0
            y: active ? rect.y : 0
            width: active ? rect.width : 0
            height: active ? rect.height : 0

            Rectangle {
                anchors.fill: parent
                radius: 2
                color: splitMouse.pressed ? "#4c9aff"
                                          : (splitMouse.containsMouse ? "#3a3a3a" : "transparent")
            }

            MouseArea {
                id: splitMouse
                anchors.fill: parent
                hoverEnabled: true
                acceptedButtons: Qt.LeftButton
                cursorShape: splitMouse.pressed || splitMouse.containsMouse
                             ? Qt.SplitHCursor  // 占位，真实值下面按方向覆盖
                             : Qt.ArrowCursor

                property real pressPos: 0
                property real pressFirst: 0

                /// 光标方向按分隔条方向走：水平分隔条（上下分栏）用上下箭头。
                onContainsMouseChanged: if (containsMouse && active) {
                    cursorShape = rect.horizontal ? Qt.SplitHCursor : Qt.SplitVCursor
                }

                onPressed: function (mouse) {
                    const point = mapToItem(area, mouse.x, mouse.y)
                    pressPos = rect.horizontal ? point.x : point.y
                    pressFirst = (rect.horizontal ? rect.x : rect.y) - rect.origin
                }

                onPositionChanged: function (mouse) {
                    if (!pressed || !active) {
                        return
                    }
                    const point = mapToItem(area, mouse.x, mouse.y)
                    const usable = rect.span - area.handleSize
                    const minimum = rect.horizontal ? area.minimumPaneWidth : area.minimumPaneHeight
                    if (usable <= 2 * minimum) {
                        return
                    }
                    const delta = (rect.horizontal ? point.x : point.y) - pressPos
                    const size = Math.max(minimum, Math.min(usable - minimum, pressFirst + delta))
                    rect.node.ratio = size / usable
                    area.relayout()
                }

                onReleased: {
                    area.relayout()
                    if (area.host) {
                        area.host.requestRepaint()
                    }
                }

                onDoubleClicked: {
                    if (!active) {
                        return
                    }
                    rect.node.ratio = 0.5
                    area.relayout()
                }
            }
        }
    }
}
