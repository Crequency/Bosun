#pragma once

#include <QObject>
#include <QStringList>
#include <QtQml/qqmlregistration.h>

/// 文件操作入口（供 QML 调用）。耗时操作放到线程池，结果通过信号回主线程。
class FileOperations : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit FileOperations(QObject *parent = nullptr);

    Q_INVOKABLE void copyTo(const QStringList &sources, const QString &targetDir);
    Q_INVOKABLE void moveTo(const QStringList &sources, const QString &targetDir);
    Q_INVOKABLE void trash(const QStringList &paths);
    Q_INVOKABLE void removePermanently(const QStringList &paths);
    Q_INVOKABLE bool rename(const QString &path, const QString &newName);
    Q_INVOKABLE bool createFolder(const QString &parentDir, const QString &name);
    Q_INVOKABLE bool createTextFile(const QString &parentDir, const QString &name);
    Q_INVOKABLE QString uniqueTargetPath(const QString &directory, const QString &fileName);

signals:
    void operationFinished(const QString &summary, bool ok);
    void errorOccurred(const QString &message);

private:
    void runTransfer(const QStringList &sources, const QString &targetDir, bool move, const QString &summary);
};
