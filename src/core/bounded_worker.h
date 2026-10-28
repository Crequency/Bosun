#pragma once

#include <QString>

#include <atomic>
#include <chrono>
#include <functional>
#include <memory>
#include <mutex>
#include <thread>
#include <vector>

namespace bosun
{

/// 有进入册的「有界阻塞调用」执行器。
///
/// 为什么需要它：卷信息 / 网络枚举这类 Win32 调用在 SMB 超时、NAS 休眠时可能阻塞十几秒，
/// 以前用 std::thread + detach 处理超时，线程会在 Qt/CRT 析构期间还活着 —— 退出瞬间可能
/// 访问已销毁的对象。这里改成**所有线程都被登记**：
///  - start() 起一个 std::thread 并保存它的句柄；
///  - 超时只调用 CancelSynchronousIo（打断它正卡着的同步 I/O），不 detach；
///  - shutdown() 置原子标志 → 取消 → join；预算内没结束的线程用 TerminateThread 兜底
///    （只在退出/换源这种最后关头用，保证「退出过程中没有线程在跑」）。
///
/// 任务函数必须遵守：开始干活前看 shutdownRequested()；只做阻塞的 Win32 调用和普通数据
/// 计算，不碰 QML / 界面对象。QSettings 这类 Qt 调用请在任务里用局部对象（每次短临界区）。
class BoundedWorker
{
public:
    using Task = std::function<void()>;

    /// 关停预算：正常网络抖动下 join 是毫秒级；这个上限只用于「最后兜底」。
    static constexpr int kShutdownBudgetMs = 1500;

    BoundedWorker();
    ~BoundedWorker();

    BoundedWorker(const BoundedWorker &) = delete;
    BoundedWorker &operator=(const BoundedWorker &) = delete;

    /// 启动一个任务。shutdown 之后再调用会被忽略。
    void start(Task task);

    /// 等待所有未完成任务，最多 timeoutMs；返回是否全部完成。
    /// 超时的任务会被 CancelSynchronousIo 打断，但继续留在登记表里，等 shutdown() join。
    bool waitAll(int timeoutMs);

    /// 取消所有未完成任务正在进行的同步 I/O（不 join）。
    void cancelAll();

    /// 关停：置标志 → 取消 → 在 budgetMs 内 join，仍未结束的用 TerminateThread 兜底。
    void shutdown(int budgetMs = kShutdownBudgetMs);

    bool shutdownRequested() const { return m_shutdown.load(); }

    /// 当前还没结束的任务数（调试/断言用）。
    int activeCount() const;

private:
    struct Entry
    {
        std::thread thread;
        /// 取消用的线程句柄（线程启动后 DuplicateHandle 自己得到的）。
        /// 用独立的 mutex 保护：线程设置它和主线程取消之间存在竞争。
        void *native = nullptr;
        std::mutex nativeMutex;
        std::atomic<bool> done{false};
    };

    static void cancelThread(Entry &entry);
    void joinFinishedLocked(std::vector<std::unique_ptr<Entry>> &entries);

    mutable std::mutex m_mutex;
    std::vector<std::unique_ptr<Entry>> m_entries;
    std::atomic<bool> m_shutdown{false};
};

} // namespace bosun
