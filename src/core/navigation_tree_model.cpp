#include "core/navigation_tree_model.h"

#include "core/entry_source.h"
#include "core/this_pc_source.h"
#include "platform/win_fs.h"

#include <QDir>
#include <QFileInfo>
#include <QMutex>
#include <QMutexLocker>
#include <QThreadPool>
#include <QTimer>

#include <windows.h>

#include <algorithm>
#include <cwchar>
#include <utility>

namespace bosun {
namespace {

/// 子项加载的合批间隔。和 FsSource 的 30 ms 同一量级：多个目录同时展开时，结果先落
/// 进队列，一个 tick 里一起搬回主线程，避免每来一个目录就重建一次可见行。
constexpr int kDrainIntervalMs = 40;

/// 正斜杠、去尾分隔符之外的归一化形式。模型内部只拿它做比较，展示仍用节点原值。
QString cleanFsPath(const QString &path)
{
    if (path.isEmpty()) {
        return path;
    }
    return QDir::cleanPath(QDir::fromNativeSeparators(path));
}

bool sameFsPath(const QString &left, const QString &right)
{
    return cleanFsPath(left).compare(cleanFsPath(right), Qt::CaseInsensitive) == 0;
}

/// 占位盘行的显示名，"类型 (X:)"，与 ThisPcSource/「此电脑」页的命名规则一致。
///
/// 只查 GetDriveTypeW（不碰卷标/容量）：映射网络盘离线时 GetVolumeInformation /
/// GetDiskFreeSpaceEx 会卡到 SMB 超时，而"这个盘存在"只需要驱动器类型。
QString placeholderDriveName(const QString &root)
{
    if (root.isEmpty()) {
        return root;
    }
    wchar_t wideRoot[4]{};
    wideRoot[0] = static_cast<wchar_t>(root.at(0).toUpper().unicode());
    wideRoot[1] = L':';
    wideRoot[2] = L'\\';

    QString kindText;
    switch (GetDriveTypeW(wideRoot)) {
    case DRIVE_REMOTE:
        kindText = QStringLiteral("网络驱动器");
        break;
    case DRIVE_REMOVABLE:
        kindText = QStringLiteral("可移动磁盘");
        break;
    case DRIVE_CDROM:
        kindText = QStringLiteral("光盘驱动器");
        break;
    case DRIVE_RAMDISK:
        kindText = QStringLiteral("内存盘");
        break;
    default:
        kindText = QStringLiteral("本地磁盘");
        break;
    }
    // 卷标未知时不能拼出 "网络驱动器 (E::)"：盘符统一在这里补一次冒号。
    const QString letter = QStringLiteral("%1:").arg(root.at(0).toUpper());
    return QStringLiteral("%1 (%2)").arg(kindText, letter);
}

/// 目录里是否有任何条目（文件也算）。懒加载的节点在展开前不知道自己是空目录，而
/// 「有子项才显示箭头」要求提前知道；FindFirstFile 只看第一条比整目录枚举便宜得多。
/// 必须在工作线程调用：网络路径会卡在超时上。
bool directoryHasEntries(const QString &path)
{
    QString pattern = QDir::toNativeSeparators(path);
    if (!pattern.endsWith(QLatin1Char('\\'))) {
        pattern += QLatin1Char('\\');
    }
    pattern += QLatin1Char('*');

    WIN32_FIND_DATAW data{};
    const HANDLE handle = FindFirstFileW(reinterpret_cast<LPCWSTR>(pattern.utf16()), &data);
    if (handle == INVALID_HANDLE_VALUE) {
        return false;
    }
    bool found = false;
    do {
        if (wcscmp(data.cFileName, L".") == 0 || wcscmp(data.cFileName, L"..") == 0) {
            continue;
        }
        found = true;
        break;
    } while (FindNextFileW(handle, &data));
    FindClose(handle);
    return found;
}

/// 一条懒加载结果里的子目录（已按名称排好序）。
struct ChildDir
{
    QString name;
    QString path;
    bool hasSubdir = false;
};

} // namespace

struct NavigationTreeModel::Node
{
    int id = 0;
    NodeKind kind = NodeKind::Folder;
    QString name;
    QString path;      ///< 正斜杠文件系统路径；虚拟分组节点为空
    QString uri;       ///< 导航目标 Location URI；分组节点可能为空
    QString iconPath;  ///< 非空：shell-icon-path 用真实路径取图标
    QString iconGlyph; ///< 非空：Icons 字形
    bool expandable = false;
    bool expanded = false;
    bool loading = false;
    bool revealed = false;   ///< 子项已从磁盘读过（无论有没有）
    int pendingRequest = 0;  ///< 当前在途请求序号
    Node *parent = nullptr;
    std::vector<std::unique_ptr<Node>> children;
};

struct NavigationTreeModel::ChildBatch
{
    int parentNodeId = 0;
    int requestId = 0;
    int generation = 0;
    bool failed = false;
    std::vector<ChildDir> dirs;
};

struct NavigationTreeModel::LoadState
{
    QMutex mutex;
    std::vector<ChildBatch> done;
};

NavigationTreeModel::NavigationTreeModel(QObject *parent)
    : QAbstractItemModel(parent)
    , m_loadState(std::make_shared<LoadState>())
{
    m_root = std::make_unique<Node>();
    m_root->id = newNodeId();

    m_drainTimer = new QTimer(this);
    m_drainTimer->setInterval(kDrainIntervalMs);
    connect(m_drainTimer, &QTimer::timeout, this, &NavigationTreeModel::drainLoaded);

    // 此电脑/网络位置的数据源：KnownFolder、本地盘容量、远程盘与网络枚举都归它管，
    // 网络部分本来就在它自己的工作线程里（这里不再套一层线程）。
    m_places = new ThisPcSource(this);
    connect(m_places, &EntrySource::reset, this, &NavigationTreeModel::rebuildTree);
    connect(m_places, &EntrySource::rowsInserted, this, [this](int, int) { rebuildTree(); });
    connect(m_places, &ThisPcSource::groupsChanged, this, &NavigationTreeModel::rebuildTree);
    m_places->open(Location::thisPc());

    rebuildTree();
}

NavigationTreeModel::~NavigationTreeModel()
{
    if (m_drainTimer != nullptr) {
        m_drainTimer->stop();
    }
    if (m_places != nullptr) {
        // 只发取消，不等 worker：枚举网络位置的线程可能卡在 SMB 超时上，
        // 它们的迟到结果写进 shared_ptr<LoadState>，与已析构的模型无关。
        m_places->cancel();
    }
}

// ---- QAbstractItemModel ----

QModelIndex NavigationTreeModel::index(int row, int column, const QModelIndex &parentIndex) const
{
    if (column != 0) {
        return {};
    }
    const Node *parentNode = parentIndex.isValid()
                                 ? static_cast<const Node *>(parentIndex.internalPointer())
                                 : m_root.get();
    if (parentNode == nullptr || row < 0 || row >= int(parentNode->children.size())) {
        return {};
    }
    return createIndex(row, 0, parentNode->children[static_cast<size_t>(row)].get());
}

QModelIndex NavigationTreeModel::parent(const QModelIndex &child) const
{
    if (!child.isValid()) {
        return {};
    }
    const Node *node = static_cast<const Node *>(child.internalPointer());
    if (node == nullptr || node->parent == nullptr || node->parent == m_root.get()) {
        return {};
    }
    return indexForNode(node->parent);
}

int NavigationTreeModel::rowCount(const QModelIndex &parentIndex) const
{
    const Node *parentNode = parentIndex.isValid()
                                 ? static_cast<const Node *>(parentIndex.internalPointer())
                                 : m_root.get();
    return parentNode != nullptr ? int(parentNode->children.size()) : 0;
}

int NavigationTreeModel::columnCount(const QModelIndex &parentIndex) const
{
    Q_UNUSED(parentIndex)
    return 1;
}

QVariant NavigationTreeModel::data(const QModelIndex &index, int role) const
{
    if (!index.isValid()) {
        return {};
    }
    const Node *node = static_cast<const Node *>(index.internalPointer());
    if (node == nullptr) {
        return {};
    }
    switch (role) {
    case NameRole:
        return node->name;
    case PathRole:
        return node->path;
    case UriRole:
        return node->uri;
    case KindRole:
        return int(node->kind);
    case DepthRole: {
        int depth = 0;
        for (const Node *ancestor = node->parent; ancestor != nullptr && ancestor != m_root.get();
             ancestor = ancestor->parent) {
            ++depth;
        }
        return depth;
    }
    case ExpandableRole:
        return node->expandable;
    case ExpandedRole:
        return node->expanded;
    case LoadingRole:
        return node->loading;
    case CurrentRole:
        return node->id == m_currentRowId;
    case PinnedRole:
        return isPinned(node->id);
    default:
        return {};
    }
}

QHash<int, QByteArray> NavigationTreeModel::roleNames() const
{
    return QHash<int, QByteArray>{
        { NameRole, "name" },
        { PathRole, "path" },
        { UriRole, "uri" },
        { KindRole, "kind" },
        { DepthRole, "depth" },
        { ExpandableRole, "expandable" },
        { ExpandedRole, "expanded" },
        { LoadingRole, "loading" },
        { CurrentRole, "current" },
        { PinnedRole, "pinned" },
    };
}

bool NavigationTreeModel::hasChildren(const QModelIndex &parentIndex) const
{
    const Node *parentNode = parentIndex.isValid()
                                 ? static_cast<const Node *>(parentIndex.internalPointer())
                                 : m_root.get();
    if (parentNode == nullptr) {
        return false;
    }
    if (!parentNode->children.empty()) {
        return true;
    }
    return parentNode->expandable && !parentNode->revealed;
}

// ---- QML 接口 ----

void NavigationTreeModel::toggle(int rowId)
{
    const Node *node = nodeById(rowId);
    if (node == nullptr) {
        return;
    }
    if (node->expanded) {
        collapse(rowId);
    } else {
        expand(rowId);
    }
}

void NavigationTreeModel::expand(int rowId)
{
    Node *node = nodeById(rowId);
    if (node == nullptr || !node->expandable) {
        return;
    }
    if (node->expanded && node->revealed) {
        return;
    }
    node->expanded = true;
    if (!node->revealed) {
        startLoad(node);
    }
    rebuildRows();
    applyReveal();
}

void NavigationTreeModel::collapse(int rowId)
{
    Node *node = nodeById(rowId);
    if (node == nullptr || !node->expanded) {
        return;
    }
    node->expanded = false;
    rebuildRows();
}

void NavigationTreeModel::setCurrentLocation(const QString &uri)
{
    m_currentUri = normalizeUri(uri);
    m_revealUri = m_currentUri;
    applyReveal();
    rebuildRows();
}

void NavigationTreeModel::pinToQuickAccess(int rowId)
{
    Node *node = nodeById(rowId);
    if (node == nullptr || node->uri.isEmpty() || isPinned(rowId)) {
        return;
    }
    // 只有真实目录能固定：thispc: / 网络分组不是可长期回访的路径。
    const Location location = Location::fromUri(node->uri);
    if (location.scheme != LocationScheme::Fs) {
        return;
    }
    m_pinned.append(qMakePair(normalizeUri(node->uri), node->name));
    rebuildTree();
}

void NavigationTreeModel::unpinFromQuickAccess(int rowId)
{
    const Node *node = nodeById(rowId);
    if (node == nullptr || node->uri.isEmpty()) {
        return;
    }
    const QString uri = normalizeUri(node->uri);
    for (int i = 0; i < m_pinned.size(); ++i) {
        if (sameUri(m_pinned.at(i).first, uri)) {
            m_pinned.removeAt(i);
            rebuildTree();
            return;
        }
    }
}

bool NavigationTreeModel::isPinned(int rowId) const
{
    const Node *node = nodeById(rowId);
    if (node == nullptr || node->uri.isEmpty()) {
        return false;
    }
    for (const auto &pin : m_pinned) {
        if (sameUri(pin.first, node->uri)) {
            return true;
        }
    }
    return false;
}

int NavigationTreeModel::rowIndexOf(int rowId) const
{
    for (int i = 0; i < int(m_rows.size()); ++i) {
        if (m_rows.at(i).toMap().value(QStringLiteral("id")).toInt() == rowId) {
            return i;
        }
    }
    return -1;
}

QStringList NavigationTreeModel::visibleNames() const
{
    QStringList names;
    names.reserve(int(m_rows.size()));
    for (const QVariant &row : m_rows) {
        names.append(row.toMap().value(QStringLiteral("name")).toString());
    }
    return names;
}

void NavigationTreeModel::refresh()
{
    // 让在途枚举结果作废；重置本身会经 reset 信号触发整棵树重建。
    ++m_generation;
    if (m_places != nullptr) {
        m_places->reload();
    }
}

// ---- 树结构 ----

NavigationTreeModel::Node *NavigationTreeModel::nodeById(int id) const
{
    return m_nodes.value(id, nullptr);
}

NavigationTreeModel::Node *NavigationTreeModel::topLevel(NodeKind kind) const
{
    for (const auto &child : m_root->children) {
        if (child->kind == kind) {
            return child.get();
        }
    }
    return nullptr;
}

NavigationTreeModel::Node *NavigationTreeModel::findNodeByUri(Node *node, const QString &uri) const
{
    if (node == nullptr) {
        return nullptr;
    }
    for (const auto &child : node->children) {
        if (!child->uri.isEmpty() && sameUri(child->uri, uri)) {
            return child.get();
        }
        if (Node *found = findNodeByUri(child.get(), uri)) {
            return found;
        }
    }
    return nullptr;
}

NavigationTreeModel::Node *NavigationTreeModel::driveForPath(const QString &path) const
{
    const Node *thisPc = topLevel(NodeKind::ThisPc);
    if (thisPc == nullptr) {
        return nullptr;
    }
    const QString target = cleanFsPath(path).toLower();
    for (const auto &child : thisPc->children) {
        if (child->kind != NodeKind::Drive || child->path.isEmpty()) {
            continue;
        }
        const QString drive = cleanFsPath(child->path).toLower();
        if (target == drive || target.startsWith(drive)) {
            return child.get();
        }
    }
    return nullptr;
}

NavigationTreeModel::Node *NavigationTreeModel::childByPath(const Node *node, const QString &path) const
{
    if (node == nullptr) {
        return nullptr;
    }
    for (const auto &child : node->children) {
        if (!child->path.isEmpty() && sameFsPath(child->path, path)) {
            return child.get();
        }
    }
    return nullptr;
}

QModelIndex NavigationTreeModel::indexForNode(const Node *node) const
{
    if (node == nullptr || node->parent == nullptr || node->parent == m_root.get()) {
        return {};
    }
    const Node *parentNode = node->parent;
    int row = 0;
    for (const auto &child : parentNode->children) {
        if (child.get() == node) {
            break;
        }
        ++row;
    }
    return createIndex(row, 0, const_cast<Node *>(node));
}

NavigationTreeModel::Node *NavigationTreeModel::appendChild(Node *parent, NodeKind kind,
                                                            const QString &name)
{
    auto node = std::make_unique<Node>();
    node->id = newNodeId();
    node->kind = kind;
    node->name = name;
    node->parent = parent;
    Node *raw = node.get();
    parent->children.push_back(std::move(node));
    m_nodes.insert(raw->id, raw);
    return raw;
}

int NavigationTreeModel::newNodeId()
{
    return m_nextId++;
}

void NavigationTreeModel::rebuildTree()
{
    QStringList expandedUris;
    if (m_root != nullptr) {
        collectExpandedUris(m_root.get(), &expandedUris);
    }
    // 重建后节点 id 全变，当前行 id 失效；靠 currentUri 重新走一遍 reveal。
    if (!m_currentUri.isEmpty()) {
        m_revealUri = m_currentUri;
    }

    beginResetModel();
    m_nodes.clear();
    m_root = std::make_unique<Node>();
    m_root->id = newNodeId();
    m_currentRowId = 0;

    fillQuickAccess(m_root.get());

    Node *thisPc = appendChild(m_root.get(), NodeKind::ThisPc, tr("此电脑"));
    thisPc->uri = Location::thisPc().toUri();
    thisPc->iconGlyph = QStringLiteral("apps");
    thisPc->expandable = true;
    thisPc->expanded = true;
    thisPc->revealed = true;
    fillThisPcChildren(thisPc);

    Node *network = appendChild(m_root.get(), NodeKind::Network, tr("网络"));
    network->iconGlyph = QStringLiteral("sync");
    network->expandable = true;
    network->revealed = true;
    fillNetworkChildren(network);

    endResetModel();

    restoreExpandedUris(expandedUris);
    applyReveal();
    rebuildRows();
}

void NavigationTreeModel::fillQuickAccess(Node *root)
{
    if (m_pinned.isEmpty()) {
        return;
    }
    Node *quick = appendChild(root, NodeKind::Folder, tr("快速访问"));
    quick->iconGlyph = QStringLiteral("apps");
    quick->expandable = true;
    quick->expanded = true;
    quick->revealed = true;
    for (const auto &pin : m_pinned) {
        const Location location = Location::fromUri(pin.first);
        Node *node = appendChild(quick, NodeKind::Folder, pin.second);
        node->path = cleanFsPath(location.path);
        node->uri = location.toUri();
        node->iconPath = node->path;
        node->expandable = true;
    }
}

void NavigationTreeModel::fillThisPcChildren(Node *thisPc)
{
    if (m_places == nullptr) {
        return;
    }
    const auto &entries = m_places->entries();
    struct DriveRow
    {
        QString name;
        QString path;
        QString uri;
        bool hasIcon = false;
    };
    QList<DriveRow> driveRows;

    for (int row = 0; row < int(entries.size()); ++row) {
        const Entry &entry = entries[static_cast<size_t>(row)];
        const ThisPcGroup group = m_places->groupAt(row);
        if (group == ThisPcGroup::Folders) {
            // 资源管理器导航窗格不列「用户文件夹」这一层（它只出现在此电脑页面里），
            // ThisPcSource 的文件夹组固定以它收尾，这里按真实路径跳过。
            if (sameFsPath(entry.path, QDir::homePath())) {
                continue;
            }
            Node *node = appendChild(thisPc, NodeKind::KnownFolder, entry.name);
            node->path = cleanFsPath(entry.path);
            node->uri = entry.navigateTarget.isEmpty()
                            ? Location::fs(entry.path).toUri()
                            : entry.navigateTarget;
            node->iconPath = node->path;
            node->expandable = false; // 系统文件夹按 Explorer 导航窗格做成叶子
            continue;
        }
        if (group == ThisPcGroup::Devices) {
            DriveRow drive;
            drive.name = entry.name;
            drive.path = cleanFsPath(entry.path);
            drive.uri = entry.navigateTarget.isEmpty()
                            ? Location::fs(entry.path).toUri()
                            : entry.navigateTarget;
            drive.hasIcon = true;
            driveRows.append(drive);
        }
    }

    // ThisPcSource 把远程盘/网络盘的容量查询放在后台线程，离线网络盘能卡到 SMB 超时；
    // 导航窗格不该因此少一行——先用 GetLogicalDrives 的所有盘符补齐（占位只显示盘符、
    // 用字形图标，避免 QML 去碰离线路径），等 rowsInserted 重建时再换成真实卷标。
    const QStringList roots = platform::listDrives();
    for (const QString &root : roots) {
        const QString path = cleanFsPath(root);
        bool known = false;
        for (const DriveRow &drive : driveRows) {
            if (sameFsPath(drive.path, path)) {
                known = true;
                break;
            }
        }
        if (known) {
            continue;
        }
        DriveRow placeholder;
        placeholder.path = path;
        placeholder.uri = Location::fs(root).toUri();
        placeholder.name = placeholderDriveName(root);
        driveRows.append(placeholder);
    }

    std::sort(driveRows.begin(), driveRows.end(), [](const DriveRow &left, const DriveRow &right) {
        return left.path.compare(right.path, Qt::CaseInsensitive) < 0;
    });
    for (const DriveRow &drive : driveRows) {
        Node *node = appendChild(thisPc, NodeKind::Drive, drive.name);
        node->path = drive.path;
        node->uri = drive.uri;
        if (drive.hasIcon) {
            node->iconPath = drive.path;
        } else {
            node->iconGlyph = QStringLiteral("folder");
        }
        node->expandable = true;
    }
    thisPc->expandable = !thisPc->children.empty();
}

void NavigationTreeModel::fillNetworkChildren(Node *network)
{
    if (m_places == nullptr) {
        return;
    }
    const auto &entries = m_places->entries();
    for (int row = 0; row < int(entries.size()); ++row) {
        if (m_places->groupAt(row) != ThisPcGroup::Network) {
            continue;
        }
        const Entry &entry = entries[static_cast<size_t>(row)];
        Node *node = appendChild(network, NodeKind::Folder, entry.name);
        node->path = cleanFsPath(entry.path);
        node->uri = entry.navigateTarget.isEmpty()
                        ? Location::fs(entry.path).toUri()
                        : entry.navigateTarget;
        node->iconPath = node->path;
        node->expandable = true;
    }
    network->expandable = !network->children.empty();
}

void NavigationTreeModel::collectExpandedUris(const Node *node, QStringList *uris) const
{
    for (const auto &child : node->children) {
        const Node *current = child.get();
        if (current->expanded && !current->uri.isEmpty()
            && (current->kind == NodeKind::Drive || current->kind == NodeKind::Folder)) {
            uris->append(normalizeUri(current->uri));
        }
        collectExpandedUris(current, uris);
    }
}

void NavigationTreeModel::restoreExpandedUris(const QStringList &uris)
{
    for (const QString &uri : uris) {
        Node *node = findNodeByUri(m_root.get(), uri);
        if (node == nullptr) {
            continue;
        }
        for (Node *ancestor = node->parent; ancestor != nullptr && ancestor != m_root.get();
             ancestor = ancestor->parent) {
            ancestor->expanded = true;
        }
        node->expanded = true;
        if (node->expandable && !node->revealed) {
            startLoad(node);
        }
    }
}

void NavigationTreeModel::rebuildRows()
{
    QVariantList rows;
    rows.reserve(int(m_root->children.size()));
    for (const auto &child : m_root->children) {
        appendVisibleRows(child.get(), 0, &rows);
    }
    m_rows = std::move(rows);
    emit rowsChanged();
}

void NavigationTreeModel::appendVisibleRows(const Node *node, int depth, QVariantList *out) const
{
    QVariantMap row;
    row.insert(QStringLiteral("id"), node->id);
    row.insert(QStringLiteral("name"), node->name);
    row.insert(QStringLiteral("path"), node->path);
    row.insert(QStringLiteral("uri"), node->uri);
    row.insert(QStringLiteral("kind"), int(node->kind));
    row.insert(QStringLiteral("depth"), depth);
    row.insert(QStringLiteral("expandable"), node->expandable);
    row.insert(QStringLiteral("expanded"), node->expanded);
    row.insert(QStringLiteral("loading"), node->loading);
    row.insert(QStringLiteral("current"), node->id == m_currentRowId);
    row.insert(QStringLiteral("pinned"), isPinned(node->id));
    row.insert(QStringLiteral("iconPath"), node->iconPath);
    row.insert(QStringLiteral("iconGlyph"), node->iconGlyph);
    out->append(row);

    if (!node->expanded) {
        return;
    }
    for (const auto &child : node->children) {
        appendVisibleRows(child.get(), depth + 1, out);
    }
}

// ---- 当前路径自动展开 ----

void NavigationTreeModel::applyReveal()
{
    if (m_revealUri.isEmpty()) {
        return;
    }
    const QString uri = normalizeUri(m_revealUri);
    if (uri.isEmpty()) {
        m_revealUri.clear();
        return;
    }

    const Location location = Location::fromUri(uri);
    if (location.scheme == LocationScheme::ThisPc) {
        if (Node *thisPc = topLevel(NodeKind::ThisPc)) {
            thisPc->expanded = true;
            m_currentRowId = thisPc->id;
        }
        m_revealUri.clear();
        return;
    }
    if (location.scheme != LocationScheme::Fs) {
        // 回收站/搜索没有对应的树行：宁可不高亮，也不编一个假目标。
        m_currentRowId = 0;
        m_revealUri.clear();
        return;
    }

    Node *thisPc = topLevel(NodeKind::ThisPc);
    if (thisPc == nullptr) {
        return;
    }
    const QString target = cleanFsPath(location.path);
    Node *drive = driveForPath(target);
    if (drive == nullptr) {
        // 磁盘列表还没被 ThisPcSource 填完（远程盘/设备是后台追加的）：
        // 保留 revealUri，等下一次树重建/子项加载后继续推进。
        return;
    }

    const QString drivePath = cleanFsPath(drive->path);
    if (sameFsPath(drivePath, target)) {
        m_currentRowId = drive->id;
        m_revealUri.clear();
        drive->expanded = true;
        if (drive->expandable && !drive->revealed) {
            startLoad(drive);
        }
        return;
    }
    if (!drive->revealed) {
        drive->expanded = true;
        startLoad(drive);
        return; // 等磁盘子项回来后再往下走
    }
    drive->expanded = true;

    QString rest = target.mid(drivePath.length());
    while (rest.startsWith(QLatin1Char('/'))) {
        rest.remove(0, 1);
    }
    const QStringList segments = rest.split(QLatin1Char('/'), Qt::SkipEmptyParts);

    Node *cursor = drive;
    QString cursorPath = drivePath;
    for (const QString &segment : segments) {
        if (!cursor->revealed) {
            // 路径上的每一级都必须展开：否则目标行虽然被高亮，却被折叠在祖先下面，
            // 用户只看到"树没动"（资源管理器的自动展开同样会把整条祖先链打开）。
            cursor->expanded = true;
            if (cursor->expandable) {
                startLoad(cursor);
            } else {
                m_revealUri.clear();
            }
            return;
        }
        const QString joined = cursorPath.endsWith(QLatin1Char('/'))
                                   ? cursorPath + segment
                                   : cursorPath + QLatin1Char('/') + segment;
        Node *next = childByPath(cursor, joined);
        if (next == nullptr) {
            // 目标不在已加载的子项里（权限、刚被删除、或不是目录）：高亮最深的祖先。
            m_currentRowId = cursor->id;
            m_revealUri.clear();
            return;
        }
        cursor = next;
        cursor->expanded = true;
        cursorPath = cleanFsPath(next->path);
    }

    m_currentRowId = cursor->id;
    m_revealUri.clear();
    if (cursor->expandable) {
        cursor->expanded = true;
        if (!cursor->revealed) {
            startLoad(cursor);
        }
    }
}

// ---- 懒加载 ----

void NavigationTreeModel::startLoad(Node *node)
{
    if (node == nullptr || node->loading || node->revealed || !node->expandable
        || node->path.isEmpty()) {
        return;
    }
    node->loading = true;
    node->pendingRequest = m_nextRequest++;
    const int requestId = node->pendingRequest;
    const int generation = m_generation;
    const int nodeId = node->id;
    const QString path = node->path;

    auto state = m_loadState;
    ++m_pendingLoads;
    if (m_drainTimer != nullptr && !m_drainTimer->isActive()) {
        m_drainTimer->start();
    }

    // 只捕获纯数据与 LoadState：模型可能在本任务结束前销毁，worker 不能碰 this。
    QThreadPool::globalInstance()->start(
        [state, nodeId, requestId, generation, path]() {
            ChildBatch batch;
            batch.parentNodeId = nodeId;
            batch.requestId = requestId;
            batch.generation = generation;

            QString error;
            platform::enumerateDirectory(
                path,
                [&batch](FileEntry &&file) {
                    if (!file.isDir || file.isHidden) {
                        return;
                    }
                    ChildDir dir;
                    dir.name = file.name;
                    dir.path = file.path;
                    batch.dirs.push_back(std::move(dir));
                },
                nullptr, &error);
            batch.failed = !error.isEmpty();

            if (!batch.failed) {
                for (ChildDir &dir : batch.dirs) {
                    dir.hasSubdir = directoryHasEntries(dir.path);
                }
            }
            std::sort(batch.dirs.begin(), batch.dirs.end(),
                      [](const ChildDir &left, const ChildDir &right) {
                          return left.name.compare(right.name, Qt::CaseInsensitive) < 0;
                      });

            QMutexLocker locker(&state->mutex);
            state->done.push_back(std::move(batch));
        });
}

void NavigationTreeModel::drainLoaded()
{
    std::vector<ChildBatch> batches;
    {
        QMutexLocker locker(&m_loadState->mutex);
        batches.swap(m_loadState->done);
    }
    for (const ChildBatch &batch : batches) {
        if (m_pendingLoads > 0) {
            --m_pendingLoads;
        }
        applyChildBatch(batch);
    }
    if (m_pendingLoads == 0 && m_drainTimer != nullptr) {
        m_drainTimer->stop();
    }
    applyReveal();
    rebuildRows();
}

void NavigationTreeModel::applyChildBatch(const ChildBatch &batch)
{
    if (batch.generation != m_generation) {
        return;
    }
    Node *parent = nodeById(batch.parentNodeId);
    if (parent == nullptr || parent->pendingRequest != batch.requestId) {
        return;
    }
    parent->loading = false;
    parent->revealed = true;

    if (batch.failed || batch.dirs.empty()) {
        // 空目录/拒绝访问：箭头消失，别让用户点一个永远展不开的节点。
        parent->expandable = false;
        parent->expanded = false;
        return;
    }

    // 一个节点只会加载一次（revealed 后不再 startLoad），这里清空是给 rebuild 留的幂等。
    parent->children.clear();
    const QModelIndex parentIndex = indexForNode(parent);
    beginInsertRows(parentIndex, 0, int(batch.dirs.size()) - 1);
    for (const ChildDir &dir : batch.dirs) {
        Node *child = appendChild(parent, NodeKind::Folder, dir.name);
        child->path = cleanFsPath(dir.path);
        child->uri = Location::fs(dir.path).toUri();
        child->iconPath = child->path;
        child->expandable = dir.hasSubdir;
    }
    endInsertRows();
    parent->expandable = true;
}

// ---- 归一化 ----

QString NavigationTreeModel::normalizeUri(const QString &uri)
{
    const QString text = uri.trimmed();
    if (text.isEmpty()) {
        return text;
    }
    const Location location = Location::fromUri(text);
    if (location.isValid()) {
        return location.toUri();
    }
    return text;
}

QString NavigationTreeModel::normalizePath(const QString &path)
{
    return cleanFsPath(path);
}

bool NavigationTreeModel::sameUri(const QString &left, const QString &right)
{
    return normalizeUri(left).compare(normalizeUri(right), Qt::CaseInsensitive) == 0;
}

} // namespace bosun
