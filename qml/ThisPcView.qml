import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

/// 「此电脑」页面：Explorer 的平铺（tiles）布局。
///
/// 版式对齐资源管理器：每个驱动器一块约 260×96 的平铺块——左边 48 DIP 图标，右边卷标、
/// 4 DIP 容量条、一行「X 可用，共 Y」；文件夹是更矮的小块（图标 + 名字）。三组固定顺序：
/// 文件夹 → 设备和驱动器 → 网络位置，组之间留 16 DIP。
///
/// 为什么不再用「列表 + 专属列」：列宽在窄窗格里必然打架（总大小/可用空间被挤成
/// "122 TB"），而 Explorer 自己也不用列——容量用条 + 一行文字更省地方、也更像"磁盘"。
/// 因此这个页面**统一用平铺、忽略 viewMode**，等 W3.2 做真正的视图切换时再分叉。
///
/// 分组的取法：数据层的 folderCount()/deviceCount() 没暴露成 Q_INVOKABLE，这里按路径形态
/// 归类（UNC → 网络、盘符根 → 设备、其余 → 文件夹），与源的行区间完全一致。
///
/// 每组的块由「遍历整个模型 + visible 过滤」的 Repeater 产生：Flow 会跳过不可见项，
/// 于是三组各排各的。代价是每个条目被创建三次（十来个条目量级，可接受）；
/// 等数据层暴露 groupAt() 之后可以换成三个子模型。
Item {
    id: view

    /// 所属 FilePane：导航、开标签、开分栏、配色都走它。
    property var pane: null
    /// thispc: 位置的模型（DirectoryModel，来自 ThisPcSource）。
    property var model: pane ? pane.fileModel : null

    // ---- 平铺尺寸（Ctrl+滚轮缩放档位） ---------------------------------
    //
    // 档位 5..0 从大到小，宽/高/图标一起缩放（文件夹块与设备块同比）。默认档 2 = 272×96，
    // 与改造前完全一致。再缩一档（-1）进入"紧凑双栏"：每区两列，只留图标 + 名称。
    //
    // 272×96 的来历：8(左内边距) + 48(图标) + 8(间距) + 200(内容列) + 8(右内边距)。
    // 曾经固定 260，200 宽的内容列必然被挤出卡片右缘——容量条就画到卡片外面去了，
    // 看起来像"两个量表拼在一起"。要让轨道严格等于 200，卡片必须留够 272。
    readonly property var tileWidths: [220, 244, 272, 296, 320, 348]
    readonly property var tileHeights: [84, 90, 96, 104, 112, 124]
    readonly property var tileIconSizes: [40, 44, 48, 54, 60, 68]
    readonly property var folderWidths: [180, 196, 220, 240, 260, 284]
    readonly property var folderHeights: [40, 42, 44, 48, 52, 56]

    /// 缩放档位：5..0 = 平铺（大到小），-1 = 紧凑双栏。按位置记住（FilePane.zoomMemory）。
    property int zoomLevel: 2
    readonly property int tileLevel: Math.max(0, Math.min(5, Math.round(view.zoomLevel)))
    readonly property bool compactMode: view.zoomLevel < 0

    /// 紧凑双栏的块宽要按"每区两列"反推：usable = width - 24，设备区 spacing 12，
    /// 两块 + 间距不能超过 usable，否则 place() 会退化成单列（445 宽 + 12 间距 = 902 > 898）。
    readonly property int tileWidth: view.compactMode
                                     ? Math.max(160, Math.floor((view.width - 40) / 2))
                                     : view.tileWidths[view.tileLevel]
    readonly property int tileHeight: view.compactMode ? 30 : view.tileHeights[view.tileLevel]
    readonly property int tileIconSize: view.compactMode ? 16 : view.tileIconSizes[view.tileLevel]
    readonly property int folderTileWidth: view.compactMode ? view.tileWidth
                                                            : view.folderWidths[view.tileLevel]
    readonly property int folderTileHeight: view.compactMode ? 30 : view.folderHeights[view.tileLevel]
    readonly property int barWidth: view.compactMode ? 0 : view.tileWidth - 72
    readonly property int barHeight: 4
    readonly property string viewModeText: view.compactMode ? "twoColumn" : "tiles"
    readonly property string gridCell: view.tileWidth + "×" + view.tileHeight
    readonly property int groupSpacing: 16

    /// 两个分栏的 Flickable 与缩放前的滚动比例：缩放后按同一比例恢复，视口中心近似不动。
    property var regionFlicks: ({})
    property var scrollRatios: ({})

    /// 强调色与网络盘绿色（Explorer 的约定：网络位置用绿色容量条）。
    readonly property color accentColor: "#4c9aff"
    readonly property color networkColor: "#30a46c"
    readonly property color warningColor: "#e9a23b"
    readonly property color criticalColor: "#e5484d"

    property int selectedRow: -1
    /// 指针停在哪一行（-1 = 没有）。三个组的委托都写这一个值，
    /// 块底色只读它，避免每块各自一份 hover 状态。
    property int hoverRow: -1

    // ---- 缩放 ------------------------------------------------------------

    /// Ctrl+滚轮 / 快捷键 / debug 探针共用入口：delta +1 放大、-1 缩小。
    function zoomStep(delta) {
        const step = Number(delta) > 0 ? 1 : (Number(delta) < 0 ? -1 : 0)
        if (step === 0) {
            return
        }
        const target = Math.max(-1, Math.min(5, view.zoomLevel + step))
        if (target === view.zoomLevel) {
            return
        }
        view.captureRegionScroll()
        view.zoomLevel = target
        Qt.callLater(function () { view.restoreRegionScroll() })
    }

    function resetZoom() {
        view.captureRegionScroll()
        view.zoomLevel = 2
        Qt.callLater(function () { view.restoreRegionScroll() })
    }

    function registerRegionFlick(regionId, flick) {
        const flicks = view.regionFlicks
        flicks[regionId] = flick
        view.regionFlicks = flicks
    }

    function captureRegionScroll() {
        const ratios = ({})
        for (const key in view.regionFlicks) {
            const flick = view.regionFlicks[key]
            const span = Math.max(1, flick.contentHeight - flick.height)
            ratios[key] = flick.contentY / span
        }
        view.scrollRatios = ratios
    }

    function restoreRegionScroll() {
        for (const key in view.regionFlicks) {
            const flick = view.regionFlicks[key]
            const ratio = view.scrollRatios[key]
            if (ratio === undefined) {
                continue
            }
            flick.contentY = Math.max(0, Math.min(1, ratio)) * Math.max(0, flick.contentHeight - flick.height)
        }
    }

    // ---- 分组判定 --------------------------------------------------------

    function groupTitle(groupId) {
        if (groupId === "folders") {
            return qsTr("文件夹")
        }
        if (groupId === "devices") {
            return qsTr("设备和驱动器")
        }
        if (groupId === "network") {
            return qsTr("网络位置")
        }
        return ""
    }

    /// 某一行属于哪个组——**只用数据层给的判定**，不按 path 形态猜。
    ///
    /// 为什么不能猜：映射盘在数据层里 path 是 UNC（\\NAS-OMV-001\Storage）、
    /// navigateTarget 才是 fs:E:/，"盘符根 vs UNC"这种形态判断会把映射盘分错组。
    /// ThisPcSource 为此提供了 isNetworkLocationAt(row) / isMappingDriveAt(row)。
    function groupOfRow(row) {
        const source = view.model ? view.model.source : null
        if (!source || row < 0 || row >= view.model.count) {
            return "folders"
        }
        if (source.isNetworkLocationAt && source.isNetworkLocationAt(row)) {
            return "network"
        }
        // 有盘符就是「设备和驱动器」里的设备（网络组里无盘符的 UNC 已在上面的分支返回）。
        if (source.driveLetterAt) {
            const letter = String(source.driveLetterAt(row))
            if (letter.length > 0) {
                return "devices"
            }
        }
        return "folders"
    }

    /// 验收用：每个驱动器块的容量条几何。
    /// 由 driveTile 委托在完成/比例变化时登记——报的是**屏幕上真正算出来的宽度**，
    /// 不是另用一份数据再算一遍，所以 state 里的 barWidth/fillWidth 和截图必然自洽。
    property var barGeometry: ({})

    function registerBar(row, name, total, free, ratio, barWidth) {
        const next = {}
        for (const key in view.barGeometry) {
            next[key] = view.barGeometry[key]
        }
        const clamped = Math.max(0, Math.min(1, ratio))
        next[row] = ({
            "name": String(name),
            "total": Number(total),
            "free": Number(free),
            "usedRatio": Math.round(clamped * 10000) / 10000,
            "barWidth": barWidth,
            "fillWidth": Math.round(barWidth * clamped)
        })
        view.barGeometry = next
    }

    readonly property var driveBars: {
        const keys = Object.keys(view.barGeometry)
        keys.sort(function (left, right) { return Number(left) - Number(right) })
        const out = []
        for (let i = 0; i < keys.length; ++i) {
            out.push(view.barGeometry[keys[i]])
        }
        return out
    }

    /// 验收用：每个系统文件夹请求的图标 URL（用来断言"6 个文件夹走的是各自路径"）。
    readonly property var folderIcons: {
        const total = view.model ? view.model.count : 0
        const out = []
        for (let i = 0; i < total; ++i) {
            if (view.groupOfRow(i) !== "folders") {
                continue
            }
            out.push({ "name": view.model.nameAt(i), "icon": view.folderIconUrl(view.model.pathAt(i)) })
        }
        return out
    }

    /// 某组有多少条目。空组整组不显示（连标题一起）。
    function countOfGroup(groupId) {
        const total = view.model ? view.model.count : 0
        let count = 0
        for (let i = 0; i < total; ++i) {
            if (view.groupOfRow(i) === groupId) {
                count += 1
            }
        }
        return count
    }

    /// 非空组数：状态栏与调试断言用。
    readonly property int groupCount: {
        const total = view.model ? view.model.count : 0
        let groups = 0
        let last = ""
        for (let i = 0; i < total; ++i) {
            const id = view.groupOfRow(i)
            if (id !== last) {
                groups += 1
                last = id
            }
        }
        return groups
    }

    // ---- 容量显示 --------------------------------------------------------

    /// 字节 → 人类可读。规则与 C++ 的 formatSize 对齐（<1024 用 B；<10 两位小数、
    /// <100 一位、其余取整），保证这里和侧栏、属性面板报的是同一套数字。
    function formatBytes(bytes) {
        const value = Number(bytes)
        if (!isFinite(value) || value < 0) {
            return ""
        }
        if (value < 1024) {
            return Math.round(value) + " B"
        }
        const units = ["KB", "MB", "GB", "TB", "PB"]
        let scaled = value / 1024
        let unit = 0
        while (scaled >= 1024 && unit < units.length - 1) {
            scaled /= 1024
            unit += 1
        }
        const decimals = scaled < 10 ? 2 : (scaled < 100 ? 1 : 0)
        return scaled.toFixed(decimals) + " " + units[unit]
    }

    /// 已用比例；拿不到容量返回 -1（不画"0% 的假条"）。
    function usedRatio(totalSize, freeSize) {
        const total = Number(totalSize)
        const free = Number(freeSize)
        if (!(total > 0) || !(free >= 0)) {
            return -1
        }
        return Math.max(0, Math.min(1, (total - free) / total))
    }

    /// 容量条颜色：先看占用档位（85% 琥珀 / 95% 红，与 C++ platform::usageLevel 同阈值），
    /// 再看位置类型（网络绿、本地强调色）。
    function barColor(groupId, ratio) {
        if (ratio >= 0.95) {
            return view.criticalColor
        }
        if (ratio >= 0.85) {
            return view.warningColor
        }
        return groupId === "network" ? view.networkColor : view.accentColor
    }

    /// 容量文字。拿不到容量时按位置类型给一句人话：
    /// 未格式化卷说"未格式化"，空光驱说"请插入磁盘"，网络位置说"网络位置"。
    function capacityText(groupId, typeText, totalSize, freeSize) {
        const ratio = view.usedRatio(totalSize, freeSize)
        if (ratio >= 0) {
            return view.formatBytes(Number(freeSize)) + qsTr(" 可用，共 ") + view.formatBytes(Number(totalSize))
        }
        if (String(typeText) === qsTr("未格式化")) {
            return qsTr("未格式化")
        }
        if (groupId === "network") {
            return qsTr("网络位置")
        }
        return qsTr("请插入磁盘")
    }

    /// 驱动器图标：按真实路径取 Shell 图标（U 盘/光驱/网络盘的图标各不相同）。
    ///
    /// 网络位置特殊：数据层里映射盘的 path 是 UNC（\\server\share），拿它去问 Shell 只会得到
    /// 文件夹图标；带盘符的映射盘改用盘符根（"E:/"）取，才能拿到资源管理器里那个驱动器图标。
    /// 系统文件夹图标 URL：走 Shell 的按路径取图，6 个 KnownFolder 各有自己的图标。
    function folderIconUrl(path) {
        return "image://shell-icon-path/" + encodeURIComponent(String(path || ""))
    }

    function iconSource(row, path, groupId) {
        if (groupId === "folders") {
            return "image://shell-icon/folder"
        }
        let target = String(path || "")
        const source = view.model ? view.model.source : null
        if (groupId === "network" && source && source.driveLetterAt) {
            const letter = String(source.driveLetterAt(row))
            if (letter.length > 0) {
                target = letter + "/"
            }
        }
        return "image://shell-icon-path/" + encodeURIComponent(target)
    }

    function activate(index, target) {
        if (!view.pane || index < 0) {
            return
        }
        const next = target && target.length > 0 ? target : view.model.pathAt(index)
        view.pane.navigate(next)
    }

    // ---- 上下分栏 --------------------------------------------------------

    /// 上半区（文件夹）占可用高度的比例。默认 40%，拖分隔条后写回并从会话恢复。
    property real splitRatio: 0.4
    readonly property int splitterHeight: 6
    readonly property int minRegionHeight: 96

    /// 可拖动的高度 = 总高 - 分隔条。
    readonly property real usableHeight: Math.max(0, view.height - view.splitterHeight)
    readonly property real foldersHeight: Math.max(view.minRegionHeight,
                                                   Math.min(view.usableHeight - view.minRegionHeight,
                                                            Math.round(view.usableHeight * view.splitRatio)))

    // ---- 选择 ------------------------------------------------------------

    /// 上区（文件夹）选中集：模型行号 → true。
    property var topSelection: ({})
    /// 下区（设备 + 网络）选中集。
    property var bottomSelection: ({})
    /// Shift 范围的锚点行（只在同一区内成范围）。
    property int anchorRow: -1

    readonly property int topSelectedCount: view.countOf("top")
    readonly property int bottomSelectedCount: view.countOf("bottom")
    readonly property int selectedCount: view.topSelectedCount + view.bottomSelectedCount

    readonly property var selectedRowList: {
        const out = []
        const total = view.model ? view.model.count : 0
        for (let i = 0; i < total; ++i) {
            if (view.isSelected(i)) {
                out.push(i)
            }
        }
        return out
    }

    readonly property var selectedPathsList: {
        const rows = view.selectedRowList
        const out = []
        for (let i = 0; i < rows.length; ++i) {
            out.push(view.model.pathAt(rows[i]))
        }
        return out
    }

    /// 行属于哪个分栏："top"（文件夹）或 "bottom"（设备 + 网络）。
    function regionOfRow(row) {
        return view.groupOfRow(row) === "folders" ? "top" : "bottom"
    }

    /// 布局与区域 id 的对应：布局按组划分（"folders"/"drives"），选中按分栏（"top"/"bottom"）。
    function layoutKeyOf(region) {
        return region === "top" ? "folders" : "drives"
    }

    /// 反向：区域布局 id → 分栏 id。
    function regionKeyOf(layoutKey) {
        return layoutKey === "folders" ? "top" : "bottom"
    }

    function selectionOf(region) {
        return region === "top" ? view.topSelection : view.bottomSelection
    }

    function countOf(region) {
        const map = view.selectionOf(region)
        let count = 0
        for (const key in map) {
            if (map[key] === true) {
                count += 1
            }
        }
        return count
    }

    function isSelected(row) {
        return view.selectionOf(view.regionOfRow(row))[row] === true
    }

    /// 写某一区的选中集。锚点只在同区里有效，换区时清掉。
    function applyRegionSelection(region, map, anchor) {
        if (region === "top") {
            view.topSelection = map
        } else {
            view.bottomSelection = map
        }
        view.anchorRow = anchor
        if (view.pane) {
            view.pane.syncThisPcSelection()
        }
    }

    /// 区域内的行号序列（按显示顺序）。
    function rowsOfRegion(region) {
        const out = []
        const total = view.model ? view.model.count : 0
        for (let i = 0; i < total; ++i) {
            if (view.regionOfRow(i) === region) {
                out.push(i)
            }
        }
        return out
    }

    /// 整页清空（Esc 用）：两区一起清。
    function clearSelection() {
        view.topSelection = ({})
        view.bottomSelection = ({})
        view.anchorRow = -1
        if (view.pane) {
            view.pane.syncThisPcSelection()
        }
    }

    /// 只清一个分栏——**空白单击与 DEV ONLY 探针共用的唯一入口**。
    /// 另一个分栏的选中、预览都保持不动；面板侧靠并集自己收敛。
    function clearRegionSelection(region) {
        if (region !== "top" && region !== "bottom") {
            return ({ "cleared": false, "region": String(region) })
        }
        view.applyRegionSelection(region, ({}), -1)
        return ({ "cleared": true, "region": region,
                  "top": view.topSelectedCount, "bottom": view.bottomSelectedCount,
                  "total": view.selectedCount })
    }

    function selectOnly(row) {
        const map = ({})
        map[row] = true
        view.applyRegionSelection(view.regionOfRow(row), map, row)
    }

    function toggleRow(row) {
        const region = view.regionOfRow(row)
        const current = view.selectionOf(region)
        const map = ({})
        for (const key in current) {
            if (current[key] === true && Number(key) !== row) {
                map[key] = true
            }
        }
        if (!view.isSelected(row)) {
            map[row] = true
        }
        view.applyRegionSelection(region, map, row)
    }

    /// 同一区域内的范围选择：以该区域的显示顺序为准，不跨区。
    function selectRangeTo(row) {
        const region = view.regionOfRow(row)
        const rows = view.rowsOfRegion(region)
        let anchor = rows.indexOf(view.anchorRow)
        if (anchor < 0) {
            anchor = rows.indexOf(row)
        }
        const target = rows.indexOf(row)
        if (anchor < 0 || target < 0) {
            view.selectOnly(row)
            return
        }
        const map = ({})
        for (let i = Math.min(anchor, target); i <= Math.max(anchor, target); ++i) {
            map[rows[i]] = true
        }
        view.applyRegionSelection(region, map, view.anchorRow)
    }

    /// 整页全选（Ctrl+A）：两区都选满。
    function selectAll() {
        const top = ({})
        const bottom = ({})
        const total = view.model ? view.model.count : 0
        for (let i = 0; i < total; ++i) {
            if (view.regionOfRow(i) === "top") {
                top[i] = true
            } else {
                bottom[i] = true
            }
        }
        view.topSelection = top
        view.bottomSelection = bottom
        view.anchorRow = -1
        if (view.pane) {
            view.pane.syncThisPcSelection()
        }
    }

    /// 点在卡片上：Ctrl 切换、Shift 范围、否则单选。
    function handleTilePress(row, modifiers) {
        const ctrl = (modifiers & Qt.ControlModifier) !== 0
        const shift = (modifiers & Qt.ShiftModifier) !== 0
        if (shift) {
            view.selectRangeTo(row)
        } else if (ctrl) {
            view.toggleRow(row)
        } else {
            view.selectOnly(row)
        }
    }

    // ---- 框选（每个区域一套，互不扩散）----------------------------------
    //
    // 框只在起手区域里生效：MouseArea 只盖住该区域的内容层，矩形还会再夹一次区域高度，
    // 所以拖到另一区既不会画出跨区矩形，也不会选中另一区的卡片。
    // 不做"拖到边缘自动滚动"：两个区域都很短，为它引入定时器不值得（已在汇报里说明）。

    property bool bandActive: false
    property string bandRegion: ""
    property var bandRect: Qt.rect(0, 0, 0, 0)
    property var bandBase: ({})

    /// 起手框选。region 是分栏 id（"top"/"bottom"）；Ctrl 时以该区原选中集为底。
    function bandPress(region, x, y, extend) {
        view.bandBase = extend ? view.selectionOf(region) : ({})
        view.bandRegion = region
        view.bandActive = true
        view.bandOriginX = x
        view.bandOriginY = y
        view.bandRect = Qt.rect(x, y, 0, 0)
    }
    property real bandOriginX: 0
    property real bandOriginY: 0

    function bandMove(x, y) {
        if (!view.bandActive) {
            return
        }
        view.bandRect = Qt.rect(Math.min(view.bandOriginX, x), Math.min(view.bandOriginY, y),
                                Math.abs(x - view.bandOriginX), Math.abs(y - view.bandOriginY))
        view.applyBand()
    }

    /// 松手。位移小于 4 DIP 时按"空白单击"处理：只清起手那一区。
    function bandRelease() {
        if (!view.bandActive) {
            return
        }
        const region = view.bandRegion
        const rect = view.bandRect
        view.bandActive = false
        view.bandRect = Qt.rect(0, 0, 0, 0)
        view.bandRegion = ""
        if (rect.width < 4 && rect.height < 4) {
            view.clearRegionSelection(region)
        }
    }

    /// 用当前矩形重算选择：base ∪ 与矩形相交的卡片。
    function applyBand() {
        const region = view.bandRegion
        const block = view.layoutCache[view.layoutKeyOf(region)]
        if (!block) {
            return
        }
        const map = ({})
        for (const key in view.bandBase) {
            if (view.bandBase[key] === true) {
                map[key] = true
            }
        }
        const rect = view.bandRect
        for (const rowKey in block.tiles) {
            const tile = block.tiles[rowKey]
            if (tile.x < rect.x + rect.width && tile.x + tile.width > rect.x
                    && tile.y < rect.y + rect.height && tile.y + tile.height > rect.y) {
                map[rowKey] = true
            }
        }
        view.applyRegionSelection(region, map, -1)
    }

    /// DEV ONLY：无鼠标验证框选用。
    /// 对上半区前两张卡片跑一次真实框选（走的是和鼠标完全相同的 applyBand 路径），
    /// 返回选中行与路径。state 里的 bandProbe 字段调用它；正式交互不会碰这个函数。
    /// 最近一次框选探针的结果。state 只读它，不会每次查询都重新框一遍
    /// （否则"清空前后的选中数"永远读不到稳定值）。
    property var lastBandProbe: ({ "count": 0, "paths": [] })

    function runBandProbe(region) {
        const target = region === "bottom" ? "bottom" : "top"
        const rows = view.rowsOfRegion(target)
        if (rows.length === 0) {
            return ({ "count": 0, "paths": [] })
        }
        const first = view.layoutCache[view.layoutKeyOf(target)].tiles[rows[0]]
        if (!first) {
            return ({ "count": 0, "paths": [] })
        }
        const rect = Qt.rect(first.x - 2, first.y - 2, first.width + 4, first.height + 4)
        view.bandBase = ({})
        view.bandRegion = target
        view.bandActive = true
        view.bandOriginX = rect.x
        view.bandOriginY = rect.y
        view.bandRect = rect
        view.applyBand()
        view.bandActive = false
        view.bandRegion = ""
        const result = ({ "region": target, "count": view.countOf(target),
                          "top": view.topSelectedCount, "bottom": view.bottomSelectedCount,
                          "paths": view.selectedPathsList })
        view.lastBandProbe = result
        return result
    }

    // ---- 布局 ------------------------------------------------------------
    //
    // 卡片绝对定位，位置由这一份布局算出；框选命中用同一份矩形，
    // 所以"看到的卡片"和"框住的卡片"不会因为两套坐标而错位。

    readonly property int regionPadTop: 8
    readonly property int groupHeaderHeight: 22
    readonly property int groupGap: 10

    readonly property var layoutCache: {
        const width = view.width
        const total = view.model ? view.model.count : 0
        const result = ({
            "folders": { "tiles": ({}), "headers": [], "height": view.regionPadTop },
            "drives": { "tiles": ({}), "headers": [], "height": view.regionPadTop }
        })

        function place(block, rows, headerTitle, tileW, tileH, spacing) {
            if (rows.length === 0) {
                return
            }
            block.headers.push({ "title": headerTitle,
                                 "x": 12,
                                 "y": block.height,
                                 "w": Math.max(0, width - 24),
                                 "h": view.groupHeaderHeight })
            block.height += view.groupHeaderHeight
            const usable = Math.max(1, width - 24)
            const cols = Math.max(1, Math.floor((usable + spacing) / (tileW + spacing)))
            for (let i = 0; i < rows.length; ++i) {
                const col = i % cols
                const line = Math.floor(i / cols)
                block.tiles[rows[i]] = Qt.rect(12 + col * (tileW + spacing),
                                               block.height + line * (tileH + spacing),
                                               tileW, tileH)
            }
            block.height += Math.ceil(rows.length / cols) * (tileH + spacing)
        }

        const folderRows = []
        const deviceRows = []
        const networkRows = []
        for (let i = 0; i < total; ++i) {
            const group = view.groupOfRow(i)
            if (group === "folders") {
                folderRows.push(i)
            } else if (group === "devices") {
                deviceRows.push(i)
            } else {
                networkRows.push(i)
            }
        }

        place(result.folders, folderRows, view.groupTitle("folders"),
              view.folderTileWidth, view.folderTileHeight, 8)
        if (result.folders.height > view.regionPadTop) {
            result.folders.height += 8
        }
        place(result.drives, deviceRows, view.groupTitle("devices"),
              view.tileWidth, view.tileHeight, 12)
        if (deviceRows.length > 0 && networkRows.length > 0) {
            result.drives.height += view.groupGap
        }
        place(result.drives, networkRows, view.groupTitle("network"),
              view.tileWidth, view.tileHeight, 12)
        if (result.drives.height > view.regionPadTop) {
            result.drives.height += 8
        }
        return result
    }

    function tileRectOf(region, row) {
        const block = view.layoutCache[region]
        if (!block) {
            return Qt.rect(0, 0, 0, 0)
        }
        const rect = block.tiles[row]
        return rect === undefined ? Qt.rect(0, 0, 0, 0) : rect
    }

    // ---- 页面 ------------------------------------------------------------

    Icons {
        id: icons
    }


    /// 一个分栏区域：自己滚动、自己框选。两个区域的代码结构相同，只有内容不同。
    Component {
        id: regionBody

        Item {
            id: regionRoot

            /// "folders" 或 "drives"：决定用哪一份布局与哪一段行。
            property string regionId: ""
            readonly property var block: view.layoutCache[regionId]

            Component.onCompleted: view.registerRegionFlick(regionRoot.regionId, regionFlick)

            clip: true

            Flickable {
                id: regionFlick
                anchors.fill: parent
                clip: true
                contentWidth: width
                contentHeight: Math.max(height, regionRoot.block ? regionRoot.block.height : 0)
                boundsBehavior: Flickable.StopAtBounds

                Item {
                    id: regionContent
                    width: regionFlick.width
                    height: regionFlick.contentHeight

                    /// 组标题：位置与卡片一样来自 layoutCache，避免两套坐标。
                    Repeater {
                        model: regionRoot.block ? regionRoot.block.headers : []

                        Item {
                            required property var modelData
                            x: modelData.x
                            y: modelData.y
                            width: modelData.w
                            height: modelData.h

                            Row {
                                anchors.verticalCenter: parent.verticalCenter
                                spacing: 4

                                Label {
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: icons.glyph("chevron-down")
                                    font.family: icons.fontFamily
                                    font.pixelSize: 10
                                    color: "#a8aeb4"
                                }
                                Label {
                                    anchors.verticalCenter: parent.verticalCenter
                                    text: modelData.title
                                    font.pixelSize: 12
                                    font.bold: true
                                    color: "#d8dde2"
                                }
                            }
                        }
                    }

                    /// 空白处起手框选：声明在卡片之前（z 序更低），卡片上的按下照旧归卡片。
                    MouseArea {
                        anchors.fill: parent
                        acceptedButtons: Qt.LeftButton
                        onPressed: function (mouse) {
                            const point = mapToItem(regionContent, mouse.x, mouse.y)
                            view.bandPress(view.regionKeyOf(regionRoot.regionId), point.x, point.y,
                                           (mouse.modifiers & Qt.ControlModifier) !== 0)
                        }
                        onPositionChanged: function (mouse) {
                            if (!pressed || !view.bandActive) {
                                return
                            }
                            const point = mapToItem(regionContent, mouse.x, mouse.y)
                            // 夹在本区域的可视范围内：拖到另一区既不扩散也不画出跨区矩形。
                            const low = regionFlick.contentY
                            const high = low + regionRoot.height
                            view.bandMove(point.x,
                                          Math.max(low, Math.min(high, point.y)))
                        }
                        onReleased: view.bandRelease()
                        onCanceled: view.bandRelease()
                    }

                    /// 卡片：位置取 layoutCache，与框选命中用同一份矩形。
                    ///
                    /// 三个 Repeater 各包一层可见性开关：区域是"上面只放文件夹、下面放设备+网络"，
                    /// 但一个 Repeater 只能有一种委托。整层隐藏最省事——Repeater 仍会建委托，
                    /// 只是不渲染、不参与命中，所以布局与框选都不受影响。
                    Item {
                        anchors.fill: parent
                        visible: regionRoot.regionId === "folders"

                        Repeater {
                            model: view.model
                            delegate: folderTile
                        }
                    }
                    Item {
                        anchors.fill: parent
                        visible: regionRoot.regionId === "drives"

                        Repeater {
                            model: view.model
                            delegate: driveTile
                        }
                        Repeater {
                            model: view.model
                            delegate: networkTile
                        }
                    }

                    /// 框选矩形：半透明蓝底 + 1 DIP 描边，只在本区域显示。
                    Rectangle {
                        visible: view.bandActive
                                 && view.bandRegion === view.regionKeyOf(regionRoot.regionId)
                        x: view.bandRect.x
                        y: view.bandRect.y
                        width: view.bandRect.width
                        height: view.bandRect.height
                        color: "#3a4c9aff"
                        border.width: 1
                        border.color: "#4c9aff"
                    }
                }
            }

            WheelHandler {
                acceptedDevices: PointerDevice.Mouse | PointerDevice.TouchPad
                onWheel: function (event) {
                    if ((event.modifiers & Qt.ControlModifier) !== 0) {
                        view.zoomStep(event.angleDelta.y > 0 ? 1 : -1)
                        event.accepted = true
                        return
                    }
                    if (!regionScroll.scrollable) {
                        return
                    }
                    regionScroll.wheelBy(event.angleDelta.y, event.pixelDelta.y)
                    event.accepted = true
                }
            }

            SmoothScrollBar {
                id: regionScroll
                target: regionFlick
                anchors.top: parent.top
                anchors.bottom: parent.bottom
                anchors.right: parent.right
                onZoomRequested: function (delta) { view.zoomStep(delta) }
            }
        }
    }

    Item {
        id: foldersRegion
        x: 0
        y: 0
        width: view.width
        height: view.foldersHeight

        Loader {
            anchors.fill: parent
            active: true
            sourceComponent: regionBody
            onLoaded: item.regionId = "folders"
        }
    }

    /// 分隔条：6 DIP 透明轨道 + 中间 28×4 圆角把手，与工作区里的分隔条同一套视觉。
    Rectangle {
        id: splitter
        x: 0
        y: foldersRegion.height
        width: view.width
        height: view.splitterHeight
        color: "transparent"

        Rectangle {
            anchors.centerIn: parent
            width: 28
            height: 4
            radius: 2
            color: splitterMouse.pressed ? "#4c9aff"
                   : (splitterMouse.containsMouse ? "#5a5a5a" : "#3a3a3a")
        }

        MouseArea {
            id: splitterMouse
            anchors.fill: parent
            hoverEnabled: true
            cursorShape: Qt.SplitVCursor

            onPositionChanged: function (mouse) {
                if (!pressed) {
                    return
                }
                const usable = view.usableHeight
                if (usable <= 2 * view.minRegionHeight) {
                    return
                }
                const point = splitterMouse.mapToItem(view, mouse.x, mouse.y)
                const ratio = Math.max(0.2, Math.min(0.8, point.y / usable))
                view.splitRatio = ratio
                // 写回窗格：Main 会把它存进会话，重开还是这个比例。
                if (view.pane) {
                    view.pane.thisPcSplitRatio = ratio
                }
            }
        }
    }

    Item {
        id: drivesRegion
        x: 0
        y: foldersRegion.height + view.splitterHeight
        width: view.width
        height: Math.max(0, view.height - y)

        Loader {
            anchors.fill: parent
            active: true
            sourceComponent: regionBody
            onLoaded: item.regionId = "drives"
        }
    }

    // ---- 平铺块 ----------------------------------------------------------
    //
    // 三个组各有一个 delegate Component，靠 visible 过滤：Flow 不排不可见的子项，
    // 于是"遍历整个模型"也能得到按组分栏的效果。
    //
    // **平铺块刻意不挂 ToolTip。**
    // 块里已经把要说的话写全了（名称 / 容量条 / "X 可用，共 Y" 或「请插入磁盘」），
    // 再加一层浮层只会挡住内容，而且 ToolTip 是窗口级单例，容易出现"鼠标没过去却浮着
    // 一张卡片"的幽灵提示。要让用户看到更多信息就改块内的排版，不要再加浮层。

    Component {
        id: folderTile

        Item {
            /// 位置来自 layoutCache，与框选命中用的是同一份矩形——两套坐标会漂移。
            readonly property var tileGeom: view.tileRectOf("folders", index)
            x: tileGeom.x
            y: tileGeom.y
            width: tileGeom.width
            height: tileGeom.height
            visible: view.groupOfRow(index) === "folders"
            Rectangle {
                anchors.fill: parent
                radius: 4
                /// 悬停只叠 5% 白 + 1 DIP 半透明白描边：能看出指针落在哪一块，
                /// 又不至于像整块深色填充那样被误认成浮层。选中态优先，悬停只在未选中时出现。
                color: view.isSelected(index)
                       ? ((view.pane && view.pane.activePane) ? "#2f4d76" : "#3a3a3a")
                       : (view.hoverRow === index ? Qt.rgba(1, 1, 1, 0.05) : "transparent")
                border.width: view.isSelected(index) ? 0 : 1
                border.color: view.hoverRow === index && !view.isSelected(index)
                              ? "#1affffff" : "transparent"
            }

            Row {
                anchors.fill: parent
                anchors.leftMargin: 6
                anchors.rightMargin: 6
                spacing: 8

                Image {
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.compactMode ? 16 : 24
                    height: view.compactMode ? 16 : 24
                    sourceSize.width: view.compactMode ? 16 : 32
                    sourceSize.height: view.compactMode ? 16 : 32
                    fillMode: Image.PreserveAspectFit
                    /// 每个系统文件夹有各自的 Shell 图标（桌面是桌面、下载带箭头、音乐是音符…），
                    /// 统一画成 folder 会让 6 个块长得一模一样。取不到时回退通用文件夹图标。
                    source: view.folderIconUrl(model.path)
                    onStatusChanged: if (status === Image.Error) {
                        source = "image://shell-icon/folder"
                    }
                }
                Label {
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.folderTileWidth - (view.compactMode ? 34 : 44)
                    text: model.name
                    elide: Text.ElideRight
                    font.pixelSize: view.compactMode ? 11 : 12
                    color: "#e6e6e6"
                }
            }

            MouseArea {
                id: folderMouse
                anchors.fill: parent
                hoverEnabled: true
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                cursorShape: Qt.PointingHandCursor

                /// 只上报"我这一行是否被悬停"，-1 复位也只在仍然指着我时做，
                /// 免得指针从 A 移到 B 时 A 的离开事件把 B 的悬停状态清掉。
                onContainsMouseChanged: {
                    if (containsMouse) {
                        view.hoverRow = index
                    } else if (view.hoverRow === index) {
                        view.hoverRow = -1
                    }
                }

                onPressed: function (mouse) {
                    if (mouse.button === Qt.RightButton) {
                        view.selectedRow = index
                        view.openMenu(index, model.navigateTarget, model.path, false, false,
                                      folderMouse.mapToItem(view, mouse.x, mouse.y))
                        return
                    }
                    view.handleTilePress(index, mouse.modifiers)
                }
                onDoubleClicked: view.activate(index, model.navigateTarget)
            }
        }
    }

    Component {
        id: driveTile

        Item {
            id: driveItem
            readonly property var tileGeom: view.tileRectOf("drives", index)
            x: tileGeom.x
            y: tileGeom.y
            width: tileGeom.width
            height: tileGeom.height
            visible: view.groupOfRow(index) === "devices"

            /// 这一块的容量比例，条和颜色共用。
            readonly property real tileRatio: view.usedRatio(model.totalSize, model.freeSize)

            /// 把这一块的容量条几何登记给 view：state 的 driveBars 要断言"条宽 = 200、
            /// 填充 = 200 × usedRatio"，登记的是本块真正用的那两个数，不会和截图对不上。
            /// 只有真的属于设备组的行才登记：三个 Repeater 都会为**所有**行建委托，
            /// 不判断就会把文件夹行也当成驱动器塞进 driveBars（total=-1 的假条目）。
            function publishBar() {
                if (view.groupOfRow(index) !== "devices") {
                    return
                }
                view.registerBar(index, model.name, model.totalSize, model.freeSize,
                                 driveItem.tileRatio, view.barWidth)
            }

            Component.onCompleted: publishBar()
            onTileRatioChanged: publishBar()
            Rectangle {
                anchors.fill: parent
                radius: 4
                /// 悬停只叠 5% 白 + 1 DIP 半透明白描边：能看出指针落在哪一块，
                /// 又不至于像整块深色填充那样被误认成浮层。选中态优先，悬停只在未选中时出现。
                color: view.isSelected(index)
                       ? ((view.pane && view.pane.activePane) ? "#2f4d76" : "#3a3a3a")
                       : (view.hoverRow === index ? Qt.rgba(1, 1, 1, 0.05) : "transparent")
                border.width: view.isSelected(index) ? 0 : 1
                border.color: view.hoverRow === index && !view.isSelected(index)
                              ? "#1affffff" : "transparent"
            }

            Row {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                spacing: 8

                Image {
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.tileIconSize
                    height: view.tileIconSize
                    sourceSize.width: 64
                    sourceSize.height: 64
                    fillMode: Image.PreserveAspectFit
                    source: view.iconSource(index, model.path, "devices")
                }

                Label {
                    visible: view.compactMode
                    anchors.verticalCenter: parent.verticalCenter
                    width: Math.max(0, view.tileWidth - 16 - view.tileIconSize - 8)
                    text: model.name
                    elide: Text.ElideRight
                    font.pixelSize: 11
                    color: "#e6e6e6"
                }

                Column {
                    visible: !view.compactMode
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.barWidth
                    spacing: 4

                    Label {
                        width: parent.width
                        text: model.name
                        elide: Text.ElideRight
                        font.pixelSize: 13
                        color: "#e6e6e6"
                    }

                    /// 容量条：只有拿得到容量的盘才画（空光驱/未格式化不画假条）。
                    Rectangle {
                        width: view.barWidth
                        height: view.barHeight
                        radius: view.barHeight / 2
                        visible: driveItem.tileRatio >= 0
                        color: Qt.rgba(1, 1, 1, 0.12)

                        Rectangle {
                            width: Math.round(parent.width * Math.max(0, Math.min(1, driveItem.tileRatio)))
                            height: parent.height
                            radius: parent.radius
                            color: view.barColor("devices", driveItem.tileRatio)
                        }
                    }

                    Label {
                        width: parent.width
                        text: view.capacityText("devices", model.typeText, model.totalSize, model.freeSize)
                        elide: Text.ElideRight
                        font.pixelSize: 11
                        /// 容量行是这一页的主信息（够不够用全看它），不能用"次要文字"的灰：
                        /// Mica 把面板提亮之后 #c8ccd0 会糊成灰雾，这里用接近正文的亮度。
                        color: "#e6e6e6"
                    }
                }
            }

            MouseArea {
                id: driveMouse
                anchors.fill: parent
                hoverEnabled: true
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                cursorShape: Qt.PointingHandCursor

                /// 只上报"我这一行是否被悬停"，-1 复位也只在仍然指着我时做，
                /// 免得指针从 A 移到 B 时 A 的离开事件把 B 的悬停状态清掉。
                onContainsMouseChanged: {
                    if (containsMouse) {
                        view.hoverRow = index
                    } else if (view.hoverRow === index) {
                        view.hoverRow = -1
                    }
                }

                onPressed: function (mouse) {
                    if (mouse.button === Qt.RightButton) {
                        view.selectedRow = index
                        view.openMenu(index, model.navigateTarget, model.path, true,
                                      String(model.typeText) === qsTr("可移动磁盘"),
                                      driveMouse.mapToItem(view, mouse.x, mouse.y))
                        return
                    }
                    view.handleTilePress(index, mouse.modifiers)
                }
                onDoubleClicked: view.activate(index, model.navigateTarget)
            }
        }
    }

    Component {
        id: networkTile

        Item {
            id: networkItem
            readonly property var tileGeom: view.tileRectOf("drives", index)
            x: tileGeom.x
            y: tileGeom.y
            width: tileGeom.width
            height: tileGeom.height
            visible: view.groupOfRow(index) === "network"

            readonly property real tileRatio: view.usedRatio(model.totalSize, model.freeSize)

            /// 网络盘（映射/UNC）也要登记容量条几何：验收断言里 Storage (E:) 必须是 ≈4%。
            function publishBar() {
                if (view.groupOfRow(index) !== "network") {
                    return
                }
                view.registerBar(index, model.name, model.totalSize, model.freeSize,
                                 networkItem.tileRatio, view.barWidth)
            }

            Component.onCompleted: publishBar()
            onTileRatioChanged: publishBar()
            Rectangle {
                anchors.fill: parent
                radius: 4
                /// 悬停只叠 5% 白 + 1 DIP 半透明白描边：能看出指针落在哪一块，
                /// 又不至于像整块深色填充那样被误认成浮层。选中态优先，悬停只在未选中时出现。
                color: view.isSelected(index)
                       ? ((view.pane && view.pane.activePane) ? "#2f4d76" : "#3a3a3a")
                       : (view.hoverRow === index ? Qt.rgba(1, 1, 1, 0.05) : "transparent")
                border.width: view.isSelected(index) ? 0 : 1
                border.color: view.hoverRow === index && !view.isSelected(index)
                              ? "#1affffff" : "transparent"
            }

            Row {
                anchors.fill: parent
                anchors.leftMargin: 8
                anchors.rightMargin: 8
                spacing: 8

                Image {
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.tileIconSize
                    height: view.tileIconSize
                    sourceSize.width: 64
                    sourceSize.height: 64
                    fillMode: Image.PreserveAspectFit
                    source: view.iconSource(index, model.path, "network")
                }

                Label {
                    visible: view.compactMode
                    anchors.verticalCenter: parent.verticalCenter
                    width: Math.max(0, view.tileWidth - 16 - view.tileIconSize - 8)
                    text: model.name
                    elide: Text.ElideRight
                    font.pixelSize: 11
                    color: "#e6e6e6"
                }

                Column {
                    visible: !view.compactMode
                    anchors.verticalCenter: parent.verticalCenter
                    width: view.barWidth
                    spacing: 4

                    Label {
                        width: parent.width
                        text: model.name
                        elide: Text.ElideRight
                        font.pixelSize: 12
                        color: "#e6e6e6"
                    }

                    Rectangle {
                        width: view.barWidth
                        height: view.barHeight
                        radius: view.barHeight / 2
                        visible: view.usedRatio(model.totalSize, model.freeSize) >= 0
                        color: Qt.rgba(1, 1, 1, 0.12)

                        Rectangle {
                            width: Math.round(parent.width
                                              * Math.max(0, Math.min(1,
                                                    view.usedRatio(model.totalSize, model.freeSize))))
                            height: parent.height
                            radius: parent.radius
                            color: view.barColor("network",
                                                 view.usedRatio(model.totalSize, model.freeSize))
                        }
                    }

                    Label {
                        width: parent.width
                        text: view.capacityText("network", model.typeText, model.totalSize, model.freeSize)
                        elide: Text.ElideRight
                        font.pixelSize: 11
                        /// 与设备组同一亮度：网络盘的可用量同样是主信息。
                        color: "#e6e6e6"
                    }
                }
            }

            MouseArea {
                id: networkMouse
                anchors.fill: parent
                hoverEnabled: true
                acceptedButtons: Qt.LeftButton | Qt.RightButton
                cursorShape: Qt.PointingHandCursor

                /// 只上报"我这一行是否被悬停"，-1 复位也只在仍然指着我时做，
                /// 免得指针从 A 移到 B 时 A 的离开事件把 B 的悬停状态清掉。
                onContainsMouseChanged: {
                    if (containsMouse) {
                        view.hoverRow = index
                    } else if (view.hoverRow === index) {
                        view.hoverRow = -1
                    }
                }

                onPressed: function (mouse) {
                    if (mouse.button === Qt.RightButton) {
                        view.selectedRow = index
                        view.openMenu(index, model.navigateTarget, model.path, false, false,
                                      networkMouse.mapToItem(view, mouse.x, mouse.y))
                        return
                    }
                    view.handleTilePress(index, mouse.modifiers)
                }
                onDoubleClicked: view.activate(index, model.navigateTarget)
            }
        }
    }

    // ---- 右键菜单 --------------------------------------------------------

    property string menuTarget: ""
    property bool menuIsDrive: false
    property bool menuIsRemovable: false

    /// 在按下点弹菜单。isRemovable 由 delegate 按 typeText 判定后带进来——
    /// 数据层没有“驱动器类型”的可调用入口，typeText 是目前唯一的可用信号。
    function openMenu(index, target, path, isDrive, isRemovable, point) {
        view.selectedRow = index
        view.menuTarget = target && target.length > 0 ? target : path
        view.menuIsDrive = isDrive
        view.menuIsRemovable = isDrive && isRemovable
        pcMenu.x = point ? point.x : (view.width - 240) / 2
        pcMenu.y = point ? point.y : 120
        pcMenu.open()
    }

    Menu {
        id: pcMenu

        MenuItem {
            text: qsTr("打开")
            onTriggered: view.activate(view.selectedRow, view.menuTarget)
        }
        MenuItem {
            text: qsTr("在新标签打开")
            onTriggered: if (view.pane) {
                view.pane.addTab(view.menuTarget)
            }
        }
        MenuItem {
            text: qsTr("在新分栏打开")
            onTriggered: if (view.pane) {
                view.pane.openInNewPaneRequested(view.menuTarget, "row")
            }
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("属性")
            /// v0.4 不做属性对话框（计划 §2：常规/时间/属性页在 W4）。
            enabled: false
        }
        MenuItem {
            visible: view.menuIsRemovable
            text: qsTr("弹出")
            /// 真弹出要 IOCTL_STORAGE_EJECT_MEDIA，属于 W4 的应用内 Shell 能力。
            enabled: false
        }
        MenuItem {
            /// 格式化在 v0.4 明确不做（计划 §2 留到 v0.5），这里保留灰置项。
            text: qsTr("格式化…")
            enabled: false
        }
        MenuSeparator {}
        MenuItem {
            text: qsTr("刷新")
            onTriggered: if (view.model && view.model.source && view.model.source.refresh) {
                view.model.source.refresh()
            }
        }
    }
}
