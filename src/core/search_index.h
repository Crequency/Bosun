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
namespace platform {
class EverythingIndex;
}
}

/// 全盘文件索引与搜索。
///
/// 索引只保留「路径 + 名字 + 大小 + 是否目录」这类轻量字段，用来支撑键入即搜的秒级检索：
///   0. 本机开着 Everything 就直接问它（platform/everything_index.h）：它已经在后台维护好
///      整盘索引，一次 IPC 查询几毫秒出结果，比自己扫一遍快几个数量级；问不到（没装、
///      没运行、版本太旧）就静默回落到下面两条路线，行为与从前一致；
///   1. 否则用 NTFS USN 日志（FSCTL_ENUM_USN_DATA）：只读卷句柄、一次内核调用拿几万条，
///      整卷百万条目几秒内拉完，但需要管理员权限，而且 USN 记录里没有文件大小；
///   2. 权限不足 / 非 NTFS 时回退到多线程 FindFirstFileExW 遍历：慢，但条目带准确大小。
/// 所有路线产出的条目结构一致（SearchStorage），query() 对上层也只暴露同一个 QVariantList。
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
    /// 当前后端（"Everything 1.4.1.1032 IPC" / "USN 日志" / "目录遍历"），可直接显示在状态栏。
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
    ///
    /// 不是 const：Everything 后端在运行期掉线时要就地切回本地索引（改状态、排一次重建），
    /// 这比用 mutable/const_cast 把状态偷改在常量成员函数里干净。QML 侧看不出区别。
    Q_INVOKABLE QVariantList query(const QString &text, int limit = 200);

signals:
    void stateChanged();
    void statusChanged();
    void progressChanged();
    void rootsChanged();
    void buildFinished(bool ok);

private:
    /// 当前查询结果来自哪里。切换只在主线程发生（build()/query() 都在主线程）。
    enum class Backend
    {
        Local,     ///< USN 日志 / 目录遍历，结果在 SearchStorage 里
        Everything ///< Everything IPC，结果来自它的全盘索引
    };

    void setState(State state, const QString &status);
    void runBuild(const std::shared_ptr<std::atomic_bool> &cancel, const QStringList &roots,
                  quint64 generation);
    void postProgress(quint64 count, quint64 generation);
    void publishBuild(std::shared_ptr<bosun::SearchStorage> storage, State finalState,
                      const QString &status, const QString &route, bool ok, quint64 generation);

    /// 探测 Everything 并切到该后端；探测失败返回 false，由 build() 继续走本地路线。
    bool attachEverything();
    /// Everything 在运行期失效：切回本地索引，并把重建排到事件循环里（QML 只在 Idle/Failed
    /// 时才会自己调 build()，不主动排的话用户得关掉搜索框重开才有结果）。
    void dropEverything(const QString &reason);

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

    std::unique_ptr<bosun::platform::EverythingIndex> m_everything;
    Backend m_backend = Backend::Local;
    quint64 m_everythingItems = 0;
};