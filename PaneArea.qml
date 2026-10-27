import QtQuick

/// 工作区：把分栏树摆成一群绝对定位的窗格 + 分隔条，并统一处理框选。
///
/// 为什么不用嵌套 SplitView：QML 不允许组件直接或间接实例化自己（拆成
/// SplitNode / SplitBranch 两个文件照样会被判成 cyclic dependency），而分栏树天然是递归的。
/// 这里把递归收进 JS：一次遍历算出所有矩形，再用 Repeater + 绝对定位摆放。
/// 换来的两个好处是默认 SplitView 给不了的——分隔条宽度可控（6 DIP 才抓得住）、
/// 分隔条双击均分。
///
/// 框选也放在这一层而不是各个 FilePane 里：按住 Alt 时矩形要能跨出起始窗格，
/// 视觉层得盖在所有窗格之上，选择要按各窗格实际覆盖的矩形分发下去。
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
    /// 超过这个位移才算"拖拽"：不到它就是单击。
    readonly property int bandThreshold: 4

    /// 叶子窗格 id 列表，直接作为窗格 Repeater 的 model。
    readonly property var leafIds: {
        area.model
        return area.leavesOf(area.model)
    }

    /// 分隔条矩形，由 relayout() 产出。
    property var splitterRects: []

    // ---- 框选状态 ----------------------------------------------------------

    property bool bandActive: false
    property bool bandMoved: false
    /// 是否扩展到其它窗格（按住 Alt）。
    property bool bandCross: false
    property string bandPaneId: ""
    property real bandOriginX: 0
    property real bandOriginY: 0
    property real bandLastX: 0
    property real bandLastY: 0
    /// 按下时是否按着 Ctrl：框选是叠加还是替换。
    property bool bandExtend: false
    /// 这次框选是不是从行上起手的（行上单击不能清空选择）。
    property bool bandFromRow: false
    /// 每个窗格在框选开始时的选择，作为每帧重算的基线。
    property var bandBases: ({})
    property var bandRect: Qt.rect(0, 0, 0, 0)

    // ---- 空白区单击 / 双击 ------------------------------------------------
    //
    // 空白处单击只该清"当前窗格"。双击的第一下必然先触发一次单击，所以单击要推迟到
    // 双击窗口之后执行；真双击进来时作废这一次，改由 clearAllPaneSelections() 一次清干净。
    // 250ms 取 Windows 双击间隔的常用下限：再短会把正常的双击拆成两次单击。

    /// 单击空白的延迟（毫秒）。
    readonly property int blankClickDelay: 250
    /// 待执行的"只清这个窗格"的单击；空串表示没有待办。
    property string pendingBlankPaneId: ""
    /// 双击已经把整轮处理掉了，紧随其后的那次 release 不要再排一次单击。
    property bool blankClickConsumed: false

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

    /// 某个窗格在工作区坐标里的矩形。
    function paneRectOf(id) {
        const paneHost = area.host && area.host.paneHosts ? area.host.paneHosts[id] : null
        if (!paneHost) {
            return Qt.rect(0, 0, 0, 0)
        }
        const origin = paneHost.mapToItem(area, 0, 0)
        return Qt.rect(origin.x, origin.y, paneHost.width, paneHost.height)
    }

    function intersect(a, b) {
        const x0 = Math.max(a.x, b.x)
        const y0 = Math.max(a.y, b.y)
        const x1 = Math.min(a.x + a.width, b.x + b.width)
        const y1 = Math.min(a.y + a.height, b.y + b.height)
        return Qt.rect(x0, y0, Math.max(0, x1 - x0), Math.max(0, y1 - y0))
    }

    function bandSnapshots() {
        const out = ({})
        const ids = area.leafIds
        for (let i = 0; i < ids.length; ++i) {
            const paneHost = area.host.paneHosts[ids[i]]
            out[ids[i]] = paneHost ? paneHost.selectionSnapshot() : ({})
        }
        return out
    }

    /// 从某个窗格开始框选。坐标是工作区坐标，起手的窗格由 paneId 给出。
    /// fromRow：从列表行上起手——行会被先选中，但那一笔红利在转成框选时要能被框结果覆盖掉，
    /// 所以基线一律按"非 Ctrl 就清空"处理。
    function bandPress(paneId, x, y, extend, fromRow) {
        // 新的一轮按下：上一轮的待办单击作废（双击的第二下也走这里，作废后由双击入口接管），
        // 顺便把"双击已消费"标记复位，避免它泄漏到之后某一次普通单击上。
        area.cancelPendingBlankClick()
        area.blankClickConsumed = false
        area.bandPaneId = paneId
        area.bandOriginX = x
        area.bandOriginY = y
        area.bandLastX = x
        area.bandLastY = y
        area.bandExtend = extend
        area.bandFromRow = fromRow === true
        area.bandActive = true
        area.bandMoved = false
        area.bandCross = keyboard.altPressed()
        const snapshot = area.bandSnapshots()
        const bases = ({})
        for (const id in snapshot) {
            bases[id] = extend ? snapshot[id] : ({})
        }
        area.bandBases = bases
        area.bandRect = Qt.rect(x, y, 0, 0)
        bandPoll.running = true
    }

    /// 放弃当前框选并把选择还回基线（从行上拖出窗格、改判为拖文件时用）。
    function bandCancel() {
        bandPoll.running = false
        if (area.bandActive) {
            const ids = area.leafIds
            for (let i = 0; i < ids.length; ++i) {
                const paneHost = area.host.paneHosts[ids[i]]
                if (paneHost) {
                    paneHost.applySelection(area.bandBases[ids[i]])
                }
            }
        }
        area.bandActive = false
        area.bandMoved = false
        area.bandFromRow = false
    }

    /// 空白单击：只清起始窗格。推迟到双击窗口之后再执行，真双击会把它作废。
    function requestBlankClickClear(paneId) {
        if (area.blankClickConsumed) {
            // 这一次 release 属于刚刚处理过的双击，别再排一次单击。
            area.blankClickConsumed = false
            return
        }
        area.pendingBlankPaneId = paneId
        blankClickTimer.restart()
    }

    function cancelPendingBlankClick() {
        blankClickTimer.stop()
        area.pendingBlankPaneId = ""
    }

    function applyPendingBlankClick() {
        const paneId = area.pendingBlankPaneId
        area.pendingBlankPaneId = ""
        // 延迟期间又开始拖框了：这一下已经不是"单击空白"，不要再补一刀。
        if (paneId.length === 0 || area.bandActive) {
            return
        }
        const paneHost = area.host && area.host.paneHosts ? area.host.paneHosts[paneId] : null
        if (paneHost) {
            paneHost.clearSelection()
        }
    }

    /// 双击空白：所有窗格的选择一起清空。
    /// 这是唯一一个跨窗格的清除入口——单击刻意不这么做：多选做到一半手滑点了空白，
    /// 不该把其它窗格里已经挑好的东西一起带走。
    function clearAllPaneSelections() {
        area.cancelPendingBlankClick()
        area.blankClickConsumed = true
        const ids = area.leafIds
        for (let i = 0; i < ids.length; ++i) {
            const paneHost = area.host && area.host.paneHosts ? area.host.paneHosts[ids[i]] : null
            if (paneHost) {
                paneHost.clearSelection()
            }
        }
    }

    function bandMove(x, y) {
        if (!area.bandActive) {
            return
        }
        area.bandLastX = x
        area.bandLastY = y
        if (!area.bandMoved) {
            if (Math.abs(x - area.bandOriginX) < area.bandThreshold
                    && Math.abs(y - area.bandOriginY) < area.bandThreshold) {
                return
            }
            area.bandMoved = true
        }
        area.applyBand()
    }

    /// 按当前起点/终点/是否跨 split 重算矩形并分发选择。
    /// 每帧都从基线重算（而不是累加），所以松开 Alt 会立刻退回"只作用于起始窗格"。
    function applyBand() {
        const source = area.paneRectOf(area.bandPaneId)
        let x0 = Math.min(area.bandOriginX, area.bandLastX)
        let x1 = Math.max(area.bandOriginX, area.bandLastX)
        let y0 = Math.min(area.bandOriginY, area.bandLastY)
        let y1 = Math.max(area.bandOriginY, area.bandLastY)
        if (!area.bandCross) {
            x0 = Math.max(x0, source.x)
            y0 = Math.max(y0, source.y)
            x1 = Math.min(x1, source.x + source.width)
            y1 = Math.min(y1, source.y + source.height)
        }
        const rect = Qt.rect(x0, y0, Math.max(0, x1 - x0), Math.max(0, y1 - y0))
        area.bandRect = rect

        const ids = area.leafIds
        for (let i = 0; i < ids.length; ++i) {
            const id = ids[i]
            const paneHost = area.host.paneHosts[id]
            if (!paneHost) {
                continue
            }
            const pane = area.paneRectOf(id)
            const base = area.bandBases[id]
            const clipped = area.intersect(rect, pane)
            if (clipped.width <= 0 || clipped.height <= 0) {
                paneHost.applySelection(base)
                continue
            }
            if (id === area.bandPaneId || area.bandCross) {
                paneHost.selectRowsInPaneRect(clipped.x - pane.x, clipped.y - pane.y,
                                              clipped.width, clipped.height, base)
            } else {
                paneHost.applySelection(base)
            }
        }
    }

    function bandRelease(x, y, extend) {
        bandPoll.running = false
        if (!area.bandActive) {
            return
        }
        area.bandLastX = x
        area.bandLastY = y
        if (!area.bandMoved) {
            // 没拖动 = 单击。行上起手：选择已经由按下那一笔设好，不要动。
            if (area.bandFromRow) {
                area.bandActive = false
                area.bandMoved = false
                area.bandFromRow = false
                return
            }
            // 空白处单击：只清起始窗格，其它窗格原样不动。
            // 清除本身要延迟——双击的第一下也是单击，直接清会先闪一次再被双击的清空覆盖。
            // Ctrl 单击空白保持原语义：什么都不做（叠加模式不该减少选择）。
            if (!extend) {
                area.requestBlankClickClear(area.bandPaneId)
            }
        } else {
            area.applyBand()
            // 框空了（且不是叠加模式）：连"当前项"一起退掉，否则预览会留在上一个文件上。
            if (!extend) {
                const paneHost = area.host.paneHosts[area.bandPaneId]
                if (paneHost && paneHost.selectedCount === 0) {
                    paneHost.clearSelection()
                }
            }
        }
        area.bandActive = false
        area.bandMoved = false
        area.bandFromRow = false
    }

    /// 空白单击的延迟执行器。双击到达时由 cancelPendingBlankClick() 停掉。
    Timer {
        id: blankClickTimer
        interval: area.blankClickDelay
        repeat: false
        onTriggered: area.applyPendingBlankClick()
    }

    /// Alt 是"随时可以松"的：拖动中手不动时 QML 拿不到修饰键，只能轮询。
    Timer {
        id: bandPoll
        interval: 40
        repeat: true
        onTriggered: {
            const alt = keyboard.altPressed()
            if (alt !== area.bandCross) {
                area.bandCross = alt
                if (area.bandActive && area.bandMoved) {
                    area.applyBand()
                }
            }
        }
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
            /// 边界线是竖的还是横的：row 分栏（左右并排）的分界线是竖线，把手也是竖的。
            readonly property bool verticalBoundary: active && rect.horizontal

            visible: active
            x: active ? rect.x : 0
            y: active ? rect.y : 0
            width: active ? rect.width : 0
            height: active ? rect.height : 0

            // 透明轨道 + 中心把手：整条 6 DIP 仍是命中区，但视觉只在分界线上留一小条。
            // 以前整条高亮会把窗格之间切出一道色带，看着像内容被裁掉一块。
            Rectangle {
                anchors.centerIn: parent
                width: parent.verticalBoundary ? 4 : 28
                height: parent.verticalBoundary ? 28 : 4
                radius: 2
                color: splitMouse.pressed ? "#4c9aff"
                                          : (splitMouse.containsMouse ? "#5a5a5a" : "#3a3a3a")
            }

            MouseArea {
                id: splitMouse
                anchors.fill: parent
                hoverEnabled: true
                acceptedButtons: Qt.LeftButton
                cursorShape: Qt.ArrowCursor

                property real pressPos: 0
                property real pressFirst: 0

                /// 光标方向按分隔条方向走：水平分隔条（上下分栏）用上下箭头。
                onContainsMouseChanged: {
                    if (containsMouse && active) {
                        cursorShape = rect.horizontal ? Qt.SplitHCursor : Qt.SplitVCursor
                    } else if (!pressed) {
                        cursorShape = Qt.ArrowCursor
                    }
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

    /// 框选矩形：盖在所有窗格之上（声明在窗格 Repeater 之后）。
    Rectangle {
        x: area.bandRect.x
        y: area.bandRect.y
        width: area.bandRect.width
        height: area.bandRect.height
        visible: area.bandActive && area.bandMoved
        color: "#3a4c9aff"
        border.width: 1
        /// 跨 split 时描边换成亮一档，提示"这一框会选到别的窗格"。
        border.color: area.bandCross ? "#8ec0ff" : "#4c9aff"
    }
}
