import QtQuick
import QtQuick.Controls
import QtQuick.Effects
import QtQuick.Layouts

/// Win11「设置」风格的设置窗口。
///
/// 为什么用 Dialog 覆盖层而不是独立 Window：设置项要**实时作用到当前界面**（显示隐藏文件、
/// 侧栏宽度这类改动立刻就能在主窗口里看到），独立 Window 会多一层焦点/层级关系；
/// 覆盖层还能直接复用 AboutDialog 那套 GPU 模糊背景，观感一致、代码也只有一份。
///
/// 数据来源：QML 单例 SettingsStore（模块 Bosun，另有 context property 别名 settings）。
/// **点号 key 只存在于 settings.json**；QML 侧一律用属性名（scroll.smooth ↔ smoothScroll）。
/// 写值走属性 setter —— setter 自己负责落盘并发 xxxChanged，所以窗口里没有「保存」按钮。
Dialog {
    id: window

    /// 背后要做模糊的主工作区 item，由 Main.qml 传进来。
    property var backdropSource: null
    /// 是否有 GPU 在渲染。false 时不做模糊，直接给不透明背景。
    property bool gpuBlur: true

    /// 当前选中的分类 id。
    property string pageId: "appearance"

    readonly property int cardRadius: 8

    /// 设置项改了以后通知外面（Main 用它做"窗口层的实时作用"，例如 showHidden / 侧栏宽度）。
    signal settingChanged(string prop, var value)

    modal: true
    focus: true
    /// 背景压暗由 Overlay.modal 里的黑罩负责；这里再叠一层样式自带的 dim 会二次变暗
    /// （而且 Fluent 的 dim 在浅色 palette 下是白色的，整窗会发灰），所以关掉。
    dim: false
    closePolicy: Popup.CloseOnEscape
    padding: 0
    width: Math.min(920, (parent ? parent.width : 920) - 120)
    height: Math.min(660, (parent ? parent.height : 660) - 80)
    anchors.centerIn: Overlay.overlay

    /// 背景：与 AboutDialog 同一套——把身后界面抓成纹理做实时高斯模糊，再压一层暗色。
    /// 没有 GPU（软件后端）时效果模块不生效，直接铺不透明底。
    Overlay.modal: Item {
        ShaderEffectSource {
            id: backdropTexture
            anchors.fill: parent
            sourceItem: window.backdropSource
            hideSource: window.gpuBlur
            live: true
            visible: false
        }

        MultiEffect {
            anchors.fill: parent
            visible: window.gpuBlur
            source: backdropTexture
            autoPaddingEnabled: false
            blurEnabled: true
            blur: 1.0
            blurMax: 48
            saturation: 0.9
        }

        Rectangle {
            anchors.fill: parent
            color: window.gpuBlur ? "#4d000000" : "#f21b1b1e"
        }
    }

    background: Item {}

    onClosed: window.pageId = "appearance"

    // ---- 设置读写（唯一入口）-------------------------------------------
    //
    // 用显式 switch 而不是 SettingsStore[propStr] 动态取属性：属性名写错时
    // 这里会立刻"没有分支"，比运行时悄悄返回 undefined 好查；同时这份 switch
    // 本身就是 QML 属性名 ↔ 设置项的一张对照表。

    function valueOf(prop) {
        switch (prop) {
        case "mica": return SettingsStore.mica
        case "wallpaperTint": return SettingsStore.wallpaperTint
        case "viewMode": return SettingsStore.viewMode
        case "zoomLevel": return SettingsStore.zoomLevel
        case "rememberZoomPerFolder": return SettingsStore.rememberZoomPerFolder
        case "showHidden": return SettingsStore.showHidden
        case "foldersFirst": return SettingsStore.foldersFirst
        case "smoothScroll": return SettingsStore.smoothScroll
        case "wheelStep": return SettingsStore.wheelStep
        case "adaptiveScroll": return SettingsStore.adaptiveScroll
        case "speedLow": return SettingsStore.speedLow
        case "speedHigh": return SettingsStore.speedHigh
        case "durationSlow": return SettingsStore.durationSlow
        case "durationFast": return SettingsStore.durationFast
        case "idleOpacity": return SettingsStore.idleOpacity
        case "fadeDelay": return SettingsStore.fadeDelay
        case "sidebarWidth": return SettingsStore.sidebarWidth
        case "videoFrames": return SettingsStore.videoFrames
        case "previewBackend": return SettingsStore.previewBackend
        case "confirmTrash": return SettingsStore.confirmTrash
        case "permanentDeleteConfirm": return SettingsStore.permanentDeleteConfirm
        case "searchResultLimit": return SettingsStore.searchResultLimit
        case "logRetentionDays": return SettingsStore.logRetentionDays
        case "crashHelper": return SettingsStore.crashHelper
        }
        return undefined
    }

    /// 写一项：属性 setter 会落盘并发信号，界面上的其它绑定自动跟着变。
    function setValue(prop, value) {
        switch (prop) {
        case "mica": SettingsStore.mica = value === true; break
        case "wallpaperTint": SettingsStore.wallpaperTint = value === true; break
        case "viewMode": SettingsStore.viewMode = String(value); break
        case "zoomLevel": SettingsStore.zoomLevel = Number(value); break
        case "rememberZoomPerFolder": SettingsStore.rememberZoomPerFolder = value === true; break
        case "showHidden": SettingsStore.showHidden = value === true; break
        case "foldersFirst": SettingsStore.foldersFirst = value === true; break
        case "smoothScroll": SettingsStore.smoothScroll = value === true; break
        case "wheelStep": SettingsStore.wheelStep = Number(value); break
        case "adaptiveScroll": SettingsStore.adaptiveScroll = value === true; break
        case "speedLow": SettingsStore.speedLow = Number(value); break
        case "speedHigh": SettingsStore.speedHigh = Number(value); break
        case "durationSlow": SettingsStore.durationSlow = Number(value); break
        case "durationFast": SettingsStore.durationFast = Number(value); break
        case "idleOpacity": SettingsStore.idleOpacity = Number(value); break
        case "fadeDelay": SettingsStore.fadeDelay = Number(value); break
        case "sidebarWidth": SettingsStore.sidebarWidth = Number(value); break
        case "videoFrames": SettingsStore.videoFrames = value === true; break
        case "previewBackend": SettingsStore.previewBackend = String(value); break
        case "confirmTrash": SettingsStore.confirmTrash = value === true; break
        case "permanentDeleteConfirm": SettingsStore.permanentDeleteConfirm = value === true; break
        case "searchResultLimit": SettingsStore.searchResultLimit = Number(value); break
        case "logRetentionDays": SettingsStore.logRetentionDays = Number(value); break
        case "crashHelper": SettingsStore.crashHelper = value === true; break
        default: return
        }
        window.settingChanged(prop, window.valueOf(prop))
    }

    function resetAll() {
        SettingsStore.resetAll()
    }

    /// 分类定义：左侧列表与右侧内容共用这一份，避免两边标题不一致。
    readonly property var pages: [
        {
            "id": "appearance",
            "title": qsTr("外观"),
            "subtitle": qsTr("窗口背景与面板通透度"),
            "rows": [
                { "prop": "mica", "type": "switch",
                  "title": qsTr("Mica / 亚克力背景"),
                  "subtitle": qsTr("从壁纸取色做半透明背景。关闭后使用纯色背景，需重启窗口生效。") },
                { "prop": "wallpaperTint", "type": "switch",
                  "title": qsTr("面板透明度跟随壁纸"),
                  "subtitle": qsTr("按壁纸亮度自动调整面板不透明度，深色壁纸下文字更清楚。") }
            ]
        },
        {
            "id": "view",
            "title": qsTr("视图"),
            "subtitle": qsTr("新页签的默认显示方式"),
            "rows": [
                { "prop": "viewMode", "type": "combo", "options": ["details", "icons"],
                  "labels": [qsTr("详细信息"), qsTr("图标")],
                  "title": qsTr("默认视图"),
                  "subtitle": qsTr("新页签与新窗格用哪种显示方式。") },
                { "prop": "zoomLevel", "type": "slider", "min": -2, "max": 5, "step": 1, "decimals": 0,
                  "title": qsTr("默认缩放档"),
                  "subtitle": qsTr("−1 为列表，−2 为双栏，0–5 为网格大小。") },
                { "prop": "rememberZoomPerFolder", "type": "switch",
                  "title": qsTr("按文件夹记住缩放"),
                  "subtitle": qsTr("为每个文件夹单独保留缩放档，下次进入自动恢复。") },
                { "prop": "showHidden", "type": "switch",
                  "title": qsTr("显示隐藏文件"),
                  "subtitle": qsTr("全局开关，对所有窗格立即生效。") },
                { "prop": "foldersFirst", "type": "switch",
                  "title": qsTr("文件夹排在前面"),
                  "subtitle": qsTr("排序时文件夹永远在前，不随名称顺序沉底。") }
            ]
        },
        {
            "id": "scroll",
            "title": qsTr("滚动"),
            "subtitle": qsTr("滚轮与动画手感"),
            "rows": [
                { "prop": "smoothScroll", "type": "switch",
                  "title": qsTr("平滑滚动"),
                  "subtitle": qsTr("关闭后滚轮一格就瞬移一格，不做动画。") },
                { "prop": "wheelStep", "type": "slider", "min": 0.2, "max": 1.5, "step": 0.05, "decimals": 2,
                  "title": qsTr("滚轮单格位移"),
                  "subtitle": qsTr("滚动一格移动多少个「行高」，0.7 适合大多数鼠标。") },
                { "prop": "adaptiveScroll", "type": "switch",
                  "title": qsTr("速度自适应"),
                  "subtitle": qsTr("快速滚动时缩短动画、加大步长，慢慢滚时更细腻。") },
                { "prop": "speedLow", "type": "slider", "min": 0.1, "max": 2.0, "step": 0.1, "decimals": 1,
                  "title": qsTr("慢速区间上限"),
                  "subtitle": qsTr("像素/毫秒，低于此速度按最长动画时间滚动。") },
                { "prop": "speedHigh", "type": "slider", "min": 1.0, "max": 6.0, "step": 0.1, "decimals": 1,
                  "title": qsTr("快速区间下限"),
                  "subtitle": qsTr("像素/毫秒，高于此速度按最短动画时间滚动。") },
                { "prop": "durationSlow", "type": "spin", "min": 60, "max": 600, "step": 10,
                  "title": qsTr("慢速动画时长"),
                  "subtitle": qsTr("毫秒。") },
                { "prop": "durationFast", "type": "spin", "min": 30, "max": 400, "step": 10,
                  "title": qsTr("快速动画时长"),
                  "subtitle": qsTr("毫秒。") },
                { "prop": "idleOpacity", "type": "slider", "min": 0, "max": 1, "step": 0.05, "decimals": 2,
                  "title": qsTr("滚动条静置透明度"),
                  "subtitle": qsTr("停在原处时滚动条的可见程度。") },
                { "prop": "fadeDelay", "type": "spin", "min": 200, "max": 5000, "step": 100,
                  "title": qsTr("静置回落延迟"),
                  "subtitle": qsTr("毫秒，滚完多久后滚动条开始变淡。") }
            ]
        },
        {
            "id": "sidebar",
            "title": qsTr("侧栏与预览"),
            "subtitle": qsTr("导航树宽度与预览行为"),
            "rows": [
                { "prop": "sidebarWidth", "type": "spin", "min": 180, "max": 520, "step": 4,
                  "title": qsTr("侧栏宽度"),
                  "subtitle": qsTr("重启后恢复这个宽度。") },
                { "prop": "videoFrames", "type": "switch",
                  "title": qsTr("视频帧预览"),
                  "subtitle": qsTr("用 ffmpeg 抽一帧当缩略图；关掉后视频只显示图标。") },
                { "prop": "previewBackend", "type": "combo",
                  "options": ["native", "web"],
                  "labels": [qsTr("原生（默认）"), qsTr("WebView2（实验性）")],
                  "title": qsTr("预览后端（实验性）"),
                  "subtitle": qsTr("实验性：可能影响系统浏览器，遇到异常请保持原生。原生＝内置工具栈；WebView2＝内嵌浏览器渲染，失败会自动回退原生。") }
            ]
        },
        {
            "id": "files",
            "title": qsTr("文件操作"),
            "subtitle": qsTr("删除与确认"),
            "rows": [
                { "prop": "confirmTrash", "type": "switch",
                  "title": qsTr("删除到回收站时二次确认"),
                  "subtitle": qsTr("默认关闭：回收站可还原，多一次确认会打断操作。") },
                { "prop": "permanentDeleteConfirm", "type": "switch",
                  "title": qsTr("永久删除时二次确认"),
                  "subtitle": qsTr("Shift+Delete 绕不过回收站，建议保持开启。"),
                  "riskWhenOff": qsTr("永久删除不可撤销：关闭确认后，文件会被直接删除且无法从回收站恢复。") }
            ]
        },
        {
            "id": "search",
            "title": qsTr("搜索"),
            "subtitle": qsTr("结果规模"),
            "rows": [
                { "prop": "searchResultLimit", "type": "spin", "min": 50, "max": 2000, "step": 50,
                  "title": qsTr("搜索结果上限"),
                  "subtitle": qsTr("最多显示多少条结果，超过后需要缩小关键词。") }
            ]
        },
        {
            "id": "advanced",
            "title": qsTr("高级"),
            "subtitle": qsTr("数据目录、日志与诊断"),
            "rows": [
                { "prop": "logRetentionDays", "type": "spin", "min": 1, "max": 60, "step": 1,
                  "title": qsTr("日志保留天数"),
                  "subtitle": qsTr("超过天数的日志在启动时清理。") },
                { "prop": "crashHelper", "type": "switch",
                  "title": qsTr("崩溃看门狗"),
                  "subtitle": qsTr("程序异常退出时自动重新拉起并记录崩溃信息。") }
            ],
            "info": [
                { "name": "dataDir", "title": qsTr("数据目录"), "openable": true },
                { "name": "configFile", "title": qsTr("配置文件"), "openable": true },
                { "name": "appVersion", "title": qsTr("版本") },
                { "name": "devInstance", "title": qsTr("开发实例") }
            ]
        }
    ]

    readonly property var activePage: {
        for (let i = 0; i < window.pages.length; ++i) {
            if (window.pages[i].id === window.pageId) {
                return window.pages[i]
            }
        }
        return window.pages[0]
    }

    /// 只读展示项：直接读单例的常量属性。
    function infoValue(name) {
        switch (name) {
        case "dataDir": return SettingsStore.dataDir
        case "configFile": return SettingsStore.configFile
        case "appVersion": return SettingsStore.appVersion
        case "devInstance": return SettingsStore.devInstance
        }
        return "—"
    }

    /// 在资源管理器里打开文件或目录。
    function openInExplorer(path) {
        if (!path || path === "—") {
            return
        }
        Qt.openUrlExternally("file:///" + String(path).replace(/\\/g, "/"))
    }
    contentItem: Rectangle {
        radius: 14
        color: window.gpuBlur ? "#F21E1E20" : "#FF1E1E20"
        border.width: 1
        border.color: "#26FFFFFF"

        RowLayout {
            anchors.fill: parent
            spacing: 0

            /// 左：分类列表。宽度固定，不随窗口缩放抢内容区。
            Rectangle {
                Layout.fillHeight: true
                Layout.preferredWidth: 208
                color: "#12FFFFFF"
                radius: 14

                ColumnLayout {
                    anchors.fill: parent
                    anchors.topMargin: 22
                    anchors.bottomMargin: 18
                    spacing: 2

                    Label {
                        Layout.leftMargin: 20
                        Layout.bottomMargin: 10
                        text: qsTr("设置")
                        font.pixelSize: 17
                        font.weight: Font.DemiBold
                        color: "#F5F5F7"
                    }

                    Repeater {
                        model: window.pages

                        Item {
                            id: pageItem
                            required property var modelData
                            Layout.fillWidth: true
                            Layout.preferredHeight: 36

                            readonly property bool active: window.pageId === modelData.id

                            Rectangle {
                                anchors.fill: parent
                                anchors.leftMargin: 10
                                anchors.rightMargin: 10
                                radius: 5
                                color: pageItem.active ? "#2b3a4d"
                                                       : (pageMouse.containsMouse ? "#1AFFFFFF" : "transparent")

                                /// 选中位置的强调条：Explorer 设置里也是这一条，比整块换色更轻。
                                Rectangle {
                                    width: 3
                                    height: 16
                                    radius: 1.5
                                    x: 2
                                    anchors.verticalCenter: parent.verticalCenter
                                    color: "#4c9aff"
                                    visible: pageItem.active
                                }

                                Label {
                                    anchors.verticalCenter: parent.verticalCenter
                                    anchors.left: parent.left
                                    anchors.leftMargin: 16
                                    text: pageItem.modelData.title
                                    font.pixelSize: 12
                                    color: pageItem.active ? "#dbe8ff" : "#c8ccd0"
                                }
                            }

                            MouseArea {
                                id: pageMouse
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: window.pageId = pageItem.modelData.id
                            }
                        }
                    }

                    Item { Layout.fillHeight: true }

                    Label {
                        Layout.leftMargin: 20
                        Layout.rightMargin: 14
                        Layout.fillWidth: true
                        wrapMode: Text.WordWrap
                        text: qsTr("改动立即生效并写入配置文件")
                        font.pixelSize: 10
                        color: "#7f868c"
                    }
                }
            }

            /// 右：内容区。
            Item {
                Layout.fillWidth: true
                Layout.fillHeight: true

                ColumnLayout {
                    anchors.fill: parent
                    anchors.leftMargin: 28
                    anchors.rightMargin: 20
                    anchors.topMargin: 22
                    anchors.bottomMargin: 16
                    spacing: 0

                    Label {
                        text: window.activePage.title
                        font.pixelSize: 20
                        font.weight: Font.DemiBold
                        color: "#F5F5F7"
                    }
                    Label {
                        Layout.topMargin: 4
                        text: window.activePage.subtitle
                        font.pixelSize: 11
                        color: "#9aa0a6"
                    }
                    Item { Layout.preferredHeight: 14 }

                    ScrollView {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        clip: true
                        ScrollBar.horizontal.policy: ScrollBar.AlwaysOff

                        ColumnLayout {
                            width: parent.width
                            spacing: 10

                            /// 可编辑项：一项一张卡片，卡片里「标题 + 副标题」+ 右侧控件。
                            Repeater {
                                model: window.activePage.rows

                                Rectangle {
                                    id: settingCard
                                    required property var modelData
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: settingRow.implicitHeight + 20
                                    radius: window.cardRadius
                                    color: "#0AFFFFFF"
                                    border.width: 1
                                    border.color: "#1AFFFFFF"

                                    readonly property string prop: modelData.prop
                                    readonly property bool risky: modelData.riskWhenOff !== undefined
                                                                 && window.valueOf(modelData.prop) !== true

                                    RowLayout {
                                        id: settingRow
                                        anchors.left: parent.left
                                        anchors.right: parent.right
                                        anchors.verticalCenter: parent.verticalCenter
                                        anchors.leftMargin: 14
                                        anchors.rightMargin: 14
                                        spacing: 12

                                        ColumnLayout {
                                            Layout.fillWidth: true
                                            spacing: 2

                                            Label {
                                                Layout.fillWidth: true
                                                text: settingCard.modelData.title
                                                font.pixelSize: 12
                                                color: "#e6e6e6"
                                                elide: Text.ElideRight
                                            }
                                            Label {
                                                Layout.fillWidth: true
                                                visible: settingCard.modelData.subtitle !== undefined
                                                text: settingCard.modelData.subtitle === undefined
                                                      ? "" : settingCard.modelData.subtitle
                                                font.pixelSize: 11
                                                color: "#9aa0a6"
                                                wrapMode: Text.WordWrap
                                            }
                                            /// 风险提示：永久删除确认关掉时红字提醒，这一行不是装饰，
                                            /// 是"关掉之后后果不可逆"的唯一提示位。
                                            Label {
                                                Layout.fillWidth: true
                                                visible: settingCard.risky
                                                text: settingCard.modelData.riskWhenOff === undefined
                                                      ? "" : settingCard.modelData.riskWhenOff
                                                font.pixelSize: 11
                                                color: "#e5484d"
                                                wrapMode: Text.WordWrap
                                            }
                                        }

                                        /// 开关。用 Binding 而不是直接写 checked: 才能在用户改过之后
                                        /// 仍然跟着单例的 xxxChanged 刷新（直接绑定会被用户操作破掉）。
                                        Switch {
                                            id: switchControl
                                            visible: settingCard.modelData.type === "switch"
                                            Binding {
                                                target: switchControl
                                                property: "checked"
                                                value: window.valueOf(settingCard.prop) === true
                                                restoreMode: Binding.RestoreBindingOrValue
                                            }
                                            onToggled: window.setValue(settingCard.prop, checked)
                                        }

                                        /// 整数步进
                                        SpinBox {
                                            id: spinControl
                                            visible: settingCard.modelData.type === "spin"
                                            from: settingCard.modelData.type === "spin" ? settingCard.modelData.min : 0
                                            to: settingCard.modelData.type === "spin" ? settingCard.modelData.max : 0
                                            stepSize: settingCard.modelData.type === "spin" ? settingCard.modelData.step : 1
                                            editable: true
                                            Binding {
                                                target: spinControl
                                                property: "value"
                                                value: Number(window.valueOf(settingCard.prop))
                                                restoreMode: Binding.RestoreBindingOrValue
                                            }
                                            onValueModified: window.setValue(settingCard.prop, value)
                                        }

                                        /// 滑杆 + 当前值
                                        RowLayout {
                                            visible: settingCard.modelData.type === "slider"
                                            spacing: 8

                                            Slider {
                                                id: sliderControl
                                                Layout.preferredWidth: 168
                                                from: settingCard.modelData.type === "slider" ? settingCard.modelData.min : 0
                                                to: settingCard.modelData.type === "slider" ? settingCard.modelData.max : 1
                                                stepSize: settingCard.modelData.type === "slider" ? settingCard.modelData.step : 0.1
                                                Binding {
                                                    target: sliderControl
                                                    property: "value"
                                                    value: Number(window.valueOf(settingCard.prop))
                                                    restoreMode: Binding.RestoreBindingOrValue
                                                }
                                                onMoved: window.setValue(settingCard.prop, value)
                                            }
                                            Label {
                                                Layout.preferredWidth: 48
                                                horizontalAlignment: Text.AlignRight
                                                text: {
                                                    if (settingCard.modelData.type !== "slider") {
                                                        return ""
                                                    }
                                                    const decimals = settingCard.modelData.decimals === undefined
                                                                     ? 0 : settingCard.modelData.decimals
                                                    return Number(window.valueOf(settingCard.prop)).toFixed(decimals)
                                                }
                                                font.pixelSize: 11
                                                color: "#b8bdc2"
                                            }
                                        }

                                        /// 枚举
                                        ComboBox {
                                            id: comboControl
                                            visible: settingCard.modelData.type === "combo"
                                            Layout.preferredWidth: 140
                                            model: settingCard.modelData.type === "combo"
                                                   ? (settingCard.modelData.labels !== undefined
                                                      ? settingCard.modelData.labels
                                                      : settingCard.modelData.options)
                                                   : []
                                            Binding {
                                                target: comboControl
                                                property: "currentIndex"
                                                value: {
                                                    if (settingCard.modelData.type !== "combo") {
                                                        return -1
                                                    }
                                                    const options = settingCard.modelData.options
                                                    const index = options.indexOf(String(window.valueOf(settingCard.prop)))
                                                    return index < 0 ? 0 : index
                                                }
                                                restoreMode: Binding.RestoreBindingOrValue
                                            }
                                            onActivated: function (index) {
                                                if (settingCard.modelData.type === "combo") {
                                                    window.setValue(settingCard.prop,
                                                                    settingCard.modelData.options[index])
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            /// 高级页的只读信息
                            Repeater {
                                model: window.activePage.info === undefined ? [] : window.activePage.info

                                Rectangle {
                                    id: infoCard
                                    required property var modelData
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: 48
                                    radius: window.cardRadius
                                    color: "#0AFFFFFF"
                                    border.width: 1
                                    border.color: "#1AFFFFFF"

                                    RowLayout {
                                        anchors.fill: parent
                                        anchors.leftMargin: 14
                                        anchors.rightMargin: 14
                                        spacing: 12

                                        Label {
                                            Layout.preferredWidth: 120
                                            text: infoCard.modelData.title
                                            font.pixelSize: 12
                                            color: "#e6e6e6"
                                        }
                                        Label {
                                            Layout.fillWidth: true
                                            text: {
                                                const value = window.infoValue(infoCard.modelData.name)
                                                if (infoCard.modelData.name === "devInstance") {
                                                    return value === true ? qsTr("是（从构建目录启动）") : qsTr("否（安装版）")
                                                }
                                                return String(value)
                                            }
                                            font.pixelSize: 11
                                            color: "#b8bdc2"
                                            elide: Text.ElideMiddle
                                        }
                                        Button {
                                            text: qsTr("在资源管理器中打开")
                                            visible: infoCard.modelData.openable === true
                                            font.pixelSize: 11
                                            onClicked: window.openInExplorer(window.infoValue(infoCard.modelData.name))
                                        }
                                    }
                                }
                            }

                            Item { Layout.preferredHeight: 4 }
                        }
                    }

                    /// 底部：没有「保存」——每个控件改完就落盘，这里只留恢复默认与关闭。
                    RowLayout {
                        Layout.fillWidth: true
                        Layout.topMargin: 10
                        spacing: 10

                        Label {
                            text: qsTr("改动立即生效，无需保存")
                            font.pixelSize: 10
                            color: "#8a9096"
                        }
                        Item { Layout.fillWidth: true }
                        Button {
                            text: qsTr("恢复默认")
                            font.pixelSize: 11
                            onClicked: window.resetAll()
                        }
                        Button {
                            text: qsTr("关闭")
                            font.pixelSize: 11
                            onClicked: window.close()
                        }
                    }
                }
            }
        }
    }
}
