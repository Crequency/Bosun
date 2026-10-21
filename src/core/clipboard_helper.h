#pragma once

#include <QObject>
#include <QStringList>
#include <QtQml/qqmlregistration.h>

/// 系统剪贴板上的文件列表（CF_HDROP）+ 剪切/复制意图。
class ClipboardHelper : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit ClipboardHelper(QObject *parent = nullptr);

    Q_INVOKABLE void setFiles(const QStringList &paths, bool cut);
    Q_INVOKABLE QStringList files() const;
    Q_INVOKABLE bool isCut() const;
    Q_INVOKABLE void clear();

private:
    mutable bool m_cut = false;
    mutable QStringList m_ownFiles;
};
