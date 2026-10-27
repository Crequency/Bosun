#pragma once

#include <QString>
#include <QVector>

#include <memory>

namespace bosun::platform {

/// 通过 Everything 的 WM_COPYDATA IPC 做全盘搜索，不依赖 Everything 的 DLL。
///
/// 为什么走 IPC 而不是链接 Everything32/64.dll：SDK 的 DLL 需要随程序分发第三方二进制、
/// 还要处理位数与安装路径；而 Everything 已经在后台维护好整盘索引（本机 730 万条），
/// 只要用户开着它，我们用一个窗口消息就能问到答案，不必再花几分钟自己扫 USN/目录树。
/// 拿不到（没装、没运行、版本太旧）时 probe() 直接失败，调用方静默回退本地索引。
///
/// 线程模型是这里最容易被想错的地方：Everything **不是**在 SendMessage 返回前把结果塞回来，
/// 而是把结果 PostMessage 到查询里指定的 reply_hwnd（实测如此，只等 SendMessage 返回值什么
/// 也拿不到）。所以要收结果就必须泵消息，而泵消息不能发生在 GUI 线程的 QML 调用栈上——
/// 那会重入 Qt 的事件循环。于是这里自带一个 IPC 线程：它创建隐藏的回复窗口、泵自己的消息
/// 队列；GUI 线程只在条件变量上等结果（IPC 线程 800 ms 收尾，调用方 1.2 s 放弃）。
///
/// 约束：
///   - query() 是同步的，最长阻塞调用线程约 1.2 s。只在用户真的要看结果时调用
///     （搜索框键入去抖之后），不要放进绘制/绑定求值里。
///   - 探测结果缓存：Everything 卡死一次就不再重试，否则每次建索引都要在界面上卡一两秒。
///   - 命中项的 size 只有 QUERY2 协议（Everything 1.4.1 起）才有。更老的版本回落到
///     QUERYW 协议：路径照样拿得到，大小没有，用 sizeKnown=false 让展示层写「—」，
///     和本地 USN 路线的表现一致。
class EverythingIndex
{
public:
    /// 一条命中。path 是完整路径；目录的 size 恒为 0。
    struct Hit
    {
        QString path;
        QString name;
        bool isDir = false;
        quint64 size = 0;
        bool sizeKnown = false;
    };

    EverythingIndex();
    ~EverythingIndex();

    EverythingIndex(const EverythingIndex &) = delete;
    EverythingIndex &operator=(const EverythingIndex &) = delete;

    /// 探测本机 Everything：找 IPC 窗口、读版本、跑一次空查询拿总条目数。结论会缓存。
    bool probe();
    bool available() const;

    QString version() const;      ///< "1.4.1.1032"，不可用时为空
    QString backendText() const;  ///< "Everything 1.4.1.1032 IPC"，不可用时为空
    quint64 totalItems() const;   ///< Everything 索引的总条目数；未知为 0

    /// 同步查询，最多 limit 条。返回 false 时 error 带中文原因（调用方据此决定是否回退）。
    bool query(const QString &text, int limit, QVector<Hit> *hits, QString *error);

    /// 运行期出错（超时 / 被拒绝）后由调用方宣告作废：之后 probe() 一律返回 false，
    /// IPC 线程收工。不提供「恢复」——Everything 重启后用户重开搜索框自然重新探测，
    /// 而在同一次会话里反复重试一个卡死的后台进程只会让界面持续卡顿。
    void disable();

private:
    struct Impl;
    std::unique_ptr<Impl> m_impl;
};

} // namespace bosun::platform