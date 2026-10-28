#include "core/fs_source.h"

#include "core/file_entry.h"
#include "core/file_utils.h"
#include "platform/win_fs.h"

#include <QHash>
#include <QMutex>
#include <QMutexLocker>
#include <QThreadPool>

#include <algorithm>
#include <atomic>
#include <iterator>
#include <utility>

namespace bosun {
namespace {

/// FileEntry（枚举层）→ Entry（位置层）。字段一一对应，只补上游没有的展示字段：
/// typeText 与 navigateTarget 都是纯计算，放在工作线程里做，主线程只搬数据。
///
/// typeTextByExtension 是一次枚举内的缓存：类型文案只取决于扩展名，而 10 万项目录里同一个
/// 扩展名重复上万次；不缓存的话光格式化成千上万个 QString 就要几十毫秒。
Entry toEntry(const FileEntry &file, QHash<QString, QString> &typeTextByExtension)
{
    Entry entry;
    entry.name = file.name;
    entry.path = file.path;
    entry.size = file.size;
    entry.modified = file.modified;
    entry.extension = file.extension;
    entry.attributes = file.attributes;
    entry.isDir = file.isDir;
    entry.isHidden = file.isHidden;
    entry.isSymlink = file.isSymlink;
    entry.isDrive = file.isDrive;
    entry.isNavigable = file.isDir;
    if (file.isDir) {
        entry.typeText = typeTextFor(QString(), true);
        entry.navigateTarget = Location::fs(file.path).toUri();
    } else {
        const auto cached = typeTextByExtension.constFind(file.extension);
        if (cached != typeTextByExtension.constEnd()) {
            entry.typeText = cached.value();
        } else {
            entry.typeText = typeTextFor(file.extension, false);
            typeTextByExtension.insert(file.extension, entry.typeText);
        }
    }
    return entry;
}

} // namespace

struct FsSource::LoadState
{
    QMutex mutex;
    std::vector<Entry> buffer;
    bool done = false;
    QString error;
    std::atomic_bool cancel{false};
};

FsSource::FsSource(QObject *parent)
    : EntrySource(parent)
{
    // 30 ms 是"够粗"的批：既不会让 10 万项目录发几千次 beginInsertRows，也不会让加载尾巴
    // 拖太久（最后一批要等一个 tick 才上屏）。
    m_flushTimer.setInterval(30);
    m_flushTimer.setSingleShot(false);
    connect(&m_flushTimer, &QTimer::timeout, this, &FsSource::flushPending);
}

FsSource::~FsSource()
{
    cancelCurrent();
}

void FsSource::open(const Location &location)
{
    cancelCurrent();
    setLocation(location);
    resetEntries();

    if (location.scheme != LocationScheme::Fs || location.path.isEmpty()) {
        setFailed(QStringLiteral("不是文件系统位置"));
        return;
    }

    startLoad();
}

void FsSource::reload()
{
    open(location());
}

void FsSource::cancel()
{
    cancelCurrent();
}

void FsSource::onShowHiddenChanged()
{
    if (location().isValid()) {
        reload();
    }
}

void FsSource::startLoad()
{
    auto state = std::make_shared<LoadState>();
    m_state = state;

    const QString path = location().path;
    const bool withHidden = showHidden();

    setLoading();
    m_flushTimer.start();


    QThreadPool::globalInstance()->start([state, path, withHidden]() {
        QString error;
        QHash<QString, QString> typeTextByExtension;
        bosun::platform::enumerateDirectory(
            path,
            [state, withHidden, &typeTextByExtension](FileEntry &&file) {
                if (!withHidden && file.isHidden) {
                    return;
                }
                Entry entry = toEntry(file, typeTextByExtension);
                QMutexLocker locker(&state->mutex);
                state->buffer.push_back(std::move(entry));
            },
            &state->cancel, &error);

        QMutexLocker locker(&state->mutex);
        if (!error.isEmpty()) {
            state->error = error;
        }
        state->done = true;
    });
}

void FsSource::flushPending()
{
    auto state = m_state;
    if (!state) {
        m_flushTimer.stop();
        return;
    }

    std::vector<Entry> batch;
    bool done = false;
    QString error;
    {
        QMutexLocker locker(&state->mutex);
        batch.swap(state->buffer);
        done = state->done;
        error = state->error;
    }

    // 分块交给模型：QML 侧一次 rowsInserted 的处理成本与"插入后的总行数"同阶
    //（实测插 512 行要 2.5~4 s——真凶是 ThisPcView 里没有虚拟化的 Repeater，见 FilePane.qml 的
    // model 绑定），所以无论修没修 Repeater，都不该让一次信号塞进上万行。
    // 第一块 512 行用于首帧，之后 2048 行一块：10 万行 ~50 次信号，每次只重排可见区。
    constexpr size_t kFirstChunk = 512;
    constexpr size_t kMaxChunk = 2048;
    size_t offset = 0;
    while (offset < batch.size()) {
        const size_t chunkSize = offset == 0 ? kFirstChunk : kMaxChunk;
        const size_t take = std::min(chunkSize, batch.size() - offset);
        std::vector<Entry> chunk;
        chunk.reserve(take);
        for (size_t index = 0; index < take; ++index) {
            chunk.push_back(std::move(batch[offset + index]));
        }
        offset += take;
        appendEntries(std::move(chunk));
    }

    if (!done) {
        return;
    }

    m_flushTimer.stop();
    if (m_state == state) {
        m_state.reset();
    }

    if (!error.isEmpty()) {
        setFailed(error);
        return;
    }
    setReady();
}

void FsSource::cancelCurrent()
{
    if (m_state) {
        m_state->cancel.store(true, std::memory_order_relaxed);
        m_state.reset();
    }
    m_flushTimer.stop();
}

} // namespace bosun
