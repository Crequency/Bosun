#pragma once

#include "core/location.h"

#include <QDateTime>
#include <QObject>
#include <QString>

#include <iterator>
#include <utility>
#include <vector>

namespace bosun {

/// 位置里的一行条目。
///
/// 这是「文件系统条目」与「虚拟位置条目」的**最小公倍数**：
///   - FsSource 只填文件系统那半边（name/path/size/modified/isDir/...）；
///   - ThisPcSource 额外填 totalSize/freeSize（驱动器容量），并让 navigateTarget 指到可进入的位置；
///   - 所有位置共用同一个 Entry，DirectoryModel 因此不需要为不同 scheme 分支。
///
/// path 是**稳定标识**：选择集、预览、拖放、右键菜单都拿它当 key，所以能是真实路径的就用
/// 真实路径（目录、驱动器、网络位置 = UNC），实在没有的（未来的回收站条目）才用合成 id。
struct Entry
{
    QString name;
    QString path;
    qint64 size = 0;
    QDateTime modified;
    /// "文件夹" / "PNG 文件"。由 Source 预计算：data() 每秒被 QML 调用上百次，
    /// 不该在里面逐行做类型文案格式化。
    QString typeText;
    bool isDir = false;
    bool isHidden = false;
    /// 双击/回车能不能进（文件为 false；地址栏/侧栏条目恒 true）。
    bool isNavigable = false;
    /// 进哪里：Location URI（"fs:C:/Windows"、"thispc:"）。空串表示沿用 path。
    QString navigateTarget;
    /// 驱动器容量的两个数字；非驱动器条目保持 -1（"未知"，而不是"0 可用"）。
    qint64 totalSize = -1;
    qint64 freeSize = -1;

    /// 展示层复用字段，语义与 v0.3.0 的 FileEntry 对齐，保证 role 含义不漂移。
    QString extension; ///< 小写、不含点；目录为空
    quint32 attributes = 0;
    bool isSymlink = false;
    bool isDrive = false;
};

/// 位置的内容来源。一个 Source 对应一个 Location scheme。
///
/// 为什么要有这层：v0.3.0 的 DirectoryModel 把「枚举文件系统」和「排序过滤」焊在一起，
/// 于是「此电脑」「回收站」只能硬塞进文件系统枚举。拆开之后：
///   - Source 只负责**产生条目**（可能来自 FindFirstFileExW、KnownFolder、Everything、回收站）；
///   - DirectoryModel 只负责**过滤 + 排序 + 分批信号**这些纯内存逻辑。
///
/// 线程约束：open()/reload()/cancel() 都在主线程调用且必须立刻返回；实现方自己把慢活儿
/// 丢到后台，回来时通过 reset / rowsInserted / stateChanged 通知。信号一律在主线程发出。
class EntrySource : public QObject
{
    Q_OBJECT

public:
    enum class State
    {
        Idle,    ///< 还没打开过
        Loading, ///< 正在产生条目（可以有部分条目已经可见）
        Ready,   ///< 产生完毕
        Failed,  ///< 打开失败，errorString() 里有原因
    };
    Q_ENUM(State)

    explicit EntrySource(QObject *parent = nullptr);
    ~EntrySource() override = default;

    State state() const { return m_state; }
    QString errorString() const { return m_errorString; }
    Location location() const { return m_location; }
    const std::vector<Entry> &entries() const { return m_entries; }
    int entryCount() const { return int(m_entries.size()); }

    bool showHidden() const { return m_showHidden; }

    /// 隐藏项过滤属于「枚举策略」而不是「展示策略」，所以放在 Source 侧：
    /// 文件系统来源要重载，而虚拟位置（驱动器、系统文件夹）从来不隐藏任何条目。
    void setShowHidden(bool enabled);

    virtual void open(const Location &location) = 0;
    virtual void reload() = 0;
    virtual void cancel() = 0;

signals:
    /// 整表作废（首次打开、重载、过滤条件变化）。消费者必须清空自己的视图。
    void reset();
    /// 追加了一批条目，[first, last] 是 entries() 里的下标区间——消费者据此做分批 beginInsertRows，
    /// 而不是每来一条发一次信号。
    void rowsInserted(int first, int last);
    void stateChanged();
    /// 打开失败（与 stateChanged 里的 Failed 同时发生，方便只关心错误的调用方）。
    void failed(const QString &message);

protected:
    void resetEntries();
    void appendEntries(std::vector<Entry> &&batch);
    /// 用一整批条目替换现有内容（只发一次 reset）。给"一次性装满"的来源用：
    /// 逐条 rowsInserted 在 QML 侧是 O(已有行数) 的，10 万行必须走"单次替换"。
    void replaceEntries(std::vector<Entry> &&entries);
    void setLoading();
    void setReady();
    void setFailed(const QString &message);
    void setLocation(const Location &location) { m_location = location; }

    /// 隐藏项开关变化；默认忽略，需要重载的实现（FsSource）自己覆盖。
    virtual void onShowHiddenChanged() {}

private:
    std::vector<Entry> m_entries;
    Location m_location;
    bool m_showHidden = false;
    State m_state = State::Idle;
    QString m_errorString;
};

/// 还没实现的位置类型（thispc / recycle / search）的占位源。
///
/// 存在的理由：W1.1/W1.2 只落「位置抽象 + 文件系统源」，但 TabbedDirectory 必须在任何
/// scheme 下都不崩（会话恢复到 thispc: 也要能开）。它 open() 后立刻进入 Failed 并给出一句
/// 人话，等 ThisPcSource / RecycleSource / SearchSource 落地时在 DirectoryModel 的工厂里替换。
class UnimplementedSource : public EntrySource
{
    Q_OBJECT

public:
    using EntrySource::EntrySource;

    void open(const Location &location) override
    {
        setLocation(location);
        resetEntries();
        setFailed(QStringLiteral("暂不支持的位置：%1").arg(location.displayName));
    }

    void reload() override { open(location()); }
    void cancel() override {}
};

// ---- EntrySource 的内联实现 ----
//
// 全是几行的转发/发信号，没有值得单独开 .cpp 的逻辑；真正干活的枚举在 FsSource::cpp 里。

inline EntrySource::EntrySource(QObject *parent)
    : QObject(parent)
{
}

inline void EntrySource::setShowHidden(bool enabled)
{
    if (m_showHidden == enabled) {
        return;
    }
    m_showHidden = enabled;
    onShowHiddenChanged();
}

inline void EntrySource::resetEntries()
{
    m_entries.clear();
    emit reset();
}

inline void EntrySource::replaceEntries(std::vector<Entry> &&entries)
{
    m_entries = std::move(entries);
    emit reset();
}

inline void EntrySource::appendEntries(std::vector<Entry> &&batch)
{
    if (batch.empty()) {
        return;
    }
    const int first = int(m_entries.size());
    m_entries.insert(m_entries.end(), std::make_move_iterator(batch.begin()),
                     std::make_move_iterator(batch.end()));
    batch.clear();
    emit rowsInserted(first, int(m_entries.size()) - 1);
}

inline void EntrySource::setLoading()
{
    m_errorString.clear();
    m_state = State::Loading;
    emit stateChanged();
}

inline void EntrySource::setReady()
{
    m_state = State::Ready;
    emit stateChanged();
}

inline void EntrySource::setFailed(const QString &message)
{
    m_errorString = message;
    m_state = State::Failed;
    emit stateChanged();
    emit failed(message);
}

} // namespace bosun
