#pragma once

#include <QObject>
#include <QString>
#include <QStringList>
#include <QVariantList>
#include <QtQml/qqmlregistration.h>

#include <atomic>
#include <memory>
#include <thread>

namespace bosun {
class SearchStorage;
}

/// 全盘文件索引与搜索。
///
/// 索引只保留「路径 + 名字 + 大小 + 是否目录」这类轻量字段，用来支撑键入即搜的秒级检索：
///   1. 首选 NTFS USN 日志（FSCTL_ENUM_USN_DATA）：只读卷句柄、一次内核调用拿几万条，
///      整卷百万条目几秒内拉完，但需要管理员权限，而且 USN 记录里没有文件大小；
///   2. 权限不足 / 非 NTFS 时回退到多线程 FindFirstFileExW 遍历：慢，但条目带准确大小。
/// 两条路线产出的条目结构一致（SearchStorage），上层不区分来源。
///
/// 条目规模是百万级，所以：
///   - query() 只在内存里扫小写名字池，不碰文件系统；
///   - 建索引在后台线程，build() 立刻返回，建的过程中旧索引仍然可查；
///   - buildFinished(bool) 只在结束时发一次，进度走 progressChanged。
class SearchIndex : public QObject
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(State state READ state NOTIFY stateChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusChanged)
    Q_PROPERTY(int entryCount READ entryCount NOTIFY progressChanged)
    Q_PROPERTY(QStringList roots READ roots NOTIFY rootsChanged)
    Q_PROPERTY(QString routeText READ routeText NOTIFY statusChanged)

public:
    enum State { Idle, Building, Ready, Failed };
    Q_ENUM(State)

    /// 条目的 C++ 视图，字段与 query() 返回的 QVariantMap 一一对应（sizeText 由展示层格式化）。
    /// 索引内部不按这个结构存——百万条 QString 路径太贵，见 SearchStorage 的说明。
    struct Entry
    {
        QString path;
        QString name;
        bool isDir = false;
        qint64 size = 0;
    };

    explicit SearchIndex(QObject *parent = nullptr);
    ~SearchIndex() override;

    State state() const { return m_state; }
    QString statusText() const { return m_statusText; }
    /// 本轮索引走的路线（"USN 日志" / "目录遍历"）与规模、耗时、内存，可直接显示在状态栏。
    QString routeText() const { return m_routeText; }
    /// 当前可查条目数；建索引过程中返回已扫描条目数（用于进度）。
    int entryCount() const;
    QStringList roots() const { return m_roots; }

    /// 默认是所有固定卷的根（C:\、D:\ ...）。传空列表等于全部。
    Q_INVOKABLE void setRoots(const QStringList &roots);
    Q_INVOKABLE void build();
    Q_INVOKABLE void cancel();

    /// 子串匹配，大小写不敏感；排序：完全相等 > 前缀命中 > 位置靠前 > 路径短。
    /// 每个元素是 {path, name, isDir, size, sizeText} 的 QVariantMap，供 QML 直接绑定。
    Q_INVOKABLE QVariantList query(const QString &text, int limit = 200) const;

signals:
    void stateChanged();
    void statusChanged();
    void progressChanged();
    void rootsChanged();
    void buildFinished(bool ok);

private:
    void setState(State state, const QString &status);
    void runBuild(const std::shared_ptr<std::atomic_bool> &cancel, const QStringList &roots,
                  quint64 generation);
    void postProgress(quint64 count, quint64 generation);
    void publishBuild(std::shared_ptr<bosun::SearchStorage> storage, State finalState,
                      const QString &status, const QString &route, bool ok, quint64 generation);

    State m_state = Idle;
    QString m_statusText;
    QString m_routeText;
    QStringList m_roots;
    std::shared_ptr<bosun::SearchStorage> m_storage;
    std::shared_ptr<std::atomic_bool> m_cancel;
    std::thread m_worker;
    std::atomic<int> m_liveCount{0};
    std::atomic<qint64> m_lastProgressMs{0};
    quint64 m_generation = 0;
};
