#pragma once

#include <QString>
#include <QVector>

#include <memory>

namespace bosun::platform {

/// Everything 的 WM_COPYDATA IPC 客户端（不链接 Everything 的 DLL）。
///
/// 为什么走 IPC：SDK 的 DLL 要随程序分发第三方二进制、还要处理位数与安装路径；而 Everything
/// 已经在后台维护好整盘索引（本机 730 万条），一个窗口消息就能问到答案。这里只依赖它稳定的
/// 窗口消息协议，所以没有第三方库、也没有 CRT/位数冲突。
///
/// 线程模型是这里最容易想错的地方：Everything **不是**在 SendMessage 返回前把结果塞回来，
/// 而是把结果 PostMessage 到查询里指定的 reply_hwnd（实测如此，只等 SendMessage 的返回值
/// 什么也拿不到）。所以要收结果就必须泵消息，而泵消息不能发生在 GUI 线程的 QML 调用栈上——
/// 那会重入 Qt 的事件循环。于是这里自带一个 IPC 线程：它创建隐藏的回复窗口、按请求执行
/// 探测或查询、泵自己的消息队列；GUI 线程只在条件变量上等结果。
///
/// 约束：
///   - query()/probe() 都是同步的：查询最长阻塞约 1.2 s，探测最长约 2 s，且探测有 5 s 冷却。
///   - 探测结论缓存：连上之后不再重复探测（掉线靠查询失败 + invalidate() 发现）；探测失败后
///     5 s 内不再重试，否则每次按键都会在界面上白等一轮。
///   - 命中项的 size 只有 QUERY2 协议（Everything 1.4.1 起）才有。更老的版本回落到 QUERYW：
///     路径照样拿得到、大小没有，用 sizeKnown=false 让展示层写「—」。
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

    /// 探测本机 Everything：找 IPC 窗口、读版本、跑一次空查询拿总条目数。
    /// 结论会缓存（成功一直有效，失败有 5 s 冷却）。
    bool probe();

    /// 运行期查询失败时由调用方宣告「当前的可用性结论不算数了」：清掉可用标记并进入冷却，
    /// 下一次 probe()（5 s 后）会重新找窗口——Everything 重启后搜索能自己恢复，
    /// 而不是必须重启 Bosun。
    void invalidate();

    bool available() const;
    QString version() const;      ///< "1.4.1.1032"，不可用时为空
    QString backendText() const;  ///< "Everything 1.4.1.1032 IPC"，不可用时为空
    quint64 totalItems() const;   ///< Everything 索引的总条目数；未知为 0

    /// 同步查询，最多 limit 条。text 原样交给 Everything（不转义、不加引号）。
    /// 返回 false 时 error 带中文原因（调用方据此显示可用性提示）。
    bool query(const QString &text, int limit, QVector<Hit> *hits, QString *error);

private:
    struct Impl;
    std::unique_ptr<Impl> m_impl;
};

} // namespace bosun::platform
