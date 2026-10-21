#pragma once

#include <QString>
#include <QStringList>

#include <atomic>
#include <functional>

namespace bosun::platform {

/// 目录 id 的无效值。0 是合法 id（根源目录），所以不能用 0 表示失败。
inline constexpr quint32 InvalidDirectoryId = 0xFFFFFFFFu;

/// 建立全盘索引时一律跳过的系统目录名（不区分大小写）。
///
/// System Volume Information 对普通令牌永远拒绝访问；$Recycle.Bin / Config.Msi / $WinREAgent
/// 里只有系统自己的垃圾。索引它们只会白白吃掉条目预算和遍历时间，搜索结果也不会有人要。
bool isSkippedSystemEntry(const char16_t *name, int nameLength);

/// 目录树遍历回调。目录 id 由上层分配，walker 只负责把「父目录 id + 名字 + 大小」交出去，
/// 这样 platform 层不需要认识索引的存储结构。
///
/// 回调会从多个工作线程并发进入，实现必须自己保证线程安全；name 指向工作线程里
/// WIN32_FIND_DATAW 的缓冲区，只在本次调用期间有效。
class WalkVisitor
{
public:
    virtual ~WalkVisitor() = default;

    /// 返回新目录的 id（实现同时负责把它登记进索引）。返回 InvalidDirectoryId 表示不下潜。
    virtual quint32 onDirectory(quint32 parentDirId, const char16_t *name, int nameLength) = 0;
    virtual void onFile(quint32 parentDirId, const char16_t *name, int nameLength, quint64 size) = 0;
};

struct WalkResult
{
    bool completed = false;         ///< 任务队列跑空（不是被取消）
    bool cancelled = false;
    quint64 scanned = 0;            ///< 交给 visitor 的条目数
    quint64 skippedDirectories = 0; ///< reparse point 或拒绝访问
    quint32 threads = 0;
};

/// 多线程遍历 rootPath 下的整棵树（FindFirstFileExW + FIND_FIRST_EX_LARGE_FETCH）。
///
/// 三条硬约束：跳过 reparse point（否则 junction 指回祖先会变成死循环）；
/// 跳过 isSkippedSystemEntry 命中的目录；单个目录拒绝访问不影响其它分支。
/// 目录名一律用 \\?\ 前缀交给内核，长路径（> MAX_PATH）也能走通。
/// threadCount=0 时按 hardware_concurrency 收敛到 [2, 16]：再多也压不出更多 IO 并行度，
/// 反而让内核每目录的查找锁争抢变严重。
WalkResult walkTree(const QString &rootPath, quint32 rootDirId, WalkVisitor &visitor,
                    const std::atomic_bool *cancel,
                    const std::function<void(quint64)> &progress = {}, unsigned threadCount = 0);

/// 本机固定卷根（C:\ ...）。build() 不带 roots 时的默认索引范围——网络盘和可移动盘
/// 可能是慢速/掉线的，不能默认全盘扫。
QStringList listFixedRoots();

} // namespace bosun::platform
