#pragma once

#include "core/entry_source.h"
#include "core/location.h"

#include <QAbstractListModel>
#include <QDateTime>
#include <QElapsedTimer>
#include <QString>
#include <QtQml/qqmlregistration.h>

#include <thread>
#include <vector>

/// 目录内容模型：把 EntrySource 交来的条目做成 QML 能直接绑定的行。
///
/// v0.4.0 起模型**不再自己枚举**：枚举、来源、隐藏过滤都在 EntrySource（fs 位置是 FsSource），
/// 模型只负责「过滤 → 排序 → 分批插入信号」这三件纯内存的事。
///
/// 为什么 10 万行不会卡住主线程：
///   1. 行只存源 entries() 的**下标**（m_visible），不拷贝 Entry；
///   2. 过滤 + 排序在**后台线程**算（requestRebuild → computeOrder），主线程只做一次
///      beginResetModel/endResetModel 把排好的下标换上——100k 行的稳定排序实测 ~230 ms，
///      留在主线程就是一个能被用户看出来的卡顿；
///   3. 枚举期间边到边追加（rowsInserted 区间精确），首帧不必等全量。
///
/// 位置的切换由 setLocation() 负责：scheme 变了就换 Source（createSource 是唯一接入点），
/// 同一个 scheme 内换目录只是 source->open()。TabbedDirectory 只记录 Location 与历史。
class DirectoryModel : public QAbstractListModel
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QString path READ path WRITE setPath NOTIFY pathChanged)
    Q_PROPERTY(QString locationUri READ locationUri NOTIFY locationChanged)
    Q_PROPERTY(QObject *source READ source NOTIFY sourceChanged)
    Q_PROPERTY(QString errorString READ errorString NOTIFY errorStringChanged)
    Q_PROPERTY(bool loading READ loading NOTIFY loadingChanged)
    Q_PROPERTY(int count READ count NOTIFY countChanged)
    Q_PROPERTY(bool showHidden READ showHidden WRITE setShowHidden NOTIFY showHiddenChanged)
    Q_PROPERTY(QString sortKey READ sortKey WRITE setSortKey NOTIFY sortKeyChanged)
    Q_PROPERTY(bool sortDescending READ sortDescending WRITE setSortDescending NOTIFY sortDescendingChanged)
    Q_PROPERTY(QString filter READ filter WRITE setFilter NOTIFY filterChanged)
    /// 一次加载的耗时指标（毫秒）。QML 侧通过 debug state 暴露，用来断言 10 万项目录的
    /// "首帧 / 全量 / 排序" 三个数字，也给未来的状态栏留口子。
    Q_PROPERTY(int firstBatchMs READ firstBatchMs NOTIFY loadStatsChanged)
    Q_PROPERTY(int loadMs READ loadMs NOTIFY loadStatsChanged)
    Q_PROPERTY(int sortMs READ sortMs NOTIFY loadStatsChanged)

