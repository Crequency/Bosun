import QtQuick

/// 自绘滚动条：透明轨道 + 细滑块，顺便把"平滑滚动"收口在这里。
///
/// 为什么不用 Qt 自带的 ScrollBar：它把 contentY 硬绑到滑块位置，滚轮依旧是逐帧硬跳，
/// 宽度/透明度策略也不可调（实际效果是"看不见、也感觉不到在滚"）。这一个组件负责三件事：
///   1) 几何：8 DIP 轨道（透明）、6 DIP 圆角滑块、滑块最小 24 DIP；
///   2) 存在感：内容不超出时整体隐藏；滚动或指针在视图里移动时淡入，
///      静置 1.2s 淡回半透明——刻意不彻底隐藏，否则用户根本不知道这里能滚；
///   3) 滚动：滚轮与翻页走 OutCubic 动画，拖滑块则直接跟手（拖的时候要"手指在哪内容在哪"）。
///
/// 只依赖 target 的 contentY / contentHeight / height，因此 ListView、GridView 通用。
/// 用法：
///     SmoothScrollBar { id: bar; target: list; anchors.right: parent.right; ... }
///     WheelHandler { onWheel: bar.wheelBy(event.angleDelta.y, event.pixelDelta.y) }
///
/// ## 速度自适应（改这段参数前先读完）
///
/// 固定 0.7×delta + 固定 180ms 的问题是：慢滚时动画太长（发闷），快滚时每格位移又太小
/// （要连滚十几格才能翻一屏）。这里按输入节奏估计速度，映射到"每格位移"与"动画时长"。
///
/// 记每一拍滚轮想走的 contentY 像素量，用 EMA 估最近约 200ms 的速度（量纲：px/ms）：
///     speed ← speed + (|Δpx| / Δt − speed) · (1 − e^(−Δt/τ)),   τ = speedTau = 80ms
/// 指数形式保证不同采样间隔下时间常数一致；有效记忆 ≈ 2.5τ ≈ 200ms。
///
/// 三个边界约定：
///   - 间隔 > speedResetGap（200ms）= 新手势，speed 直接归 0：隔一会儿再滚一格，
///     不应该继承上一次的"快"，否则慢速点按也会一跳三格。
///   - 方向反转也归 0：反向第一格按慢速走。动画本身从当前 contentY 重启（见 animateTo），
///     所以改向是即时的；归 0 只是避免反向第一格带 3 倍位移在顶/底附近看起来像抖动。
///   - 触控板（pixelDelta）与鼠标滚轮（angleDelta）都先换算成像素，再走同一条估计器。
///
/// 速度 → 参数：k = smoothstep(clamp((speed − speedLow)/(speedHigh − speedLow)))，再线性插值
///     distancePerTick = wheelGainMin + (wheelGainMax − wheelGainMin)·k   // 1.0× ~ 3.0×
///     duration        = durationSlow + (durationFast − durationSlow)·k    // 200ms ~ 90ms
/// smoothstep 是为了让阈值附近不跳变（线性映射在 k=0/1 处一阶不连续，体感是"突然一变"）。
///
/// 采样点（wheelStep = 0.7，一格 angleDelta = 120 → 84 px/格；数值由
/// .meta/local/bosun/scroll-probe 里的探针跑这套代码实测得到）：
///     慢速 200ms/格 → speed 0.42 px/ms → 1.00× / 200ms（慢速单格：位移小、动画留顺滑感）
///     中速  60ms/格 → speed 1.37 px/ms → 1.80× / 156ms
///     快速  16ms/格 → speed 3.32 px/ms → 3.00× /  90ms（快速连滚：一格顶三格、动画不拖手）
Item {
    id: bar

    /// 被控制的视图。
    property var target: null

    /// Ctrl+滚轮：本组件不滚，抛给使用方做视图缩放。放在这里而不是每个使用点各写一份，
    /// 是因为滚动条自己盖在视图右边、也吃滚轮；不拦的话 Ctrl+滚轮落在滚动条上会被当成滚动。
    signal zoomRequested(int delta)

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

    /// 静置 / 活跃时的不透明度。默认来自设置（settings.scroll.idleOpacity / fadeDelay），
    /// 使用方仍可在实例上覆盖。
    property real idleOpacity: SettingsStore.idleOpacity
    property real activeOpacity: 1.0
    /// 静置多久淡回半透明。
    property int fadeDelay: SettingsStore.fadeDelay
    /// 一个滚轮刻度（angleDelta.y = 120）给多少像素的 contentY 位移（距离乘数的基准）。
    property real wheelStep: SettingsStore.wheelStep
    /// 触控板 pixelDelta 的像素换算系数：pixelDelta 本身就是像素，默认 1:1。
    property real pixelStep: 1.0

    // ---- 速度自适应参数（量纲见文件头） ----
    /// EMA 时间常数（ms）。
    property real speedTau: 80
    /// 超过这个间隔算新手势，速度归零（ms）。
    property int speedResetGap: 200
    /// 速度归一化区间（px/ms）：低于 speedLow 全是慢参数，高于 speedHigh 全是快参数。
    property real speedLow: SettingsStore.speedLow
    property real speedHigh: SettingsStore.speedHigh
    /// 每格位移的倍数区间。
    property real wheelGainMin: 1.0
    property real wheelGainMax: 3.0
    /// 动画时长区间（ms）。
    property int durationSlow: SettingsStore.durationSlow
    property int durationFast: SettingsStore.durationFast
    /// 平滑滚动开关（settings.scroll.smooth）。false 时目标位移直接落位，不播动画；
    /// 速度估计与位移倍率不受影响——"关平滑"只改如何抵达，不改抵达哪里。
    property bool smooth: SettingsStore.smoothScroll
    /// 速度自适应开关（settings.scroll.adaptive）。false 时固定 1.0× 位移与 durationSlow。
    property bool adaptive: SettingsStore.adaptiveScroll

    /// 当前速度估计值（px/ms）。
    property real scrollSpeed: 0
    /// 归一化速度 0..1（已 clamp，未 smoothstep）。
    readonly property real speedNorm: Math.max(0, Math.min(1,
        (bar.scrollSpeed - bar.speedLow) / Math.max(0.001, bar.speedHigh - bar.speedLow)))
    /// smoothstep 后的 0..1，两个参数都按它插值。关掉自适应时固定 0（= 最慢档参数），
    /// 与 smooth 无关：平滑关闭不该连带改变位移倍率。
    readonly property real speedEased: bar.adaptive
                                              ? bar.speedNorm * bar.speedNorm * (3 - 2 * bar.speedNorm)
                                              : 0
    /// 这一拍一个滚轮刻度该走的像素倍数。
    readonly property real distancePerTick: bar.wheelGainMin
                                                  + (bar.wheelGainMax - bar.wheelGainMin) * bar.speedEased
    /// 平滑滚动动画时长（所有入口共用：stepBy / pageBy / animateTo）。
    readonly property int scrollDuration: Math.round(bar.durationSlow
                                                    + (bar.durationFast - bar.durationSlow) * bar.speedEased)

    /// 当前是否活跃（滚动 / 悬停 / 拖动）：活跃期间不淡化。
    property bool active: false
    property bool dragging: false
    property bool hovered: false

    /// 估计器内部状态。QML 没有私有字段，按约定用 _ 前缀，外部不要读写。
    property real _lastWheelMs: -1
    property int _lastWheelDir: 0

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

    /// 把这一拍的像素增量与时间戳喂给速度估计器，更新 scrollSpeed。
    /// pixels 带符号（正 = 向下），atMs 是毫秒时间戳。
    function feedWheel(pixels, atMs) {
        const magnitude = Math.abs(pixels)
        if (magnitude <= 0) {
            return
        }
        const direction = pixels > 0 ? 1 : -1
        const gap = atMs - bar._lastWheelMs
        if (bar._lastWheelMs < 0 || gap > bar.speedResetGap) {
            // 新手势：不带入上一次的加速度，慢速单格就该是慢参数。
            bar.scrollSpeed = 0
            bar._lastWheelMs = atMs
            bar._lastWheelDir = direction
            return
        }
        if (bar._lastWheelDir !== 0 && direction !== bar._lastWheelDir) {
            // 反向：同样归 0，原因见文件头"三个边界约定"。
            bar.scrollSpeed = 0
            bar._lastWheelMs = atMs
            bar._lastWheelDir = direction
            return
        }
        const dt = Math.max(1, gap)
        const instant = magnitude / dt
        const alpha = 1 - Math.exp(-dt / Math.max(1, bar.speedTau))
        bar.scrollSpeed += (instant - bar.scrollSpeed) * alpha
        bar._lastWheelMs = atMs
        bar._lastWheelDir = direction
    }

    /// 平滑滚动到指定 contentY（显式目标：翻页、定位、滚轮换算后的目标都走这里）。
    ///
    /// "到顶立刻停"就落在这个函数里：目标被 clamp 到边界后如果与当前 contentY 已经重合，
    /// 立刻 stop() 并在还在跑的动画上对齐 contentY。否则快速连滚撞到顶时，
    /// 旧动画还会按自己的时长再"补"一小段，视觉上就是边界处抖一下。
    function animateTo(y) {
        if (!bar.target) {
            return
        }
        const destination = bar.clampY(y)
        if (!bar.smooth) {
            // 关平滑＝瞬时定位：目标已经 clamp 过，直接落位（到顶/到底精确停）。
            // stop() 之后 NumberAnimation 仍留着 from/to，下一次 start() 会先跳到旧值，
            // 所以这里把 from/to 一起对齐到落位后的 contentY；滚动条仍要点亮（这也是一次滚动）。
            scrollAnim.stop()
            if (Math.abs(destination - bar.target.contentY) >= 0.01) {
                bar.target.contentY = destination
            }
            scrollAnim.from = bar.target.contentY
            scrollAnim.to = bar.target.contentY
            bar.poke()
            return
        }
        if (Math.abs(destination - bar.target.contentY) < 0.5) {
            scrollAnim.stop()
            bar.target.contentY = destination
            scrollAnim.from = destination
            scrollAnim.to = destination
            return
        }
        bar.poke()
        scrollAnim.stop()
        scrollAnim.from = bar.target.contentY
        scrollAnim.to = destination
        scrollAnim.start()
    }

    /// 相对滚动的唯一底层入口：像素增量 × 当前速度倍率。
    function scrollByPixels(pixels) {
        if (!bar.scrollable) {
            return
        }
        bar.animateTo(bar.target.contentY + pixels)
    }

    /// 滚轮入口（滚轮事件直接调这个，触控板与鼠标都走它）。
    ///
    /// pixelDelta 只在触控板/精密滚轮上非零，它是"这一拍真实的像素增量"，
    /// 比 angleDelta 的刻度精度高，所以优先用它；两者都换算成像素后再统一估计速度。
    function wheelBy(angleDeltaY, pixelDeltaY) {
        if (!bar.scrollable) {
            return
        }
        const pixels = Math.abs(pixelDeltaY) > 0
                       ? -pixelDeltaY * bar.pixelStep
                       : -angleDeltaY * bar.wheelStep
        if (pixels === 0) {
            return
        }
        bar.feedWheel(pixels, Date.now())
        bar.scrollByPixels(pixels * bar.distancePerTick)
    }

    /// 相对滚动（像素增量，已按 wheelStep 换算过）。保留这个入口给不读 pixelDelta 的调用点，
    /// 速度倍率同样生效——不能只让滚轮那一条路径变快，否则同一个视图两种手感。
    function stepBy(delta) {
        if (!bar.scrollable || delta === 0) {
            return
        }
        bar.feedWheel(delta, Date.now())
        bar.scrollByPixels(delta * bar.distancePerTick)
    }

    /// 翻页：direction 取 -1（向上）或 +1（向下）。
    /// 位移是一屏（不乘速度倍率，翻页就该翻一屏），但时长跟着速度走。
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

    // ---- DEV ONLY：无鼠标环境下的速度自适应断言入口 ----
    //
    // 本轮验证纪律禁止模拟鼠标/键盘，慢/快两种节奏的差异只能在函数级证明。
    // 这三个函数只给 state 输出与命令行探针用，生产路径不调用它们。

    /// DEV ONLY：把一次虚拟滚轮事件（angleDelta 语义，120 = 一格）按指定时间戳喂给
    /// 估计器，返回这一拍会用的参数。不真正滚动视图。
    function simulateWheel(delta, atMs) {
        const pixels = -delta * bar.wheelStep
        bar.feedWheel(pixels, atMs)
        return bar.wheelProfile()
    }

    /// DEV ONLY：注入一次滚轮（angleDelta 语义），返回前后 contentY 与动画状态。
    /// 用来断言 smooth=false 时一次滚轮直接到位（animated=false、after 立刻变化）。
    function devWheelOnce(angleDeltaY) {
        const before = bar.target ? bar.target.contentY : 0
        bar.wheelBy(angleDeltaY, 0)
        return {
            "before": before,
            "after": bar.target ? bar.target.contentY : 0,
            "animated": scrollAnim.running,
            "smooth": bar.smooth,
            "adaptive": bar.adaptive,
            "distancePerTick": bar.distancePerTick
        }
    }

    /// DEV ONLY：当前参数快照。
    function wheelProfile() {
        return {
            "speed": bar.scrollSpeed,
            "distancePerTick": bar.distancePerTick,
            "duration": bar.scrollDuration
        }
    }

    /// DEV ONLY：用一次性估计器重放"慢速单格"与"快速连滚"两种节奏并返回各自的参数，
    /// 不动真实估计器状态（否则 state 探针会把手感带歪）。
    function devWheelProbe() {
        return {
            "slow": bar._replayRhythm(200, 3),
            "fast": bar._replayRhythm(16, 5),
            "current": bar.wheelProfile(),
            "config": {
                "tau": bar.speedTau,
                "speedLow": bar.speedLow,
                "speedHigh": bar.speedHigh,
                "gainMin": bar.wheelGainMin,
                "gainMax": bar.wheelGainMax,
                "durationSlow": bar.durationSlow,
                "durationFast": bar.durationFast
            }
        }
    }

    /// DEV ONLY：按固定间隔重放 count 次 +一格滚轮（-120），返回最后一拍的参数。
    function _replayRhythm(intervalMs, count) {
        const savedSpeed = bar.scrollSpeed
        const savedLastMs = bar._lastWheelMs
        const savedLastDir = bar._lastWheelDir
        bar.scrollSpeed = 0
        bar._lastWheelMs = -1
        bar._lastWheelDir = 0
        let profile = bar.wheelProfile()
        for (let i = 0; i < count; ++i) {
            profile = bar.simulateWheel(-120, i * intervalMs)
        }
        bar.scrollSpeed = savedSpeed
        bar._lastWheelMs = savedLastMs
        bar._lastWheelDir = savedLastDir
        return profile
    }

    Timer {
        id: fadeTimer
        interval: bar.fadeDelay
        repeat: false
        onTriggered: bar.active = bar.hovered || bar.dragging || scrollAnim.running
    }

    /// 直接动 target.contentY。用 NumberAnimation 而不是 Flickable 的 contentY 动画，
    /// 是因为两个视图都是 interactive: false 的纯展示视图，不需要惯性/回弹那一套。
    /// duration 绑到 scrollDuration：每拍起动画时取当时的速度参数。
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
                // Ctrl 是缩放修饰键：不滚、也不因"内容不够长"把事件吞掉。
                if ((event.modifiers & Qt.ControlModifier) !== 0) {
                    bar.zoomRequested(event.angleDelta.y > 0 ? 1 : -1)
                    event.accepted = true
                    return
                }
                if (!bar.scrollable) {
                    return
                }
                bar.wheelBy(event.angleDelta.y, event.pixelDelta.y)
                event.accepted = true
            }
        }
    }
}
