import QtQuick

/// 一个分栏窗格的宿主。
///
/// 存在的理由：FilePane 同时承担"看目录"和"作为布局单元"两件事，分栏之后这两件事要分开——
/// 布局树、活动窗格、拆分/移除都在 Main.qml，PaneHost 只负责把 FilePane 的信号与能力
/// 收口成布局层要的接口，并把"最后一个页签被关掉"翻译成"移除这个窗格"。
Item {
    id: host

    property string paneId: ""
    /// Main.qml 根对象：布局与文件操作的公共入口。
    property var owner
    /// 是否是当前活动窗格（决定高亮与焦点）。
    property bool active: false

    readonly property var paneItem: pane
    readonly property string currentPath: pane.currentPath
    /// 当前位置的 Location URI：会话恢复要存它（虚拟位置的 currentPath 是显示名）。
    readonly property string locationUri: pane.locationUri
    readonly property string selectionPath: pane.selectionPath
    readonly property int selectedCount: pane.selectedCount
    /// 选中态与当前行：state 断言用。竖条只表达选中，currentRowIndex 不参与视觉。
    readonly property int currentRowIndex: pane.currentRowIndex
    /// 注意：selectedRows/accentBarRows 必须是**函数**而不是 var 绑定。
    /// 绑定会在每次 selection 变化（框选每帧都是新对象）时重新求值，10 万行时
    /// 每帧摊平两次全表 → 拖动框选 200ms+/帧（task-48 的卡顿根因）。
    /// 只让 state/探针调用函数，按需算一次（内部还有缓存）。
    function selectedRowsList() { return pane.selectedRows() }
    function accentBarRowsList() { return pane.accentBarRows() }
    /// DEV ONLY：框选探针（bandSelect 命令）。
    function bandSelectProbe(count) { return pane.bandSelectRows(count) }
    /// 正在预览的那一项，来自窗口根对象：预览面板决定、由 Main 反向下发，
    /// 这里只做搬运——预览项的真相在预览面板，布局层不参与计算。
    readonly property string previewingPath: owner ? owner.previewingPath : ""
    readonly property string viewMode: pane.viewMode
    /// 地址栏显示文本（人类可读，虚拟位置是显示名）——state/验收断言用。
    readonly property string addressText: pane.addressText
    /// 当前位置有多少行 /（此电脑页）有多少个非空分组，调试断言用。
    readonly property int entryCount: pane.fileModel ? pane.fileModel.count : 0
    /// 此电脑页的容量条几何与文件夹图标 URL，验收断言用。
    readonly property var thisPcDriveBars: pane.thisPcDriveBars
    readonly property var thisPcFolderIcons: pane.thisPcFolderIcons
    readonly property int thisPcGroupCount: pane.thisPcGroupCount
    /// 此电脑页上下分栏：两块矩形、选中数、框选状态，以及可持久化的比例。
    readonly property var thisPcSplitRect: pane.thisPcSplitRect
    readonly property int thisPcSelected: pane.thisPcSelected
    /// 两个分栏各自的选中数。
    readonly property int thisPcTopSelected: pane.thisPcTopSelected
    readonly property int thisPcBottomSelected: pane.thisPcBottomSelected
    readonly property bool thisPcBandActive: pane.thisPcBandActive
    property real thisPcSplitRatio: pane.thisPcSplitRatio
    /// DEV ONLY：跑一次真实框选并返回结果（band 命令用）；state 只读 lastBandProbe。
    readonly property var thisPcLastBandProbe: pane.thisPcLastBandProbe
    function thisPcBandProbe(region) { return pane.thisPcBandProbe(region) }
    /// DEV ONLY：只清一个分栏（clearRegion 命令用），走和空白单击同一个函数。
    function clearThisPcRegion(region) { return pane.clearThisPcRegion(region) }

    /// 能否在当前窗格里再分一栏：两半都不能小于窗格最小尺寸。
    /// 依赖 owner.layoutVersion 是为了让窗格数量变化后这两个绑定重新求值。
    readonly property bool splitAllowedRow: {
        if (!owner) {
            return false
        }
        owner.layoutVersion
        return owner.canAddPane() && width >= 2 * 260 + 12
    }
    readonly property bool splitAllowedColumn: {
        if (!owner) {
            return false
        }
        owner.layoutVersion
        return owner.canAddPane() && height >= 2 * 200 + 12
    }

    FilePane {
        id: pane
        anchors.fill: parent
        initialPath: host.owner ? host.owner.defaultPath() : ""
        activePane: host.active && (host.owner ? host.owner.windowActive : true)
        previewingPath: host.previewingPath
        showHidden: host.owner ? host.owner.showHidden : false
        showSplitButtons: host.active
        canSplitRow: host.splitAllowedRow
        canSplitColumn: host.splitAllowedColumn
        // 框选统一交给工作区处理：矩形要能跨出窗格（Alt），视觉层也在那一层。
        bandController: host.owner ? host.owner.paneAreaRef : null
        bandPaneId: host.paneId

        onActivated: if (host.owner) {
            host.owner.activatePane(host.paneId)
        }
        /// 「在新分栏打开」：拆分布局归 Main，这里只把目标与方向转上去。
        onOpenInNewPaneRequested: function (target, orientation) {
            if (host.owner) {
                host.owner.openInNewPane(host.paneId, target, orientation)
            }
        }
        onSplitRequested: function (orientation) {
            if (host.owner) {
                host.owner.splitPane(host.paneId, orientation)
            }
        }
        onLastTabCloseRequested: if (host.owner) {
            host.owner.closePane(host.paneId)
        }
        onFilesDropped: function (paths) {
            if (host.owner) {
                host.owner.handleDrop(host, paths)
            }
        }
        onCopyRequested: function (cut) {
            if (host.owner) {
                host.owner.focusPane(host)
                host.owner.copySelection(cut)
            }
        }
        onPasteRequested: if (host.owner) {
            host.owner.focusPane(host)
            host.owner.pasteSelection()
        }
        onRenameRequested: if (host.owner) {
            host.owner.focusPane(host)
            host.owner.beginRename()
        }
        onDeleteRequested: if (host.owner) {
            host.owner.focusPane(host)
            host.owner.deleteSelection()
        }
        onNewFolderRequested: if (host.owner) {
            host.owner.focusPane(host)
            host.owner.beginNewFolder()
        }
    }

    /// 布局层只通过这些转发与窗格打交道，避免各处直接抓 FilePane 的内部成员。
    function navigate(target) { pane.navigate(target) }
    function goBack() { pane.goBack() }
    function goForward() { pane.goForward() }
    function goUp() { pane.goUp() }
    function reload() { pane.reload() }
    function addTab(target) { pane.addTab(target) }
    function closeCurrentTab() { pane.closeCurrentTab() }
    function selectAllRows() { pane.selectAllRows() }
    function clearSelection() { pane.clearSelection() }
    function selectedPaths() { return pane.selectedPaths() }
    function selectedName() { return pane.selectedName() }
    function selectedIsDir() { return pane.selectedIsDir() }
    function serializeTabs() { return pane.serializeTabs() }
    function restoreTabs(state) { pane.restoreTabs(state) }
    function initDefaultPath() { pane.initDefaultPath() }
    function revealPath(target) { pane.revealPath(target) }
    function currentIndex() { return pane.currentIndex() }
    function selectionSnapshot() { return pane.selectionSnapshot() }
    function applySelection(snapshot) { pane.applySelection(snapshot) }
    function selectRowsInPaneRect(x, y, w, h, base) { pane.selectRowsInPaneRect(x, y, w, h, base) }
    /// 框选自动滚动：按增量直接挪 contentY，返回是否挪动了（到顶/到底时为 false）。
    function scrollBy(delta) { return pane.scrollBy(delta) }
    /// 当前视图的滚动偏移：框选锚点要从屏幕坐标折算回内容坐标。
    readonly property real scrollOffset: pane.scrollOffset

    /// 已应用的会话状态引用（幂等键）。onCompleted 与 Main.restoreLayout 都会调 applyState：
    /// 单窗格且布局结构没变时 PaneHost 不会重建，onCompleted 读到的还是空状态（默认路径），
    /// 只有 Main 恢复完 paneStates 后再补一次，会话里的视图/位置才真正生效。
    property var appliedState: null

    /// 应用一份窗格会话状态。顺序：视图 → 位置 → 此电脑比例。
    /// 视图先于位置：位置恢复会触发 FilePane.onLocationUriChanged → restoreZoomForPath 按
    /// 目录记忆/设置默认档推导档位并同步 viewMode；先记下会话视图（sessionViewMode /
    /// sessionZoomLevel），推导才会按会话值走（否则 icons/双栏被默认 details 覆盖）。
    /// 没有会话（新页签/新窗格）：什么都不做，pane.viewMode 的初值绑定就是设置默认值。
    function applyState(state) {
        if (state === host.appliedState) {
            return
        }
        host.appliedState = state
        if (state && (state.viewMode || state.zoomLevel !== undefined)) {
            pane.restoreViewMode(state.viewMode, state.zoomLevel)
        }
        // 位置优先级：tabs（内部带 location）→ locationUri → path（旧会话兼容）。
        // path 只保证"人类可读"，不能当传递对象；navigate() 的宽容解析只用于 v0.3 裸路径会话。
        if (state && state.tabs && state.tabs.length > 0) {
            pane.restoreTabs(state.tabs)
        } else if (state && state.locationUri && state.locationUri.length > 0) {
            pane.navigate(state.locationUri)
        } else if (state && state.path && state.path.length > 0) {
            pane.navigate(state.path)
        } else {
            pane.initDefaultPath()
        }
        // 此电脑页的上下分栏比例：重开还是上次拖到的位置。
        if (state && state.thisPcRatio !== undefined && state.thisPcRatio !== null) {
            const ratio = Number(state.thisPcRatio)
            if (isFinite(ratio) && ratio >= 0.2 && ratio <= 0.8) {
                pane.thisPcSplitRatio = ratio
            }
        }
    }

    Component.onCompleted: {
        if (!owner) {
            return
        }
        owner.registerPaneHost(paneId, host)
        host.applyState(owner.paneStateFor(paneId))
    }

    Component.onDestruction: if (owner) {
        owner.unregisterPaneHost(paneId, host)
    }
}