public:
    enum Roles
    {
        NameRole = Qt::UserRole + 1,
        PathRole,
        SizeRole,
        SizeTextRole,
        ModifiedRole,
        ModifiedTextRole,
        IsDirRole,
        ExtensionRole,
        HiddenRole,
        TypeTextRole,
        IsImageRole,
        IsLinkRole,
        /// 以下是 W1 位置抽象新增的 role，词义与旧 role 不重叠，旧 role 一个没改：
        NavigableRole,      ///< 能不能进（文件 false；目录/驱动器/虚拟位置入口 true）
        NavigateTargetRole, ///< 进哪里：Location URI（"fs:C:/Windows" / "thispc:"）
        TotalSizeRole,      ///< 驱动器总容量；非驱动器 -1
        FreeSizeRole,       ///< 驱动器可用空间；非驱动器 -1
    };

    explicit DirectoryModel(QObject *parent = nullptr);
    ~DirectoryModel() override;

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role = Qt::DisplayRole) const override;
    QHash<int, QByteArray> roleNames() const override;

    /// fs 位置给绝对路径（正斜杠形式，与 v0.3.0 完全一致），虚拟位置给 displayName。
    QString path() const { return m_path; }
    void setPath(const QString &path);

    bosun::Location location() const { return m_location; }
    void setLocation(const bosun::Location &location);
    QString locationUri() const { return m_location.toUri(); }

    /// 当前 Source 本体，给「此电脑」这类需要子类专属列/分组的页面用（QML 侧以 QObject 访问，
    /// 运行时能找到 ThisPcSource 的 invokable）。
    /// 普通文件列表不要依赖它：换 scheme 时 Source 会被替换，sourceChanged 之后旧指针就作废了。
    QObject *source() const { return m_source; }

    QString errorString() const { return m_errorString; }
    bool loading() const { return m_loading; }
    int count() const { return int(m_visible.size()); }

    bool showHidden() const { return m_showHidden; }
    void setShowHidden(bool enabled);

    /// sortKey 取 "name" / "size" / "modified" / "type" 之外的值（例如 "none"）表示
    /// **保持 Source 的到达顺序**。给「此电脑」这类带分组标题的页面用：一旦按名称重排，
    /// Source 的 folderCount()/deviceCount() 分组边界就和模型行号对不上了。
    QString sortKey() const { return m_sortKey; }
    void setSortKey(const QString &key);

    bool sortDescending() const { return m_sortDescending; }
    void setSortDescending(bool enabled);

    QString filter() const { return m_filter; }
    void setFilter(const QString &text);

    /// 从 setLocation() 到第一条 rowsInserted 的耗时（"看得见第一行"）。
    int firstBatchMs() const { return m_firstBatchMs; }
    /// 从 setLocation() 到 Source 报 Ready 的耗时（"全量完成"）。
    int loadMs() const { return m_loadMs; }
    /// 最近一次过滤/排序在后台线程的耗时。
    int sortMs() const { return m_sortMs; }

    Q_INVOKABLE QString pathAt(int row) const;
    Q_INVOKABLE QString nameAt(int row) const;
    Q_INVOKABLE int indexOfPath(const QString &path) const;
    Q_INVOKABLE bool isDirAt(int row) const;
    Q_INVOKABLE void reload();
    Q_INVOKABLE QString parentPath() const;
    Q_INVOKABLE void sortBy(const QString &key, bool descending);
    Q_INVOKABLE bool isNavigableAt(int row) const;
    Q_INVOKABLE QString navigateTargetAt(int row) const;

signals:
    void pathChanged();
    void locationChanged();
    void sourceChanged();
    void errorStringChanged();
    void loadingChanged();
    void countChanged();
    void showHiddenChanged();
    void sortKeyChanged();
    void sortDescendingChanged();
    void filterChanged();
    void loadStatsChanged();

private:
    /// 后台排序的快照。worker 只在主线程拍好的快照上算，绝不直接读 EntrySource：
    /// 换目录时 Source 会在主线程 reset，worker 读 entries() 就是数据竞争。
    struct SortKey
    {
        int index = 0;
        bool isDir = false;
        qint64 size = 0;
        QDateTime modified;
        QString name;
        QString extension;
    };

    void ensureSource(bosun::LocationScheme scheme);
    /// 唯一的 Source 接入点：W1.3 加 ThisPcSource、W3.7 加 RecycleSource 都只动这里。
    bosun::EntrySource *createSource(bosun::LocationScheme scheme);
    void attachSource(bosun::EntrySource *source);

    void handleSourceReset();
    void handleSourceRowsInserted(int first, int last);
    void handleSourceStateChanged();

    /// 主线程：拍快照 → 后台线程算可见顺序 → 回到主线程一次性 reset 应用。
    /// 连续请求会合并成"跑完后补一次"，不会堆起一串线程。
    void requestRebuild();
    void applyOrder(std::vector<int> order);
    std::vector<SortKey> snapshotKeys() const;
    static std::vector<int> computeOrder(const std::vector<SortKey> &keys, const QString &filter,
                                         const QString &sortKey, bool descending);

    const bosun::Entry *entryAt(int row) const;

    bosun::Location m_location;
    QString m_path;
    QString m_errorString;
    bool m_loading = false;
    bool m_showHidden = false;
    QString m_sortKey = QStringLiteral("name");
    bool m_sortDescending = false;
    QString m_filter;

    QElapsedTimer m_loadClock;
    QElapsedTimer m_sortClock;
    int m_firstBatchMs = 0;
    int m_loadMs = 0;
    int m_sortMs = 0;
    bool m_firstBatchSeen = false;

    bosun::EntrySource *m_source = nullptr;
    std::vector<int> m_visible; ///< 可见行 → m_source->entries() 下标

    std::thread m_rebuildThread;
    bool m_rebuildRunning = false;
    bool m_rebuildQueued = false;
    quint64 m_rebuildGeneration = 0;
};
