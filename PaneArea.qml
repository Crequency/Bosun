import QtQuick
import QtQuick.Controls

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

    /// 叶子窗格 id 列表，直接作为窗格 Repeater 的 model。
    readonly property var leafIds: {
        area.model
        return area.leavesOf(area.model)
    }

    /// 分隔条矩形，由 relayout() 产出，只用于画，不挂事件。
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

    /// 命中测试：鼠标下的分隔条（空隙里才可能命中，窗格会先吃掉自己的区域）。
    function splitterAt(px, py) {
        const rects = area.splitterRects
        for (let i = 0; i < rects.length; ++i) {
            const r = rects[i]
            if (px >= r.x && px < r.x + r.width && py >= r.y && py < r.y + r.height) {
                return r
            }
        }
        return null
    }

    onWidthChanged: relayout()
    onHeightChanged: relayout()
    onModelChanged: Qt.callLater(area.relayout)
    Component.onCompleted: relayout()

    /// 分隔条：只负责画和悬停高亮，拖动统一交给下面那层覆盖整个区域的 MouseArea。
    Repeater {
        model: area.splitterRects

        delegate: Rectangle {
            required property var modelData

            x: modelData.x
            y: modelData.y
            width: modelData.width
            height: modelData.height
            color: gapMouse.dragging && gapMouse.target === modelData ? "#4c9aff"
                   : (gapMouse.hoveredRect === modelData ? "#3a3a3a" : "transparent")
            radius: 2
        }
    }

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

    /// 覆盖整个工作区的"空隙层"：窗格铺满自己的矩形，6 DIP 的分隔条是唯一没被覆盖的地方，
    /// 所以按下只可能落在分隔条上；拖动期间鼠标被它抓住，移出空隙也照常跟随。
    MouseArea {
        id: gapMouse
        anchors.fill: parent
        acceptedButtons: Qt.LeftButton
        hoverEnabled: true

        property var target: null
        property var hoveredRect: null
        property real pressPos: 0
        property real pressFirst: 0
        property bool dragging: false

        function beginDrag(point) {
            target = area.splitterAt(point.x, point.y)
            if (!target) {
                return false
            }
            pressPos = target.horizontal ? point.x : point.y
            pressFirst = (target.horizontal ? target.x : target.y) - target.origin
            dragging = true
            return true
        }

        function updateDrag(point) {
            if (!dragging || !target) {
                return
            }
            const usable = target.span - area.handleSize
            const minimum = target.horizontal ? area.minimumPaneWidth : area.minimumPaneHeight
            if (usable <= 2 * minimum) {
                return
            }
            const delta = (target.horizontal ? point.x : point.y) - pressPos
            const size = Math.max(minimum, Math.min(usable - minimum, pressFirst + delta))
            target.node.ratio = size / usable
            area.relayout()
        }

        onPressed: function (mouse) {
            beginDrag(Qt.point(mouse.x, mouse.y))
        }
        onPositionChanged: function (mouse) {
            const point = Qt.point(mouse.x, mouse.y)
            if (dragging) {
                updateDrag(point)
                return
            }
            const hit = area.splitterAt(point.x, point.y)
            hoveredRect = hit
            // 必须给 else 分支：光标是粘的，进了窗格不重置就一直是分割光标。
            cursorShape = hit ? (hit.horizontal ? Qt.SplitHCursor : Qt.SplitVCursor)
                              : Qt.ArrowCursor
        }
        onReleased: {
            dragging = false
            target = null
            area.relayout()
            if (area.host) {
                area.host.requestRepaint()
            }
        }
        onExited: {
            hoveredRect = null
            cursorShape = Qt.ArrowCursor
        }
        onDoubleClicked: function (mouse) {
            const hit = area.splitterAt(mouse.x, mouse.y)
            if (hit) {
                hit.node.ratio = 0.5
                area.relayout()
            }
        }
    }
}
