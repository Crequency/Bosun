#pragma once

#include "core/location.h"

#include <QAbstractItemModel>
#include <QHash>
#include <QList>
#include <QPair>
#include <QStringList>
#include <QVariantList>
#include <QtQml/qqmlregistration.h>

#include <memory>
#include <vector>

class QTimer;

namespace bosun {

class ThisPcSource;

/// 左侧导航树（资源管理器导航窗格）的数据模型。
///
/// 为什么是 QAbstractItemModel：树有三层以上、展开状态属于数据而不是视图；
/// 父子索引、展开/折叠、当前高亮集中在这里，QML 不需要维护一棵影子树。
/// QML 侧实际绑定的是 rows（扁平可见行），不是模型本身：Qt 6.8 的 TreeView 在
/// Fluent 样式下做不出「整行选中底 + 16 DIP 缩进 + 自绘 8 DIP 箭头」的完全控制，
/// 扁平行列表可以逐像素对齐资源管理器；抽象接口仍按树实现，父子索引照常可用。
///
/// 数据来源与线程：
///  - 「此电脑」「网络」的子节点来自 ThisPcSource（KnownFolder / 磁盘 / 网络位置），
///    它自己把网络盘与网络枚举放在工作线程，模型只消费结果；
///  - 更深层的目录在展开时才枚举，枚举跑在 QThreadPool，结果先落进加锁队列，
///    再由 40 ms 定时器搬回主线程（与 FsSource 同一思路）：主线程只搬数据，不碰 IO。
///    每次展开带请求序号与 generation，过期结果直接丢弃。
///
/// 生命周期约束：worker 只捕获纯数据与 LoadState 的 shared_ptr，不捕获 this，
/// 所以模型析构后迟到的结果只会写进即将释放的队列，不会碰已销毁的对象。
class NavigationTreeModel : public QAbstractItemModel
{
    Q_OBJECT
    QML_ELEMENT

    /// 扁平可见行（按展开状态深度优先）。每行是一个 map，字段见 rows() 的注释。
    Q_PROPERTY(QVariantList rows READ rows NOTIFY rowsChanged)
    Q_PROPERTY(int visibleCount READ visibleCount NOTIFY rowsChanged)
    /// 当前活动窗格所在位置的 URI；没有对应行时为空。
    Q_PROPERTY(QString currentUri READ currentUri NOTIFY rowsChanged)

public:
    /// 节点类型。ThisPc / Network 是分组节点；KnownFolder 是系统文件夹（叶子）；
    /// Drive 是磁盘根；Folder 是磁盘里展开出来的普通目录以及快速访问里的固定项。
    enum class NodeKind { ThisPc, KnownFolder, Drive, Network, Folder };
    Q_ENUM(NodeKind)

    enum Role {
        NameRole = Qt::UserRole + 1,
        PathRole, ///< 文件系统路径（图标与显示用）；虚拟节点为空
        UriRole,      ///< 导航目标 Location URI
        KindRole,
        DepthRole,
        ExpandableRole,
        ExpandedRole,
        LoadingRole,
        CurrentRole,
        PinnedRole,
    };
    Q_ENUM(Role)

    explicit NavigationTreeModel(QObject *parent = nullptr);
    ~NavigationTreeModel() override;

    // ---- QAbstractItemModel ----
    QModelIndex index(int row, int column, const QModelIndex &parentIndex = QModelIndex()) const override;
    QModelIndex parent(const QModelIndex &child) const override;
    int rowCount(const QModelIndex &parentIndex = QModelIndex()) const override;
    int columnCount(const QModelIndex &parentIndex = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;
    bool hasChildren(const QModelIndex &parentIndex = QModelIndex()) const override;

    // ---- QML 接口 ----
    QVariantList rows() const { return m_rows; }
    int visibleCount() const { return int(m_rows.size()); }
    QString currentUri() const { return m_currentUri; }

    /// 单击箭头时切换展开状态；首次展开会触发懒加载。
    Q_INVOKABLE void toggle(int rowId);
    Q_INVOKABLE void expand(int rowId);
    Q_INVOKABLE void collapse(int rowId);

    /// 活动窗格位置变化：自动展开到目标并高亮（资源管理器行为）。
    Q_INVOKABLE void setCurrentLocation(const QString &uri);

    /// 固定到 / 取消固定「快速访问」；固定项只活在本次会话（未落盘）。
    Q_INVOKABLE void pinToQuickAccess(int rowId);
    Q_INVOKABLE void unpinFromQuickAccess(int rowId);
    Q_INVOKABLE bool isPinned(int rowId) const;

    /// 行 id → 当前可见行下标；不在可见行里返回 -1（键盘焦点恢复用）。
    Q_INVOKABLE int rowIndexOf(int rowId) const;
    Q_INVOKABLE QStringList visibleNames() const;
    /// 重新枚举此电脑/磁盘/网络位置。
    Q_INVOKABLE void refresh();

signals:
    void rowsChanged();

private:
    struct Node;
    struct ChildBatch;
    struct LoadState;

    Node *nodeById(int id) const;
    Node *topLevel(NodeKind kind) const;
    Node *findNodeByUri(Node *node, const QString &uri) const;
    Node *driveForPath(const QString &path) const;
    Node *childByPath(const Node *node, const QString &path) const;
    QModelIndex indexForNode(const Node *node) const;
    Node *appendChild(Node *parent, NodeKind kind, const QString &name);
    int newNodeId();

    void rebuildTree();
    void rebuildRows();
    void appendVisibleRows(const Node *node, int depth, QVariantList *out) const;
    void fillThisPcChildren(Node *thisPc);
    void fillNetworkChildren(Node *network);
    void fillQuickAccess(Node *root);
    void collectExpandedUris(const Node *node, QStringList *uris) const;
    void restoreExpandedUris(const QStringList &uris);
    void applyReveal();
    void startLoad(Node *node);
    void drainLoaded();
    void applyChildBatch(const ChildBatch &batch);

    static QString normalizeUri(const QString &uri);
    static QString normalizePath(const QString &path);
    static bool sameUri(const QString &left, const QString &right);

    std::unique_ptr<Node> m_root;
    QHash<int, Node *> m_nodes;
    QVariantList m_rows;
    QString m_currentUri;
    /// setCurrentLocation 之后还没展开到的目标；每次子项加载完 / 树重建后继续推进。
    QString m_revealUri;
    QList<QPair<QString, QString>> m_pinned; ///< (uri, name)
    int m_currentRowId = 0;
    int m_nextId = 1;
    int m_nextRequest = 1;
    int m_generation = 0;
    int m_pendingLoads = 0;
    ThisPcSource *m_places = nullptr;
    std::shared_ptr<LoadState> m_loadState;
    QTimer *m_drainTimer = nullptr;
};

} // namespace bosun
