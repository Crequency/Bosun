import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Pane {
    id: pane

    property string title: qsTr("窗格")
    property string initialPath: ""
    property bool activePane: false
    /// 隐藏项是全局设置（settings.view.showHidden）：所有窗格共享一个开关。
    /// 默认绑定设置；PaneHost 会显式传值（同一份设置的读数），链路与改造前一致。
    property bool showHidden: SettingsStore.showHidden
    /// 新页签默认视图：--view icons 仍可强制（截图/演示用），其它情况读设置。
    readonly property string initialViewMode: startupView === "icons" ? "icons" : SettingsStore.viewMode
    property string viewMode: pane.initialViewMode
    /// 会话恢复的视图/档位（PaneHost 在 onCompleted 里调用 restoreViewMode 写入）。
    /// 为什么不能在初值绑定上做恢复：FilePane 是 PaneHost 的子项，Component.onCompleted
    /// 比 PaneHost 的恢复早；等 PaneHost 拿到 paneStates 写 pane.viewMode 时，位置恢复
    /// 又会触发 onLocationUriChanged → restoreZoomForPath 按"目录记忆/设置默认档"推导，
    /// applyFileZoom() 把 viewMode 覆盖回 details。所以会话值单独记一份（sessionViewMode /
    /// sessionZoomLevel），让默认档推导以它为准，直到用户主动切视图/缩放为止。
    property string sessionViewMode: ""
    /// 会话恢复的档位（-99 = 没有会话值）。只存 viewMode 恢复不了双栏（-2），必须存档位。
    property int sessionZoomLevel: -99

    // ---- 视图缩放（Ctrl+滚轮 / Ctrl+= / Ctrl+- / Ctrl+0） ----
    //
    // 档位是离散的：5..0 = 网格（单元 200→72），-1 = 列表（详细信息），-2 = 双栏（图标+名称���。
    // 网格最小档再缩小进列表，列表再缩小进双栏；放大逐级返回，与资源管理器一致。
    // 缩放只改档位/单元尺寸，模型与选择集都不动。
    /// 新页签的默认缩放档：settings.view.zoomLevel，按 view.mode 归一
    /// （icons 不能落在负档、details 不能落在网格档）；--view icons 仍强制最高网格档。
    function defaultFileZoom() {
        if (startupView === "icons") {
            return 5
        }
        const level = SettingsStore.zoomLevel
        return SettingsStore.viewMode === "icons" ? Math.max(0, Math.min(5, level))
                                                  : Math.max(-2, Math.min(-1, level))
    }
    property int fileZoomLevel: pane.defaultFileZoom()
    /// 按文件夹记住缩放档位（key = Location URI）。会话级：TODO 接 W3.3 的持久化视图记忆。
    property var zoomMemory: ({})
    property string zoomMemoryKey: ""
    readonly property var gridCellWidths: [72, 96, 116, 140, 168, 200]
    readonly property var gridIconSizes: [32, 40, 48, 60, 72, 88]
    readonly property int gridLevel: Math.max(0, Math.min(5, pane.fileZoomLevel))
    readonly property int gridCellWidth: pane.gridCellWidths[pane.gridLevel]
    /// 高度至少容得下"图标 + 间距 + 两行名字"：小档位若按 4:3 算会把文字挤出格子。
    readonly property int gridCellHeight: Math.max(pane.gridCellWidth - 12, pane.gridIconSize + 38)
    readonly property int gridIconSize: pane.gridIconSizes[pane.gridLevel]
    readonly property bool twoColumnActive: pane.fileZoomLevel === -2 && !pane.thisPcActive

    /// 对外（PaneHost/state）的缩放视图：此电脑页走它自己的档位。
    readonly property int zoomLevel: pane.thisPcActive && thisPcPage ? thisPcPage.zoomLevel
                                                                    : pane.fileZoomLevel
    readonly property string viewModeText: pane.thisPcActive && thisPcPage
                                          ? thisPcPage.viewModeText
                                          : (pane.fileZoomLevel >= 0 ? "grid"
                                                                     : (pane.fileZoomLevel === -1 ? "list" : "twoColumn"))
    readonly property string gridCell: pane.thisPcActive && thisPcPage
                                       ? thisPcPage.gridCell
                                       : (pane.gridCellWidth + "×" + pane.gridCellHeight)

    onViewModeChanged: {
        pane.updateSelection()
        if (pane.thisPcActive) {
            return
        }
        if (pane.viewMode === "icons" && pane.fileZoomLevel < 0) {
            pane.fileZoomLevel = 5
        } else if (pane.viewMode === "details" && pane.fileZoomLevel >= 0) {
            pane.fileZoomLevel = -1
        }
    }
    onLocationUriChanged: {
        pane.rememberZoomForPath(pane.zoomMemoryKey)
        pane.zoomMemoryKey = pane.locationUri
        pane.restoreZoomForPath(pane.zoomMemoryKey)
        pane.applyLocationSortKey()
        pane.clearSelection()
    }
    Component.onCompleted: {
        pane.zoomMemoryKey = pane.locationUri
        pane.restoreZoomForPath(pane.zoomMemoryKey)
    }

    /// 当前视图**实际实例化**的委托数量。ListView/GridView 只为"可见区 + cacheBuffer"建委托，
    /// 所以 10 万项目录下这个数也应停在几十个；它才是"虚拟化有没有真的生效"的证据，
    /// 比模型行数更能说明问题（曾经 ThisPcView 里的 Repeater 会为每一行建委托）。
    readonly property int visibleDelegateCount: {
        const view = pane.thisPcActive && thisPcPage ? null : pane.activeFileView()
        if (!view || !view.contentItem) {
            return 0
        }
        return view.contentItem.children.length
    }

    /// 当前文件视图：双栏用两列 GridView，其它沿用原列表/网格。
    function activeFileView() {
        if (pane.fileZoomLevel === -2) {
            return twoColGrid
        }
        return pane.viewMode === "icons" ? iconGrid : list
    }

    function activeFileScroll() {
        if (pane.fileZoomLevel === -2) {
            return twoColScroll
        }
        return pane.viewMode === "icons" ? iconScroll : listScroll
    }

    /// 应用文件页档位（不写记忆；调用方负责 remember）。
    /// fromUser：工具栏/快捷键/滚轮缩放都是"用户主动换视图"，从这一刻起会话里的旧视图
    /// 不再作数（之后新目录按设置默认档）；导航恢复（restoreZoomForPath）传 false，
    /// 保持会话视图不被默认档推导覆盖。
    function applyFileZoom(level, fromUser) {
        const clamped = Math.max(-2, Math.min(5, Math.round(Number(level))))
        pane.fileZoomLevel = clamped
        const mode = clamped >= 0 ? "icons" : "details"
        if (pane.viewMode !== mode) {
            pane.viewMode = mode
        }
        if (fromUser === true) {
            pane.sessionViewMode = ""
            pane.sessionZoomLevel = -99
        }
    }

    /// 会话恢复入口（PaneHost 的 Component.onCompleted 调用）：把会话的视图/档位固定下来。
    /// 档位优先于 viewMode：双栏（-2）与列表（-1）的 viewMode 都是 details，只靠 viewMode
    /// 恢复不出双栏；两者矛盾时以档位为准（档位是用户直接操作的维度）。
    function restoreViewMode(mode, zoomLevel) {
        const validMode = mode === "icons" || mode === "details"
        if (validMode) {
            pane.sessionViewMode = mode
        }
        const level = Number(zoomLevel)
        if (isFinite(level) && level >= -2 && level <= 5) {
            pane.sessionZoomLevel = Math.round(level)
        }
        if (pane.sessionZoomLevel > -99) {
            pane.fileZoomLevel = pane.sessionZoomLevel
        } else if (validMode) {
            pane.fileZoomLevel = mode === "icons" ? 5 : -1
        } else {
            return
        }
        const modeFromLevel = pane.fileZoomLevel >= 0 ? "icons" : "details"
        if (pane.viewMode !== modeFromLevel) {
            pane.viewMode = modeFromLevel
        }
    }

    /// 缩放前记下视口中心项，缩放后用同一个索引恢复，视觉上以视口中心为锚点。
    function currentViewAnchorIndex() {
        const view = pane.activeFileView()
        if (!view || view.count <= 0) {
            return -1
        }
        const index = view.indexAt(view.width / 2, view.height / 2)
        return index >= 0 ? index : 0
    }

    function rememberZoomForPath(key) {
        // 设置关掉「按文件夹记住」时不记：下次进入回到默认档，而不是上一次的临时档。
        if (!key || !SettingsStore.rememberZoomPerFolder) {
            return
        }
        const memory = pane.zoomMemory
        memory[key] = pane.thisPcActive && thisPcPage ? thisPcPage.zoomLevel : pane.fileZoomLevel
        pane.zoomMemory = memory
    }

    function restoreZoomForPath(key) {
        if (!key) {
            return
        }
        const stored = SettingsStore.rememberZoomPerFolder ? pane.zoomMemory[key] : undefined
        if (key === "thispc:") {
            if (thisPcPage) {
                thisPcPage.zoomLevel = stored === undefined ? 2 : Math.max(-1, Math.min(5, Number(stored)))
            }
            return
        }
        // 没有目录记忆时：有会话视图/档位就用它，否则用设置默认档。
        // 这一步会在恢复位置时被触发（restoreTabs → 换目录），所以必须认识会话值，
        // 否则默认档推导会把刚恢复的 icons/双栏覆盖回 details。
        const fallback = pane.sessionZoomLevel > -99
                         ? pane.sessionZoomLevel
                         : (pane.sessionViewMode !== ""
                            ? (pane.sessionViewMode === "icons" ? 5 : -1)
                            : pane.defaultFileZoom())
        pane.applyFileZoom(stored === undefined ? fallback : stored)
    }

    /// Ctrl+滚轮 / 快捷键 / debug 探针共用的唯一入口：delta +1 放大、-1 缩小。
    function zoomStep(delta) {
        const step = Number(delta) > 0 ? 1 : (Number(delta) < 0 ? -1 : 0)
        if (step === 0) {
            return
        }
        if (pane.thisPcActive) {
            if (thisPcPage) {
                thisPcPage.zoomStep(step)
            }
            pane.rememberZoomForPath("thispc:")
            return
        }
        const before = pane.fileZoomLevel
        const target = Math.max(-2, Math.min(5, before + step))
        if (target === before) {
            return
        }
        const anchor = pane.currentViewAnchorIndex()
        pane.applyFileZoom(target, true)
        pane.rememberZoomForPath(pane.zoomMemoryKey.length > 0 ? pane.zoomMemoryKey : pane.locationUri)
        if (anchor >= 0) {
            Qt.callLater(function () {
                const view = pane.activeFileView()
                if (!view || view.count <= anchor) {
                    return
                }
                view.positionViewAtIndex(anchor, pane.fileZoomLevel === -1 ? ListView.Center : GridView.Center)
            })
        }
    }

    function resetZoom() {
        if (pane.thisPcActive) {
            if (thisPcPage) {
                thisPcPage.resetZoom()
            }
            pane.rememberZoomForPath("thispc:")
            return
        }
        pane.applyFileZoom(5, true)
        pane.rememberZoomForPath(pane.zoomMemoryKey.length > 0 ? pane.zoomMemoryKey : pane.locationUri)
    }

    readonly property string currentPath: tabbed.currentPath
    /// 地址栏（非编辑态）显示的人类可读文本：fs 位置是正斜杠路径，虚拟位置是显示名
    /// （"此电脑"）。**绝不包含 fs: 前缀**——那是 Location 的内部表示，不是给人看的。
    readonly property string addressText: tabbed.currentPath
    /// 当前位置的 Location URI（"fs:D:/Temp" / "thispc:"）。会话恢复与调试断言都用它：
    /// 虚拟位置的 currentPath 是显示名（"此电脑"），把它回灌 navigate() 会被当成目录名。
    readonly property string locationUri: tabbed.currentLocationUri
    /// 是不是「此电脑」页面。
    readonly property bool thisPcActive: pane.locationUri === "thispc:"
    /// 此电脑页面的非空分组数（没有网络的机器只有 2 组），调试断言用。
    readonly property int thisPcGroupCount: thisPcActive && thisPcPage ? thisPcPage.groupCount : 0
    /// 此电脑页面各驱动器块的容量条几何，调试/验收断言用（见 ThisPcView.driveBars）。
    readonly property var thisPcDriveBars: thisPcActive && thisPcPage ? thisPcPage.driveBars : []
    /// 此电脑页面 6 个系统文件夹请求的图标 URL，调试/验收断言用。
    readonly property var thisPcFolderIcons: thisPcActive && thisPcPage ? thisPcPage.folderIcons : []
    /// 此电脑页上下分栏的选中集与框选状态（验收断言用）。
    readonly property var thisPcSelection: thisPcActive && thisPcPage ? thisPcPage.selectedPathsList : []
    readonly property int thisPcSelected: thisPcActive && thisPcPage ? thisPcPage.selectedCount : 0
    /// 两个分栏各自的选中数（空白单击只清一区，验收要能分别断言）。
    readonly property int thisPcTopSelected: thisPcActive && thisPcPage ? thisPcPage.topSelectedCount : 0
    readonly property int thisPcBottomSelected: thisPcActive && thisPcPage ? thisPcPage.bottomSelectedCount : 0
    readonly property bool thisPcBandActive: thisPcActive && thisPcPage ? thisPcPage.bandActive : false
    /// 两块区域的矩形，用 [x, y, w, h] 数组表示（Qt.rect 转成 JSON 会变成 null，没法断言）。
    readonly property var thisPcSplitRect: {
        if (!pane.thisPcActive || !thisPcPage) {
            return ({})
        }
        const splitter = thisPcPage.splitterHeight
        const top = thisPcPage.foldersHeight
        return ({
            "top": [0, 0, thisPcPage.width, top],
            "splitter": [0, top, thisPcPage.width, splitter],
            "bottom": [0, top + splitter, thisPcPage.width, thisPcPage.height - top - splitter]
        })
    }
    /// 上下分栏比例（默认 40/60），拖动后写回并进会话。
    property real thisPcSplitRatio: 0.4
    /// DEV ONLY：无鼠标验证框选用。跑一次真实框选（与鼠标同一条 applyBand 路径），
    /// 返回选中的行数与路径；正式交互不调用它。
    readonly property var thisPcLastBandProbe: thisPcActive && thisPcPage
                                               ? thisPcPage.lastBandProbe : ({})
    function thisPcBandProbe(region) {
        return pane.thisPcActive && thisPcPage
               ? thisPcPage.runBandProbe(region) : ({ "count": 0, "paths": [] })
    }
    /// DEV ONLY：只清一个分栏（走和"空白单击"同一个函数），返回清空后的两区计数。
    function clearThisPcRegion(region) {
        return pane.thisPcActive && thisPcPage
               ? thisPcPage.clearRegionSelection(region)
               : ({ "cleared": false, "region": String(region) })
    }
    /// 此电脑页改选中集后同步一次预览的"正在预览项"。
    function syncThisPcSelection() {
        pane.previewingPath = pane.thisPcActive && thisPcPage
                              ? thisPcPage.selectedPathsList.length > 0
                                ? thisPcPage.selectedPathsList[0] : ""
                              : pane.previewingPath
    }
    /// 进此电脑页面前用户的排序列。分组页必须用 sortKey "none" 保持源的行顺序，
    /// 否则组边界与行号对不上；退出时把用户的排序还原。
    property string fsSortKey: "name"
    readonly property bool canGoBack: tabbed.canGoBack
    readonly property bool canGoForward: tabbed.canGoForward
    readonly property var fileModel: tabbed.current
    readonly property string selectionPath: pane.thisPcActive && thisPcPage
                                             ? (thisPcPage.selectedPathsList.length > 0
                                                ? thisPcPage.selectedPathsList[0] : "")
                                             : privateState.selectionPath
    /// 正在预览的那一项。可能不是选中项——图片查看器左右翻页只移动预览、不动选中集，
    /// 所以它必须是与 selectionPath 并列的独立输入，gutter 里的小眼睛画的就是它。
    property string previewingPath: ""
    readonly property var crumbs: tabbed.breadcrumbs
    readonly property int selectedCount: pane.thisPcActive && thisPcPage
                                          ? thisPcPage.selectedCount : privateState.selectedCount
    property string pendingReveal: ""
    property int revealAttempts: 0
    property bool addressEditing: false
    /// 分栏按钮只在活动窗格里露出；enable 与否由布局层按窗格尺寸和总数算好。
    property bool showSplitButtons: false
    property bool canSplitRow: false
    property bool canSplitColumn: false
    /// 窗格变窄时先丢掉"修改时间/类型"两列，名称与大小优先。
    readonly property bool narrow: width < 720
    /// 当前视图的竖向滚动偏移。框选要把起点锚在内容里，就必须能读到它；
    /// 这是个绑定，会跟着 contentY 走，所以 PaneArea 每帧读到的都是最新值。
    readonly property real scrollOffset: {
        const view = pane.activeFileView()
        return view.contentY
    }

    /// 框选交给工作区（PaneArea）统一做：矩形要能跨出窗格（按住 Alt）、视觉层也在那一层。
    /// bandController 为 null 时框选关闭（正常运行时 PaneHost 一定会传）。
    property var bandController: null
    property string bandPaneId: ""
    property bool bandActive: false
    /// 按下时是否按着 Ctrl：决定"点空白"是清空还是保留。
    property bool ctrlAtPress: false
    /// 这次按下是不是落在"已选中"的行上：是则拖动＝拖放，否则拖动＝框选。
    property bool rowDragMode: false
    /// 已选中行上按下时暂存的行号，松开（未拖动）时才执行收缩/取消选中。
    property int pendingRowPress: -1

    /// 列表左侧的固定空白：行的命中区与高亮都从这里开始，于是贴着左边缘也能起手拖框，
    /// 而不会先落到某一行上。列头与行内容的缩进在此基础上叠加。
    /// 加宽到 28 DIP 是为了放"正在预览"的小眼睛：它得自成一块视觉区，
    /// 不能跟行首的类型图标挤在一起，否则分不清哪个是预览、哪个是文件类型。
    readonly property int gutter: 28

    signal activated()
    /// 请求把本窗格一分为二，orientation 取 "row"（左右）或 "column"（上下）。
    signal splitRequested(string orientation)
    /// 本窗格只剩一个页签时又有人要关它：交给布局层决定是移除窗格还是拒绝。
    signal lastTabCloseRequested()
    signal filesDropped(var paths)
    signal copyRequested(bool cut)
    signal pasteRequested()
    signal renameRequested()
    /// 移到回收站（可撤销）。
    signal deleteRequested()
    /// 永久删除：窗格只负责上报，确认框与真正的删除都在 Main.qml。
    /// 这样"是否需要确认"这个安全判断只有一处，不会因为多一个入口就漏掉。
    signal permanentDeleteRequested()
    signal newFolderRequested()
    /// 「在新分栏打开」：窗格只上报目标与方向，拆分布局是 Main 的职责。
    signal openInNewPaneRequested(string target, string orientation)

    /// 删除后要落到的行号（等模型重新加载完再选中，见 applyPendingDeleteSelection）。
    /// 由 Main.qml 在发起删除前通过 rememberDeleteAnchor() 记下。
    property int pendingDeleteIndex: -1

    /// 视图区里的键盘删除入口。
    ///
    /// 为什么还要在窗口级 Shortcut 之外再写一遍：Shortcut 是窗口级的，只要焦点在窗口里
    /// 就会响应，所以那里必须靠 fileViewFocused() 兜着；而 Key 事件只会沿着焦点链传到
    /// 本窗格，天然就是"焦点在视图里"的语义。两条路径都做，任何一条被其它 Shortcut
    /// 抢掉时删除都还能用。
    Keys.onPressed: function (event) {
        if (event.key !== Qt.Key_Delete || pane.selectedCount === 0) {
            return
        }
        // 地址栏/筛选框都在本窗格内部：它们自己会消费 Delete，这里再兜一道，
        // 免得"编辑路径时按 Delete"被当成删文件。
        if (pane.addressEditing) {
            return
        }
        const focused = pane.activeFocusItem
        if (focused && focused.text !== undefined) {
            return
        }
        if ((event.modifiers & Qt.ShiftModifier) !== 0) {
            pane.permanentDeleteRequested()
        } else {
            pane.deleteRequested()
        }
        event.accepted = true
    }

    padding: 0
    /// frameless 之后窗口底色不再兜底，面板必须自己给底色：Mica 开启时留 20% 让系统背景透出，
    /// 关闭时用原来的不透明深色。列表行的高亮/选中色保持不透明，文字对比度不变。
    background: Rectangle { color: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b" }

    readonly property color panelColor: micaEnabled ? Qt.rgba(0.10588, 0.10588, 0.10588, surfaceAlpha) : "#1b1b1b"
    // 列头比面板亮一档，透明度跟面板一起自适应（surfaceAlpha 来自壁纸亮度）。
    readonly property color headerColor: micaEnabled
                                          ? (activePane ? Qt.rgba(0.14902, 0.14902, 0.14902, surfaceAlpha)
                                                        : Qt.rgba(0.11765, 0.11765, 0.11765, surfaceAlpha))
                                          : (activePane ? "#262626" : "#1e1e1e")

    DirectoryModel {
        id: dirModel
    }

    TabbedDirectory {
        id: tabbed
    }

    /// 地址栏里 shell:<KnownFolder> 要翻译成真实目录，借常用位置表（与侧栏同一份数据）。
    SystemPlaces {
        id: placesModel
    }

    QtObject {
        id: privateState
        property string selectionPath: ""
        property var selection: ({})
        property int anchorIndex: -1
        property int selectedCount: 0
        /// selectedRows() 的缓存：state 每次会读 selectedRows + accentBarRows，
        /// 两次都摊平 10 万行的话光一次 state 就要 400ms。按"选中表对象 + 选中数"作缓存键，
        /// 选中集一变（每次都是新对象）自然失效。
        property var rowsCache: []
        property var rowsCacheSource: null
        property int rowsCacheCount: -1
        /// 选中表版本号：委托高亮/竖条绑定依赖它。框选增量更新时改的是同一个对象，
        /// 只赋值 selection 不会通知（同一个引用），必须靠版本号推进来重算。
        property int selectionVersion: 0
        /// 框选增量状态：上一次框选用的基线对象 + 上一次矩形覆盖的行区间 [first,last]。
        /// 拖动时每帧只处理区间差集，不做"复制整张选中表"的 O(选中数) 工作。
        property var bandBase: null
        property var bandRows: null
    }

    onShowHiddenChanged: {
        if (tabbed.current) {
            tabbed.current.showHidden = showHidden
        }
    }

    /// 进入/离开此电脑页面时切换排序列。
    /// 分组页必须保持数据源的行顺序（sortKey "none"）：一旦按名称重排，
    /// ThisPcSource 的 [文件夹][设备][网络] 行区间就和模型行号对不上，分组标题会串位置。
    function applyLocationSortKey() {
        if (!tabbed.current) {
            return
        }
        // 直接看 URI，不看 pane.thisPcActive：那是派生绑定，在 locationUri 的变更处理里
        // 可能还没重新求值（QML 的依赖刷新是延后的），会导致"进入此电脑却仍按名称排序"。
        if (tabbed.currentLocationUri === "thispc:") {
            if (tabbed.current.sortKey !== "none") {
                pane.fsSortKey = tabbed.current.sortKey
                tabbed.current.sortKey = "none"
            }
        } else if (tabbed.current.sortKey === "none") {
            tabbed.current.sortKey = pane.fsSortKey
        }
    }

    Connections {
        target: tabbed
        function onCurrentChanged() {
            if (tabbed.current) {
                tabbed.current.showHidden = pane.showHidden
            }
            // 切页签等于换位置：此电脑页要保持源顺序，普通目录要还原用户排序。
            pane.applyLocationSortKey()
            pane.clearSelection()
            pane.updateSelection()
        }
    }

    Connections {
        target: list
        function onCurrentIndexChanged() { pane.updateSelection() }
    }

    Connections {
        target: tabbed.current
        ignoreUnknownSignals: true
        function onCountChanged() { pane.autoSelect() }
        function onModelReset() { pane.pruneSelection(); pane.updateSelection() }
        function onLoadingChanged() {
            pane.realignCurrentToSelection()
            // finishLoad 末尾还会 applySort() 再 reset 一次模型（modelReset 会清掉当前行），
            // 所以删除落点必须延后到这一轮信号处理完之后再选，否则会被随后的 reset 抹掉。
            if (pane.pendingDeleteIndex >= 0 && tabbed.current && !tabbed.current.loading) {
                Qt.callLater(pane.applyPendingDeleteSelection)
            }
        }
    }

    /// 地址栏 / 侧栏 / 会话恢复共用的导航入口。
    /// fs 路径、UNC、Location URI（thispc:）与 shell:<KnownFolder> 都从这里进，
    /// 归一化交给 normalizeTarget()。
    function navigate(target) {
        const normalized = pane.normalizeTarget(target)
        if (normalized.length === 0) {
            return
        }
        tabbed.navigate(normalized)
    }

    /// 把用户输入归一成 TabbedDirectory 认的形式（fs 路径或 Location URI）。
    ///
    /// 只有 `shell:<KnownFolder>` 需要在这里翻译：Location::fromUri() 只认 scheme 前缀，
    /// 不认 Shell 的 KnownFolder 名，直接丢进去会被当成一个叫 "shell:Downloads" 的目录。
    /// 映射按 SystemPlaces.places 的顺序（主目录 → 桌面 → 文档 → 下载 → 图片 → 音乐 → 视频），
    /// 两边同源于 platform/system_places.cpp；那边增删条目时这里要跟着改。
    function normalizeTarget(target) {
        let text = (target || "").trim()
        // 资源管理器"复制路径"会带引号，粘进地址栏时先摘掉。
        if (text.length >= 2 && text.charAt(0) === '"' && text.charAt(text.length - 1) === '"') {
            text = text.substring(1, text.length - 1).trim()
        }
        const lower = text.toLowerCase()
        if (lower === "thispc:" || lower === "此电脑" || lower === "this pc") {
            return "thispc:"
        }
        if (lower.startsWith("shell:")) {
            const knownFolders = {
                "favorites": 0, "profile": 0, "desktop": 1,
                "documents": 2, "personal": 2, "downloads": 3,
                "pictures": 4, "mypictures": 4, "music": 5, "mymusic": 5,
                "videos": 6, "myvideo": 6
            }
            const key = lower.substring(6)
            const places = placesModel.places
            if (knownFolders.hasOwnProperty(key) && knownFolders[key] < places.length) {
                return places[knownFolders[key]].path
            }
            // 不认识的 shell: 名字不跳转，地址栏退回当前路径（比跑到不存在的目录干净）。
            return ""
        }
        return text
    }

    /// 地址栏在"面包屑态"和"输入态"之间切换；输入态退出时恢复面包屑。
    /// 进入编辑就全选：用户几乎总是要"换成另一个路径"，全选之后直接敲键即可覆盖，
    /// 不用先按 Ctrl+A 或手动拖选。
    function beginAddressEdit() {
        addressEditing = true
        addressEdit.text = currentPath
        addressEdit.forceActiveFocus()
        addressEdit.selectAll()
    }

    /// 放弃输入：输入框内容必须退回当前路径。
    /// 不这样做的话，下一次进入编辑会因为"先设 text 再聚焦"而看似正常，
    /// 但失焦那一瞬间用户还能从输入框里读到一个没提交的半截路径，容易误以为已经跳转。
    function endAddressEdit() {
        addressEditing = false
        addressEdit.text = currentPath
    }

    /// 回车提交。校验走 FileInspector.info()：它内部是 QFileInfo，路径不存在时返回空表。
    /// 无效路径不弹窗、不发错误——面包屑已经显示着真实位置，退回它本身就是最清楚的反馈。
    function commitAddressEdit() {
        const target = pane.normalizeTarget(addressEdit.text)
        let valid = false
        if (target.length > 0) {
            // Location URI 的有效性交给数据层判断，别拿 QFileInfo 去判。
            const isUri = target === "thispc:" || target.startsWith("fs:")
                          || target.startsWith("recycle:") || target.startsWith("search:")
            if (isUri) {
                valid = true
            } else {
                const info = inspector.info(target)
                valid = info && info.name !== undefined && info.isDir === true
            }
        }
        addressEditing = false
        addressEdit.text = currentPath
        if (valid) {
            navigate(target)
        }
    }
    function goBack() { tabbed.goBack() }
    function goForward() { tabbed.goForward() }
    /// 上一级。驱动器根（"D:/"）的上一级是「此电脑」，与资源管理器一致。
    function goUp() {
        if (pane.thisPcActive) {
            return
        }
        if (/^[A-Za-z]:[\/]?$/.test(tabbed.currentPath)) {
            navigate("thispc:")
            return
        }
        tabbed.goUp()
    }
    function reload() { tabbed.reload() }
    /// 默认在"当前位置的 URI"上新开标签：虚拟位置（thispc:）的 currentPath 是显示名
    /// "此电脑"，拿它当 target 会被当成一个叫"此电脑"的目录。URI 才是不丢信息的表示。
    function addTab(target) { tabbed.addTab(target === undefined ? tabbed.currentLocationUri : target) }

    /// 把 fs 路径 / Location URI 归一成 URI（分栏与 paneStates 只存 URI）。
    function normalizeLocationUri(target) { return tabbed.normalizeUri(target) }
    /// 关页签的统一入口。窗格里最后一个页签不能直接关：交给布局层决定是
    /// "整格消失"（还有别的窗格）还是"什么都不做"（只有这一个窗格）。
    function requestCloseTab(index) {
        if (tabbed.count <= 1) {
            lastTabCloseRequested()
            return
        }
        tabbed.closeTab(index)
    }
    function closeCurrentTab() { requestCloseTab(tabbed.currentIndex) }
    function serializeTabs() { return tabbed.serialize() }
    function restoreTabs(state) { if (state && state.length > 0) { tabbed.restore(state) } }
    function initDefaultPath() { if (initialPath.length > 0) { tabbed.navigate(initialPath) } }

    /// 跳到某个文件所在目录并选中它（搜索结果点击用）。目录枚举是异步的，所以轮询等模型就绪。
    function revealPath(target) {
        if (!target) {
            return
        }
        const cut = Math.max(target.lastIndexOf("/"), target.lastIndexOf("\\"))
        if (cut <= 0) {
            return
        }
        pendingReveal = target
        revealAttempts = 0
        navigate(target.substring(0, cut))
        revealPoll.restart()
    }

    Timer {
        id: revealPoll
        interval: 150
        repeat: true
        onTriggered: {
            if (++pane.revealAttempts > 25) {
                stop()
                pane.pendingReveal = ""
                return
            }
            if (!tabbed.current || pane.pendingReveal.length === 0) {
                return
            }
            const index = tabbed.current.indexOfPath(pane.pendingReveal)
            if (index >= 0) {
                stop()
                pane.setCurrentIndex(index)
                pane.selectOnly(index)
                const view = pane.activeFileView()
                view.positionViewAtIndex(index, ListView.Center)
                pane.pendingReveal = ""
            }
        }
    }

    function currentIndex() {
        return pane.activeFileView().currentIndex
    }

    /// 当前视图的"当前行"。选中集为空时它必须为 -1（由 updateSelection 保证）。
    readonly property int currentRowIndex: {
        const view = pane.activeFileView()
        return view ? view.currentIndex : -1
    }

    /// 当前目录里被选中的行号。选中真相是 privateState.selection（路径集合），
    /// 这里只是按当前模型行序摊平成行号数组，供 state/探针断言。
    ///
    /// 性能约束（10 万项目录）：
    /// - 空选区直接返回 []，绝不为一次 state 遍历全表；
    /// - 大选区（>16 行）不摊平：10 万项的行号数组既算不动也传不动（state 往返 ≤20ms）；
    ///   断言用小选区即可（框选 3~9 行），大选区看 selectedCount；
    /// - 小选区用 C++ 的 indexOfPath 反查（O(K×N) 但 K≤16），而不是遍历全表 O(N)；
    /// - 结果按"选中表对象 + 选中数"缓存：accentBarRows 紧接着再问一次时直接复用。
    function selectedRows() {
        const rows = []
        if (!tabbed.current || privateState.selectedCount === 0) {
            return rows
        }
        if (privateState.rowsCacheSource === privateState.selection
                && privateState.rowsCacheCount === privateState.selectedCount) {
            return privateState.rowsCache
        }
        if (privateState.selectedCount > 16) {
            privateState.rowsCache = rows
            privateState.rowsCacheSource = privateState.selection
            privateState.rowsCacheCount = privateState.selectedCount
            return rows
        }
        for (const key in privateState.selection) {
            if (privateState.selection[key] === true) {
                const index = tabbed.current.indexOfPath(key)
                if (index >= 0) {
                    rows.push(index)
                }
            }
        }
        rows.sort(function (a, b) { return a - b })
        privateState.rowsCache = rows
        privateState.rowsCacheSource = privateState.selection
        privateState.rowsCacheCount = privateState.selectedCount
        return rows
    }

    /// 会画左侧竖条的行号。竖条只表达选中，且只有详情列表画它（网格/双栏没有这条）；
    /// state 用它断言 accentBarRows ⊆ selectedRows，框选后两者应完全一致。
    function accentBarRows() {
        if (pane.viewMode !== "details" || pane.fileZoomLevel !== -1) {
            return []
        }
        return pane.selectedRows()
    }

    /// DEV ONLY：框选探针（debug-pipe 的 bandSelect 命令）。按行号选中前 count 行，
    /// 与鼠标框选得到的选中集等价；返回 state 同款字段供断言。
    /// 注意：上面 probeBandSelectRows 是"框选 1000 行耗时"的另一条探针，别混用。
    function bandSelectRows(count) {
        const started = Date.now()
        const total = tabbed.current ? tabbed.current.count : 0
        const n = Math.max(0, Math.min(Number(count) || 0, total))
        const map = ({})
        for (let i = 0; i < n; ++i) {
            map[tabbed.current.pathAt(i)] = true
        }
        privateState.selection = map
        privateState.anchorIndex = n > 0 ? 0 : -1
        syncSelectionCount()
        const selectMs = Date.now() - started
        const currentStarted = Date.now()
        pane.setCurrentIndex(n > 0 ? n - 1 : -1)
        const currentMs = Date.now() - currentStarted
        // selectMs：构造选中集（map + 计数）；currentMs：把当前行挪到末行（会实例化一个
        // 离屏委托、刷新预览，量级和"选中"本身无关）。分开计时，避免把 UI 代价算进选区构造。
        return ({ "selectedCount": pane.selectedCount,
                  "selected": pane.selectedPaths(),
                  "selectedRows": pane.selectedRows(),
                  "accentBarRows": pane.accentBarRows(),
                  "currentIndex": pane.currentRowIndex,
                  "selectMs": selectMs,
                  "currentMs": currentMs,
                  "buildMs": Date.now() - started })
    }

    /// DEV ONLY：框选拖拽探针（debug-pipe 的 bandDragProbe 命令）。模拟"按住向下拖"：
    /// 每步把矩形高度增加 dy，走与鼠标框选完全相同的 selectRowsInRect 路径（含 base 语义），
    /// 但不注入任何鼠标事件。返回每步耗时统计，是量化拖动卡顿的唯一口径。
    function bandDragProbe(steps, dy) {
        const view = pane.activeFileView()
        if (!view || !tabbed.current || tabbed.current.count <= 0) {
            return ({ "steps": 0, "totalMs": 0, "maxStepMs": 0, "avgStepMs": 0,
                      "selectedCount": pane.selectedCount })
        }
        const n = Math.max(1, Math.min(Number(steps) || 30, 300))
        const stepPx = Number(dy) > 0 ? Number(dy) : 8
        const base = pane.selectionSnapshot()
        const times = []
        const started = Date.now()
        for (let i = 1; i <= n; ++i) {
            const t0 = Date.now()
            pane.selectRowsInRect(Qt.rect(0, 0, view.width, i * stepPx), base)
            times.push(Date.now() - t0)
        }
        const totalMs = Date.now() - started
        let maxStepMs = 0
        let sum = 0
        for (let i = 0; i < times.length; ++i) {
            if (times[i] > maxStepMs) {
                maxStepMs = times[i]
            }
            sum += times[i]
        }
        return ({ "steps": n, "totalMs": totalMs, "maxStepMs": maxStepMs,
                  "avgStepMs": sum / times.length,
                  "selectedCount": pane.selectedCount,
                  "selectedRows": pane.selectedRows(),
                  "accentBarRows": pane.accentBarRows(),
                  "visibleDelegateCount": pane.visibleDelegateCount,
                  "rowHeight": view.contentHeight / tabbed.current.count })
    }

    function setCurrentIndex(index) {
        pane.activeFileView().currentIndex = index
        updateSelection()
    }

    function isRowSelected(index) {
        if (!tabbed.current || index < 0 || index >= tabbed.current.count) {
            return false
        }
        return privateState.selection[tabbed.current.pathAt(index)] === true
    }

    function selectedPaths() {
        // 此电脑页的选中集由页面自己维护（两个区域共用一份），不是 tabbed 模型的路径表。
        if (pane.thisPcActive && thisPcPage) {
            return thisPcPage.selectedPathsList
        }
        // 直接遍历选中表（O(选中数)），不要遍历模型行（O(总行数)）：
        // 选中集本来就是一个"路径 → true"的 map，10 万行目录下按行扫一遍要几十毫秒，
        // 而 state/复制/删除这些入口每帧都可能调它。
        const paths = []
        const selection = privateState.selection
        for (const key in selection) {
            if (selection[key] === true) {
                paths.push(key)
            }
        }
        return paths
    }

    function syncSelectionCount() {
        let count = 0
        for (const key in privateState.selection) {
            if (privateState.selection[key] === true) {
                ++count
            }
        }
        privateState.selectedCount = count
        // 选中表重建后推进版本号：委托高亮/竖条绑定依赖它（见 privateState.selectionVersion）。
        privateState.selectionVersion++
    }

    /// 清空选择必须连"当前项"一起退掉：预览绑定的是 selectionPath，而 selectionPath
    /// 跟着 currentIndex 走——只清选中表，右侧预览会继续停在刚才那个文件上。
    function clearSelection() {
        // 此电脑页：选中集在页面里，Esc 直接交给它。
        if (pane.thisPcActive && thisPcPage) {
            thisPcPage.clearSelection()
            pane.syncThisPcSelection()
            return
        }
        // Esc 会在拖动途中走到这里：框选虽然还没松手，但内容已经不该继续自动滚了。
        if (pane.bandActive && pane.bandController) {
            pane.bandController.suppressAutoScroll()
        }
        privateState.selection = ({})
        privateState.anchorIndex = -1
        privateState.selectedCount = 0
        privateState.selectionVersion++
        setCurrentIndex(-1)
    }

    /// 框选自动滚动用：按增量直接挪 contentY，返回是否真的挪动了。
    ///
    /// 这里刻意不走 SmoothScrollBar 的动画入口——那边是"目标值 + 动画"，
    /// 逐个 16ms 帧反复重启动画只会被抹平成一跳一跳；框选要的是稳定匀速的累加。
    /// 内容不超出时直接返回 false，调用方据此自然停手。
    function scrollBy(delta) {
        const view = pane.activeFileView()
        const span = view.contentHeight - view.height
        if (span <= 0 || delta === 0) {
            return false
        }
        const next = Math.max(0, Math.min(span, view.contentY + delta))
        if (Math.abs(next - view.contentY) < 0.01) {
            return false
        }
        view.contentY = next
        return true
    }

    /// DEV ONLY：对当前视图的滚动条注入一次滚轮（angleDelta 语义），返回前后 contentY、
    /// 是否带动画、以及当前 smooth/adaptive 参数。用来断言 scroll.smooth=false 一次到位。
    function devScrollOnce(angleDeltaY) {
        const bar = pane.activeFileScroll()
        return bar ? bar.devWheelOnce(Number(angleDeltaY)) : ({})
    }

    /// DEV ONLY：当前视图滚动条的速度自适应状态 + 慢/快节奏探针（走 debug-pipe 的 state 断言）。
    /// 探针用临时估计器重放节奏，不会带歪真实手感；生产路径不调用。
    /// 外面包 try/catch：它是纯诊断字段，探针内部出问题不该把整个 state 拖成空表
    /// （state 里一个有问题的取值会让 40 个字段一起消失）。出错时把异常文本放进 error 字段。
    function scrollDebugSnapshot() {
        try {
            const scroll = pane.activeFileScroll()
            return scroll ? scroll.devWheelProbe() : ({})
        } catch (error) {
            return ({ "error": String(error) })
        }
    }

    function selectOnly(index) {
        const map = ({})
        if (tabbed.current && index >= 0 && index < tabbed.current.count) {
            map[tabbed.current.pathAt(index)] = true
        }
        privateState.selection = map
        privateState.anchorIndex = index
        syncSelectionCount()
    }

    function toggleRow(index) {
        if (!tabbed.current || index < 0 || index >= tabbed.current.count) {
            return
        }
        const path = tabbed.current.pathAt(index)
        const map = ({})
        for (const key in privateState.selection) {
            if (privateState.selection[key] === true && key !== path) {
                map[key] = true
            }
        }
        if (privateState.selection[path] !== true) {
            map[path] = true
        }
        privateState.selection = map
        privateState.anchorIndex = index
        syncSelectionCount()
    }

    function selectRangeTo(index, additive) {
        if (!tabbed.current || index < 0 || index >= tabbed.current.count) {
            return
        }
        const anchor = privateState.anchorIndex >= 0 ? privateState.anchorIndex : index
        const map = ({})
        if (additive) {
            for (const key in privateState.selection) {
                if (privateState.selection[key] === true) {
                    map[key] = true
                }
            }
        }
        for (let i = Math.min(anchor, index); i <= Math.max(anchor, index); ++i) {
            map[tabbed.current.pathAt(i)] = true
        }
        privateState.selection = map
        syncSelectionCount()
    }

    /// DEV ONLY：量一次"框选 1000 行"的耗时（几何区间 → 选择集 → 计数），给验收数字用。
    /// 不模拟鼠标：直接调框选松开时走的同一条 selectRangeTo 路径，量完把选择恢复回去。
    function probeBandSelectRows(rowCount) {
        if (!tabbed.current || tabbed.current.count <= 0) {
            return -1
        }
        const snapshot = pane.selectionSnapshot()
        const currentPath = privateState.selectionPath
        const index = Math.min(Math.max(0, rowCount - 1), tabbed.current.count - 1)
        const started = Date.now()
        pane.selectRangeTo(index, false)
        const elapsed = Date.now() - started
        pane.applySelection(snapshot)
        privateState.selectionPath = currentPath
        return elapsed
    }

    function selectAllRows() {
        // 此电脑页：Ctrl+A 是"整页全选"（两个区域一起），语义与文件列表面向整个视图一致。
        if (pane.thisPcActive && thisPcPage) {
            thisPcPage.selectAll()
            pane.syncThisPcSelection()
            return
        }
        if (!tabbed.current) {
            return
        }
        const map = ({})
        for (let i = 0; i < tabbed.current.count; ++i) {
            map[tabbed.current.pathAt(i)] = true
        }
        privateState.selection = map
        privateState.anchorIndex = 0
        syncSelectionCount()
    }

    /// 把一个 item 内的点换算到工作区坐标，交给 PaneArea 画框。
    function bandPoint(item, x, y) {
        return pane.bandController ? item.mapToItem(pane.bandController, x, y) : Qt.point(x, y)
    }

    /// 跨 split 框选：PaneArea 传进来的矩形是窗格坐标，这里换算到列表/图标视图坐标再选。
    function selectRowsInPaneRect(x, y, w, h, base) {
        const view = pane.activeFileView()
        const origin = view.mapFromItem(pane, x, y)
        selectRowsInRect(Qt.rect(origin.x, origin.y, w, h), base)
    }

    /// 恢复成某个选择快照：跨 split 框选时松开 Alt，其它窗格要退回基线。
    function applySelection(snapshot) {
        const map = ({})
        if (snapshot) {
            for (const key in snapshot) {
                if (snapshot[key] === true) {
                    map[key] = true
                }
            }
        }
        privateState.selection = map
        privateState.anchorIndex = -1
        syncSelectionCount()
    }

    /// 把落在 rect 里的行并进 base 集合（拖动过程中用基线集合，避免反复叠加旧结果）。
    ///
    /// 这里按几何算索引区间，**不再遍历 view.itemAtIndex()**：委托只为可视区域实例化，
    /// 屏幕外拿到的是 null。框选配合自动滚动滚出视口再滚回来时，那些行永远选不上——
    /// 选择结果会取决于"当时哪几行恰好可见"，而不是框住了什么。
    ///
    /// rect 是视口坐标，而行/格子的位置存在内容坐标里，所以先加 contentY 换算成内容区间；
    /// 用 floor 取边界，让"恰好贴边"的行也算命中（与原实现的重叠判定一致）。
    function selectRowsInRect(rect, base) {
        if (!tabbed.current) {
            return
        }
        const count = tabbed.current.count
        const view = pane.activeFileView()
        const map = ({})
        if (base) {
            for (const key in base) {
                if (base[key] === true) {
                    map[key] = true
                }
            }
        }
        // 空目录：没有可选的行，结果就是基线本身（与改造前一致）。
        if (count <= 0) {
            privateState.selection = map
            syncSelectionCount()
            return
        }

        const top = rect.y + view.contentY
        const bottom = top + rect.height

        if (pane.viewMode === "icons") {
            // 网格：每行 cols 个格子，先把矩形换算成行列区间，再逐行逐列落索引。
            // 网格不做增量（行数少、列区间会让差集计算复杂）；同时清掉增量状态，
            // 避免下一次切回列表时拿网格的区间做差集。
            const cols = Math.max(1, Math.floor(view.width / view.cellWidth))
            const rowHeight = view.cellHeight
            const lastRow = Math.floor((count - 1) / cols)
            const firstRow = Math.max(0, Math.floor(top / rowHeight))
            const lastRowInRect = Math.min(lastRow, Math.floor(bottom / rowHeight))
            const firstCol = Math.max(0, Math.floor(rect.x / view.cellWidth))
            const lastCol = Math.min(cols - 1, Math.floor((rect.x + rect.width) / view.cellWidth))
            for (let row = firstRow; row <= lastRowInRect; ++row) {
                for (let col = firstCol; col <= lastCol; ++col) {
                    const index = row * cols + col
                    if (index >= 0 && index < count) {
                        map[tabbed.current.pathAt(index)] = true
                    }
                }
            }
            privateState.bandBase = null
            privateState.bandRows = null
            privateState.selection = map
            syncSelectionCount()
            return
        }

        // 列表 / 双栏：行高按"内容总高 / 行数"反推，行高将来变了这里不用跟着改。
        const rowHeight = view.contentHeight / count
        if (rowHeight <= 0) {
            privateState.selection = map
            syncSelectionCount()
            return
        }
        const first = Math.max(0, Math.floor(top / rowHeight))
        const last = Math.min(count - 1, Math.floor(bottom / rowHeight))

        // 增量路径：同一个拖动（base 引用不变）且上一帧区间还在 → 只处理两帧区间的差集。
        // 这样每帧代价是 O(|Δ区间|)，不随"已选中的总行数"增长（10 万行框选不退化）。
        const prev = privateState.bandRows
        if (base === privateState.bandBase && prev !== null) {
            if (first === prev[0] && last === prev[1]) {
                return
            }
            const sel = privateState.selection
            let selected = privateState.selectedCount
            for (let i = prev[0]; i <= prev[1]; ++i) {
                if (i >= first && i <= last) {
                    continue
                }
                const path = tabbed.current.pathAt(i)
                if (sel[path] === true && !(base && base[path] === true)) {
                    delete sel[path]
                    --selected
                }
            }
            for (let i = first; i <= last; ++i) {
                if (i >= prev[0] && i <= prev[1]) {
                    continue
                }
                const path = tabbed.current.pathAt(i)
                if (sel[path] !== true) {
                    sel[path] = true
                    ++selected
                }
            }
            privateState.selectedCount = selected
            privateState.selectionVersion++
            privateState.bandRows = [first, last]
            return
        }

        // 全量路径：新拖动（base 变化）或第一次框选，按"基线 + 矩形覆盖行区间"重建。
        for (let index = first; index <= last; ++index) {
            map[tabbed.current.pathAt(index)] = true
        }
        privateState.selection = map
        privateState.bandBase = base
        privateState.bandRows = [first, last]
        syncSelectionCount()
    }

    /// 模型异步填充 + 排序后，选择集合是路径、currentIndex 是行号，两者可能错位；载入结束对齐一次。
    function selectionSnapshot() {
        const map = ({})
        for (const key in privateState.selection) {
            if (privateState.selection[key] === true) {
                map[key] = true
            }
        }
        return map
    }

    function realignCurrentToSelection() {
        if (!tabbed.current || tabbed.current.loading) {
            return
        }
        const paths = selectedPaths()
        if (paths.length !== 1) {
            return
        }
        const index = tabbed.current.indexOfPath(paths[0])
        if (index >= 0 && index !== currentIndex()) {
            setCurrentIndex(index)
        }
    }

    function pruneSelection() {
        if (!tabbed.current) {
            clearSelection()
            return
        }
        const map = ({})
        let changed = false
        for (const key in privateState.selection) {
            if (privateState.selection[key] === true) {
                if (tabbed.current.indexOfPath(key) >= 0) {
                    map[key] = true
                } else {
                    changed = true
                }
            }
        }
        if (changed) {
            privateState.selection = map
            syncSelectionCount()
        }
    }

    function handleRowPress(index, modifiers) {
        const ctrl = (modifiers & Qt.ControlModifier) !== 0
        const shift = (modifiers & Qt.ShiftModifier) !== 0
        if (shift) {
            selectRangeTo(index, ctrl)
        } else if (ctrl) {
            toggleRow(index)
        } else {
            selectOnly(index)
        }
        setCurrentIndex(index)
    }

    function selectedPath() {
        const paths = selectedPaths()
        return paths.length > 0 ? paths[0] : ""
    }

    function selectedName() {
        const index = tabbed.current ? tabbed.current.indexOfPath(selectedPath()) : -1
        return index >= 0 ? tabbed.current.nameAt(index) : ""
    }

    /// 只有"恰好选中一项且它是目录"才算目录选中：与 selectedPath() 同源，避免两者指向不同行。
    function selectedIsDir() {
        const paths = selectedPaths()
        if (!tabbed.current || paths.length !== 1) {
            return false
        }
        const index = tabbed.current.indexOfPath(paths[0])
        return index >= 0 && tabbed.current.isDirAt(index)
    }

    /// 双击 / 回车：目录进去，文件交给系统默认程序打开。
    /// 用 Qt.openUrlExternally（底层是 QDesktopServices），不必为"打开"另加一层 C++。
    function openRow(row) {
        if (!tabbed.current || row < 0 || row >= tabbed.current.count) {
            return
        }
        const target = tabbed.current.pathAt(row)
        if (tabbed.current.isDirAt(row)) {
            navigate(target)
            return
        }
        openExternally(target)
    }

    function openExternally(target) {
        if (!target || target.length === 0) {
            return
        }
        // 逐段编码：文件名里可能有空格、中文、# 之类，整串 encodeURI 会把 # 当锚点。
        const encoded = target.split("\\").join("/").split("/").map(encodeURIComponent).join("/")
        Qt.openUrlExternally("file:///" + encoded)
    }

    function updateSelection() {
        const index = currentIndex()
        // 没有选中集时，currentIndex 不该停在任何行上：模型重载/行数变化后视图会把
        // currentIndex 留成旧值（甚至 clamp 到 0），旧版竖条按它画就出现"条亮着但行
        // 没选中"，框选也清不掉。这里统一归位；选中真相只有 privateState.selection。
        if (!pane.thisPcActive && privateState.selectedCount === 0 && index >= 0) {
            const view = pane.activeFileView()
            if (view) {
                view.currentIndex = -1
            }
            privateState.selectionPath = ""
            return
        }
        if (!tabbed.current || index < 0 || index >= tabbed.current.count) {
            privateState.selectionPath = ""
        } else {
            privateState.selectionPath = tabbed.current.pathAt(index)
        }
    }

    /// 记下被删块的第一行，作为删除后要落到的位置（Explorer 语义）。
    function rememberDeleteAnchor() {
        if (!tabbed.current) {
            pendingDeleteIndex = -1
            return
        }
        for (let i = 0; i < tabbed.current.count; ++i) {
            if (privateState.selection[tabbed.current.pathAt(i)] === true) {
                pendingDeleteIndex = i
                return
            }
        }
        pendingDeleteIndex = -1
    }

    /// 模型重新加载完成后，在原位选中"顶上来的那一项"；删的是末尾几项就退到末行。
    /// 返回 true 表示这次自动选中已经由删除落点决定，调用方不要再选第 0 行。
    function applyPendingDeleteSelection() {
        if (pendingDeleteIndex < 0 || !tabbed.current || tabbed.current.loading) {
            return false
        }
        const total = tabbed.current.count
        const target = total > 0 ? Math.min(pendingDeleteIndex, total - 1) : -1
        pendingDeleteIndex = -1
        if (target < 0) {
            clearSelection()
            return true
        }
        setCurrentIndex(target)
        selectOnly(target)
        const view = pane.activeFileView()
        view.positionViewAtIndex(target, pane.viewMode === "icons" || pane.fileZoomLevel === -2
                                       ? GridView.Contain : ListView.Contain)
        return true
    }

    function autoSelect() {
        // 刚删完要落到指定行：这里先别急着补选第 0 行，等模型安定下来由
        // onLoadingChanged 里的延后调用统一定位。
        if (pendingDeleteIndex >= 0) {
            return
        }
        if (!tabbed.current || tabbed.current.count <= 0) {
            return
        }
        if (screenshotMode) {
            for (let i = 0; i < tabbed.current.count; ++i) {
                if (!tabbed.current.isDirAt(i)) {
                    setCurrentIndex(i)
                    selectOnly(i)
                    return
                }
            }
            return
        }
        // Explorer 语义：进目录后不预选任何项。旧实现在这里 selectOnly(0)，于是
        // "刚进目录第一项就是选中的"；还有一半情况是 currentIndex 残留上一目录的行号，
        // 竖条按 currentIndex 画，就出现"条亮着但行没选中"（见 updateSelection 的复位）。
    }

    QtObject {
        id: palette
        readonly property color text: "#e6e6e6"
        readonly property color dim: "#9aa0a6"
        readonly property color accent: "#4c9aff"
    }

    /// 页签栏共用一份图标字体实例。FontLoader 按 source 全局去重，多一份实例只是
    /// 多一个空 QObject；放在页签外面可以避免每个页签各建一份 Icons。
    Icons {
        id: tabIcons
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        // 页签条：WinUI 3 TabView 的"选中页签从内容区长出来"。
        //
        // 为什么不用 TabButton 改样式：Fluent 风格的 TabButton 自带底色和整圈描边，
        // 改不出"选中卡片只有上/左/右三条描边、底边与下方地址栏无缝"的效果，所以这里
        // 用 Item 手绘。所有交互集中在一个 MouseArea 里判定坐标，不再往关闭按钮上叠
        // 子 MouseArea——子 MouseArea 会抢走 hover，指针移到 × 上时页签的悬停态会闪断。
        //
        // 页签条比内容区深一档：选中卡片取内容区底色（panelColor），没有这层更深的
        // 垫底就分不清卡片边界。卡片本身比页签条高 4px，多出来的部分连同下边框一起
        // 被 clip 裁掉，于是卡片底边直接落进地址栏那一行，两者是同一种颜色、没有缝。
        Rectangle {
            id: tabStrip
            Layout.fillWidth: true
            Layout.preferredHeight: 32
            color: micaEnabled ? Qt.rgba(0.07059, 0.07059, 0.07059, surfaceAlpha) : "#151515"
            clip: true

            Row {
                height: parent.height

                Repeater {
                    model: tabbed.count

                    Item {
                        id: tabItem
                        readonly property int tabIndex: index
                        readonly property bool selected: tabbed.currentIndex === tabIndex
                        readonly property string tabTitle: tabbed.titles.length > tabIndex ? tabbed.titles[tabIndex]
                                                                                         : qsTr("新标签")

                        width: Math.max(96, Math.min(200, tabContent.implicitWidth + 16))
                        height: tabStrip.height

                        /// 关闭区域命中判定用页签自身坐标：MouseArea 与页签同尺寸，右上角
                        /// 是 × 的 18×18 槽位，外扩 2px 让点击不必像素级瞄。
                        function closeContains(px, py) {
                            const origin = closeSlot.mapToItem(tabItem, 0, 0)
                            return px >= origin.x - 2 && px <= origin.x + closeSlot.width + 2
                                   && py >= origin.y - 2 && py <= origin.y + closeSlot.height + 2
                        }

                        // 未选中页签的悬停底：只铺一层 10% 白，不描边、不改底色。
                        Rectangle {
                            anchors.fill: parent
                            visible: !tabItem.selected
                            color: tabMouse.containsMouse ? "#1affffff" : "transparent"
                            topLeftRadius: 8
                            topRightRadius: 8
                        }

                        // 选中卡片：顶部圆角、底部平齐。多出的 4px 让 1px 下边框整个落到裁剪区
                        // 之外，留出余量是因为贴着边界裁时抗锯齿仍会把边框颜色渗回最后一行——
                        // 那样 Mica 下接缝会有一条比两侧都亮的浅线。
                        Rectangle {
                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.top: parent.top
                            height: parent.height + 4
                            visible: tabItem.selected
                            color: pane.panelColor
                            topLeftRadius: 8
                            topRightRadius: 8
                            border.width: 1
                            border.color: "#1affffff"
                        }

                        RowLayout {
                            id: tabContent
                            anchors.fill: parent
                            anchors.leftMargin: 10
                            anchors.rightMargin: 6
                            spacing: 6

                            // 页签恒指向一个目录（TabbedDirectory 的 addTab/restore 只收目录
                            // 路径），所以图标固定用 folder；document 留给将来的文件页签。
                            Label {
                                Layout.alignment: Qt.AlignVCenter
                                text: tabIcons.glyph("folder")
                                font.family: tabIcons.fontFamily
                                font.pixelSize: 14
                                color: tabItem.selected ? "#e6e6e6"
                                                        : (tabMouse.containsMouse ? "#c8ccd0" : "#9aa0a6")
                            }

                            Label {
                                Layout.fillWidth: true
                                Layout.alignment: Qt.AlignVCenter
                                text: tabItem.tabTitle
                                elide: Text.ElideRight
                                font.pixelSize: 12
                                color: tabItem.selected ? "#e6e6e6"
                                                        : (tabMouse.containsMouse ? "#c8ccd0" : "#9aa0a6")
                            }

                            // 关闭槽位恒占宽，只切换 × 的可见性：否则悬停时才出现的 × 会把
                            // 标题挤短，指针一进一出标题就左右跳。
                            Item {
                                id: closeSlot
                                readonly property bool hot: tabMouse.containsMouse
                                                                 && tabItem.closeContains(tabMouse.mouseX, tabMouse.mouseY)
                                Layout.preferredWidth: 18
                                Layout.preferredHeight: 18
                                Layout.alignment: Qt.AlignVCenter

                                Rectangle {
                                    anchors.fill: parent
                                    radius: 4
                                    color: closeSlot.hot ? "#2affffff" : "transparent"
                                }
                                Label {
                                    anchors.centerIn: parent
                                    visible: tabItem.selected || tabMouse.containsMouse
                                    text: tabIcons.glyph("dismiss")
                                    font.family: tabIcons.fontFamily
                                    font.pixelSize: 10
                                    color: tabItem.selected ? "#c8ccd0" : "#9aa0a6"
                                }
                            }
                        }

                        MouseArea {
                            id: tabMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            acceptedButtons: Qt.LeftButton | Qt.MiddleButton
                            cursorShape: Qt.PointingHandCursor

                            onClicked: function (mouse) {
                                if (tabItem.closeContains(mouse.x, mouse.y)) {
                                    pane.requestCloseTab(tabItem.tabIndex)
                                } else {
                                    tabbed.currentIndex = tabItem.tabIndex
                                }
                            }
                            onDoubleClicked: pane.requestCloseTab(tabItem.tabIndex)
                            onPressed: function (mouse) {
                                if (mouse.button === Qt.MiddleButton) {
                                    pane.requestCloseTab(tabItem.tabIndex)
                                }
                            }
                        }
                    }
                }

                // 末尾的 + ：与页签同高的 32×32 命中区，水平紧贴最后一个页签。
                Item {
                    width: 40
                    height: tabStrip.height

                    IconButton {
                        anchors.centerIn: parent
                        iconName: "add"
                        size: 32
                        iconSize: 14
                        toolTip: qsTr("新建标签")
                        focusPolicy: Qt.NoFocus
                        onClicked: pane.addTab()
                    }
                }
            }
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 34
            color: "transparent"

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 6
                anchors.rightMargin: 6
                spacing: 2

                IconButton {
                    iconName: "back"
                    size: 26
                    iconSize: 13
                    toolTip: qsTr("后退")
                    focusPolicy: Qt.NoFocus
                    enabled: pane.canGoBack
                    onClicked: pane.goBack()
                }
                IconButton {
                    iconName: "forward"
                    size: 26
                    iconSize: 13
                    toolTip: qsTr("前进")
                    focusPolicy: Qt.NoFocus
                    enabled: pane.canGoForward
                    onClicked: pane.goForward()
                }
                IconButton {
                    iconName: "up"
                    size: 26
                    iconSize: 13
                    toolTip: qsTr("上一级")
                    focusPolicy: Qt.NoFocus
                    onClicked: pane.goUp()
                }
                IconButton {
                    iconName: "refresh"
                    size: 26
                    iconSize: 13
                    toolTip: qsTr("刷新")
                    focusPolicy: Qt.NoFocus
                    onClicked: pane.reload()
                }
                Rectangle {
                    id: addressBar
                    Layout.fillWidth: true
                    Layout.preferredHeight: 24
                    radius: 4
                    clip: true
                    color: pane.addressEditing ? "#2b2b2b" : "#232323"
                    border.width: 1
                    border.color: pane.addressEditing ? palette.accent : "#3a3a3a"

                    /// 溢出判定必须量"完整面包屑"，所以另起一行隐形行去量：
                    /// 拿显示行来判会变成"折叠→变窄→判定放得下→展开→又放不下"的自我打架。
                    readonly property bool crumbsOverflow: crumbMeasure.implicitWidth > width - 12

                    /// 放得下就原样显示；放不下时保留首末两段、中间折成「…」。
                    /// 只留末段会连盘符都丢掉，只留首段又看不出当前在哪一层。
                    property var crumbView: {
                        const all = pane.crumbs
                        if (all.length === 0) {
                            return []
                        }
                        if (!crumbsOverflow || all.length <= 2) {
                            return all
                        }
                        return [all[0], { "label": "\u2026", "path": "", "ellipsis": true }, all[all.length - 1]]
                    }

                    /// 只用于量宽：始终绑完整面包屑，内容不随折叠变化。
                    Row {
                        id: crumbMeasure
                        visible: false
                        spacing: 0

                        Repeater {
                            model: pane.crumbs

                            Row {
                                spacing: 0
                                Label {
                                    text: modelData.label
                                    font.pixelSize: 11
                                    padding: 4
                                }
                                Label {
                                    text: "\u203A"
                                    font.pixelSize: 11
                                    visible: index < pane.crumbs.length - 1
                                }
                            }
                        }
                    }

                    /// 点空白进入输入态。它必须排在面包屑之前（z 序更低），
                    /// 否则会盖住每一段面包屑的命中区，点哪一段都变成"进入编辑"。
                    MouseArea {
                        anchors.fill: parent
                        visible: !pane.addressEditing
                        onClicked: pane.beginAddressEdit()

                        /// 面包屑被折叠或裁掉时，悬停这块空白仍能读出完整路径。
                        ToolTip.visible: containsMouse
                        ToolTip.text: pane.currentPath
                        ToolTip.delay: 700
                    }

                    Row {
                        id: crumbRow
                        visible: !pane.addressEditing
                        anchors.left: parent.left
                        anchors.leftMargin: 6
                        anchors.verticalCenter: parent.verticalCenter
                        spacing: 0

                        Repeater {
                            model: addressBar.crumbView

                            Row {
                                spacing: 0

                                Label {
                                    id: crumbLabel
                                    text: modelData.label
                                    font.pixelSize: 11
                                    padding: 4
                                    color: modelData.ellipsis === true
                                           ? "#7f868c"
                                           : (crumbMouse.containsMouse ? "#8ec0ff" : "#b8bdc2")

                                    MouseArea {
                                        id: crumbMouse
                                        anchors.fill: parent
                                        hoverEnabled: true
                                        enabled: modelData.ellipsis !== true
                                        cursorShape: modelData.ellipsis === true
                                                     ? Qt.ArrowCursor : Qt.PointingHandCursor
                                        onClicked: pane.navigate(modelData.path)

                                        /// 折叠后这一行本身已经读不出位置，悬停时补上完整路径；
                                        /// 未折叠的段则给出它自己指向的目录。
                                        ToolTip.visible: containsMouse
                                        ToolTip.text: modelData.ellipsis === true
                                                      ? pane.currentPath : modelData.path
                                        ToolTip.delay: 300
                                    }
                                }
                                Label {
                                    text: "\u203A"
                                    font.pixelSize: 11
                                    color: "#5a5f64"
                                    anchors.verticalCenter: parent.verticalCenter
                                    visible: index < addressBar.crumbView.length - 1
                                }
                            }
                        }
                    }

                    TextField {
                        id: addressEdit
                        anchors.fill: parent
                        visible: pane.addressEditing
                        leftPadding: 6
                        font.family: "Cascadia Mono"
                        font.pixelSize: 11
                        background: null
                        onAccepted: pane.commitAddressEdit()
                        Keys.onEscapePressed: pane.endAddressEdit()
                        onActiveFocusChanged: {
                            if (!activeFocus) {
                                pane.endAddressEdit()
                            }
                        }
                    }
                }

            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: 10
            Layout.rightMargin: 4
            Layout.topMargin: 1
            Layout.bottomMargin: 1
            spacing: 2

            Label {
                Layout.fillWidth: true
                text: tabbed.current ? (tabbed.current.loading ? qsTr("加载中…") : tabbed.current.count + qsTr(" 项")) : ""
                font.pixelSize: 11
                color: tabbed.current && tabbed.current.errorString.length > 0 ? "#e06c75" : palette.dim
            }

            TextField {
                Layout.preferredWidth: 92
                Layout.maximumWidth: 130
                implicitHeight: 22
                placeholderText: qsTr("筛选…")
                font.pixelSize: 11
                text: tabbed.current ? tabbed.current.filter : ""
                onTextChanged: if (tabbed.current) tabbed.current.filter = text
            }
            IconButton {
                iconName: "view-list"
                size: 24
                iconSize: 13
                toolTip: qsTr("详细信息")
                checkable: true
                checked: pane.viewMode === "details" && !pane.twoColumnActive
                focusPolicy: Qt.NoFocus
                onClicked: pane.applyFileZoom(-1, true)
            }
            IconButton {
                iconName: "view-grid"
                size: 24
                iconSize: 13
                toolTip: qsTr("图标")
                checkable: true
                checked: pane.viewMode === "icons"
                focusPolicy: Qt.NoFocus
                onClicked: pane.applyFileZoom(5, true)
            }
            IconButton {
                iconName: pane.showHidden ? "visible" : "hidden"
                size: 24
                iconSize: 13
                toolTip: qsTr("隐藏项")
                checkable: true
                checked: pane.showHidden
                focusPolicy: Qt.NoFocus
                /// 写回设置（所有窗格立即生效）；不回写 pane.showHidden，避免把绑定打断。
                onToggled: SettingsStore.showHidden = checked
            }
            IconButton {
                iconName: "new-folder"
                size: 24
                iconSize: 13
                toolTip: qsTr("新建文件夹")
                focusPolicy: Qt.NoFocus
                onClicked: pane.newFolderRequested()
            }
            IconButton {
                // 永久删除不放进工具栏：工具栏一眼就会被点，不可撤销的操作不该在那里。
                iconName: "delete"
                size: 24
                iconSize: 13
                enabled: pane.selectedCount > 0
                toolTip: qsTr("删除到回收站  Delete")
                focusPolicy: Qt.NoFocus
                onClicked: pane.deleteRequested()
            }

            // 分栏按钮只出现在活动窗格的工具栏：四个窗格各摆一排同样的按钮没有意义。
            IconButton {
                visible: pane.showSplitButtons
                iconName: "split-vertical"
                size: 24
                iconSize: 13
                enabled: pane.canSplitRow
                toolTip: pane.canSplitRow ? qsTr("左右分栏  Ctrl+\\")
                                          : qsTr("窗格太小或已达 4 格上限")
                focusPolicy: Qt.NoFocus
                onClicked: pane.splitRequested("row")
            }
            IconButton {
                visible: pane.showSplitButtons
                iconName: "split-horizontal"
                size: 24
                iconSize: 13
                enabled: pane.canSplitColumn
                toolTip: pane.canSplitColumn ? qsTr("上下分栏  Ctrl+Shift+\\")
                                             : qsTr("窗格太小或已达 4 格上限")
                focusPolicy: Qt.NoFocus
                onClicked: pane.splitRequested("column")
            }
        }

        /// 文件列表的列头。此电脑页面自带专属列（类型/总大小/可用空间），所以这里要让位——
        /// 两套列头叠在一起会出现"名称/大小/修改时间"和"名称/类型/总大小"互相打架。
        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: pane.viewMode === "details" && !pane.thisPcActive && !pane.twoColumnActive ? 26 : 0
            visible: pane.viewMode === "details" && !pane.thisPcActive && !pane.twoColumnActive
            color: pane.headerColor

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: pane.gutter + 10
                anchors.rightMargin: 30
                spacing: 8

                Label {
                    Layout.fillWidth: true
                    font.pixelSize: 11
                    color: palette.dim
                    text: qsTr("名称") + (tabbed.current && tabbed.current.sortKey === "name" ? (tabbed.current.sortDescending ? " ↓" : " ↑") : "")
                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: if (tabbed.current) {
                            tabbed.current.sortBy("name", tabbed.current.sortKey === "name" ? !tabbed.current.sortDescending : false)
                        }
                    }
                }
                Label {
                    Layout.preferredWidth: 70
                    horizontalAlignment: Text.AlignRight
                    font.pixelSize: 11
                    color: palette.dim
                    text: qsTr("大小") + (tabbed.current && tabbed.current.sortKey === "size" ? (tabbed.current.sortDescending ? " ↓" : " ↑") : "")
                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: if (tabbed.current) {
                            tabbed.current.sortBy("size", tabbed.current.sortKey === "size" ? !tabbed.current.sortDescending : true)
                        }
                    }
                }
                Label {
                    visible: !pane.narrow
                    Layout.preferredWidth: 108
                    font.pixelSize: 11
                    color: palette.dim
                    text: qsTr("修改时间") + (tabbed.current && tabbed.current.sortKey === "modified" ? (tabbed.current.sortDescending ? " ↓" : " ↑") : "")
                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: if (tabbed.current) {
                            tabbed.current.sortBy("modified", tabbed.current.sortKey === "modified" ? !tabbed.current.sortDescending : true)
                        }
                    }
                }
                Label {
                    visible: !pane.narrow
                    Layout.preferredWidth: 62
                    font.pixelSize: 11
                    color: palette.dim
                    text: qsTr("类型") + (tabbed.current && tabbed.current.sortKey === "type" ? (tabbed.current.sortDescending ? " ↓" : " ↑") : "")
                    MouseArea {
                        anchors.fill: parent
                        cursorShape: Qt.PointingHandCursor
                        onClicked: if (tabbed.current) {
                            tabbed.current.sortBy("type", tabbed.current.sortKey === "type" ? !tabbed.current.sortDescending : false)
                        }
                    }
                }
            }
        }

        Item {
            visible: pane.viewMode === "details" && !pane.thisPcActive && !pane.twoColumnActive
            Layout.fillWidth: true
            Layout.fillHeight: true

            // 空白区域：左键拉框选择，右键弹目录背景菜单。
            // 必须声明在 ListView 之前（z 序更低），否则会把行上的点击全部吃掉。
            MouseArea {
                id: detailsEmpty
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton | Qt.RightButton

                onPressed: function (mouse) {
                    if (mouse.button === Qt.RightButton) {
                        pane.clearSelection()
                        const globalPoint = detailsEmpty.mapToGlobal(mouse.x, mouse.y)
                        if (!shellMenu.showForFolder(pane, pane.currentPath, globalPoint.x, globalPoint.y)) {
                            contextMenu.targetIndex = -1
                            contextMenu.onEmpty = true
                            contextMenu.popup()
                        }
                        return
                    }
                    // 按下只记状态：这一下到底是"单击空白"还是"拖拽框选"，等移动超过阈值才知道。
                    // 以前按下就 clearSelection，轻点与拖框混在一起，还会先把选择闪一下清掉。
                    pane.activated()
                    pane.ctrlAtPress = (mouse.modifiers & Qt.ControlModifier) !== 0
                    pane.bandActive = true
                    if (pane.bandController) {
                        const point = pane.bandPoint(detailsEmpty, mouse.x, mouse.y)
                        pane.bandController.bandPress(pane.bandPaneId, point.x, point.y,
                                                      pane.ctrlAtPress, false)
                    }
                }
                onPositionChanged: function (mouse) {
                    if (!pane.bandActive || !pane.bandController) {
                        return
                    }
                    const point = pane.bandPoint(detailsEmpty, mouse.x, mouse.y)
                    pane.bandController.bandMove(point.x, point.y)
                }
                onReleased: function (mouse) {
                    if (!pane.bandActive) {
                        return
                    }
                    pane.bandActive = false
                    if (pane.bandController) {
                        const point = pane.bandPoint(detailsEmpty, mouse.x, mouse.y)
                        pane.bandController.bandRelease(point.x, point.y, pane.ctrlAtPress)
                    } else if (!pane.ctrlAtPress) {
                        pane.clearSelection()
                    }
                }
                /// 双击空白：清空所有窗格的选择。单击只清本窗格，而且要等 250ms——
                /// 双击的第一下会被 PaneArea 当作单击排队，双击进来时再作废。
                onDoubleClicked: if (pane.bandController) {
                    pane.bandController.clearAllPaneSelections()
                }
            }

            /// 滚轮只负责"转成位移"，真怎么滚交给滚动条：它按当前速度决定位移倍数与动画时长。
            /// 两边各自改 contentY 会互相覆盖，滚动就变成一顿一顿的。
            /// pixelDelta 只在触控板/精密滚轮上非零（是真实像素增量，精度高于刻度），滚动条优先用它。
            WheelHandler {
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: function (event) {
                    if ((event.modifiers & Qt.ControlModifier) !== 0) {
                        pane.zoomStep(event.angleDelta.y > 0 ? 1 : -1)
                        event.accepted = true
                        return
                    }
                    if (!listScroll.scrollable) {
                        return
                    }
                    listScroll.wheelBy(event.angleDelta.y, event.pixelDelta.y)
                    event.accepted = true
                }
            }

            /// 指针在视图里移动就点亮滚动条；静置由组件自己淡回半透明。
            HoverHandler {
                onPointChanged: if (listScroll.scrollable) {
                    listScroll.poke()
                }
            }

            ListView {
                id: list
                anchors.fill: parent
                clip: true
                // 只有当前视图挂模型：三个视图都绑同一个模型时，三个 DelegateModel 会各自
                // 处理每一次 rowsInserted（隐藏的那个也照做），10 万行时把主线程拖死。
                model: pane.viewMode === "details" && !pane.twoColumnActive ? tabbed.current : null
                currentIndex: -1
                interactive: false
                // 虚拟化常开：委托只在"可见区 + cacheBuffer"里存在。reuseItems 让滚出视口的
                // 委托被回收复用而不是销毁重建；cacheBuffer 取 1 屏左右（660px 视口、行高 30 →
                // 30 行 ≈ 1 屏，900px 相当于前后各留半屏），再大只是多占内存。
                reuseItems: true
                cacheBuffer: 900

            delegate: Rectangle {
                id: row

                required property int index
                required property string name
                required property string path
                required property string sizeText
                required property string modifiedText
                required property string typeText
                required property string extension
                required property bool isDir
                required property bool hidden
                required property bool isLink

                width: list.width
                height: 30
                color: "transparent"

                // 高亮与命中区都从 gutter 起：左侧这 14 DIP 始终是面板底色，任意一行的高度
                // 上都能从最左边缘起手拖框，不会先选中该行。
                Rectangle {
                    anchors.fill: parent
                    anchors.leftMargin: pane.gutter
                    // 依赖 selectionVersion：框选增量更新的是同一个选中表对象，只赋值 selection
                    // 不会通知绑定，版本号推进才能让高亮跟着区间变化重算。
                    color: privateState.selectionVersion >= 0 && privateState.selection[path] === true
                           ? (pane.activePane ? "#2f4d76" : "#3a3a3a")
                           : (rowMouse.containsMouse ? "#242424" : "transparent")
                }

                // 左侧 3 DIP 竖条只表达"这一行被选中"，不再表达 currentIndex：
                // 旧条件（list.currentIndex === index）会让"当前行"抢走选中态的视觉，
                // 出现条亮着但行没选中、框选也不消失。currentIndex 只用于键盘/滚动定位。
                Rectangle {
                    width: 3
                    height: parent.height
                    x: pane.gutter
                    color: privateState.selectionVersion >= 0 && privateState.selection[path] === true
                           && pane.activePane ? "#4c9aff" : "transparent"
                }

                // gutter 里的"正在预览"标记。它与选中态是两件事（查看器翻页会移动它却不动
                // 选中集），所以不能靠行高亮表达，只能单独画一个眼睛；宽度占满整个 gutter
                // 让字形居中，鼠标仍然落在下方的空白命中区里，框选不受影响。
                Label {
                    width: pane.gutter
                    height: parent.height
                    horizontalAlignment: Text.AlignHCenter
                    verticalAlignment: Text.AlignVCenter
                    visible: pane.previewingPath.length > 0 && pane.previewingPath === path
                    text: tabIcons.glyph("visible")
                    font.family: tabIcons.fontFamily
                    font.pixelSize: 12
                    color: pane.activePane ? "#8ec0ff" : "#9aa0a6"
                }

                RowLayout {
                    anchors.fill: parent
                    anchors.leftMargin: pane.gutter + 10
                    anchors.rightMargin: 30
                    spacing: 8

                    Image {
                        // 快捷方式/符号链接要戴角标，只能按路径问 shell（按扩展名那套认不出重解析点）。
                        source: isLink
                                ? ("image://shell-icon-path/" + encodeURIComponent(path) + "?badge=1")
                                : ("image://shell-icon/" + (isDir ? "folder" : (extension.length > 0 ? extension : "file")))
                        sourceSize.width: 16
                        sourceSize.height: 16
                        Layout.preferredWidth: 18
                        Layout.preferredHeight: 18
                        fillMode: Image.PreserveAspectFit
                        smooth: true
                        opacity: hidden ? 0.55 : 1.0
                    }
                    Label {
                        text: name
                        elide: Text.ElideRight
                        Layout.fillWidth: true
                        color: hidden ? "#8a8a8a" : "#e6e6e6"
                    }
                    Label {
                        text: sizeText
                        color: hidden ? "#777777" : "#9aa0a6"
                        Layout.preferredWidth: 70
                        horizontalAlignment: Text.AlignRight
                    }
                    Label {
                        visible: !pane.narrow
                        text: modifiedText
                        color: hidden ? "#777777" : "#9aa0a6"
                        Layout.preferredWidth: 108
                    }
                    Label {
                        visible: !pane.narrow
                        text: typeText
                        color: hidden ? "#6e6e6e" : "#7f868c"
                        Layout.preferredWidth: 62
                        elide: Text.ElideRight
                    }
                }

                MouseArea {
                    id: rowMouse
                    anchors.fill: parent
                    anchors.leftMargin: pane.gutter
                    hoverEnabled: true
                    acceptedButtons: Qt.LeftButton | Qt.RightButton

                    property real pressX: 0
                    property real pressY: 0
                    property bool dragStarted: false

                    onPressed: function (mouse) {
                        if (mouse.button === Qt.RightButton) {
                            if (!pane.isRowSelected(row.index)) {
                                pane.selectOnly(row.index)
                            }
                            pane.setCurrentIndex(row.index)
                            pane.activated()
                            const globalPoint = row.mapToGlobal(mouse.x, mouse.y)
                            shellMenu.show(pane, pane.selectedPaths(), globalPoint.x, globalPoint.y)
                            return
                        }
                        // 按下点这一行原本是否已选中，决定这次拖动是"拖文件"还是"框选"：
                        //   已选中 → 老规矩，拖动即拖放（多选时拖的是整组）；
                        //   未选中 → 这一下先选中它，随后拖动就是框选（框外的行会落选）。
                        const wasSelected = pane.isRowSelected(row.index)
                        pane.ctrlAtPress = (mouse.modifiers & Qt.ControlModifier) !== 0
                        pane.rowDragMode = wasSelected
                        if (wasSelected) {
                            // 已选中时按下不改选择：多选状态下要能把整组一起拖走，
                            // 单击的收缩/取消选中留到松开（没拖动）时再判。
                            pane.pendingRowPress = row.index
                        } else {
                            pane.handleRowPress(row.index, mouse.modifiers)
                            pane.pendingRowPress = -1
                        }
                        pane.activated()
                        pressX = mouse.x
                        pressY = mouse.y
                        dragStarted = false
                        pane.bandActive = false
                        if (!pane.rowDragMode && pane.bandController) {
                            pane.bandActive = true
                            const point = rowMouse.mapToItem(pane.bandController, mouse.x, mouse.y)
                            pane.bandController.bandPress(pane.bandPaneId, point.x, point.y,
                                                          pane.ctrlAtPress, true)
                        }
                    }
                    onPositionChanged: function (mouse) {
                        if (!pressed) {
                            return
                        }
                        if (dragStarted) {
                            return
                        }
                        if (pane.rowDragMode) {
                            // 按下时这一行已选中：拖动就是拖放（多选时拖整组）。
                            if (Math.abs(mouse.x - pressX) < 5 && Math.abs(mouse.y - pressY) < 5) {
                                return
                            }
                            dragStarted = true
                            pane.setCurrentIndex(row.index)
                            pane.activated()
                            dragHelper.startFileDrag(row, pane.selectedPaths(), false)
                            return
                        }
                        if (pane.bandController && pane.bandActive) {
                            const world = rowMouse.mapToItem(pane.bandController, mouse.x, mouse.y)
                            pane.bandController.bandMove(world.x, world.y)
                        }
                    }
                    onReleased: function (mouse) {
                        if (pane.rowDragMode) {
                            // 拖着走：选择已经是对的，什么都不用做。
                            if (!dragStarted && pane.pendingRowPress === row.index) {
                                // 没拖动 = 单击已经选中的行：收缩成单选，Ctrl 则取消选中。
                                if (pane.ctrlAtPress) {
                                    pane.toggleRow(row.index)
                                } else {
                                    pane.selectOnly(row.index)
                                    pane.setCurrentIndex(row.index)
                                }
                            }
                            pane.pendingRowPress = -1
                            pane.rowDragMode = false
                            return
                        }
                        if (pane.bandController && pane.bandActive) {
                            const world = rowMouse.mapToItem(pane.bandController, mouse.x, mouse.y)
                            pane.bandController.bandRelease(world.x, world.y, pane.ctrlAtPress)
                        }
                        pane.bandActive = false
                        pane.pendingRowPress = -1
                    }
                    onDoubleClicked: {
                        pane.activated()
                        pane.openRow(row.index)
                    }
                }
            }
            }

            /// 自绘滚动条：透明轨道 8 DIP 压在视图右缘，6 DIP 滑块居中；内容不超出时自己隐藏。
            SmoothScrollBar {
                id: listScroll
                target: list
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.right: parent.right
                onZoomRequested: function (delta) { pane.zoomStep(delta) }
            }

        }

        Item {
            visible: pane.viewMode === "icons" && !pane.thisPcActive
            Layout.fillWidth: true
            Layout.fillHeight: true

            MouseArea {
                id: iconsEmpty
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton | Qt.RightButton

                onPressed: function (mouse) {
                    if (mouse.button === Qt.RightButton) {
                        pane.clearSelection()
                        const globalPoint = iconsEmpty.mapToGlobal(mouse.x, mouse.y)
                        if (!shellMenu.showForFolder(pane, pane.currentPath, globalPoint.x, globalPoint.y)) {
                            contextMenu.targetIndex = -1
                            contextMenu.onEmpty = true
                            contextMenu.popup()
                        }
                        return
                    }
                    pane.activated()
                    pane.ctrlAtPress = (mouse.modifiers & Qt.ControlModifier) !== 0
                    pane.bandActive = true
                    if (pane.bandController) {
                        const point = pane.bandPoint(iconsEmpty, mouse.x, mouse.y)
                        pane.bandController.bandPress(pane.bandPaneId, point.x, point.y,
                                                      pane.ctrlAtPress, false)
                    }
                }
                onPositionChanged: function (mouse) {
                    if (!pane.bandActive || !pane.bandController) {
                        return
                    }
                    const point = pane.bandPoint(iconsEmpty, mouse.x, mouse.y)
                    pane.bandController.bandMove(point.x, point.y)
                }
                onReleased: function (mouse) {
                    if (!pane.bandActive) {
                        return
                    }
                    pane.bandActive = false
                    if (pane.bandController) {
                        const point = pane.bandPoint(iconsEmpty, mouse.x, mouse.y)
                        pane.bandController.bandRelease(point.x, point.y, pane.ctrlAtPress)
                    } else if (!pane.ctrlAtPress) {
                        pane.clearSelection()
                    }
                }
                /// 图标视图的空白区与详细列表的 gutter 保持同一语义：
                /// 单击只清本窗格（延迟 250ms），双击清所有窗格。
                onDoubleClicked: if (pane.bandController) {
                    pane.bandController.clearAllPaneSelections()
                }
            }

            /// 与详细列表同一个入口：pixelDelta 优先，位移倍数与时长由滚动条按速度决定。
            WheelHandler {
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: function (event) {
                    if ((event.modifiers & Qt.ControlModifier) !== 0) {
                        pane.zoomStep(event.angleDelta.y > 0 ? 1 : -1)
                        event.accepted = true
                        return
                    }
                    if (!iconScroll.scrollable) {
                        return
                    }
                    iconScroll.wheelBy(event.angleDelta.y, event.pixelDelta.y)
                    event.accepted = true
                }
            }

            HoverHandler {
                onPointChanged: if (iconScroll.scrollable) {
                    iconScroll.poke()
                }
            }

            GridView {
                id: iconGrid
                anchors.fill: parent
                clip: true
                model: pane.viewMode === "icons" && !pane.thisPcActive ? tabbed.current : null
                currentIndex: -1
                interactive: false
                cellWidth: pane.gridCellWidth
                cellHeight: pane.gridCellHeight
                // 同详情列表：委托复用 + 前后各留约 1 屏（格高 ~104，700px ≈ 7 行）。
                reuseItems: true
                cacheBuffer: 700

            delegate: Item {
                id: cell

                required property int index
                required property string name
                required property string path
                required property string extension
                required property bool isDir
                required property bool isImage
                required property bool hidden
                required property bool isLink

                width: iconGrid.cellWidth
                height: iconGrid.cellHeight

                /// 文件名文本块的高度（两行 11px 文字）。固定成两行而不是让它随内容伸缩，
                /// 是为了让 1 行名与 2 行名的格子几何完全一致——否则整组居中会随行数上下跳。
                readonly property int nameBlockHeight: 30

                Rectangle {
                    anchors.fill: parent
                    anchors.margins: 3
                    radius: 4
                    color: privateState.selectionVersion >= 0 && privateState.selection[path] === true
                           ? (pane.activePane ? "#2f4d76" : "#3a3a3a")
                           : (cellMouse.containsMouse ? "#242424" : "transparent")
                }

                /// 图标 + 文件名作为一个整体在格子里居中。
                /// 原来直接 anchors.fill 让 Column 从格子左上角开始排，所以图标贴着上沿、文字跟着偏：
                /// 现在宽度固定成"格子宽 - 左右边距"（长名字好折行），高度由内容决定，整体居中。
                /// 数值：48(图标) + 4(间距) + 30(文本块) = 82，格子 104 → 上下各余 11；水平居中于 116 宽。
                Column {
                    id: cellContent
                    anchors.centerIn: parent
                    width: parent.width - 16
                    spacing: 4

                    Image {
                        id: cellIcon
                        anchors.horizontalCenter: parent.horizontalCenter
                        width: pane.gridIconSize
                        height: pane.gridIconSize
                        source: cell.isImage
                                ? ("image://thumbnail/" + encodeURIComponent(cell.path))
                                : (cell.isLink
                                   ? ("image://shell-icon-path/" + encodeURIComponent(cell.path) + "?badge=1")
                                   : ("image://shell-icon/" + (cell.isDir ? "folder" : (cell.extension.length > 0 ? cell.extension : "file"))))
                        sourceSize.width: cell.isImage ? Math.max(96, pane.gridIconSize * 2) : pane.gridIconSize
                        sourceSize.height: cell.isImage ? Math.max(96, pane.gridIconSize * 2) : pane.gridIconSize
                        fillMode: Image.PreserveAspectFit
                        smooth: true
                        asynchronous: true
                        cache: false
                        opacity: cell.hidden ? 0.55 : 1.0
                        onStatusChanged: {
                            // 缩略图提取失败时回退到类型图标
                            if (status === Image.Error && cell.isImage
                                    && source.toString().indexOf("thumbnail") >= 0) {
                                source = "image://shell-icon/" + (cell.extension.length > 0 ? cell.extension : "file")
                            }
                        }
                    }
                    Label {
                        width: cellContent.width
                        height: cell.nameBlockHeight
                        text: cell.name
                        horizontalAlignment: Text.AlignHCenter
                        /// 单行在固定块里垂直居中：视觉重心和两行名一致，不会显得"飘在上面"。
                        verticalAlignment: Text.AlignVCenter
                        elide: Text.ElideRight
                        maximumLineCount: 2
                        wrapMode: Text.Wrap
                        font.pixelSize: 11
                        color: cell.hidden ? "#8a8a8a" : "#e6e6e6"
                    }
                }

                MouseArea {
                    id: cellMouse
                    anchors.fill: parent
                    hoverEnabled: true
                    acceptedButtons: Qt.LeftButton | Qt.RightButton

                    property real pressX: 0
                    property real pressY: 0
                    property bool dragStarted: false

                    onPressed: function (mouse) {
                        if (mouse.button === Qt.RightButton) {
                            if (!pane.isRowSelected(cell.index)) {
                                pane.selectOnly(cell.index)
                            }
                            pane.setCurrentIndex(cell.index)
                            pane.activated()
                            const globalPoint = cell.mapToGlobal(mouse.x, mouse.y)
                            shellMenu.show(pane, pane.selectedPaths(), globalPoint.x, globalPoint.y)
                            return
                        }
                        pane.handleRowPress(cell.index, mouse.modifiers)
                        pane.activated()
                        pressX = mouse.x
                        pressY = mouse.y
                        dragStarted = false
                    }
                    onPositionChanged: function (mouse) {
                        if (!pressed || dragStarted) {
                            return
                        }
                        if (Math.abs(mouse.x - pressX) < 5 && Math.abs(mouse.y - pressY) < 5) {
                            return
                        }
                        dragStarted = true
                        if (!pane.isRowSelected(cell.index)) {
                            pane.selectOnly(cell.index)
                        }
                        pane.setCurrentIndex(cell.index)
                        pane.activated()
                        dragHelper.startFileDrag(cell, pane.selectedPaths(), false)
                    }
                    onDoubleClicked: {
                        pane.activated()
                        pane.openRow(cell.index)
                    }
                }
            }
            }

            SmoothScrollBar {
                id: iconScroll
                target: iconGrid
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.right: parent.right
                onZoomRequested: function (delta) { pane.zoomStep(delta) }
            }

        }

        /// 双栏：列表再缩小一档后的"紧凑双栏"（图标 + 名称，横向两列）。
        /// 用 GridView 而不是 ListView：cellWidth 取半宽就天然两列，选择/滚动/定位都能复用现有视图接口。
        Item {
            visible: pane.twoColumnActive
            Layout.fillWidth: true
            Layout.fillHeight: true

            MouseArea {
                anchors.fill: parent
                acceptedButtons: Qt.LeftButton | Qt.RightButton

                onPressed: function (mouse) {
                    if (mouse.button === Qt.RightButton) {
                        pane.clearSelection()
                        const globalPoint = mapToGlobal(mouse.x, mouse.y)
                        if (!shellMenu.showForFolder(pane, pane.currentPath, globalPoint.x, globalPoint.y)) {
                            contextMenu.targetIndex = -1
                            contextMenu.onEmpty = true
                            contextMenu.popup()
                        }
                        return
                    }
                    pane.activated()
                    pane.clearSelection()
                }
            }

            WheelHandler {
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: function (event) {
                    if ((event.modifiers & Qt.ControlModifier) !== 0) {
                        pane.zoomStep(event.angleDelta.y > 0 ? 1 : -1)
                        event.accepted = true
                        return
                    }
                    if (!twoColScroll.scrollable) {
                        return
                    }
                    twoColScroll.wheelBy(event.angleDelta.y, event.pixelDelta.y)
                    event.accepted = true
                }
            }

            HoverHandler {
                onPointChanged: if (twoColScroll.scrollable) {
                    twoColScroll.poke()
                }
            }

            GridView {
                id: twoColGrid
                anchors.fill: parent
                clip: true
                model: pane.twoColumnActive ? tabbed.current : null
                currentIndex: -1
                interactive: false
                cellWidth: Math.max(1, Math.floor(width / 2))
                cellHeight: 34
                // 双栏列表格高 34，600px ≈ 前后各 1 屏。
                reuseItems: true
                cacheBuffer: 600

                delegate: Item {
                    id: twoColCell

                    required property int index
                    required property string name
                    required property string path
                    required property string extension
                    required property bool isDir
                    required property bool isLink
                    required property bool hidden

                    width: twoColGrid.cellWidth
                    height: twoColGrid.cellHeight

                    Rectangle {
                        anchors.fill: parent
                        anchors.margins: 2
                        radius: 3
                        color: privateState.selection[path] === true
                               ? (pane.activePane ? "#2f4d76" : "#3a3a3a")
                               : (twoColMouse.containsMouse ? "#242424" : "transparent")
                    }

                    Row {
                        anchors.left: parent.left
                        anchors.leftMargin: 8
                        anchors.right: parent.right
                        anchors.rightMargin: 8
                        anchors.verticalCenter: parent.verticalCenter
                        spacing: 6

                        Image {
                            width: 18
                            height: 18
                            anchors.verticalCenter: parent.verticalCenter
                            source: twoColCell.isLink
                                    ? ("image://shell-icon-path/" + encodeURIComponent(twoColCell.path) + "?badge=1")
                                    : ("image://shell-icon/" + (twoColCell.isDir
                                                                ? "folder"
                                                                : (twoColCell.extension.length > 0 ? twoColCell.extension : "file")))
                            sourceSize.width: 18
                            sourceSize.height: 18
                            fillMode: Image.PreserveAspectFit
                            smooth: true
                            opacity: twoColCell.hidden ? 0.55 : 1.0
                        }
                        Label {
                            width: Math.max(0, parent.width - 30)
                            text: twoColCell.name
                            elide: Text.ElideRight
                            font.pixelSize: 12
                            color: twoColCell.hidden ? "#8a8a8a" : "#e6e6e6"
                        }
                    }

                    MouseArea {
                        id: twoColMouse
                        anchors.fill: parent
                        hoverEnabled: true
                        acceptedButtons: Qt.LeftButton | Qt.RightButton

                        property real pressX: 0
                        property real pressY: 0
                        property bool dragStarted: false

                        onPressed: function (mouse) {
                            if (mouse.button === Qt.RightButton) {
                                if (!pane.isRowSelected(twoColCell.index)) {
                                    pane.selectOnly(twoColCell.index)
                                }
                                pane.setCurrentIndex(twoColCell.index)
                                pane.activated()
                                const globalPoint = twoColCell.mapToGlobal(mouse.x, mouse.y)
                                shellMenu.show(pane, pane.selectedPaths(), globalPoint.x, globalPoint.y)
                                return
                            }
                            pane.handleRowPress(twoColCell.index, mouse.modifiers)
                            pane.activated()
                            pressX = mouse.x
                            pressY = mouse.y
                            dragStarted = false
                        }
                        onPositionChanged: function (mouse) {
                            if (!pressed || dragStarted) {
                                return
                            }
                            if (Math.abs(mouse.x - pressX) < 5 && Math.abs(mouse.y - pressY) < 5) {
                                return
                            }
                            dragStarted = true
                            if (!pane.isRowSelected(twoColCell.index)) {
                                pane.selectOnly(twoColCell.index)
                            }
                            pane.setCurrentIndex(twoColCell.index)
                            pane.activated()
                            dragHelper.startFileDrag(twoColCell, pane.selectedPaths(), false)
                        }
                        onDoubleClicked: {
                            pane.activated()
                            pane.openRow(twoColCell.index)
                        }
                    }
                }
            }

            SmoothScrollBar {
                id: twoColScroll
                target: twoColGrid
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.right: parent.right
                onZoomRequested: function (delta) { pane.zoomStep(delta) }
            }
        }

        /// 「此电脑」页面：thispc: 位置时替代上面的列表/网格。
        ThisPcView {
            id: thisPcPage
            visible: pane.thisPcActive
            Layout.fillWidth: true
            Layout.fillHeight: true
            pane: pane
            // 只在真的进「此电脑」时才挂模型：ThisPcView 内部用 Repeater 摆分组块，而
            // Repeater 没有虚拟化——挂在普通目录上会给 10 万行各建一个委托（每个还同步拉
            // 96px shell 图标），实测直接把主线程卡死 > 60s、内存涨到 1 GB。
            model: pane.thisPcActive ? pane.fileModel : null
            /// 初始比例来自窗格（会话恢复时已经填好），拖动分隔条时页面会写回 pane。
            splitRatio: pane.thisPcSplitRatio
        }

        Rectangle {
            Layout.fillWidth: true
            Layout.preferredHeight: 24
            color: pane.panelColor

            RowLayout {
                anchors.fill: parent
                anchors.leftMargin: 10
                anchors.rightMargin: 10
                spacing: 10

                Label {
                    text: tabbed.currentPath.length > 0 ? tabbed.currentPath : qsTr("(未选择)")
                    elide: Text.ElideMiddle
                    Layout.fillWidth: true
                    font.pixelSize: 11
                    color: palette.dim
                }
                Label {
                    text: pane.selectedCount > 1 ? qsTr("%1 项已选").arg(pane.selectedCount) : ""
                    font.pixelSize: 11
                    color: palette.accent
                }
                Label {
                    text: tabbed.current && tabbed.current.errorString.length > 0 ? tabbed.current.errorString : ""
                    font.pixelSize: 11
                    color: "#e06c75"
                }
            }
        }
    }

    FileInspector {
        id: inspector
    }

    ShellContextMenu {
        id: shellMenu
        // 重命名走应用自己的流程：FilePane → PaneHost → Main.beginRename()
        onRenameRequested: pane.renameRequested()
        onCommandTriggered: function (action, paths) {
            if (action === "copy-path") {
                shellMenu.setClipboardText(paths.join("\n"))
            } else if (action === "reveal") {
                if (paths.length > 0) {
                    inspector.revealInExplorer(paths[0])
                }
            } else if (action === "menu-closed") {
                refreshTimer.restart()
            }
        }
    }

    Timer {
        id: refreshTimer
        interval: 450
        onTriggered: pane.reload()
    }

    // 调试用：--demo-menu 启动时自动弹出一次原生菜单，便于截图验证
    Timer {
        interval: 3000
        running: demoMenuMode
        repeat: false
        onTriggered: {
            let paths = pane.selectedPaths()
            if (paths.length === 0 && tabbed.current && tabbed.current.count > 0) {
                paths = [tabbed.current.pathAt(0)]
            }
            console.log("[Bosun] demo menu trigger, paths:", paths.length)
            if (paths.length > 0) {
                shellMenu.show(pane, paths, 420, 320)
            }
        }
    }

    Menu {
        id: contextMenu

        property int targetIndex: -1
        property bool onEmpty: true

        MenuItem {
            text: qsTr("打开")
            enabled: !contextMenu.onEmpty && tabbed.current && tabbed.current.isDirAt(contextMenu.targetIndex)
            onTriggered: pane.openRow(contextMenu.targetIndex)
        }
        MenuItem {
            text: qsTr("用默认程序打开")
            enabled: !contextMenu.onEmpty && !pane.selectedIsDir()
            onTriggered: inspector.openWithDefault(pane.selectedPath())
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("复制")
            enabled: !contextMenu.onEmpty
            onTriggered: pane.copyRequested(false)
        }
        MenuItem {
            text: qsTr("剪切")
            enabled: !contextMenu.onEmpty
            onTriggered: pane.copyRequested(true)
        }
        MenuItem {
            text: qsTr("粘贴到当前目录")
            onTriggered: pane.pasteRequested()
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("重命名")
            enabled: !contextMenu.onEmpty
            onTriggered: pane.renameRequested()
        }
        MenuItem {
            text: qsTr("删除到回收站  Delete")
            enabled: !contextMenu.onEmpty
            onTriggered: pane.deleteRequested()
        }
        MenuItem {
            text: qsTr("永久删除  Shift+Delete")
            enabled: !contextMenu.onEmpty
            onTriggered: pane.permanentDeleteRequested()
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("新建文件夹")
            onTriggered: pane.newFolderRequested()
        }
        MenuItem {
            text: qsTr("刷新")
            onTriggered: pane.reload()
        }
        MenuItem {
            text: qsTr("在资源管理器中显示")
            enabled: !contextMenu.onEmpty
            onTriggered: inspector.revealInExplorer(pane.selectedPath())
        }
    }

    DragHelper {
        id: dragHelper
    }

    DropArea {
        id: dropArea
        anchors.fill: parent
        keys: ["text/uri-list"]

        Rectangle {
            anchors.fill: parent
            visible: dropArea.containsDrag
            color: "#1f4c9aff"
            border.color: "#4c9aff"
            border.width: 2

            Label {
                anchors.centerIn: parent
                text: qsTr("释放以复制到此处")
                font.pixelSize: 13
                color: "#dbe8ff"
            }
        }

        onEntered: function (drag) {
            if (drag.hasUrls) {
                drag.accept(Qt.CopyAction)
            }
        }
        onDropped: function (drop) {
            if (!drop.hasUrls) {
                return
            }
            const paths = dragHelper.toLocalPaths(drop.urls)
            if (paths.length > 0) {
                drop.accept(Qt.CopyAction)
                pane.filesDropped(paths)
            }
        }
    }
}
