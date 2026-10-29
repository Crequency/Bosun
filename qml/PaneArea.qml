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
    /// 按下那一刻起始窗格的滚动偏移（contentY）。起点锚在内容里靠它换算，
    /// 结束后复位，避免下一次框选拿上一轮的值当基准。
    property real bandOriginScroll: 0

    // ---- 框选自动滚动 ------------------------------------------------------
    //
    // 框选拖到窗格边缘之外时，指针停在那儿不动也应该继续滚，否则没法选到看不见的行。
    // 这里不用动画：动画是"目标值驱动"的，逐帧再叠加只会被每次重启抹平，看起来一跳一跳；
    // 按速度直接累加 contentY 才是匀速的。

    /// 累加步长（毫秒）。16ms ≈ 60fps，与显示器刷新同量级。
    readonly property int autoScrollInterval: 16
    /// 速度系数：每移出窗格 1 DIP，每秒多滚这么多 DIP。
    readonly property real autoScrollGain: 12
    /// 速度上限（DIP/s）：移出很远时也不至于瞬间飞到底。
    readonly property real autoScrollMaxSpeed: 1200
    /// Esc / 清空选择把本轮框选的自动滚动叫停后置位，直到下一次按下才复位。
    property bool autoScrollSuppressed: false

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
        const originHost = area.host && area.host.paneHosts ? area.host.paneHosts[paneId] : null
        area.bandOriginScroll = originHost ? originHost.scrollOffset : 0
        // 上一轮可能还挂着自动滚动；新的一轮从零开始，抑制标记也复位。
        area.stopAutoScroll()
        area.autoScrollSuppressed = false
        bandPoll.running = true
    }

    /// 放弃当前框选并把选择还回基线（从行上拖出窗格、改判为拖文件时用）。
    function bandCancel() {
        bandPoll.running = false
        area.stopAutoScroll()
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
        area.bandOriginScroll = 0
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
        // 一进入拖动就启动节拍器：指针移出窗格后可能就不再产生 move 事件（用户手停在那儿），
        // 只能靠它继续滚；tick 自己判断该不该滚、什么时候停。
        if (!area.autoScrollSuppressed) {
            area.startAutoScroll()
        }
        area.applyBand()
    }

    /// 起点在"当前视口"里的 y。
    ///
    /// 起点必须锚在内容坐标里：内容滚了 Δ，起点那一行在屏幕上就上移 Δ。
    /// 以前直接拿按下那一刻的屏幕 y 当起点，自动滚动每推一帧，同一个屏幕 y 覆盖的行就换一批，
    /// 于是起点行一路往上漂。
    function bandOriginViewY() {
        const paneHost = area.host && area.host.paneHosts ? area.host.paneHosts[area.bandPaneId] : null
        const scrolled = paneHost ? (paneHost.scrollOffset - area.bandOriginScroll) : 0
        return area.bandOriginY - scrolled
    }

    /// 两个角点归一化成一个矩形（起点可能已经滚出视口，所以不能先夹再算）。
    function bandRectBetween(ax, ay, bx, by) {
        return Qt.rect(Math.min(ax, bx), Math.min(ay, by), Math.abs(bx - ax), Math.abs(by - ay))
    }

    /// 按当前起点/终点/是否跨 split 重算矩形并分发选择。
    /// 每帧都从基线重算（而不是累加），所以松开 Alt 会立刻退回"只作用于起始窗格"。
    /// DEV ONLY：最近一次 applyBand 的分发诊断（state 读它判断哪一步断）。
    property var lastBandDebug: ({})

    function applyBand() {
        const sourceRect = area.bandRectBetween(area.bandOriginX, area.bandOriginViewY(),
                                                area.bandLastX, area.bandLastY)
        // 其它窗格没有"起点"这个概念，跨 split 时仍按屏幕空间求交集，语义不变。
        const screenRect = area.bandRectBetween(area.bandOriginX, area.bandOriginY,
                                                area.bandLastX, area.bandLastY)
        // 画出来的框用源窗格的矩形；不跨 split 时裁到窗格内（跨 split 时保持跨窗格的样子）。
        area.bandRect = area.bandCross
                       ? sourceRect
                       : area.intersect(sourceRect, area.paneRectOf(area.bandPaneId))

        const ids = area.leafIds
        for (let i = 0; i < ids.length; ++i) {
            const id = ids[i]
            const paneHost = area.host.paneHosts[id]
            if (!paneHost) {
                continue
            }
            if (id !== area.bandPaneId && !area.bandCross) {
                // 不跨 split：别的窗格维持基线（与改造前一致）。
                paneHost.applySelection(area.bandBases[id])
                continue
            }
            // 「此电脑」页有自己的框选（上下两个分栏各自一套，且明确不支持跨分栏），
            // 所以它永远不参与工作区的矩形分发——包括 Alt 跨 split 扩选。
            if (paneHost.paneItem && paneHost.paneItem.thisPcActive) {
                paneHost.applySelection(area.bandBases[id])
                continue
            }
            const pane = area.paneRectOf(id)
            const base = area.bandBases[id]
            const isSource = id === area.bandPaneId
            const raw = isSource ? sourceRect : screenRect
            // 选择用的矩形：**源窗格不裁垂直方向**。起点可能已经滚出视口（甚至在视口上方很远），
            // 一旦按视口夹取，矩形顶部就被拉回可见区，之前框过、现在看不见的行会整片落选——
            // "滚一圈回来选择全没了"就是这么来的。水平方向仍夹到窗格内，避免把左侧留白/滚动条算进列范围。
            // 其它窗格（Alt 跨 split）仍按屏幕空间求交：它们没有"起点"，语义就是屏幕上的那块矩形。
            const left = Math.max(raw.x, pane.x)
            const right = Math.min(raw.x + raw.width, pane.x + pane.width)
            const selectRect = isSource
                               ? Qt.rect(left, raw.y, Math.max(0, right - left), raw.height)
                               : area.intersect(raw, pane)
            // 纯垂直拖动（鼠标只上下动、横向 0 像素）时宽度算出来是 0。列表的行选择只看
            // 行区间（selectRowsInRect 的列表分支不用 x），宽度为 0 不该让整次框选作废——
            // 那正是"鼠标拖框没反应"的真相：用户在空白处上下拖，width==0 被下面这行
            // 当成"框空了"直接 applySelection(base) 清掉。源窗格按整行宽度兜底。
            if (isSource && selectRect.width <= 0) {
                selectRect.x = pane.x
                selectRect.width = Math.max(1, pane.width)
            }
            if (selectRect.width <= 0 || selectRect.height <= 0) {
                area.lastBandDebug = ({ "paneId": id, "scraped": true,
                                        "paneRect": [pane.x, pane.y, pane.width, pane.height],
                                        "sourceRect": [sourceRect.x, sourceRect.y,
                                                       sourceRect.width, sourceRect.height],
                                        "selectRect": [selectRect.x, selectRect.y,
                                                       selectRect.width, selectRect.height] })
                paneHost.applySelection(base)
                continue
            }
            area.lastBandDebug = ({ "paneId": id, "scraped": false,
                                    "paneRect": [pane.x, pane.y, pane.width, pane.height],
                                    "sourceRect": [sourceRect.x, sourceRect.y,
                                                   sourceRect.width, sourceRect.height],
                                    "selectRect": [selectRect.x, selectRect.y,
                                                   selectRect.width, selectRect.height],
                                    "local": [selectRect.x - pane.x, selectRect.y - pane.y] })
            paneHost.selectRowsInPaneRect(selectRect.x - pane.x, selectRect.y - pane.y,
                                          selectRect.width, selectRect.height, base)
        }
    }

    /// 当前该滚哪个窗格：跨 split 时跟指针走（指针在哪个窗格里就滚哪个），
    /// 指针落在所有窗格外（比如分隔条缝隙里）时退回起始窗格，否则会"卡住不滚"。
    function autoScrollPaneId() {
        if (area.bandCross) {
            const ids = area.leafIds
            for (let i = 0; i < ids.length; ++i) {
                const rect = area.paneRectOf(ids[i])
                if (area.bandLastX >= rect.x && area.bandLastX <= rect.x + rect.width
                        && area.bandLastY >= rect.y && area.bandLastY <= rect.y + rect.height) {
                    return ids[i]
                }
            }
        }
        return area.bandPaneId
    }

    /// 每 16ms 推进一次：移出量 → 速度 → 位移 → 重算框选。
    function autoScrollTick() {
        if (!area.bandActive || !area.bandMoved) {
            area.stopAutoScroll()
            return
        }
        const paneId = area.autoScrollPaneId()
        const rect = area.paneRectOf(paneId)
        if (!rect || rect.width <= 0 || rect.height <= 0) {
            // 窗格被销毁/还没布局：别对着空气滚。
            area.stopAutoScroll()
            return
        }
        // 只取垂直移出量：列表与网格都只有竖向滚动，水平移出暂不参与。
        // 但方向和位移是分开算的，将来要加横向滚动时这里就是唯一改动点。
        let overflowY = 0
        if (area.bandLastY < rect.y) {
            overflowY = area.bandLastY - rect.y
        } else if (area.bandLastY > rect.y + rect.height) {
            overflowY = area.bandLastY - (rect.y + rect.height)
        }
        if (overflowY === 0) {
            // 指针回到窗格内（或只是水平移出）：立刻停，别空转。
            // 下一次移出时 bandMove 会重新启动它。
            area.stopAutoScroll()
            return
        }
        const speed = Math.max(-area.autoScrollMaxSpeed,
                               Math.min(area.autoScrollMaxSpeed, overflowY * area.autoScrollGain))
        const delta = speed * area.autoScrollInterval / 1000
        const paneHost = area.host && area.host.paneHosts ? area.host.paneHosts[paneId] : null
        if (!paneHost) {
            area.stopAutoScroll()
            return
        }
        if (!paneHost.scrollBy(delta)) {
            // 已经到顶/到底：保持定时器（内容长度或指针状态可能马上变化），但不再重算。
            return
        }
        // 新露出来的行要按当前矩形重新参与选择。基线不能重取，否则会把框外的既有选择抹掉。
        area.applyBand()
    }

    function startAutoScroll() {
        if (!autoScrollTimer.running) {
            autoScrollTimer.start()
        }
    }

    function stopAutoScroll() {
        if (autoScrollTimer.running) {
            autoScrollTimer.stop()
        }
    }

    /// Esc / 清空选择：叫停本轮框选的自动滚动，直到下一次按下才恢复。
    function suppressAutoScroll() {
        area.stopAutoScroll()
        area.autoScrollSuppressed = true
    }

    function bandRelease(x, y, extend) {
        bandPoll.running = false
        area.stopAutoScroll()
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
        area.bandOriginScroll = 0
    }

    /// 空白单击的延迟执行器。双击到达时由 cancelPendingBlankClick() 停掉。
    Timer {
        id: blankClickTimer
        interval: area.blankClickDelay
        repeat: false
        onTriggered: area.applyPendingBlankClick()
    }

    /// 框选自动滚动的节拍器。指针移出窗格后用户可能手停在那儿不再产生 move 事件，
    /// 只有它能让内容继续滚；tick 里判断是否还在窗外，移回窗格内就自己停掉。
    Timer {
        id: autoScrollTimer
        interval: area.autoScrollInterval
        repeat: true
        onTriggered: area.autoScrollTick()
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
    /// 窗格被销毁时（拆分/关闭/窗口关闭）不能留一个还在滚的定时器。
    Component.onDestruction: area.stopAutoScroll()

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
