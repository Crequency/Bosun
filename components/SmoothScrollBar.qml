import QtQuick

/// 自绘滚动条：透明轨道 + 细滑块，顺便把"平滑滚动"收口在这里。
///
/// 为什么不用 Qt 自带的 ScrollBar：它把 contentY 硬绑到滑块位置，滚轮依旧是逐帧硬跳，
/// 宽度/透明度策略也不可调（实际效果是"看不见、也感觉不到在滚"）。这一个组件负责三件事：
///   1) 几何：8 DIP 轨道（透明）、6 DIP 圆角滑块、滑块最小 24 DIP；
///   2) 存在感：内容不超出时整体隐藏；滚动或指针在视图里移动时淡入，
///      静置 1.2s 淡回半透明——刻意不彻底隐藏，否则用户根本不知道这里能滚；
///   3) 滚动：滚轮与翻页走 180ms OutCubic 动画，拖滑块则直接跟手（拖的时候要"手指在哪内容在哪"）。
///
/// 只依赖 target 的 contentY / contentHeight / height，因此 ListView、GridView 通用。
/// 用法：
///     SmoothScrollBar { id: bar; target: list; anchors.right: parent.right; ... }
///     WheelHandler { onWheel: bar.stepBy(-event.angleDelta.y * bar.wheelStep) }
Item {
    id: bar

    /// 被控制的视图。
    property var target: null

    readonly property real viewportHeight: bar.target ? bar.target.height : 0
    readonly property real contentHeight: bar.target ? bar.target.contentHeight : 0
    /// 可滚动距离。滑块位置就是 contentY 在 0..scrollSpan 上的线性映射。
    readonly property real scrollSpan: Math.max(0, bar.contentHeight - bar.viewportHeight)
    readonly property bool scrollable: bar.target !== null && bar.scrollSpan > 0.5

    /// 轨道宽度（DIP）。轨道本身完全透明，只负责命中与视觉留白。
    property int trackWidth: 8
    /// 滑块厚度（垂直于轨道的方向）。
    property int handleThickness: 6
    /// 滑块最短高度：内容再多也得点得中。
    property int minimumHandleHeight: 24
    /// 轨道上下留白，避免滑块顶到窗格边缘。
    property int trackPadding: 2

    /// 静置 / 活跃时的不透明度。
    property real idleOpacity: 0.35
    property real activeOpacity: 1.0
    /// 滚动动画时长：160~200 之间，再快看不出是动画，再慢会拖手。
    property int scrollDuration: 180
    /// 静置多久淡回半透明。
    property int fadeDelay: 1200
    /// 一个滚轮 notch 给多少像素的 contentY 位移。
    property real wheelStep: 0.7

    /// 当前是否活跃（滚动 / 悬停 / 拖动）：活跃期间不淡化。
    property bool active: false
    property bool dragging: false
    property bool hovered: false

    readonly property real trackLength: Math.max(0, bar.height - 2 * bar.trackPadding)
    /// 滑块高度按 视口/内容 比例算；内容极多时用最小高度兜底，同时不超过轨道。
    readonly property real handleHeight: {
        if (!bar.scrollable) {
            return 0
        }
        const ratio = bar.viewportHeight / bar.contentHeight
        return Math.min(bar.trackLength, Math.max(bar.minimumHandleHeight, bar.trackLength * ratio))
    }
    readonly property real handleTravel: Math.max(0, bar.trackLength - bar.handleHeight)
    readonly property real handleY: {
        if (!bar.scrollable || bar.handleTravel <= 0) {
            return bar.trackPadding
        }
        const ratio = bar.scrollSpan > 0 ? bar.target.contentY / bar.scrollSpan : 0
        return bar.trackPadding + Math.max(0, Math.min(1, ratio)) * bar.handleTravel
    }

    visible: bar.scrollable
    opacity: bar.scrollable ? (bar.active ? bar.activeOpacity : bar.idleOpacity) : 0
    Behavior on opacity {
        NumberAnimation {
            duration: 160
            easing.type: Easing.OutCubic
        }
    }

    /// 视图侧每次滚动 / 指针移动时调用：点亮并把静置计时清零。
    function poke() {
        bar.active = true
        fadeTimer.restart()
    }

    function clampY(y) {
        return Math.max(0, Math.min(bar.scrollSpan, y))
    }

    /// 平滑滚动到指定 contentY。
    function animateTo(y) {
        if (!bar.target) {
            return
        }
        const destination = bar.clampY(y)
        if (Math.abs(destination - bar.target.contentY) < 0.5) {
            return
        }
        bar.poke()
        scrollAnim.stop()
        scrollAnim.from = bar.target.contentY
        scrollAnim.to = destination
        scrollAnim.start()
    }

    /// 相对滚动（滚轮走这里，连滚多个 notch 时每次都从当前 contentY 续上）。
    function stepBy(delta) {
        if (!bar.scrollable) {
            return
        }
        bar.animateTo(bar.target.contentY + delta)
    }

    /// 翻页：direction 取 -1（向上）或 +1（向下）。
    function pageBy(direction) {
        if (!bar.scrollable) {
            return
        }
        bar.animateTo(bar.target.contentY + direction * Math.max(40, bar.viewportHeight * 0.9))
    }

    /// 滑块 y 反算 contentY（拖动时用）。
    function contentYForHandleY(y) {
        if (bar.handleTravel <= 0) {
            return 0
        }
        const ratio = Math.max(0, Math.min(1, (y - bar.trackPadding) / bar.handleTravel))
        return ratio * bar.scrollSpan
    }

    Timer {
        id: fadeTimer
        interval: bar.fadeDelay
        repeat: false
        onTriggered: bar.active = bar.hovered || bar.dragging || scrollAnim.running
    }

    /// 直接动 target.contentY。用 NumberAnimation 而不是 Flickable 的 contentY 动画，
    /// 是因为两个视图都是 interactive: false 的纯展示视图，不需要惯性/回弹那一套。
    NumberAnimation {
        id: scrollAnim
        target: bar.target
        property: "contentY"
        duration: bar.scrollDuration
        easing.type: Easing.OutCubic
        onRunningChanged: if (running) {
            bar.poke()
        }
    }

    Rectangle {
        id: track
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.right: parent.right
        width: bar.trackWidth
        color: "transparent"

        Rectangle {
            id: handle
            x: (track.width - width) / 2
            y: bar.handleY
            width: bar.handleThickness
            height: bar.handleHeight
            radius: width / 2
            color: (bar.dragging || bar.hovered) ? "#c8ccd0" : "#9aa0a6"
        }

        MouseArea {
            id: trackMouse
            anchors.fill: parent
            hoverEnabled: true
            acceptedButtons: Qt.LeftButton

            /// 按下滑块时指针相对滑块顶端的偏移，拖动期间保持不变，滑块才不会"跳一下再跟手"。
            property real grabOffset: 0

            onContainsMouseChanged: {
                bar.hovered = containsMouse
                if (containsMouse) {
                    bar.poke()
                }
            }

            onPressed: function (mouse) {
                bar.poke()
                const onHandle = mouse.y >= bar.handleY && mouse.y <= bar.handleY + bar.handleHeight
                if (onHandle) {
                    bar.dragging = true
                    grabOffset = mouse.y - bar.handleY
                    scrollAnim.stop()
                } else {
                    // 轨道空白：朝点击方向翻一页。不做"直接跳到点击位置"——
                    // 那等于把一屏拆成一两个像素的精度，一点就越过好几屏。
                    bar.pageBy(mouse.y < bar.handleY ? -1 : 1)
                }
            }

            onPositionChanged: function (mouse) {
                if (!bar.dragging || !bar.target) {
                    return
                }
                bar.poke()
                bar.target.contentY = bar.contentYForHandleY(mouse.y - grabOffset)
            }

            onReleased: bar.dragging = false
            onCanceled: bar.dragging = false
        }

        WheelHandler {
            acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
            onWheel: function (event) {
                if (!bar.scrollable) {
                    return
                }
                bar.stepBy(-event.angleDelta.y * bar.wheelStep)
                event.accepted = true
            }
        }
    }
}
