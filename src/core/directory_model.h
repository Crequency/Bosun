#pragma once

#include "core/file_entry.h"

#include <QAbstractListModel>
#include <QMutex>
#include <QTimer>
#include <QtQml/qqmlregistration.h>

#include <atomic>
#include <memory>
#include <vector>

using bosun::FileEntry;

/// 目录内容模型：异步枚举 + 分批插入 + 排序 + 隐藏过滤 + 名称过滤。
///
/// 工作线程只做 FindFirstFileExW 枚举，把结果写入共享缓冲区；
/// 主线程通过定时器批量取出并 beginInsertRows，避免每项一次信号。
class DirectoryModel : public QAbstractListModel
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QString path READ path WRITE setPath NOTIFY pathChanged)
    Q_PROPERTY(QString errorString READ errorString NOTIFY errorStringChanged)
    Q_PROPERTY(bool loading READ loading NOTIFY loadingChanged)
    Q_PROPERTY(int count READ count NOTIFY countChanged)
    Q_PROPERTY(bool showHidden READ showHidden WRITE setShowHidden NOTIFY showHiddenChanged)
    Q_PROPERTY(QString sortKey READ sortKey WRITE setSortKey NOTIFY sortKeyChanged)
    Q_PROPERTY(bool sortDescending READ sortDescending WRITE setSortDescending NOTIFY sortDescendingChanged)
    Q_PROPERTY(QString filter READ filter WRITE setFilter NOTIFY filterChanged)

public:
    enum Roles {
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
    };

    explicit DirectoryModel(QObject *parent = nullptr);
    ~DirectoryModel() override;

    int rowCount(const QModelIndex &parent = QModelIndex()) const override;
    QVariant data(const QModelIndex &index, int role = Qt::DisplayRole) const override;
    QHash<int, QByteArray> roleNames() const override;

    QString path() const { return m_path; }
    void setPath(const QString &path);

    QString errorString() const { return m_errorString; }
    bool loading() const { return m_loading; }
    int count() const { return int(m_entries.size()); }

    bool showHidden() const { return m_showHidden; }
    void setShowHidden(bool enabled);

    QString sortKey() const { return m_sortKey; }
    void setSortKey(const QString &key);

    bool sortDescending() const { return m_sortDescending; }
    void setSortDescending(bool enabled);

    QString filter() const { return m_filter; }
    void setFilter(const QString &text);

    Q_INVOKABLE QString pathAt(int row) const;
    Q_INVOKABLE QString nameAt(int row) const;
    Q_INVOKABLE int indexOfPath(const QString &path) const;
    Q_INVOKABLE bool isDirAt(int row) const;
    Q_INVOKABLE void reload();
    Q_INVOKABLE QString parentPath() const;
    Q_INVOKABLE void sortBy(const QString &key, bool descending);

signals:
    void pathChanged();
    void errorStringChanged();
    void loadingChanged();
    void countChanged();
    void showHiddenChanged();
    void sortKeyChanged();
    void sortDescendingChanged();
    void filterChanged();

private:
    struct LoadState;

    void startLoad();
    void flushPending();
    void finishLoad(const std::shared_ptr<LoadState> &state);
    void applySort();
    void rebuildVisible();
    void cancelCurrent();

    QString m_path;
    QString m_errorString;
    bool m_loading = false;
    bool m_showHidden = false;
    QString m_sortKey = QStringLiteral("name");
    bool m_sortDescending = false;
    QString m_filter;

    std::vector<FileEntry> m_allEntries;
    std::vector<FileEntry> m_entries; ///< 过滤后的可见集合

    std::shared_ptr<LoadState> m_state;
    QTimer m_flushTimer;
};
