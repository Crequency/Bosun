import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Bosun

ApplicationWindow {
    id: root

    width: 1440
    height: 880
    /// 先不显示：启动时要读会话里的 x/y/宽高/最大化，**必须在窗口第一次显示前**摆好。
    /// 否则会先按默认位置闪一下；分层窗口（Mica）显示后再改几何还会留下重画残影。
    /// 真正的显示在 Component.onCompleted 末尾的 finishStartup() 里。
    visible: false
    title: "Bosun"

    // 必须铺满整窗：header/footer 有内边距，最外几像素若没有绘制，Mica 会从缝里透出浅色带；
    // 分层窗口按 alpha 命中，透明边缘还会让鼠标点穿（右边框拖不动）。
    background: Rectangle {
        anchors.fill: parent
        // Mica 模式下这一层必须完全透明：它会垫在所有面板下面，任何不透明都会和面板的
        // 半透明叠加（0.9 + 0.8×0.1 ≈ 0.98），Mica 就彻底看不见了。
        color: micaEnabled ? "transparent" : "#1b1b1b"
    }

    /// 默认自绘标题栏（frameless）：只有它会让 Qt 建分层窗口，Mica 才能透到客户区。
    /// --native-frame 保留原生标题栏作为对照与异常回退。
    // 注意：这里必须保留 Qt.Window——只写 FramelessWindowHint 会把窗口变成工具窗口，
    // 任务栏没有按钮、也抢不回前台，用户会以为程序没启动。
    flags: framelessWindow ? (Qt.Window | Qt.FramelessWindowHint) : Qt.Window

    /// Mica 开启时窗口必须真正透明（分层窗口）；关闭时用固定的深色底——此时窗口不透明，
    /// DWM 才会给最小化/最大化播原生过渡动画。
    color: micaEnabled ? "transparent" : "#1b1b1b"

    WindowChrome {
        id: titleChrome
    }

    /// 布局：一棵分栏树 + 每格的页签状态。默认单窗格、单页签。
    property var layoutTree: ({ "kind": "pane", "paneId": "p1" })
    property var paneStates: ({})
    property string activePaneId: "p1"
    property int nextPaneSerial: 2
    /// 布局结构变化的计数器：窗格数量变过之后，绑定在 canSplit* 上的求值靠它刷新。
    property int layoutVersion: 0
    /// 当前活动窗格（PaneHost）。由 activePaneId 解析出来，不要直接赋值。
    property var activePane: null
    /// paneId → PaneHost 的登记表，窗格销毁时自己摘除。
    property var paneHosts: ({})
    /// 工作区对象（PaneArea）：框选、分栏手指令都转给它。
    property var paneAreaRef: null
    /// 窗口是否真的处于激活态：由 titleChrome 从 WM_ACTIVATE/WM_NCACTIVATE 跟踪，
    /// 比 QWindow::active 可靠（子类化 WndProc 后 Qt 的 active 会滞后）。
    readonly property bool windowActive: titleChrome.windowActive
    /// 隐藏项是全局设置（settings.view.showHidden）：工具栏/设置窗口改它，所有窗格立即生效。
    property bool showHidden: SettingsStore.showHidden
    /// 右侧工具边栏：可见性、当前工具进会话；宽度以设置 settings.sidebar.width 为权威。
    property bool sidebarVisible: true
    /// 左侧导航栏宽度：会话内记忆，拖动后 400ms 防抖落盘。
    property int navWidth: 190
    /// 右侧工具边栏内容宽（= settings.sidebar.width 的当前生效值）。
    property int sidebarWidth: SettingsStore.sidebarWidth
    property string sidebarTool: "preview"
    /// 正在预览的那一项：由预览面板决定（图片查看器翻页会改它），反向下发给各窗格画
    /// gutter 小眼睛。它与选中集是两件事——翻页不改选择，所以这条回路必须独立于选择集。
    readonly property string previewingPath: sidebar.activePreviewPath
    /// 选择集条目（path/name/isDir）：多类型混选分区预览用。
    /// 只读模型内存（pathAt/nameAt/isDirAt），**不 stat**——1000 项混选时这是"秒开"的关键。
    readonly property var previewEntries: {
        const pane = root.activePane
        const model = pane ? pane.paneItem ? pane.paneItem.fileModel : null : null
        const selection = pane ? pane.selectionSnapshot() : ({})
        const out = []
        if (!model) {
            return out
        }
        for (let i = 0; i < model.count; ++i) {
            const path = model.pathAt(i)
            if (selection[path] === true) {
                out.push({ "path": path, "name": model.nameAt(i),
                           "isDir": model.isDirAt(i), "size": 0 })
            }
        }
        return out
    }

    /// 分区里点条目 = 选中该文件（同步主列表）；双击 = 系统默认程序打开。
    function selectPreviewPath(path) {
        const pane = root.activePane
        if (!pane || !path || path.length === 0) {
            return
        }
        const map = ({})
        map[path] = true
        pane.applySelection(map)
        if (pane.paneItem) {
            pane.paneItem.revealPath(path)
        }
    }

    function openPreviewPath(path) {
        if (!path || path.length === 0) {
            return
        }
        Qt.openUrlExternally("file:///" + path.replace(/\\/g, "/"))
    }

    /// Web 页面命中的白名单快捷键（find/selectAll/delete/rename/open/back/navBack/navForward）：
    /// 复用窗口级同一套逻辑，与 Shortcut 一一对应，避免两套实现漂移。
    function handlePreviewAccelerator(name) {
        if (name === "find") {
            searchField.forceActiveFocus()
            return
        }
        if (name === "selectAll") {
            if (root.activePane) {
                root.activePane.selectAllRows()
            }
            return
        }
        if (name === "delete") {
            root.deleteSelection()
            return
        }
        if (name === "rename") {
            root.beginRename()
            return
        }
        if (name === "open") {
            if (root.activePane && root.activePane.selectedIsDir()) {
                root.activePane.navigate(root.activePane.selectedPath())
            }
            return
        }
        if (name === "back") {
            if (root.activePane) {
                root.activePane.goUp()
            }
            return
        }
        if (name === "navBack") {
            if (root.activePane) {
                root.activePane.goBack()
            }
            return
        }
        if (name === "navForward") {
            if (root.activePane) {
                root.activePane.goForward()
            }
            return
        }
        console.warn("[preview] unknown web accelerator:", name)
    }

    /// 复制一个路径到系统剪贴板：QML 没有 Clipboard API，借隐藏 TextEdit 的 copy()。
    function copyPathToClipboard(path) {
        if (!path || String(path).length === 0) {
            return
        }
        clipboardHack.text = String(path)
        clipboardHack.selectAll()
        clipboardHack.copy()
        root.toast(qsTr("路径已复制"), true)
    }
    /// 首帧布局会把子项先摆到最小宽度再摆到 preferredWidth，期间 width 会跳变；
    /// 在那之前写回 sidebarWidth 会把"最小值"当成用户拖动结果，从此锁死在最窄。
    property bool sidebarWidthReady: false
    property string toastText: ""
    property bool toastOk: true
    property bool sessionReady: false

    SessionStore {
        id: session
    }

    DebugBridge {
        id: debugBridge
    }

    SearchIndex {
        id: fileIndex
        onStateChanged: if (searchPopup.visible && state === SearchIndex.Ready) root.refreshSearchResults()
    }

    /// --debug-pipe：把窗口与状态暴露给应用内调试接口（自动化验证用，不抢系统鼠标）。
    function startDebugBridge() {
        if (debugPipe.length === 0) {
            return
        }
        debugBridge.attach(root)
        // DEV ONLY：debug-pipe 的 clearRegion 命令 → 与"空白单击"同一个清空函数
        // （ThisPcView.clearRegionSelection），不是另一条旁路。
        debugBridge.setProbeHandler(function (action, key, raw) {
            // 此电脑页的框选/清空探针
            if (action === "band" || action === "clear") {
                const pane = root.activePane
                if (!pane || pane.locationUri !== "thispc:") {
                    return ({ "cleared": false })
                }
                return action === "band"
                       ? pane.thisPcBandProbe(String(key))
                       : pane.clearThisPcRegion(String(key))
            }
            // 设置窗口探针：打开 / 写一项 / 切分类（切分类只用于出图）
            if (action === "openSettings") {
                root.openSettings()
                return ({ "open": true })
            }
            // DEV ONLY：预览分组滚动（截图排查用）。借用 setSetting 通道一个保留 key，
            // 不新增 debug 命令（debug_bridge 不在本次写作用域）。
            if (action === "setSetting" && String(key) === "__previewScroll") {
                let where = raw
                if (typeof where === "string") {
                    try {
                        where = JSON.parse(where)
                    } catch (error) {
                        where = raw
                    }
                }
                return sidebar.previewScrollSectionsTo(String(where))
            }
            if (action === "setSetting") {
                // raw 已经是原生 JS 值（C++ 侧用 QJSValue::fromVariant 传过来的）；
                // 万一是字符串形态的 JSON，再兜一次解析。
                let value = raw
                if (typeof value === "string") {
                    // 探针把值序列化成 JSON 文本传过来，这里还原成原生 JS 值。
                    try {
                        value = JSON.parse(value)
                    } catch (error) {
                        value = raw
                    }
                }
                settingsWindow.setValue(String(key), value)
                return ({ "key": String(key), "value": value,
                          "now": String(settingsWindow.valueOf(String(key))) })
            }
            if (action === "sectionStep") {
                // DEV ONLY：与左右键同一条 stepSection()。
                sidebar.previewStepSection(String(key), Number(raw))
                return ({ "focus": sidebar.previewSectionFocus,
                          "sections": sidebar.previewSectionsTool })
            }
            if (action === "selectByExt") {
                // DEV ONLY：按扩展名批量选中（多类型混选预览验收用）。全部走模型内存 + 现有
                // applySelection，不改 FilePane 的选中逻辑。
                const pane = root.activePane
                const fileModel = pane && pane.paneItem ? pane.paneItem.fileModel : null
                if (!fileModel) {
                    return ({ "ok": false })
                }
                const wanted = String(key).toLowerCase().split(",")
                const map = ({})
                let matched = 0
                for (let i = 0; i < fileModel.count; ++i) {
                    const path = fileModel.pathAt(i)
                    const name = fileModel.nameAt(i)
                    const dot = name.lastIndexOf(".")
                    const extension = dot > 0 ? name.substring(dot + 1).toLowerCase() : ""
                    // "dir" 是目录专用记号：目录没有扩展名，只能按 isDir 判。
                    const wantsDir = wanted.indexOf("dir") >= 0 && fileModel.isDirAt(i) === true
                    if (wanted.indexOf(extension) >= 0 || wantsDir) {
                        map[path] = true
                        matched += 1
                    }
                }
                pane.applySelection(map)
                return ({ "matched": matched })
            }
            if (action === "addTab") {
                if (root.activePane) {
                    root.activePane.addTab(String(key))
                    return ({ "tabs": root.layoutSummary() })
                }
                return ({ "ok": false })
            }
            if (action === "viewMode") {
                if (root.activePane && root.activePane.paneItem) {
                    // 写 paneItem：PaneHost.viewMode 只是只读转发，写它不会生效。
                    root.activePane.paneItem.viewMode = String(key)
                    root.persistSession()
                    return ({ "viewMode": String(key) })
                }
                return ({ "ok": false })
            }
            // DEV ONLY：模拟页面 → 宿主回传（command / accelerator），与真实信号同一条函数。
            if (action === "webCommand") {
                let payload = raw
                if (typeof payload === "string") {
                    try {
                        payload = JSON.parse(payload)
                    } catch (error) {
                        payload = null
                    }
                }
                sidebar.previewWebCommand(String(key), payload)
                return ({ "ok": true, "count": sidebar.previewWebCommandCount })
            }
            if (action === "webAccelerator") {
                sidebar.previewWebAccelerator(String(key))
                return ({ "ok": true, "name": String(key) })
            }
            // DEV ONLY：框选合成探针——直接调 bandPress/bandMove/bandRelease（不注入鼠标事件）。
            // 能选中 = 事件层问题（MouseArea 没收到/被覆盖）；不能选 = bandPress 内部守卫问题。
            if (action === "bandSynthetic") {
                let spec = raw
                if (typeof spec === "string") {
                    try {
                        spec = JSON.parse(spec)
                    } catch (error) {
                        spec = null
                    }
                }
                const pane = root.activePane
                const area = root.paneAreaRef
                if (!pane || !pane.paneItem) {
                    return ({ "ok": false, "reason": "no-pane" })
                }
                const host = pane.paneItem
                if (!area) {
                    return ({ "ok": false, "reason": "paneAreaRef-null" })
                }
                if (!host.bandController) {
                    return ({ "ok": false, "reason": "bandController-null" })
                }
                const view = host.activeFileView()
                if (!view) {
                    return ({ "ok": false, "reason": "no-file-view" })
                }
                const from = spec && spec.from && spec.from.length >= 2 ? spec.from : [10, 10]
                const to = spec && spec.to && spec.to.length >= 2 ? spec.to : [300, 300]
                // 视口像素 → 工作区坐标（bandController 的本地坐标系）。
                const p0 = view.mapToItem(area, Number(from[0]), Number(from[1]))
                const p1 = view.mapToItem(area, Number(to[0]), Number(to[1]))
                const steps = 12
                host.bandActive = true
                host.bandController.bandPress(host.bandPaneId, p0.x, p0.y, false, false)
                for (let i = 1; i <= steps; ++i) {
                    const t = i / steps
                    host.bandController.bandMove(p0.x + (p1.x - p0.x) * t,
                                                 p0.y + (p1.y - p0.y) * t)
                }
                host.bandController.bandRelease(p1.x, p1.y, false)
                host.bandActive = false
                return ({ "ok": true,
                          "selectedCount": pane.selectedCount,
                          "selectedRows": pane.selectedRowsList(),
                          "accentBarRows": pane.accentBarRowsList(),
                          "bandController": true })
            }
            // 工具栈探针：改某段高度 / 切换展开 / 图片旋转镜像（与按钮同一条函数）。
            if (action === "toolResize") {
                return sidebar.previewToolResize(String(key), Number(raw))
            }
            if (action === "toolExpand") {
                return sidebar.previewToolExpand(String(key))
            }
            if (action === "imageTransform") {
                return sidebar.previewImageTransform(String(key), raw)
            }
            if (action === "settingsPage") {
                settingsWindow.pageId = String(key)
                return ({ "page": settingsWindow.pageId })
            }
            return ({ "ok": false })
        })
        // DEV ONLY：debug-pipe 的 zoom 命令 → 与 Ctrl+滚轮 / Ctrl+= / Ctrl+- 同一个
        // 缩放入口（activePane.zoomStep），返回缩放后的三字段供断言。
        // DEV ONLY：debug-pipe 的 split 命令 → 与 UI 分栏按钮同一条 splitPane()。
        debugBridge.setSplitHandler(function (direction, from) {
            const paneId = (from && from !== "active") ? String(from) : root.activePaneId
            const orientation = direction === "vertical" ? "column" : "row"
            if (!root.splitPane(paneId, orientation)) {
                return ({ "ok": false })
            }
            return ({ "ok": true, "activePaneId": root.activePaneId, "panes": root.paneDetails() })
        })
        // DEV ONLY：debug-pipe 的 navigate 命令 → 与地址栏同一个 activePane.navigate()。
        debugBridge.setNavigateHandler(function (target) {
            if (!root.activePane) {
                return ({ "ok": false })
            }
            root.activePane.navigate(String(target))
            return ({ "ok": true, "activePaneId": root.activePaneId, "panes": root.paneDetails() })
        })
        // DEV ONLY：删除确认探针（trash|permanent）。只走到"是否需要确认"与确认框本身，
        // 不执行真正的删除（避免静默验证误删夹具）；确认后的执行仍走 UI 按钮同一条函数。
        // DEV ONLY：滚轮探针 → 当前文件视图的 SmoothScrollBar.devWheelOnce()，
        // 用来断言 scroll.smooth=false 时一次滚轮直接到位（animated=false）。
        debugBridge.setScrollHandler(function (angle) {
            const pane = root.activePane
            if (!pane || !pane.paneItem) {
                return ({ "ok": false })
            }
            return pane.paneItem.devScrollOnce(Number(angle))
        })
        // DEV ONLY：搜索探针 → 与搜索框同一条 refreshSearchResults()；返回结果数与上限。
        debugBridge.setSearchHandler(function (text) {
            searchField.text = String(text)
            root.refreshSearchResults()
            return ({ "text": searchField.text,
                      "results": root.searchResults.length,
                      "limit": SettingsStore.searchResultLimit })
        })
        // DEV ONLY：选中探针（select 命令）→ 与单击同一套 selectOnly()，用于给删除确认
        // 探针准备一个确定的选中项（reload 后选择会被清，不能假设自动选中还在）。
        debugBridge.setSelectHandler(function (index) {
            const pane = root.activePane
            if (!pane || !pane.paneItem) {
                return ({ "ok": false })
            }
            pane.paneItem.selectOnly(Number(index))
            return ({ "selectedCount": pane.selectedCount, "selected": pane.selectedPaths() })
        })
        // DEV ONLY：框选探针（bandSelect 命令）。按行号选中前 count 行，与鼠标框选
        // 得到的选中集等价；返回 selectedRows / accentBarRows / currentIndex 供断言。
        debugBridge.setBandSelectHandler(function (count, dy) {
            const pane = root.activePane
            if (!pane || !pane.paneItem) {
                return ({ "ok": false })
            }
            // 带 dy 的是 bandDragProbe（拖动 30 步的耗时统计），不带的仍是 bandSelect。
            if (dy !== undefined) {
                return pane.paneItem.bandDragProbe(Number(count), Number(dy))
            }
            return pane.paneItem.bandSelectRows(Number(count))
        })
        debugBridge.setDeleteHandler(function (mode) {
            // try/catch 是防御：QJSValue.call 抛异常时 C++ 拿到的结果是 undefined，
            // 探针会静默变成空对象；把异常原文带回给调用方，排查时不用猜。
            try {
                const paths = root.activePane ? root.activePane.selectedPaths() : []
                if (mode === "trash") {
                    if (!SettingsStore.confirmTrash) {
                        return ({ "needsConfirm": false, "count": paths.length })
                    }
                    root.deleteSelection()
                    return ({ "needsConfirm": true, "trashVisible": trashConfirm.visible,
                              "count": paths.length })
                }
                if (!SettingsStore.permanentDeleteConfirm) {
                    return ({ "needsConfirm": false, "count": paths.length })
                }
                root.permanentDeleteSelection()
                return ({ "needsConfirm": true, "deleteVisible": deleteConfirm.visible,
                          "count": paths.length })
            } catch (error) {
                return ({ "error": String(error) })
            }
        })
        debugBridge.setZoomHandler(function (delta) {
            const pane = root.activePane
            // PaneHost.paneItem 是布局层暴露 FilePane 的既有通道；缩放状态与函数都在 FilePane 上。
            const zoom = pane ? pane.paneItem : null
            if (!zoom) {
                return ({ "ok": false })
            }
            zoom.zoomStep(Number(delta))
            return ({
                "zoomLevel": zoom.zoomLevel,
                "viewModeText": zoom.viewModeText,
                "gridCell": zoom.gridCell,
                "path": zoom.currentPath
            })
        })
        debugBridge.setStateProvider(function () {
            const pane = root.activePane
            const paneFile = pane && pane.paneItem ? pane.paneItem : null
            const paneModel = paneFile ? paneFile.fileModel : null
            return {
                "path": pane ? pane.currentPath : "",
                "location": pane ? pane.locationUri : "",
                "entryCount": pane ? pane.entryCount : 0,
                // 10 万项目录的验收指标（W6）：模型行数 / 实际实例化的委托数 / 首帧 / 全量 / 排序。
                // visibleDelegateCount 与 modelCount 无关，10 万行时应停在几十个。
                "modelCount": paneModel ? paneModel.count : 0,
                "visibleDelegateCount": paneFile ? paneFile.visibleDelegateCount : 0,
                "firstBatchMs": paneModel ? paneModel.firstBatchMs : -1,
                "loadMs": paneModel ? paneModel.loadMs : -1,
                "sortMs": paneModel ? paneModel.sortMs : -1,
                // DEV ONLY：框选 1000 行的耗时（走框选松开时同一条几何→选择集路径，量完恢复选择）。
                "bandSelect1000Ms": (paneFile && paneModel && paneModel.count >= 1000)
                                        ? paneFile.probeBandSelectRows(1000) : -1,
                "groupCount": pane ? pane.thisPcGroupCount : 0,
                // 此电脑页的容量条几何（条宽/填充/比例）与文件夹图标 URL：验收断言用，
                // 数据直接来自委托实际绘制的值，不是另算一遍。
                "driveBars": pane ? pane.thisPcDriveBars : [],
                "folderIcons": pane ? pane.thisPcFolderIcons : [],
                // 此电脑页的上下双分栏：两块矩形、框选状态（验收断言用）。
                "thisPcSplit": pane ? pane.thisPcSplitRect : ({}),
                "thisPcBandActive": pane ? pane.thisPcBandActive : false,
                // DEV ONLY：在 state 里跑一次真实框选（与鼠标同一条路径）。放在选中数之前，
                // 同一个 state 里就能读到"框完之后的选中集"，不必连查两次。
                "bandProbe": pane && pane.locationUri === "thispc:" ? pane.thisPcLastBandProbe : ({}),
                "thisPcSelected": pane ? pane.thisPcSelected : 0,
                // 两个分栏各自的选中数：空白单击只清一区，靠这两个数分辨清对了还是清多了。
                "thisPcTopSelected": pane ? pane.thisPcTopSelected : 0,
                "thisPcBottomSelected": pane ? pane.thisPcBottomSelected : 0,
                "viewMode": pane ? pane.viewMode : "",
                // 视图缩放：档位 / 视图语义（grid|list|twoColumn|tiles）/ 单元宽×高。
                "zoomLevel": pane && pane.paneItem ? pane.paneItem.zoomLevel : 0,
                "viewModeText": pane && pane.paneItem ? pane.paneItem.viewModeText : "",
                "gridCell": pane && pane.paneItem ? pane.paneItem.gridCell : "",
                // 滚轮速度自适应：当前参数 + DEV ONLY 的慢/快节奏探针。
                // 本轮禁止模拟滚轮输入，慢滚/快滚的参数差异只能靠这里的函数级探针断言。
                // PaneHost 暂时没有转发这个 DEV 探针；兼容两种暴露方式，别让 state 因缺一个
                // 调试字段整体抛错（QJSValue.call 抛错会返回 undefined，整个 state 就空了）。
                "scroll": pane
                          ? (typeof pane.scrollDebugSnapshot === "function"
                             ? pane.scrollDebugSnapshot()
                             : (pane.paneItem && typeof pane.paneItem.scrollDebugSnapshot === "function"
                                ? pane.paneItem.scrollDebugSnapshot() : ({})))
                          : ({}),
                "selectedCount": pane ? pane.selectedCount : 0,
                "selected": pane ? pane.selectedPaths() : [],
                // 选中态断言：当前行（无选中时必须 -1）、选中行号、以及"会画竖条的行号"。
                // accentBarRows 必须 ⊆ selectedRows——竖条只表达选中，不表达 currentIndex。
                "currentIndex": pane ? pane.currentRowIndex : -1,
                "selectedRows": pane ? pane.selectedRowsList() : [],
                "accentBarRows": pane ? pane.accentBarRowsList() : [],
                "search": searchField.text,
                "searchResults": root.searchResults.length,
                "showHidden": root.showHidden,
                // FilePane 实际生效的隐藏项开关（root → PaneHost → FilePane 链路的中间值，
                // 设置不生效时用它区分"设置没传下去"还是"模型没重载"）。
                "paneShowHidden": pane && pane.paneItem ? pane.paneItem.showHidden : false,
                "previewPath": sidebar.activePreviewPath,
                "previewingPath": root.previewingPath,
                "previewCount": sidebar.previewPaths.length,
                // 多类型混选的分区与汇总（验收断言用）。
                "previewSections": sidebar.previewSections,
                "previewSummary": sidebar.previewSummary,
                "previewSectionsMode": sidebar.previewSectionsMode,
                // 图片组缩略图：Image.status（0 Null/1 Ready/2 Loading/3 Error）与前 3 条 URL。
                "previewThumbStatus": sidebar.previewThumbStatus,
                "previewThumbUrls": sidebar.previewThumbUrls,
                // 分组模式（每组一个完整预览工具）：当前项/聚焦组/原生宿主状态。
                "previewSectionsTool": sidebar.previewSectionsTool,
                "previewSectionFocus": sidebar.previewSectionFocus,
                "previewPdfHostStatus": sidebar.previewPdfHostStatus,
                "previewPdfHostStatusText": sidebar.previewPdfHostStatusText,
                // 单文件原生预览（PDF/Office）状态：active=true 才是真的渲染出来了。
                "previewNativeActive": sidebar.previewNativeActive,
                "previewNativeFailed": sidebar.previewNativeFailed,
                "previewNativeStatus": sidebar.previewNativeStatus,
                // 工具栈：每段 {kind,height,expanded}、展开态、图片旋转/镜像（验收断言用）。
                "previewTools": sidebar.previewTools,
                "previewExpandedKind": sidebar.previewExpandedKind,
                "previewImageRotation": sidebar.previewImageRotation,
                "previewImageFlipH": sidebar.previewImageFlipH,
                "previewImageFlipV": sidebar.previewImageFlipV,
                // 预览后端：web（WebView2）/ native；web 状态与命令计数用于断言。
                "previewBackend": SettingsStore.previewBackend,
                "previewWebFallback": sidebar.previewWebFallback,
                "previewWebState": sidebar.previewWebState,
                "previewWebBounds": sidebar.previewWebBounds,
                "previewWebCommandCount": sidebar.previewWebCommandCount,
                // PDF 工具：位图渲染状态 + 页数（PDF 已从原生子窗口改成 image://pdfpage）。
                "previewPdfRenderStatus": sidebar.previewPdfRenderStatus,
                "previewPdfRenderError": sidebar.previewPdfRenderError,
                "previewPdfPageCount": sidebar.previewPdfPageCount,
                // 框选链路诊断：bandController 是否接上（null 时鼠标框选会完全无作用）。
                "bandControllerReady": pane && pane.paneItem ? pane.paneItem.bandController !== null : false,
                // 框选事件链诊断：MouseArea 的 onPressed 有没有跑（bandActive）、
                // FilePane 手里的 bandController 与当前 PaneArea 是否同一个实例。
                "bandActive": pane && pane.paneItem ? pane.paneItem.bandActive : false,
                "bandRowDragMode": pane && pane.paneItem ? pane.paneItem.rowDragMode : false,
                "bandControllerSame": pane && pane.paneItem
                                      ? pane.paneItem.bandController === root.paneAreaRef : false,
                "bandMoved": root.paneAreaRef ? root.paneAreaRef.bandMoved : false,
                "bandOriginY": root.paneAreaRef ? root.paneAreaRef.bandOriginY : 0,
                "bandLastY": root.paneAreaRef ? root.paneAreaRef.bandLastY : 0,
                "bandRect": root.paneAreaRef
                            ? [root.paneAreaRef.bandRect.x, root.paneAreaRef.bandRect.y,
                               root.paneAreaRef.bandRect.width, root.paneAreaRef.bandRect.height]
                            : [],
                "bandDebug": root.paneAreaRef ? root.paneAreaRef.lastBandDebug : ({}),
                "sidebarVisible": root.sidebarVisible,
                "sidebarWidth": root.sidebarWidth,
                "sidebarGeometry": [sidebar.x, sidebar.width],
                // 导航树：静默验证用行文本判断「此电脑是否展开到磁盘级」，不模拟点击。
                "navTree": navSidebar.navTreeSnapshot(),
                "activePaneIsLeft": root.activePaneId === "p1",
                "activePaneId": root.activePaneId,
                "paneCount": root.paneCount(),
                "paneIds": root.paneIds(),
                "tree": root.layoutTree,
                "paneRects": root.paneRects(),
                // 每个窗格的位置/条目数/地址栏文本：分栏 bug 的断言依据。
                "paneDetails": root.paneDetails(),
                // paneStates 的原始结构（含 tabs/locationUri/path）：会话恢复字段的断言依据。
                "paneStates": root.paneStates,
                // 静态验收用：窗口里是否有任何 ToolTip 浮层正显示着。要求恒为 false。
                "tooltipVisible": root.anyTooltipVisible(),

                "aboutVisible": aboutDialog.visible,
                // 设置窗口：是否打开 + 关键项当前值（验收断言用）。
                // 标题栏三段布局的几何：验收要断言"齿轮不与搜索框/窗口按钮相交且间隔 ≥8"。
                "windowSize": [root.width, root.height],
                // 窗口几何与两侧栏宽度：窗口/侧栏持久化的验收断言用。
                "windowGeometry": ({ "x": root.x, "y": root.y,
                                     "width": root.width, "height": root.height,
                                     "maximized": root.visibility === Window.Maximized }),
                "navWidth": root.navWidth,
                "toolWidth": root.sidebarWidth,
                "layoutSummary": root.layoutSummary(),
                "searchFieldRect": root.rectOf(searchField),
                "settingsButtonRect": root.rectOf(settingsButton),
                "captionButtonsRect": root.rectOf(captionRow),
                "settingsOpen": settingsWindow.visible,
                "settingsPage": settingsWindow.pageId,
                // 设置值直接取存储快照：和设置窗口里显示的是同一份数据。
                "settings": SettingsStore.snapshot(),
                // 删除确认框的可见状态与待删项数：静默验证时用它断言"确认框真的弹了"，
                // 不用模拟点击。
                "deleteConfirmVisible": deleteConfirm.visible,
                "deleteConfirmCount": deleteConfirm.itemCount,
                "deleteConfirmNames": deleteConfirm.sampleNames(),
                // 默认焦点必须在「取消」上：安全要求，用 state 断言而不是靠肉眼。
                "deleteConfirmFocus": deleteConfirm.focusedButton,
                "deleteConfirmFocusReady": deleteConfirm.focusReady,
                // 回收站二次确认（settings.files.confirmTrash=true 时才可能可见）。
                "trashConfirmVisible": trashConfirm.visible,
                "trashConfirmCount": trashConfirm.itemCount,
                // 搜索上限与视频帧开关：设置生效的直接读出。
                "searchLimit": SettingsStore.searchResultLimit,
                "previewVideoFrames": SettingsStore.videoFrames,
                // 删除结果（成功/失败汇总）落在 toast 上，state 里带一份才能静默断言。
                "toast": root.toastText,
                "toastOk": root.toastOk
            }
        })
        debugBridge.start(debugPipe)
    }

    /// --demo-delete-confirm：启动时把永久删除确认框打开（只展示示例条目，不删任何东西），
    /// 配合 --debug-pipe 的 state/shot 做版式断言——本轮不允许模拟输入，这是唯一能静默
    /// 看到这个对话框的办法。
    function openDemoDeleteConfirm() {
        const names = ["报表-2026-Q3.xlsx", "设计稿-v12.fig", "旧备份.zip", "客户资料",
                       "临时.log", "截图-1.png", "笔记.md"]
        const paths = []
        for (let i = 0; i < names.length; ++i) {
            paths.push("D:\\Temp\\Bosun-Test\\" + names[i])
        }
        deleteConfirm.targetPaths = paths
        deleteConfirm.open()
    }

    Connections {
        target: root
        function onSessionReadyChanged() {
            if (root.sessionReady && typeof demoDeleteConfirm !== "undefined" && demoDeleteConfirm) {
                Qt.callLater(root.openDemoDeleteConfirm)
            }
        }
    }

    Component.onCompleted: {
        root.startDebugBridge()
        // 启动时清一遍浮层：ToolTip 是窗口级单例，首帧指针位置容易被误判成 hover，
        // 于是"鼠标没过去却浮着一张提示"会一直挂着。等首帧布局稳定后再扫一次。
        Qt.callLater(root.dismissTooltips)
        startupTooltipGuard.start()
        // 搜索完全依赖 Everything：启动时探一次，弹窗状态（版本 + 条目数 / 不可用提示）
        // 在第一帧就是准的，用户敲第一个字之前就知道能不能用。
        fileIndex.build()
        // --path 用于自动化测试：固定到临时目录，且不读也不写用户会话。
        if (bootPath.length > 0) {
            // --path 只用于自动化：单窗格，初始目录直接由 PaneHost 取 defaultPath()。
            // 虚拟位置（thispc: 等）没有文件系统根，不要把 URI 塞给搜索根。
            if (bootPath.indexOf(":") === 4 || bootPath.indexOf("fs:") === 0) {
                // "thispc" / "recycle" / "search" 这类 scheme 不是根目录
            } else {
                fileIndex.setRoots([bootPath])
            }
            root.sessionReady = true
            root.applyDemoSearch()
            // --path 模式也要显示窗口（几何不恢复，用默认值）。
            root.finishStartup()
            return
        }
        const saved = session.load()
        root.restoreLayout(saved)
        // showHidden 与侧栏宽度以 settings.json 为唯一权威：旧会话里的这两个字段不再生效
        // （升级说明见 docs/dev-notes.md）。可见性与当前工具仍属于窗口会话。
        if (saved.sidebar) {
            if (saved.sidebar.visible !== undefined) {
                root.sidebarVisible = saved.sidebar.visible
            }
            if (saved.sidebar.tool !== undefined) {
                root.sidebarTool = saved.sidebar.tool
            }
        }
        // 两个侧栏宽度：会话里存的是"上次窗口里实际多宽"，比 settings 的偏好值更贴近现状。
        if (saved.sidebars) {
            const nav = Number(saved.sidebars.nav)
            if (isFinite(nav) && nav >= 150 && nav <= 320) {
                root.navWidth = nav
            }
            const tool = Number(saved.sidebars.tool)
            if (isFinite(tool) && tool >= 160 && tool <= 720) {
                root.sidebarWidth = tool
            }
        }
        root.restoreWindowState(saved)
        root.sessionReady = true
        root.persistSession()
        root.applyDemoSearch()
        root.finishStartup()
    }

    /// 恢复窗口几何：x/y/宽高来自会话，**离屏保护**后应用；最大化交给 showMaximized。
    ///
    /// 为什么不在 restoreLayout 里做：窗口几何与面板布局是两件事，一个失败不该拖累另一个；
    /// 而且这里要用到"当前有哪些屏幕"，必须在窗口对象已经存在之后才可靠。
    function restoreWindowState(saved) {
        if (!saved || !saved.window) {
            return
        }
        const win = saved.window
        const width = Number(win.width)
        const height = Number(win.height)
        const x = Number(win.x)
        const y = Number(win.y)
        if (!isFinite(width) || !isFinite(height) || !isFinite(x) || !isFinite(y)) {
            return
        }
        const rect = root.clampWindowRect({ "x": x, "y": y, "width": width, "height": height })
        root.x = rect.x
        root.y = rect.y
        root.width = rect.width
        root.height = rect.height
        root.pendingMaximized = win.maximized === true
    }

    /// 待恢复的最大化状态：等窗口真正显示时再 showMaximized（先 show 再最大化会有一次闪烁）。
    property bool pendingMaximized: false

    /// 最近一次"窗口态"几何。
    /// 最大化时 root.width/root.height 是最大化后的尺寸，如果直接存进会话，
    /// 下次从最大化还原出来的窗口会是全屏大小。所以落盘用这份窗口态快照。
    property var lastWindowedGeometry: null

    /// 当前屏幕的可用区：用 Screen 附加属性读一次缓存下来。
    /// 不能在函数里写 root.screen.availableGeometry——QWindow::screen 暴露到 QML 是 undefined，
    /// 附加属性 Screen 才是可靠入口。
    readonly property rect screenAvailableRect: Screen.availableGeometry

    /// 当前所有屏幕的矩形（逻辑像素）。
    ///
    /// 注意属性名：Qt.application.screens 里的元素是 QQuickScreenInfo，它只有 width/height/
    /// virtualX/virtualY；availableGeometry 只在 Screen 附加属性上才有（写错就是 undefined 崩在 .x）。
    function screenRects() {
        const out = []
        const screens = Qt.application.screens
        for (let i = 0; i < screens.length; ++i) {
            const item = screens[i]
            const width = item.width !== undefined ? item.width : 0
            const height = item.height !== undefined ? item.height : 0
            if (!(width > 0) || !(height > 0)) {
                continue
            }
            out.push({
                "x": item.virtualX !== undefined ? item.virtualX : 0,
                "y": item.virtualY !== undefined ? item.virtualY : 0,
                "width": width,
                "height": height
            })
        }
        if (out.length === 0) {
            const fallback = root.screenAvailableRect
            out.push({ "x": fallback.x, "y": fallback.y,
                       "width": fallback.width, "height": fallback.height })
        }
        return out
    }

    /// 离屏保护：窗口矩形与任何屏幕可用区都不相交时（外接屏拔掉了），退回主屏居中；
    /// 尺寸夹到 900×600 ~ 屏幕可用区之间。
    function clampWindowRect(rect) {
        const screens = root.screenRects()
        const minWidth = 900
        const minHeight = 600
        if (screens.length === 0) {
            return ({ "x": rect.x, "y": rect.y,
                      "width": Math.max(minWidth, rect.width),
                      "height": Math.max(minHeight, rect.height) })
        }
        // 落点优先用窗口当前屏幕的**可用区**（要减掉任务栏），拿不到就退回第一个屏幕的整块矩形。
        const available = root.screenAvailableRect
        const home = available.width > 0
                     ? { "x": available.x, "y": available.y,
                         "width": available.width, "height": available.height }
                     : screens[0]

        let target = rect
        let visible = false
        for (let i = 0; i < screens.length; ++i) {
            const screen = screens[i]
            const overlapWidth = Math.min(rect.x + rect.width, screen.x + screen.width)
                                 - Math.max(rect.x, screen.x)
            const overlapHeight = Math.min(rect.y + rect.height, screen.y + screen.height)
                                  - Math.max(rect.y, screen.y)
            if (overlapWidth > 32 && overlapHeight > 32) {
                visible = true
                break
            }
        }
        if (!visible) {
            // 完全离屏：回到主屏居中，尺寸也按主屏夹一遍。
            const width = Math.max(minWidth, Math.min(rect.width, home.width))
            const height = Math.max(minHeight, Math.min(rect.height, home.height))
            target = ({ "x": home.x + Math.round((home.width - width) / 2),
                        "y": home.y + Math.round((home.height - height) / 2),
                        "width": width, "height": height })
        }
        const width = Math.max(minWidth, target.width)
        const height = Math.max(minHeight, target.height)
        return ({ "x": target.x, "y": target.y, "width": width, "height": height })
    }

    /// 窗口第一次显示：先摆几何，最大化状态用 showMaximized（而不是 show 之后再最大化）。
    function finishStartup() {
        if (root.visible) {
            return
        }
        if (root.pendingMaximized) {
            root.showMaximized()
        } else {
            root.show()
        }
    }

    // 会话恢复是在首帧之后才把宽高改成上次保存的值，DWM 不会跟着补画窗口框架，
    // 最外一圈会停在旧色（用户看到的"灰圈"），要等下一次拖拽 resize 才消失。
    // 这里等尺寸生效后让系统重取一帧：只刷帧、不改几何，启动流程不受影响。
    Timer {
        interval: 260
        running: root.sessionReady
        repeat: false
        onTriggered: titleChrome.requestRepaint()
    }

    Timer {
        interval: 700
        running: root.sessionReady
        repeat: false
        onTriggered: root.sidebarWidthReady = true
    }

    /// 分层窗口（Mica）下子项移动/缩放后，Qt 不一定把腾空的那块区域重画掉，
    /// 会留下上一帧的面板残影（表现为一块颜色不同的矩形，且不随布局移动）。
    /// 让窗口重取一帧即可；合并成一次调度，拖动分栏时不会反复触发。
    function requestRepaint() {
        repaintDebounce.restart()
    }

    Timer {
        id: repaintDebounce
        interval: 80
        onTriggered: titleChrome.requestRepaint()
    }

    // 关闭过渡：自绘窗口上系统不给播关闭动画（Qt 直接销毁窗口），这里先淡出 130ms 再真正关闭。
    // 用窗口自身的 opacity（分层窗口上走 SetLayeredWindowAttributes，效果就是整窗淡出）；
    // 第二次 close() 时 closingFadeDone 已经是 true，直接放行。
    property bool closingFadeDone: false
    onClosing: function (close) {
        root.persistSession()
        if (root.closingFadeDone) {
            return
        }
        close.accepted = false
        closingFade.start()
    }

    NumberAnimation {
        id: closingFade
        target: root
        property: "opacity"
        to: 0
        duration: 130
        easing.type: Easing.InQuad
        onFinished: {
            root.closingFadeDone = true
            root.close()
        }
    }

    Timer {
        interval: 20000
        running: true
        repeat: true
        onTriggered: root.persistSession()
    }

    /// 窗口移动/缩放的落盘防抖：拖动过程中每帧写一次 QSaveFile 会打满磁盘，
    /// 停手 500ms 后才写一次。最大化/还原是离散动作，见下面的 onVisibilityChanged。
    Timer {
        id: windowGeometryPersist
        interval: 500
        repeat: false
        onTriggered: root.persistSession()
    }

    onXChanged: {
        root.rememberWindowedGeometry()
        if (root.sessionReady) {
            windowGeometryPersist.restart()
        }
    }
    onYChanged: {
        root.rememberWindowedGeometry()
        if (root.sessionReady) {
            windowGeometryPersist.restart()
        }
    }
    onWidthChanged: {
        root.rememberWindowedGeometry()
        if (root.sessionReady) {
            windowGeometryPersist.restart()
        }
    }
    onHeightChanged: {
        root.rememberWindowedGeometry()
        if (root.sessionReady) {
            windowGeometryPersist.restart()
        }
    }

    /// 只在窗口态记录几何；最大化/最小化的尺寸不进快照。
    /// 窗口还没显示时也跳过：启动恢复那一串赋值会把中间值记进来。
    function rememberWindowedGeometry() {
        if (!root.visible || root.visibility !== Window.Windowed) {
            return
        }
        root.lastWindowedGeometry = ({ "x": root.x, "y": root.y,
                                       "width": root.width, "height": root.height })
    }
    /// 最大化/还原没有"拖动过程"，立即落盘；最小化不算几何变化，跳过。
    onVisibilityChanged: {
        if (!root.sessionReady) {
            return
        }
        if (root.visibility === Window.Maximized) {
            root.persistSession()
            return
        }
        if (root.visibility === Window.Windowed) {
            // 从最大化还原：我们是"先摆窗口态尺寸、再 showMaximized"，Qt 记的 normalGeometry
            // 会变成最大化后的边界，还原出来就是全屏大小。用自己记的窗口态几何纠回来。
            const geometry = root.lastWindowedGeometry
            if (geometry !== null) {
                root.x = geometry.x
                root.y = geometry.y
                root.width = geometry.width
                root.height = geometry.height
            }
            root.persistSession()
        }
    }

    function persistSession() {
        if (!root.sessionReady || bootPath.length > 0) {
            return
        }
        root.captureLayout()
        session.save({
            "layout": {
                "tree": root.layoutTree,
                "panes": root.paneStates,
                "activePaneId": root.activePaneId,
                "nextSerial": root.nextPaneSerial
            },
            /// 窗口几何：x/y 是窗口自身坐标（多屏下是虚拟桌面坐标，可能为负）。
            /// 宽高优先用"窗口态"快照：最大化时存全屏尺寸，还原后窗口会变全屏大小。
            "window": {
                "x": root.lastWindowedGeometry !== null ? root.lastWindowedGeometry.x : root.x,
                "y": root.lastWindowedGeometry !== null ? root.lastWindowedGeometry.y : root.y,
                "width": root.lastWindowedGeometry !== null ? root.lastWindowedGeometry.width : root.width,
                "height": root.lastWindowedGeometry !== null ? root.lastWindowedGeometry.height : root.height,
                "maximized": root.visibility === Window.Maximized
            },
            /// 两个侧栏各自的宽度：左导航 / 右工具面板。
            "sidebars": {
                "nav": root.navWidth,
                "tool": root.sidebarWidth
            },
            /// 旧字段保留一份：旧版本读回时不会丢宽高（新代码只读 window/sidebars）。
            "width": root.width,
            "height": root.height,
            "sidebar": {
                "visible": root.sidebarVisible,
                "tool": root.sidebarTool
            }
        })
    }

    onActivePaneChanged: {
        if (activePane) {
            activePane.paneItem.forceActiveFocus()
        }
    }

    function focusPane(p) {
        if (!p || !p.paneId) {
            return
        }
        root.activatePane(p.paneId)
    }

    // ---- 布局：分栏树的增删改查 -------------------------------------------

    /// 窗格的默认起始位置（--path 测试实例用它；会话恢复不走这里）。
    /// 返回值可能是 fs 路径（"D:\Projects"）也可能是 Location URI（"thispc:"），
    /// 取决于启动参数——**调用方需要 URI 时必须先过 locationUriOf()**，不要直接写进
    /// paneStates/tabs 的 location 字段。
    function defaultPath() {
        return bootPath.length > 0 ? bootPath : "D:\\Projects"
    }

    /// 位置字符串 → Location URI。只做 scheme 归一（路径是否存在由数据层判），
    /// 分栏新建、paneStates、tabs 等"会被恢复"的位置一律用 URI 形式。
    function locationUriOf(target) {
        if (!target || target.length === 0) {
            return ""
        }
        if (/^(fs|thispc|recycle|search):/i.test(target)) {
            return target
        }
        return "fs:" + String(target).replace(/\\/g, "/")
    }

    /// defaultPath() 的 URI 形式：启动参数可能是 URI，也可能是裸 fs 路径。
    function defaultLocationUri() {
        return root.locationUriOf(root.defaultPath())
    }

    function paneIdsOf(node) {
        if (!node) {
            return []
        }
        if (node.kind === "pane") {
            return [node.paneId]
        }
        return root.paneIdsOf(node.first).concat(root.paneIdsOf(node.second))
    }

    function paneIds() { return root.paneIdsOf(root.layoutTree) }
    function paneCount() { return root.paneIds().length }
    function canAddPane() { return root.paneCount() < 4 }

    function paneStateFor(id) { return root.paneStates[id] }

    /// 每个窗格的位置/条目数/地址栏文本：静默断言分栏位置是否正确。
    /// path 人类可读（虚拟位置是 displayName）、locationUri 是权威位置、addressText 是
    /// 地址栏真正显示的字符串（绝不含 fs: 前缀）。
    function paneDetails() {
        const out = ({})
        const ids = root.paneIds()
        for (let i = 0; i < ids.length; ++i) {
            const host = root.paneHosts[ids[i]]
            if (!host) {
                continue
            }
            out[ids[i]] = ({
                "path": host.paneItem.currentPath,
                "locationUri": host.locationUri,
                "entryCount": host.entryCount,
                "addressText": host.addressText,
                // 视图恢复的直接断言依据：会话里的 viewMode + 档位（双栏靠档位区分）。
                "viewMode": host.viewMode,
                "zoomLevel": host.paneItem ? host.paneItem.fileZoomLevel : -1,
                // 每个窗格各自的选中态：分栏后两个窗格互不污染。
                "selectedCount": host.selectedCount,
                "currentIndex": host.currentRowIndex,
                "selectedRows": host.selectedRowsList(),
                "accentBarRows": host.accentBarRowsList()
            })
        }
        return out
    }

    /// 各窗格在窗口内容区里的矩形，自动化断言分隔条位置用。
    function paneRects() {
        const ids = root.paneIds()
        const out = ({})
        for (let i = 0; i < ids.length; ++i) {
            const host = root.paneHosts[ids[i]]
            if (!host) {
                continue
            }
            const origin = host.mapToItem(root.contentItem, 0, 0)
            out[ids[i]] = [Math.round(origin.x), Math.round(origin.y),
                           Math.round(host.width), Math.round(host.height)]
        }
        return out
    }

    function registerPaneHost(id, host) {
        root.paneHosts[id] = host
        // FilePane 的"删除"信号由 PaneHost 转发；永久删除是多了一步确认的新入口，
        // 直接挂在窗格的信号上：一个窗格只注册一次，不会重复连接，也不用改动 PaneHost。
        if (host.paneItem) {
            host.paneItem.permanentDeleteRequested.connect(function () {
                root.focusPane(host)
                root.permanentDeleteSelection()
            })
        }
        root.syncActivePane()
    }

    function unregisterPaneHost(id, host) {
        // 结构变化时新窗格可能先注册、旧窗格后销毁：只摘自己那一条。
        if (root.paneHosts[id] === host) {
            delete root.paneHosts[id]
        }
        root.syncActivePane()
    }

    function syncActivePane() {
        const host = root.paneHosts[root.activePaneId]
        if (host && root.activePane !== host) {
            root.activePane = host
        }
    }

    function activatePane(id) {
        if (!id) {
            return
        }
        if (root.activePaneId !== id) {
            root.activePaneId = id
        }
        root.syncActivePane()
        const host = root.paneHosts[id]
        if (host) {
            host.paneItem.forceActiveFocus()
        }
    }

    /// 恢复后把会话状态补给已注册的 PaneHost（见 restoreLayout 的注释）。
    function applyPaneStatesToHosts() {
        const ids = root.paneIds()
        for (let i = 0; i < ids.length; ++i) {
            const host = root.paneHosts[ids[i]]
            if (host) {
                host.applyState(root.paneStates[ids[i]])
            }
        }
    }

    /// 把每个窗格当前的页签/路径抄进 paneStates。结构变化前必须先跑一次：
    /// 窗格会被重建，重建时能拿到的最新状态只有这里存下来的。
    function capturePaneStates() {
        const ids = root.paneIds()
        const next = ({})
        for (let i = 0; i < ids.length; ++i) {
            const id = ids[i]
            const host = root.paneHosts[id]
            const old = root.paneStates[id] || ({})
            // locationUri 是恢复的唯一权威字段（"fs:D:/Temp" / "thispc:"）；
            // path 只留人类可读值（虚拟位置是显示名）给旧会话兼容与断言，**不能当传递对象**。
            // thisPcRatio：此电脑页上下分栏的比例，跟着窗格状态一起进会话。
            next[id] = host
                ? ({ "tabs": host.serializeTabs(),
                     "locationUri": host.locationUri,
                     "path": host.paneItem.currentPath,
                     "viewMode": host.viewMode,
                     // 档位也要进会话：双栏（-2）与列表（-1）的 viewMode 都是 details，
                     // 只存 viewMode 恢复不出双栏。
                     "zoomLevel": host.paneItem ? host.paneItem.fileZoomLevel : -1,
                     "thisPcRatio": host.thisPcSplitRatio })
                : old
        }
        root.paneStates = next
    }

    /// 用实际几何量出每个分栏节点怎么分的。
    /// 不靠 SplitView 的拖动信号：首帧的半成品尺寸会把比例写成极端值，
    /// 而"量这几个窗格现在占了多少"任何时候都成立。
    function measureExtent(node, out) {
        if (!node) {
            return
        }
        if (node.kind === "pane") {
            const host = root.paneHosts[node.paneId]
            if (!host) {
                return
            }
            const origin = host.mapToItem(paneArea, 0, 0)
            out.x0 = Math.min(out.x0, origin.x)
            out.y0 = Math.min(out.y0, origin.y)
            out.x1 = Math.max(out.x1, origin.x + host.width)
            out.y1 = Math.max(out.y1, origin.y + host.height)
            return
        }
        root.measureExtent(node.first, out)
        root.measureExtent(node.second, out)
    }

    function capturedRatio(node) {
        const first = ({ "x0": 1e9, "y0": 1e9, "x1": -1e9, "y1": -1e9 })
        const whole = ({ "x0": 1e9, "y0": 1e9, "x1": -1e9, "y1": -1e9 })
        root.measureExtent(node, whole)
        root.measureExtent(node.first, first)
        if (node.orientation === "row") {
            const span = whole.x1 - whole.x0
            return span > 0 ? (first.x1 - whole.x0) / span : node.ratio
        }
        const span = whole.y1 - whole.y0
        return span > 0 ? (first.y1 - whole.y0) / span : node.ratio
    }

    function captureRatios(node) {
        if (!node || node.kind !== "split") {
            return
        }
        const ratio = root.capturedRatio(node)
        if (ratio > 0.05 && ratio < 0.95) {
            node.ratio = ratio
        }
        root.captureRatios(node.first)
        root.captureRatios(node.second)
    }

    function captureLayout() {
        root.capturePaneStates()
        root.captureRatios(root.layoutTree)
    }

    /// 只克隆"根 → 目标窗格"这一条路径，其余子树保持同一对象：
    /// QML 因此只重建受影响的子树，旁边的窗格不会跟着重新枚举目录。
    function replacePaneNode(node, paneId, replacement) {
        if (!node) {
            return node
        }
        if (node.kind === "pane") {
            return node.paneId === paneId ? replacement : node
        }
        const first = root.replacePaneNode(node.first, paneId, replacement)
        const second = root.replacePaneNode(node.second, paneId, replacement)
        if (first === node.first && second === node.second) {
            return node
        }
        return ({ "kind": "split", "orientation": node.orientation, "ratio": node.ratio,
                  "first": first, "second": second })
    }

    function removePaneNode(node, paneId) {
        if (!node || node.kind === "pane") {
            return node
        }
        if (node.first.kind === "pane" && node.first.paneId === paneId) {
            return node.second
        }
        if (node.second.kind === "pane" && node.second.paneId === paneId) {
            return node.first
        }
        const first = root.removePaneNode(node.first, paneId)
        const second = root.removePaneNode(node.second, paneId)
        if (first === node.first && second === node.second) {
            return node
        }
        return ({ "kind": "split", "orientation": node.orientation, "ratio": node.ratio,
                  "first": first, "second": second })
    }

    /// 把活动窗格一分为二：新窗格继承当前路径，并接走焦点。
    /// 「在新分栏打开」：先按当前窗格分一栏（新窗格继承当前位置并接走焦点），
    /// 再把它导到目标位置。分栏本身复用 splitPane，不另开一套布局逻辑。
    function openInNewPane(paneId, target, orientation) {
        if (!root.splitPane(paneId, orientation)) {
            return
        }
        if (root.activePane && target && target.length > 0) {
            root.activePane.navigate(target)
        }
    }

    function splitPane(id, orientation) {
        if (!root.canAddPane()) {
            return false
        }
        root.captureLayout()
        const host = root.paneHosts[id]
        // 新窗格的位置只以 Location URI 流转：恢复时 TabbedDirectory::restore 会优先读
        // tabs[].location；把 URI 写进 tabs[].path 会被当成 fs 路径（cleanPath → "fs:D:"），
        // 于是新分栏地址栏带前缀、枚举失败空白。path 字段只写人类可读值。
        const locationUri = host && host.locationUri.length > 0
                            ? host.locationUri
                            : root.defaultLocationUri()
        const readablePath = host ? host.paneItem.currentPath : root.defaultPath()
        const newId = "p" + root.nextPaneSerial
        const states = ({})
        for (const key in root.paneStates) {
            states[key] = root.paneStates[key]
        }
        states[newId] = ({ "tabs": [{ "location": locationUri,
                                     "path": readablePath,
                                     "history": [locationUri],
                                     "index": 0 }],
                           "locationUri": locationUri,
                           "path": readablePath,
                           // 视图不继承原窗格：新窗格是"没有会话状态"的那一类，按设置默认值走。
                           // 写 viewMode 会让新窗格沿用旧窗格的 details，设置里的默认视图就不生效了。
                           "viewMode": "" })
        root.paneStates = states
        root.nextPaneSerial = root.nextPaneSerial + 1
        root.layoutTree = root.replacePaneNode(root.layoutTree, id, ({
            "kind": "split", "orientation": orientation, "ratio": 0.5,
            "first": { "kind": "pane", "paneId": id },
            "second": { "kind": "pane", "paneId": newId }
        }))
        root.layoutVersion++
        root.activePaneId = newId
        root.syncActivePane()
        root.requestRepaint()
        return true
    }

    /// 移除一个窗格（只剩最后一个时不做事）：兄弟节点上提吸收空出来的空间。
    function closePane(id) {
        if (!id || root.paneCount() <= 1) {
            return false
        }
        root.captureLayout()
        const states = ({})
        for (const key in root.paneStates) {
            if (key !== id) {
                states[key] = root.paneStates[key]
            }
        }
        root.paneStates = states
        const tree = root.removePaneNode(root.layoutTree, id)
        const remaining = root.paneIdsOf(tree)
        if (remaining.length === 0) {
            return false
        }
        root.layoutTree = tree
        root.layoutVersion++
        if (root.activePaneId === id) {
            root.activePaneId = remaining[0]
        }
        root.syncActivePane()
        root.requestRepaint()
        return true
    }

    function restoreLayout(saved) {
        if (saved && saved.layout && saved.layout.tree) {
            root.paneStates = saved.layout.panes || ({})
            root.activePaneId = saved.layout.activePaneId || "p1"
            root.nextPaneSerial = saved.layout.nextSerial || 2
            root.layoutTree = saved.layout.tree
            root.layoutVersion++
            // PaneHost 的 onCompleted 早于这里执行（子项先完成）：单窗格、树结构又与默认
            // 相同的情况下布局不会重建，PaneHost 读到的还是空状态（默认路径/默认视图）。
            // 这里把晚到的会话状态补给已经存在的窗格；重建出来的窗格由自己的
            // onCompleted 应用（applyState 用 state 引用做幂等键，不会重复恢复）。
            root.applyPaneStatesToHosts()
            return
        }
        // 旧会话（左右两个固定窗格）迁移：某一侧没有页签就退化成单窗格。
        const leftTabs = (saved && saved.leftTabs) ? saved.leftTabs : []
        const rightTabs = (saved && saved.rightTabs) ? saved.rightTabs : []
        root.nextPaneSerial = 3
        if (leftTabs.length > 0 && rightTabs.length > 0) {
            root.paneStates = ({ "p1": ({ "tabs": leftTabs }), "p2": ({ "tabs": rightTabs }) })
            root.layoutTree = ({
                "kind": "split", "orientation": "row", "ratio": 0.5,
                "first": { "kind": "pane", "paneId": "p1" },
                "second": { "kind": "pane", "paneId": "p2" }
            })
            root.activePaneId = (saved && saved.activeLeft === false) ? "p2" : "p1"
        } else if (leftTabs.length > 0) {
            root.paneStates = ({ "p1": ({ "tabs": leftTabs }) })
            root.layoutTree = ({ "kind": "pane", "paneId": "p1" })
            root.activePaneId = "p1"
        } else if (rightTabs.length > 0) {
            root.paneStates = ({ "p1": ({ "tabs": rightTabs }) })
            root.layoutTree = ({ "kind": "pane", "paneId": "p1" })
            root.activePaneId = "p1"
        }
        root.layoutVersion++
    }

    /// 文本输入框聚焦时，窗口级快捷键要让路，否则 Enter / Ctrl+A 会被抢走。
    function textInputFocused() {
        const item = root.activeFocusItem
        return item !== null && item !== undefined && item.text !== undefined
    }

    function toast(text, ok) {
        root.toastText = text
        root.toastOk = ok
        toastTimer.restart()
    }

    /// 首帧之后再补扫一次：布局/指针状态在第一帧里还会抖动一次。
    Timer {
        id: startupTooltipGuard
        interval: 600
        repeat: false
        onTriggered: root.dismissTooltips()
    }

    /// 窗口失去激活时关掉浮层：ToolTip 不该跨窗口状态活着。
    onActiveChanged: root.dismissTooltips()

    /// 窗口里是否还有 ToolTip 浮层在显示。
    ///
    /// Qt 的 ToolTip 是 Overlay 里的窗口级单例：控件被销毁/隐藏时不一定收到 hover-exit，
    /// 于是会出现"鼠标没过去却浮着一张卡片"的幽灵提示。这里把 overlay 的子项扫一遍：
    /// ToolTip 有 text + delay 两个特征属性，据此识别，不需要逐个组件去问。
    function anyTooltipVisible() {
        const overlay = root.overlay
        if (!overlay) {
            return false
        }
        const children = overlay.children
        for (let i = 0; i < children.length; ++i) {
            const child = children[i]
            if (child && child.visible === true
                    && typeof child.text === "string"
                    && child.hasOwnProperty("delay")) {
                return true
            }
        }
        return false
    }

    /// 主动关掉所有正在显示的 ToolTip。
    ///
    /// 什么时候调：启动完成后一次、切换位置后一次、窗口失去激活时一次。
    /// 目的不是"替用户关提示"，而是保证没有真实 hover 时绝不残留浮层——
    /// 静态验收图里不允许出现任何浮层。
    function dismissTooltips() {
        const overlay = root.overlay
        if (!overlay) {
            return
        }
        const children = overlay.children
        for (let i = 0; i < children.length; ++i) {
            const child = children[i]
            if (child && child.visible === true
                    && typeof child.text === "string"
                    && child.hasOwnProperty("delay")) {
                child.visible = false
            }
        }
    }

    /// 关于弹窗要把身后界面虚化，所以先抓一张当前界面当底图再打开：
    /// 弹窗自己还在 overlay 里没显示，抓图不会把弹窗拍进去。
    function openAbout() {
        aboutDialog.open()
    }

    /// 设置窗口：没有保存按钮，控件一变就走 onSettingChanged → applySetting 立刻作用到界面。
    function openSettings() {
        settingsWindow.open()
    }

    /// 布局摘要：窗格数 + 每个窗格的页签数与视图模式。
    /// 先 captureLayout 一次，保证读到的是当前真实状态（不是上一次落盘时的快照）。
    function layoutSummary() {
        root.captureLayout()
        const panes = []
        const states = root.paneStates
        for (const id in states) {
            const state = states[id]
            panes.push({
                "id": String(id),
                "tabs": state && state.tabs ? state.tabs.length : 0,
                "viewMode": state && state.viewMode ? String(state.viewMode) : ""
            })
        }
        panes.sort(function (left, right) {
            return left.id < right.id ? -1 : (left.id > right.id ? 1 : 0)
        })
        return ({ "paneCount": panes.length, "panes": panes })
    }

    /// 控件在窗口客户区里的矩形，用 [x, y, w, h] 数组表示。
    /// 为什么要数组：Qt.rect 塞进 QVariantMap 再转 JSON 会变成 null，断言不了。
    function rectOf(item) {
        if (!item) {
            return [0, 0, 0, 0]
        }
        // mapToItem(null) = 场景（窗口客户区）坐标：header 不在 contentItem 里，
        // 用 contentItem 当参考系会把标题栏算到负 y 上。
        const origin = item.mapToItem(null, 0, 0)
        return [Math.round(origin.x), Math.round(origin.y),
                Math.round(item.width), Math.round(item.height)]
    }

    /// 设置 → 窗口层的实时同步：工具栏开关写 SettingsStore.showHidden、设置窗口改
    /// sidebar.width 时，都要回灌到 root（PaneHost 再从 root.showHidden 分发给各窗格）。
    Connections {
        target: SettingsStore
        function onShowHiddenChanged() {
            if (root.showHidden !== SettingsStore.showHidden) {
                root.showHidden = SettingsStore.showHidden
            }
        }
        function onSidebarWidthChanged() {
            if (!root.sidebarWidthReady) {
                return
            }
            if (Math.abs(root.sidebarWidth - SettingsStore.sidebarWidth) >= 1) {
                root.sidebarWidth = SettingsStore.sidebarWidth
            }
        }
    }

    /// 设置项 → 当前界面的实时作用点。
    /// 这里只映射「窗口层能直接改」的项；其余（Mica、滚动参数、日志保留…）由各自子系统
    /// 从设置存储里读，改完下一次使用就生效，不需要在这里再抄一遍。
    function applySetting(prop, value) {
        // 参数是 SettingsStore 的**属性名**（showHidden），不是 json 里的点号 key。
        if (prop === "showHidden") {
            root.showHidden = value === true
            return
        }
        if (prop === "sidebarWidth") {
            const width = Number(value)
            if (isFinite(width) && width >= 160 && width <= 800) {
                root.sidebarWidth = width
            }
        }
    }

    function copySelection(cut) {
        const paths = root.activePane ? root.activePane.selectedPaths() : []
        if (paths.length === 0) {
            root.toast(qsTr("未选中任何项目"), false)
            return
        }
        clip.setFiles(paths, cut)
        root.toast(cut ? qsTr("已剪切 %1 项").arg(paths.length)
                       : qsTr("已复制 %1 项").arg(paths.length), true)
    }

    function pasteSelection() {
        const files = clip.files()
        if (files.length === 0) {
            root.toast(qsTr("剪贴板没有文件"), false)
            return
        }
        const target = root.activePane ? root.activePane.currentPath : ""
        if (!target) {
            return
        }
        if (clip.isCut()) {
            fileOps.moveTo(files, target)
            clip.clear()
        } else {
            fileOps.copyTo(files, target)
        }
    }

    function handleDrop(pane, paths) {
        if (!pane || !paths || paths.length === 0) {
            return
        }
        fileOps.copyTo(paths, pane.currentPath)
    }

    /// 焦点是否在文件视图里（含它的子项）。
    ///
    /// 窗口级 Shortcut 不看焦点，只要窗口有焦点就会被激活；而删除是破坏性操作，
    /// 焦点在搜索框、地址栏、侧栏时按 Delete 绝对不能动文件。这里用"活动焦点项是不是
    /// 活动窗格或它的后代"来判定，比逐个列举"哪些控件可以删"可靠。
    /// Item 没有导出 isAncestorOf 给 QML，只能自己沿 parent 链往上走。
    function isDescendantOf(item, ancestor) {
        let node = item
        while (node) {
            if (node === ancestor) {
                return true
            }
            node = node.parent
        }
        return false
    }

    function fileViewFocused() {
        const pane = root.activePane
        const item = root.activeFocusItem
        if (!pane || !item) {
            return false
        }
        const paneItem = pane.paneItem
        if (!paneItem) {
            return false
        }
        return isDescendantOf(item, paneItem)
    }

    /// 键盘/菜单删除的共同前置：拿到要删的路径，并记下删除后的落点。
    function pendingDeletePaths() {
        const pane = root.activePane
        const paths = pane ? pane.selectedPaths() : []
        if (paths.length === 0) {
            root.toast(qsTr("未选中任何项目"), false)
            return []
        }
        // 落点必须在删除动作之前记：删完选中集就没了，那时再问"第一行是哪个"已经太晚。
        // root.activePane 是 PaneHost（布局层），rememberDeleteAnchor 在它的 FilePane 上。
        if (pane.paneItem) {
            pane.paneItem.rememberDeleteAnchor()
        }
        return paths
    }

    /// Delete：移到回收站（可撤销）。默认直接执行（与资源管理器一致，退路本来就在回收站里）；
    /// settings.files.confirmTrash=true 时先弹二次确认。
    function deleteSelection() {
        const paths = root.pendingDeletePaths()
        if (paths.length === 0) {
            return
        }
        if (SettingsStore.confirmTrash) {
            trashConfirm.targetPaths = paths
            trashConfirm.open()
            return
        }
        fileOps.trash(paths)
    }

    function executeTrashDelete() {
        const paths = trashConfirm.targetPaths
        if (!paths || paths.length === 0) {
            return
        }
        fileOps.trash(paths)
    }

    /// Shift+Delete：不可撤销。settings.files.permanentDeleteConfirm=true 时先弹确认框；
    /// 关掉确认不是"没有风险提示"——设置窗口里仍用红字写明不可撤销，执行前再 toast 一次。
    function permanentDeleteSelection() {
        const paths = root.pendingDeletePaths()
        if (paths.length === 0) {
            return
        }
        if (!SettingsStore.permanentDeleteConfirm) {
            root.toast(qsTr("已跳过确认：永久删除 %1 项，不可撤销").arg(paths.length), false)
            fileOps.removePermanently(paths)
            return
        }
        deleteConfirm.targetPaths = paths
        deleteConfirm.open()
    }

    function executePermanentDelete() {
        const paths = deleteConfirm.targetPaths
        if (!paths || paths.length === 0) {
            return
        }
        fileOps.removePermanently(paths)
    }

    function beginRename() {
        const paths = root.activePane ? root.activePane.selectedPaths() : []
        if (paths.length === 0) {
            root.toast(qsTr("请先选中一个项目"), false)
            return
        }
        if (paths.length > 1) {
            root.toast(qsTr("重命名一次只能处理一个项目"), false)
            return
        }
        renameField.text = root.activePane.selectedName()
        renameDialog.targetPath = paths[0]
        renameDialog.open()
        renameField.forceActiveFocus()
        renameField.selectAll()
    }

    /// --demo-search：启动即填好搜索词并展开结果，方便无人值守验证搜索/定位链路。
    function applyDemoSearch() {
        if (demoSearch.length > 0) {
            searchField.text = demoSearch
            root.runSearch()
        }
    }

    property var searchResults: []

    function refreshSearchResults() {
        const text = searchField.text.trim()
        if (text.length === 0) {
            root.searchResults = []
            return
        }
        root.searchResults = fileIndex.query(text, SettingsStore.searchResultLimit)
    }

    function runSearch() {
        const text = searchField.text.trim()
        if (text.length === 0) {
            searchPopup.close()
            return
        }
        if (fileIndex.state === SearchIndex.Idle || fileIndex.state === SearchIndex.Failed) {
            fileIndex.build()
        }
        searchPopup.open()
        searchDebounce.restart()
    }

    function revealSearchResult(path) {
        if (!path) {
            return
        }
        if (root.activePane) {
            root.activePane.revealPath(path)
        }
        searchPopup.close()
    }

    Timer {
        id: searchDebounce
        interval: 180
        onTriggered: root.refreshSearchResults()
    }

    function beginNewFolder() {
        if (!root.activePane) {
            return
        }
        newFolderField.text = qsTr("新建文件夹")
        newFolderDialog.targetDir = root.activePane.currentPath
        newFolderDialog.open()
        newFolderField.forceActiveFocus()
        newFolderField.selectAll()
    }

    /// 剪贴板中间件：QML 没有 Clipboard API，复制路径借它完成（不可见、不参与布局）。
    TextEdit {
        id: clipboardHack
        visible: false
        width: 1
        height: 1
    }

    Timer {
        id: toastTimer
        interval: 2800
        onTriggered: root.toastText = ""
    }

    FileOperations {
        id: fileOps
        onOperationFinished: function (summary, ok) {
            root.toast(summary, ok)
            if (root.activePane) {
                root.activePane.reload()
            }
        }
        onErrorOccurred: function (message) {
            root.toast(message, false)
        }
    }

    ClipboardHelper {
        id: clip
    }

    Shortcut { sequences: [StandardKey.Copy]; onActivated: root.copySelection(false) }
    Shortcut { sequences: [StandardKey.Cut]; onActivated: root.copySelection(true) }
    Shortcut { sequences: [StandardKey.Paste]; onActivated: root.pasteSelection() }
    // 删除：窗口级 Shortcut 只在"焦点在文件视图里且没有对话框"时才启用。
    // 侧栏/搜索框/地址栏里按 Delete 不删任何东西，这是硬约束。
    Shortcut {
        sequences: [StandardKey.Delete]
        enabled: !root.textInputFocused() && root.fileViewFocused() && !deleteConfirm.visible
        onActivated: root.deleteSelection()
    }
    Shortcut {
        sequences: ["Shift+Delete"]
        enabled: !root.textInputFocused() && root.fileViewFocused() && !deleteConfirm.visible
        onActivated: root.permanentDeleteSelection()
    }
    Shortcut { sequences: [StandardKey.Refresh]; onActivated: if (root.activePane) root.activePane.reload() }
    Shortcut { sequences: ["F2"]; onActivated: root.beginRename() }
    // 新页签的默认位置用 URI：虚拟位置（thispc:）的 currentPath 只是显示名。
    Shortcut { sequences: [StandardKey.AddTab]; onActivated: if (root.activePane) root.activePane.addTab(root.activePane.locationUri) }
    Shortcut { sequences: [StandardKey.Close]; onActivated: if (root.activePane) root.activePane.closeCurrentTab() }
    Shortcut { sequences: ["Ctrl+Shift+N"]; onActivated: root.beginNewFolder() }
    Shortcut { sequences: ["Backspace"]; onActivated: if (root.activePane) root.activePane.goUp() }
    Shortcut { sequences: [StandardKey.SelectAll]; enabled: !root.textInputFocused(); onActivated: if (root.activePane) root.activePane.selectAllRows() }
    Shortcut { sequences: [StandardKey.Find]; onActivated: searchField.forceActiveFocus() }
    Shortcut { sequences: ["Escape"]; onActivated: if (root.activePane) root.activePane.clearSelection() }
    Shortcut { sequences: ["Ctrl+Alt+P"]; onActivated: root.sidebarVisible = !root.sidebarVisible }
    Shortcut { sequences: ["Ctrl+,"]; onActivated: root.openSettings() }
    /// 视图缩放：与 Ctrl+滚轮同一条处理函数。Ctrl+= 放大、Ctrl+- 缩小、Ctrl+0 回到网格最大档。
    Shortcut { sequences: ["Ctrl+="]; onActivated: if (root.activePane && root.activePane.paneItem) root.activePane.paneItem.zoomStep(1) }
    Shortcut { sequences: ["Ctrl+-"]; onActivated: if (root.activePane && root.activePane.paneItem) root.activePane.paneItem.zoomStep(-1) }
    Shortcut { sequences: ["Ctrl+0"]; onActivated: if (root.activePane && root.activePane.paneItem) root.activePane.paneItem.resetZoom() }
    Shortcut { sequences: ["Ctrl+\\"]; onActivated: root.splitPane(root.activePaneId, "row") }
    Shortcut { sequences: ["Ctrl+Shift+\\"]; onActivated: root.splitPane(root.activePaneId, "column") }
    Shortcut { sequences: ["Return"]; enabled: !root.textInputFocused(); onActivated: {
        if (root.activePane && root.activePane.selectedIsDir()) {
            root.activePane.navigate(root.activePane.selectedPath())
        }
    } }

    /// 自绘标题栏：拖动、双击最大化、最小化/最大化/关闭都在这里。
    /// 只有 --native-frame 时系统才另外画一条原生标题栏，这块 UI 仍然保留（搜索框在这里）。
    header: ToolBar {
        id: titleBar
        padding: 0

        // ToolBar 的隐式高度来自样式自己的 background；一旦换成我们自己的 Rectangle，
        // 高度就会塌到 contentItem 的隐式高度，标题栏被内容侵占。这里把高度写死成
        // 与 WindowChrome 的 kTitleBarHeightDip（48）一致，三键命中区才对得上。
        implicitHeight: 48

        // ToolBar 默认不画背景，整条标题栏只有窗口的半透明底，Mica 会在最上沿透出一圈亮边。
        // 这里给它一条与侧栏同色的底，让标题栏和其余面板一致。
        background: Rectangle {
            implicitHeight: 48
            // 与侧栏/文件面板同一个 alpha：整窗均匀透出 Mica，不会只有边缘一圈变色。
            // surfaceAlpha 由壁纸平均亮度自适应（wallpaper_tone.cpp）。
            color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b"
        }

        contentItem: Item {
            // 拖动区放在底层：按钮和输入框优先收事件，空白处的按下交给系统移动窗口。
            MouseArea {
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton
                onPressed: titleChrome.startSystemMove(root)
                onDoubleClicked: titleChrome.toggleMaximize(root)
            }

            /// 标题栏分三段、各自独立：左（品牌）/ 右（搜索框 + 齿轮）/ 窗口按钮。
            /// 以前搜索框和齿轮都靠 rightMargin 猜位置，齿轮直接被压到搜索框边框上；
            /// 现在右段整体锚在 captionRow 左侧，搜索框与齿轮是同一 RowLayout 里的两个槽位，
            /// 由 spacing 保证间距，宽度变化时只有搜索框被压缩，齿轮固定 32×32。
            RowLayout {
                id: titleLeft
                anchors.left: parent.left
                anchors.verticalCenter: parent.verticalCenter
                anchors.leftMargin: 12
                // 宽度就取内容（品牌区），不要横向撑开：右侧那段要靠它确定起点。
                spacing: 8

                // Logo + 标题合成一个可点击的圆角区域，点击弹出关于面板。
                Rectangle {
                    id: brandArea
                    // 热区比原来大（24 → 32），但不像窗口按钮那样顶到标题栏上下边：
                    // 留出上下各 8 DIP，hover 底色才不会贴着脸。
                    Layout.preferredHeight: 32
                    Layout.alignment: Qt.AlignVCenter
                    Layout.preferredWidth: brandRow.implicitWidth + 22
                    radius: 8
                    color: brandMouse.containsMouse ? "#1affffff" : "transparent"

                    Row {
                        id: brandRow
                        anchors.centerIn: parent
                        spacing: 6

                        Image {
                            source: "qrc:/qt/qml/Bosun/assets/logo/bosun-64.png"
                            sourceSize.width: 18
                            sourceSize.height: 18
                            width: 18
                            height: 18
                            anchors.verticalCenter: parent.verticalCenter
                            fillMode: Image.PreserveAspectFit
                            smooth: true
                        }
                        Label {
                            text: "Bosun"
                            font.pixelSize: 12
                            font.bold: true
                            opacity: 0.8
                            anchors.verticalCenter: parent.verticalCenter
                        }
                    }

                    MouseArea {
                        id: brandMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.openAbout()
                    }
                }

            }

            /// 右段：搜索框（可压缩）+ 12 DIP 间距 + 设置齿轮（固定 32×32）。
            /// 左右都锚住：窗口变窄时只有搜索框被压到 minimumWidth，齿轮始终 32×32 完整可见。
            /// 与窗口按钮之间留 8 DIP，且整段都在原生 NC 命中区（右侧 3×46 DIP）之外。
            RowLayout {
                id: titleRight
                anchors.verticalCenter: parent.verticalCenter
                anchors.left: titleLeft.right
                anchors.leftMargin: 12
                anchors.right: captionRow.left
                anchors.rightMargin: 8
                height: 32
                spacing: 12

                /// 松弛量吸收项：让搜索框与齿轮始终**贴着右侧**排（齿轮离窗口按钮恒定 8 DIP），
                /// 窗口变窄时先吃掉这段空白，再压缩搜索框；齿轮位置永远由右侧锚点决定。
                Item { Layout.fillWidth: true }

                TextField {
                    id: searchField
                    Layout.fillWidth: true
                    Layout.preferredWidth: 260
                    Layout.minimumWidth: 96
                    Layout.maximumWidth: 320
                    Layout.alignment: Qt.AlignVCenter
                    // 行高显式给 32：搜索框与齿轮必须是同一条水平中线，不能靠字体隐式高度凑。
                    implicitHeight: 32
                    verticalAlignment: TextInput.AlignVCenter
                    placeholderText: qsTr("全盘搜索（Everything）…  Ctrl+F")
                    font.pixelSize: 12
                    onTextChanged: root.runSearch()
                    onAccepted: {
                        root.refreshSearchResults()
                        if (root.searchResults.length > 0) {
                            root.revealSearchResult(root.searchResults[0].path)
                        }
                    }
                    Keys.onEscapePressed: {
                        searchPopup.close()
                        text = ""
                    }
                }

                /// 设置入口：独立槽位，不再用 anchors 贴到 captionRow 上——
                /// 那样它的左边缘会压进搜索框的右边框。
                IconButton {
                    id: settingsButton
                    Layout.preferredWidth: 32
                    Layout.preferredHeight: 32
                    Layout.alignment: Qt.AlignVCenter
                    iconName: "settings"
                    iconSize: 17
                    size: 32
                    toolTip: qsTr("设置  Ctrl+,")
                    onClicked: root.openSettings()
                }
            }

            // 三个窗口按钮：贴窗口右上角 46x32 无缝隙，与原生 NC 命中区重合。
            // 用 anchors 抵消 Fluent header 内容区的 8 DIP 内边距，不依赖 C++ 返回的坐标偏移。
            Row {
                id: captionRow
                anchors.top: parent.top
                anchors.right: parent.right
                anchors.topMargin: -8
                anchors.rightMargin: -8
                // 按钮铺满整条标题栏（contentItem 被 8 DIP 上下 padding 收窄过，这里补回来）
                height: 48
                spacing: 0

                CaptionButton {
                    height: 48
                    glyph: "\uE921"
                    systemHover: titleChrome.hoveredCaptionButton === "minimize"
                }
                CaptionButton {
                    height: 48
                    glyph: root.visibility === Window.Maximized ? "\uE923" : "\uE922"
                    systemHover: titleChrome.hoveredCaptionButton === "maximize"
                }
                CaptionButton {
                    height: 48
                    glyph: "\uE8BB"
                    danger: true
                    systemHover: titleChrome.hoveredCaptionButton === "close"
                }
            }
        }
    }

    SplitView {
        id: mainSplit
        anchors.fill: parent

        /// 分界线把手：轨道完全透明，视觉只有压在分界线中心的一小条。
        /// 以前用默认样式的整条色带，两栏之间像被切开一道缝；把视觉收成中心长条后，
        /// 两侧内容看起来是"一条线"隔开的。
        ///
        /// implicitWidth/implicitHeight 决定这条分界线占多少位——SplitView 会给 handle
        /// 分配固定宽度，不写它就是 0，两侧内容会直接贴死、也没地方放把手。
        handle: Item {
            id: splitHandleItem
            implicitWidth: mainSplit.orientation === Qt.Horizontal ? 6 : mainSplit.width
            implicitHeight: mainSplit.orientation === Qt.Horizontal ? mainSplit.height : 6

            // 附带属性在 handle 根项上求值：SplitHandle 的追踪对象挂的就是这个 handle 根项。
            readonly property bool handlePressed: SplitHandle.pressed
            readonly property bool handleHovered: SplitHandle.hovered

            Rectangle {
                anchors.centerIn: parent
                width: mainSplit.orientation === Qt.Horizontal ? 4 : 28
                height: mainSplit.orientation === Qt.Horizontal ? 28 : 4
                radius: 2
                color: splitHandleItem.handlePressed ? "#4c9aff"
                       : (splitHandleItem.handleHovered ? "#5a5a5a" : "#3a3a3a")
            }
        }

        /// 左导航宽度落盘防抖：拖动过程只改内存，停手 400ms 后写会话。
        Timer {
            id: navWidthPersist
            interval: 400
            repeat: false
            onTriggered: root.persistSession()
        }

        NavigationSidebar {
            id: navSidebar
            SplitView.preferredWidth: root.navWidth
            SplitView.minimumWidth: 150
            SplitView.maximumWidth: 320
            /// 拖动结束后把实际宽度记到 navWidth（首帧布局会给最小值，等 sidebarWidthReady 之后才认）。
            onWidthChanged: {
                if (root.sidebarWidthReady && width >= 150 && width <= 320
                        && Math.abs(root.navWidth - width) >= 1) {
                    root.navWidth = width
                    navWidthPersist.restart()
                }
            }
            /// 当前位置：fs 路径用于盘符高亮，Location URI 用于树自动展开与「此电脑」高亮。
            currentPath: root.activePane ? root.activePane.currentPath : ""
            currentLocationUri: root.activePane ? root.activePane.locationUri : ""
            onNavigateRequested: function (path) {
                if (root.activePane) {
                    root.activePane.navigate(path)
                }
            }
            /// 树上双击：在当前活动窗格里新开一个页签再导航到该节点。
            onOpenInNewTabRequested: function (target) {
                if (root.activePane) {
                    root.activePane.addTab(target)
                }
            }
            /// 树上右键「在新分栏打开」：复用分栏逻辑，新窗格接走焦点后导航到该节点。
            onOpenInNewPaneRequested: function (target) {
                root.openInNewPane(root.activePaneId, target, Qt.Horizontal)
            }
        }

        /// 工作区：分栏树在这里被摆成一群绝对定位的窗格 + 可拖分隔条。
        PaneArea {
            id: paneArea
            Component.onCompleted: root.paneAreaRef = paneArea
            SplitView.fillWidth: true
            SplitView.fillHeight: true
            model: root.layoutTree
            activePaneId: root.activePaneId
            host: root
        }

        /// 侧栏宽度拖动落盘防抖：拖动过程只改内存，停手后再写 settings.sidebar.width。
        Timer {
            id: sidebarWidthPersist
            interval: 400
            repeat: false
            onTriggered: {
                if (root.sidebarWidth !== SettingsStore.sidebarWidth) {
                    SettingsStore.sidebarWidth = root.sidebarWidth
                }
            }
        }

        /// 右侧工具边栏：图标栏常驻，收起只收内容区。宽度 = 图标栏 + 内容宽。
        /// 拖动结果写回 root.sidebarWidth，停手后落盘到 settings.sidebar.width。
        RightSidebar {
            id: sidebar
            expanded: root.sidebarVisible
            onExpandedChanged: {
                root.sidebarVisible = expanded
                root.requestRepaint()
            }
            SplitView.preferredWidth: sidebar.stripWidth + (root.sidebarVisible ? root.sidebarWidth : 0)
            SplitView.minimumWidth: sidebar.stripWidth
            /// 内容宽上限 720，同时不超过窗口宽度的 60%：再宽就把工作区挤没了，
            /// 而窗口本身变窄时 720 的绝对值也没有意义。
            SplitView.maximumWidth: sidebar.stripWidth + Math.round(Math.min(720, root.width * 0.6))
            activeTool: root.sidebarTool
            previewPath: root.activePane ? root.activePane.selectionPath : ""
            previewPaths: root.activePane ? root.activePane.selectedPaths() : []
            previewEntries: root.previewEntries
            previewRootDir: root.activePane ? root.activePane.currentPath : ""
            onPreviewSelectRequested: function (path) { root.selectPreviewPath(path) }
            onPreviewOpenRequested: function (path) { root.openPreviewPath(path) }
            onPreviewCopyPathRequested: function (path) { root.copyPathToClipboard(path) }
            onPreviewSettingsRequested: root.openSettings()
            onPreviewAcceleratorRequested: function (name) { root.handlePreviewAccelerator(name) }
            onPreviewWebCommandFailed: function (name) {
                root.toast(qsTr("预览页面请求了未知操作：%1").arg(name), false)
            }
            onActiveToolChanged: root.sidebarTool = activeTool
            onWidthChanged: {
                const content = width - stripWidth
                if (root.sidebarWidthReady && root.sidebarVisible && content >= 200
                        && Math.abs(root.sidebarWidth - content) >= 1) {
                    root.sidebarWidth = content
                    // 拖动中每帧写盘会把 QSaveFile 打满；停手 400ms 后再落盘。
                    sidebarWidthPersist.restart()
                }
                root.requestRepaint()
            }
        }
    }

    footer: ToolBar {
        // 同 header：footer 也要自己的底，否则窗口最下沿同样会透出一圈 Mica 亮边；
        // 同样要把高度补回来（状态栏一行文字 30 DIP 足够）。
        implicitHeight: 30

        background: Rectangle {
            implicitHeight: 30
            color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b"
        }

        RowLayout {
            spacing: 12

            Label {
                text: root.toastText
                visible: root.toastText.length > 0
                color: root.toastOk ? "#6fcf97" : "#e06c75"
                font.pixelSize: 11
                // 删除失败的汇总可能带几个文件名，状态栏放不下：截断而不是把右侧信息挤走。
                elide: Text.ElideRight
                Layout.maximumWidth: root.width * 0.6
            }

            Label {
                text: root.activePane ? root.activePane.currentPath : ""
                elide: Text.ElideMiddle
                Layout.fillWidth: true
                font.pixelSize: 11
                opacity: 0.55
            }
            Label {
                text: "Bosun " + Qt.application.version + " · Qt " + qtVersion
                font.pixelSize: 11
                opacity: 0.4
            }
        }
    }

    AboutDialog {
        id: aboutDialog
        backdropSource: mainSplit
        gpuBlur: graphicsInfo.accelerated
    }

    /// 设置窗口：与关于/删除确认共用同一套 GPU 模糊背景。
    /// store 先留空（设置存储单例由数据层任务提供），窗口内部有内存兜底，
    /// 单例就位后这里改成 store: settings 即可，窗口其余代码不用动。
    SettingsWindow {
        id: settingsWindow
        backdropSource: mainSplit
        gpuBlur: graphicsInfo.accelerated
        onSettingChanged: function (key, value) {
            root.applySetting(key, value)
        }
    }

    ConfirmDeleteDialog {
        id: deleteConfirm
        backdropSource: mainSplit
        gpuBlur: graphicsInfo.accelerated
        onConfirmed: root.executePermanentDelete()
    }

    /// 回收站删除的二次确认（settings.files.confirmTrash=true 时才出现）。
    /// 与永久删除分开：文案必须写明"可还原"，否则用户会把它当成不可逆操作。
    /// 定位跟 ConfirmDeleteDialog 一致：锚到 Overlay，而不是 parent（Popup 的 parent 不是
    /// 可锚的 Item，直接用 anchors.centerIn: parent 会拿不到有效父项）。
    Dialog {
        id: trashConfirm

        property var targetPaths: []
        readonly property int itemCount: targetPaths ? targetPaths.length : 0

        anchors.centerIn: Overlay.overlay
        width: 420
        modal: true
        focus: true
        closePolicy: Popup.CloseOnEscape
        padding: 0
        /// 安全默认：焦点落在「取消」上（与永久删除确认同一约定）。
        onOpened: trashCancel.forceActiveFocus()

        contentItem: Item {
            implicitWidth: 420
            implicitHeight: trashColumn.implicitHeight + 40

            ColumnLayout {
                id: trashColumn
                anchors.fill: parent
                anchors.margins: 20
                spacing: 10

                Label {
                    id: trashBody
                Layout.fillWidth: true
                text: qsTr("移到回收站")
                font.pixelSize: 16
                font.weight: Font.DemiBold
                color: "#F5F5F7"
            }
                Label {
                    Layout.fillWidth: true
                    text: qsTr("将 %1 个项目移到回收站？").arg(trashConfirm.itemCount)
                    font.pixelSize: 13
                    color: "#e6e6e6"
                    wrapMode: Text.Wrap
                }
                Label {
                    Layout.fillWidth: true
                    text: qsTr("删除后可以从回收站还原。")
                    font.pixelSize: 11
                    color: "#9aa0a6"
                }
                RowLayout {
                    Layout.fillWidth: true
                    Layout.topMargin: 6
                    spacing: 8

                    Item { Layout.fillWidth: true }

                    Button {
                    id: trashCancel
                    text: qsTr("取消")
                    onClicked: trashConfirm.close()
                }
                Button {
                    text: qsTr("移到回收站")
                    onClicked: {
                        trashConfirm.close()
                        root.executeTrashDelete()
                    }
                }
            }
        }
    }
    }

    Popup {
        id: searchPopup
        parent: searchField
        x: -width + searchField.width
        y: searchField.height + 4
        width: 620
        height: 400
        padding: 0
        modal: false
        dim: false
        focus: false
        closePolicy: Popup.NoAutoClose

        background: Rectangle {
            color: "#1f1f1f"
            border.color: "#3a3a3a"
            radius: 6
        }

        contentItem: ColumnLayout {
            spacing: 0

            Label {
                Layout.fillWidth: true
                Layout.margins: 8
                font.pixelSize: 11
                color: "#9aa0a6"
                elide: Text.ElideRight
                text: (fileIndex.statusText.length > 0
                       ? fileIndex.statusText
                       : qsTr("全盘搜索依赖 Everything 服务：未检测到"))
                      + (root.searchResults.length > 0
                         ? qsTr(" · %1 条结果").arg(root.searchResults.length)
                         : "")
            }

            // 搜索语法完全由 Everything 决定，这里只提示最常用的几种，别让它看起来像子串搜索。
            Label {
                Layout.fillWidth: true
                Layout.leftMargin: 8
                Layout.rightMargin: 8
                Layout.bottomMargin: 6
                font.pixelSize: 10
                color: "#6b7075"
                elide: Text.ElideRight
                text: qsTr("支持 Everything 语法：*.pdf、ext:pdf、path:\"D:\\目录\"、! 排除、空格表示 AND")
            }

            ListView {
                Layout.fillWidth: true
                Layout.fillHeight: true
                clip: true
                model: root.searchResults

                delegate: Rectangle {
                    required property var modelData
                    width: ListView.view.width
                    height: 40
                    color: hitArea.containsMouse ? "#2a2a2a" : "transparent"

                    Column {
                        anchors.fill: parent
                        anchors.leftMargin: 10
                        anchors.rightMargin: 10
                        anchors.verticalCenter: parent.verticalCenter
                        spacing: 2

                        Label {
                            text: modelData.name
                            font.pixelSize: 12
                            color: "#e6e6e6"
                            elide: Text.ElideRight
                            width: parent.width
                        }
                        Label {
                            text: modelData.path
                            font.pixelSize: 10
                            color: "#7f868c"
                            elide: Text.ElideMiddle
                            width: parent.width
                        }
                    }

                    MouseArea {
                        id: hitArea
                        anchors.fill: parent
                        hoverEnabled: true
                        onClicked: root.revealSearchResult(modelData.path)
                    }
                }
            }
        }
    }
    Dialog {
        id: renameDialog
        title: qsTr("重命名")
        modal: true
        anchors.centerIn: Overlay.overlay
        width: 460
        property string targetPath: ""
        standardButtons: Dialog.NoButton

        contentItem: ColumnLayout {
            spacing: 12
            TextField {
                id: renameField
                Layout.fillWidth: true
                Layout.preferredWidth: 420
                selectByMouse: true
                onAccepted: {
                    if (fileOps.rename(renameDialog.targetPath, renameField.text)) {
                        renameDialog.close()
                    }
                }
            }
            RowLayout {
                Layout.fillWidth: true
                Item { Layout.fillWidth: true }
                Button {
                    text: qsTr("取消")
                    onClicked: renameDialog.close()
                }
                Button {
                    text: qsTr("确定")
                    highlighted: true
                    onClicked: {
                        if (fileOps.rename(renameDialog.targetPath, renameField.text)) {
                            renameDialog.close()
                        }
                    }
                }
            }
        }
    }

    Dialog {
        id: newFolderDialog
        title: qsTr("新建文件夹")
        modal: true
        anchors.centerIn: Overlay.overlay
        width: 460
        property string targetDir: ""
        standardButtons: Dialog.NoButton

        contentItem: ColumnLayout {
            spacing: 12
            TextField {
                id: newFolderField
                Layout.fillWidth: true
                Layout.preferredWidth: 420
                selectByMouse: true
                onAccepted: {
                    if (fileOps.createFolder(newFolderDialog.targetDir, newFolderField.text)) {
                        newFolderDialog.close()
                    }
                }
            }
            RowLayout {
                Layout.fillWidth: true
                Item { Layout.fillWidth: true }
                Button {
                    text: qsTr("取消")
                    onClicked: newFolderDialog.close()
                }
                Button {
                    text: qsTr("创建")
                    highlighted: true
                    onClicked: {
                        if (fileOps.createFolder(newFolderDialog.targetDir, newFolderField.text)) {
                            newFolderDialog.close()
                        }
                    }
                }
            }
        }
    }
}