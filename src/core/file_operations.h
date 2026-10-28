#pragma once

#include <QObject>
#include <QStringList>
#include <QtQml/qqmlregistration.h>

/// 文件操作入口（供 QML 调用）。耗时操作放到线程池，结果通过信号回主线程。
///
/// 删除有两条语义，混起来就会出事故，所以在这里用两个方法把它们钉死：
///
/// - trash()：**可撤销**，走回收站。实现用 SHFileOperationW + FOF_ALLOWUNDO，
///   由 Shell 决定这个卷怎么回收（容量不足时 Shell 自己会改成就地删除，这是它的取舍，
///   我们照办）。不加确认：Explorer 的 Delete 同样不确认，退路本来就在回收站里。
///
/// - removePermanently()：**不可撤销**，调用方必须先拿到用户确认（QML 侧自绘对话框）。
///   实现刻意**不用 SHFileOperationW**：关掉系统确认框只能靠 FOF_NOCONFIRMATION，
///   而关掉之后每个条目的失败原因就只剩一个批级返回码，汇总不出"是占用还是拒绝访问"；
///   也**不用 IFileOperation**：它要求 STA 线程与消息泵，而本类跑在 QThreadPool 的
///   一次性任务里，为一次删除单开 STA 线程 + 消息泵，复杂度和跨线程信号成本都高于收益。
///   于是这里直接走 Win32 原语（DeleteFileW / RemoveDirectoryW 递归），逐项取
///   GetLastError，最后汇总成人话——全程不碰 Shell UI，绝不会冒出系统确认框，
///   这是"必须先经过我们自己的对话框"的前提。
///   递归遇到重解析点（符号链接/junction）只删链接本身，不跟进去删目标内容；
///   只读/系统属性会先摘掉再删（用户已经确认"永久删除"，再问一次没有意义）。
class FileOperations : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit FileOperations(QObject *parent = nullptr);

    Q_INVOKABLE void copyTo(const QStringList &sources, const QString &targetDir);
    Q_INVOKABLE void moveTo(const QStringList &sources, const QString &targetDir);
    /// 移到回收站（可撤销）。逐项结果按"文件是否还在"反推，汇总进 operationFinished。
    Q_INVOKABLE void trash(const QStringList &paths);
    /// 永久删除（不可撤销）。调用方必须先确认；失败项与原因逐项汇总。
    Q_INVOKABLE void removePermanently(const QStringList &paths);
    Q_INVOKABLE bool rename(const QString &path, const QString &newName);
    Q_INVOKABLE bool createFolder(const QString &parentDir, const QString &name);
    Q_INVOKABLE bool createTextFile(const QString &parentDir, const QString &name);
    Q_INVOKABLE QString uniqueTargetPath(const QString &directory, const QString &fileName);

signals:
    /// summary 是给人看的一句话；ok=false 时 summary 里已含失败项与原因。
    void operationFinished(const QString &summary, bool ok);
    void errorOccurred(const QString &message);

private:
    void runTransfer(const QStringList &sources, const QString &targetDir, bool move, const QString &summary);
};
