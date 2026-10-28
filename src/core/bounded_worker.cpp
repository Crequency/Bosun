#include "core/bounded_worker.h"

#include <windows.h>

#include <algorithm>
#include <utility>

namespace bosun
{
namespace
{

void sleepSmall()
{
    std::this_thread::sleep_for(std::chrono::milliseconds(2));
}

std::chrono::steady_clock::time_point deadlineAfter(int milliseconds)
{
    return std::chrono::steady_clock::now() + std::chrono::milliseconds(milliseconds);
}

} // namespace

BoundedWorker::BoundedWorker() = default;

BoundedWorker::~BoundedWorker()
{
    shutdown();
}

void BoundedWorker::start(Task task)
{
    std::lock_guard<std::mutex> lock(m_mutex);
    // 回收已经结束的线程，避免长时间运行后线程对象越堆越多。
    joinFinishedLocked(m_entries);

    if (m_shutdown.load()) {
        return;
    }

    auto entry = std::make_unique<Entry>();
    Entry *raw = entry.get();
    raw->thread = std::thread([this, raw, task = std::move(task)]() {
        // 在线程内部给自己复制一个句柄：MinGW 的 std::thread::native_handle() 类型
        // 不是 HANDLE（是 uintptr_t），而且这样拿到的句柄权限也明确（THREAD_TERMINATE）。
        HANDLE self = nullptr;
        DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &self,
                        THREAD_TERMINATE | THREAD_QUERY_INFORMATION, FALSE, 0);
        {
            std::lock_guard<std::mutex> nativeLock(raw->nativeMutex);
            raw->native = self;
        }
        if (!m_shutdown.load()) {
            task();
        }
        raw->done.store(true);
    });

    m_entries.push_back(std::move(entry));
}

void BoundedWorker::cancelThread(Entry &entry)
{
    std::lock_guard<std::mutex> nativeLock(entry.nativeMutex);
    if (entry.native != nullptr && !entry.done.load()) {
        // 打断该线程正卡着的同步 I/O（SMB/网络枚举）；没有正在进行的 I/O 时返回 FALSE，可忽略。
        CancelSynchronousIo(static_cast<HANDLE>(entry.native));
    }
}

bool BoundedWorker::waitAll(int timeoutMs)
{
    const auto deadline = deadlineAfter(timeoutMs);
    bool allDone = true;

    std::lock_guard<std::mutex> lock(m_mutex);
    for (auto &pointer : m_entries) {
        Entry &entry = *pointer;
        while (!entry.done.load()) {
            if (std::chrono::steady_clock::now() >= deadline) {
                cancelThread(entry);
                const auto grace = deadlineAfter(200);
                while (!entry.done.load() && std::chrono::steady_clock::now() < grace) {
                    sleepSmall();
                }
                if (!entry.done.load()) {
                    allDone = false; // 仍在跑：留在登记表里，shutdown() 时 join
                }
                break;
            }
            sleepSmall();
        }
    }
    return allDone;
}

void BoundedWorker::cancelAll()
{
    std::lock_guard<std::mutex> lock(m_mutex);
    for (auto &pointer : m_entries) {
        cancelThread(*pointer);
    }
}

int BoundedWorker::activeCount() const
{
    std::lock_guard<std::mutex> lock(m_mutex);
    int count = 0;
    for (const auto &pointer : m_entries) {
        if (!pointer->done.load()) {
            ++count;
        }
    }
    return count;
}

void BoundedWorker::joinFinishedLocked(std::vector<std::unique_ptr<Entry>> &entries)
{
    for (auto it = entries.begin(); it != entries.end();) {
        Entry &entry = **it;
        if (!entry.done.load()) {
            ++it;
            continue;
        }
        if (entry.thread.joinable()) {
            entry.thread.join();
        }
        {
            std::lock_guard<std::mutex> nativeLock(entry.nativeMutex);
            if (entry.native != nullptr) {
                CloseHandle(static_cast<HANDLE>(entry.native));
                entry.native = nullptr;
            }
        }
        it = entries.erase(it);
    }
}

void BoundedWorker::shutdown(int budgetMs)
{
    m_shutdown.store(true);
    cancelAll();

    const auto deadline = deadlineAfter(budgetMs);
    std::lock_guard<std::mutex> lock(m_mutex);
    for (auto &pointer : m_entries) {
        Entry &entry = *pointer;
        while (!entry.done.load() && std::chrono::steady_clock::now() < deadline) {
            sleepSmall();
        }
        if (!entry.done.load()) {
            // 最后兜底：线程卡在不可取消的内核调用里。只在退出/换源时发生；
            // 用 TerminateThread 保证 join 一定返回，杜绝退出期还有线程在跑。
            std::lock_guard<std::mutex> nativeLock(entry.nativeMutex);
            if (entry.native != nullptr) {
                TerminateThread(static_cast<HANDLE>(entry.native), 0);
            }
        }
        if (entry.thread.joinable()) {
            entry.thread.join();
        }
        {
            std::lock_guard<std::mutex> nativeLock(entry.nativeMutex);
            if (entry.native != nullptr) {
                CloseHandle(static_cast<HANDLE>(entry.native));
                entry.native = nullptr;
            }
        }
    }
    m_entries.clear();
}

} // namespace bosun
