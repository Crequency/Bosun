#pragma once

#include "core/entry_source.h"

#include <QTimer>

#include <memory>
#include <vector>

namespace bosun {

/// 文件系统位置（fs:）的条目源。
///
/// 枚举在 QThreadPool 的工作线程里做（FindFirstFileExW + FIND_FIRST_EX_LARGE_FETCH），
/// 结果先落进一个加锁缓冲，再由 30 ms 的定时器在主线程分批搬进 entries()：
/// 10 万项的目录既不会一次性卡住 UI 线程，也不会每项发一次信号。
///
/// 隐藏项过滤放在这里而不是模型里：它属于枚举策略，重载时必须和工作线程一起带上。
class FsSource : public EntrySource
{
    Q_OBJECT

public:
    explicit FsSource(QObject *parent = nullptr);
    ~FsSource() override;

    void open(const Location &location) override;
    void reload() override;
    void cancel() override;

private:
    struct LoadState;

    void startLoad();
    void flushPending();
    void cancelCurrent();
    void onShowHiddenChanged() override;

    std::shared_ptr<LoadState> m_state;
    QTimer m_flushTimer;
    /// 累积中的条目。里程碑到达时才整体交给模型（见 flushPending 里关于 O(N²) 的说明）。
    std::vector<Entry> m_pending;
    int m_promoteAt = 2048;
};

} // namespace bosun
