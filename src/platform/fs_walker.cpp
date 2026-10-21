#include "platform/fs_walker.h"

#include <QDir>

#include <windows.h>

#include <algorithm>
#include <condition_variable>
#include <cstring>
#include <cwchar>
#include <deque>
#include <mutex>
#include <string_view>
#include <thread>
#include <utility>
#include <vector>

namespace bosun::platform {
namespace {

struct Task
{
    quint32 dirId = InvalidDirectoryId;
    QString path;
};

struct WalkState
{
    std::mutex mutex;
    std::condition_variable wake;
    std::deque<Task> queue;
    qint64 pending = 0; ///< 队列里 + 正在扫描的目录数，归零即整棵树跑完
    bool cancelled = false;
    std::atomic<quint64> scanned{0};
    std::atomic<quint64> skippedDirectories{0};
};

void markCancelled(WalkState &state)
{
    {
        std::lock_guard<std::mutex> guard(state.mutex);
        state.cancelled = true;
    }
    state.wake.notify_all();
}

/// 给绝对路径加 \\?\ 前缀：只有走过前缀内核才不做 MAX_PATH 截断。
QString toExtendedPath(const QString &nativePath)
{
    if (nativePath.startsWith(QStringLiteral("\\\\?\\"))) {
        return nativePath;
    }
    if (nativePath.startsWith(QStringLiteral("\\\\"))) {
        return QStringLiteral("\\\\?\\UNC\\") + nativePath.mid(2);
    }
    return QStringLiteral("\\\\?\\") + nativePath;
}

quint64 fileSizeOf(const WIN32_FIND_DATAW &data)
{
    return (quint64(data.nFileSizeHigh) << 32) | quint64(data.nFileSizeLow);
}

void scanDirectory(const Task &task, WalkState &state, WalkVisitor &visitor,
                   const std::atomic_bool *cancel, const std::function<void(quint64)> &progress,
                   quint64 &unflushedScanned, quint64 &unflushedSkipped)
{
    QString pattern = toExtendedPath(task.path);
    if (!pattern.endsWith(QLatin1Char('\\'))) {
        pattern += QLatin1Char('\\');
    }
    pattern += QLatin1Char('*');

    WIN32_FIND_DATAW data{};
    HANDLE handle = FindFirstFileExW(reinterpret_cast<LPCWSTR>(pattern.utf16()), FindExInfoBasic,
                                    &data, FindExSearchNameMatch, nullptr,
                                    FIND_FIRST_EX_LARGE_FETCH);
    if (handle == INVALID_HANDLE_VALUE) {
        ++unflushedSkipped;
        return;
    }

    do {
        const wchar_t *wideName = data.cFileName;
        if (wideName[0] == L'.' && (wideName[1] == 0 || (wideName[1] == L'.' && wideName[2] == 0))) {
            continue;
        }

        const int nameLength = int(std::wcslen(wideName));
        const char16_t *name = reinterpret_cast<const char16_t *>(wideName);
        if (isSkippedSystemEntry(name, nameLength)) {
            continue;
        }

        const bool isDir = (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
        if (isDir) {
            if ((data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
                ++unflushedSkipped;
                continue;
            }

            const quint32 childId = visitor.onDirectory(task.dirId, name, nameLength);
            if (childId != InvalidDirectoryId) {
                QString childPath = task.path;
                if (!childPath.endsWith(QLatin1Char('\\'))) {
                    childPath += QLatin1Char('\\');
                }
                childPath += QString::fromWCharArray(wideName, nameLength);

                {
                    std::lock_guard<std::mutex> guard(state.mutex);
                    state.queue.push_back(Task{childId, std::move(childPath)});
                    ++state.pending;
                }
                state.wake.notify_one();
            }
        } else {
            visitor.onFile(task.dirId, name, nameLength, fileSizeOf(data));
        }

        ++unflushedScanned;
        if (unflushedScanned >= 1024) {
            state.scanned.fetch_add(unflushedScanned);
            unflushedScanned = 0;
            if (progress) {
                progress(state.scanned.load());
            }
            if (cancel != nullptr && cancel->load(std::memory_order_relaxed)) {
                markCancelled(state);
                break;
            }
        }
    } while (FindNextFileW(handle, &data) != 0);

    FindClose(handle);
}

void runWorker(WalkState &state, WalkVisitor &visitor, const std::atomic_bool *cancel,
               const std::function<void(quint64)> &progress)
{
    quint64 unflushedScanned = 0;
    quint64 unflushedSkipped = 0;

    for (;;) {
        Task task;
        {
            std::unique_lock<std::mutex> lock(state.mutex);
            state.wake.wait(lock, [&state] {
                return state.cancelled || !state.queue.empty() || state.pending == 0;
            });
            if (state.cancelled) {
                return;
            }
            if (state.queue.empty()) {
                if (state.pending == 0) {
                    break;
                }
                continue;
            }
            task = std::move(state.queue.front());
            state.queue.pop_front();
        }

        if (cancel != nullptr && cancel->load(std::memory_order_relaxed)) {
            markCancelled(state);
            break;
        }

        scanDirectory(task, state, visitor, cancel, progress, unflushedScanned, unflushedSkipped);

        if (unflushedScanned != 0) {
            state.scanned.fetch_add(unflushedScanned);
            unflushedScanned = 0;
        }

        {
            std::lock_guard<std::mutex> guard(state.mutex);
            --state.pending;
            if (state.pending == 0) {
                state.wake.notify_all();
            }
        }
    }

    if (unflushedSkipped != 0) {
        state.skippedDirectories.fetch_add(unflushedSkipped);
    }
    if (progress) {
        progress(state.scanned.load());
    }
}

} // namespace

bool isSkippedSystemEntry(const char16_t *name, int nameLength)
{
    if (name == nullptr || nameLength <= 0 || nameLength > 32) {
        return false;
    }

    char16_t lower[33] = {};
    for (int i = 0; i < nameLength; ++i) {
        const char16_t unit = name[i];
        lower[i] = (unit >= u'A' && unit <= u'Z') ? char16_t(unit + 32) : unit;
    }

    static constexpr std::u16string_view kSkipped[] = {
        u"system volume information",
        u"$recycle.bin",
        u"config.msi",
        u"$winreagent",
        u"$sysreset",
    };
    const std::u16string_view candidate(lower, size_t(nameLength));
    for (const auto &skipped : kSkipped) {
        if (candidate == skipped) {
            return true;
        }
    }
    return false;
}

WalkResult walkTree(const QString &rootPath, quint32 rootDirId, WalkVisitor &visitor,
                    const std::atomic_bool *cancel,
                    const std::function<void(quint64)> &progress, unsigned threadCount)
{
    WalkResult result;
    if (rootPath.isEmpty()) {
        return result;
    }

    unsigned threads = threadCount;
    if (threads == 0) {
        threads = std::clamp(std::thread::hardware_concurrency(), 2u, 16u);
    }
    result.threads = threads;

    WalkState state;
    state.queue.push_back(Task{rootDirId, QDir::toNativeSeparators(rootPath)});
    state.pending = 1;

    if (cancel != nullptr && cancel->load(std::memory_order_relaxed)) {
        result.cancelled = true;
        return result;
    }

    std::vector<std::thread> workers;
    workers.reserve(threads);
    for (unsigned index = 0; index < threads; ++index) {
        workers.emplace_back([&state, &visitor, cancel, &progress] {
            runWorker(state, visitor, cancel, progress);
        });
    }
    for (std::thread &worker : workers) {
        worker.join();
    }

    result.scanned = state.scanned.load();
    result.skippedDirectories = state.skippedDirectories.load();
    result.cancelled = state.cancelled;
    result.completed = !state.cancelled;
    return result;
}

QStringList listFixedRoots()
{
    QStringList roots;
    const DWORD mask = GetLogicalDrives();
    for (int index = 0; index < 26; ++index) {
        if ((mask & (1u << index)) == 0) {
            continue;
        }
        const wchar_t letter = wchar_t(L'A' + index);
        const wchar_t root[4] = {letter, L':', L'\\', L'\0'};
        if (GetDriveTypeW(root) != DRIVE_FIXED) {
            continue;
        }
        roots.append(QString::fromWCharArray(root));
    }
    return roots;
}

} // namespace bosun::platform
