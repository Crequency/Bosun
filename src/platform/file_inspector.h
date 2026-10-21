#pragma once

#include <QObject>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

/// 预览面板的数据来源：文件属性、文本内容、类型判定。
class FileInspector : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit FileInspector(QObject *parent = nullptr);

    Q_INVOKABLE QVariantMap info(const QString &path) const;
    Q_INVOKABLE QString readTextPreview(const QString &path, int maxBytes = 200000) const;
    Q_INVOKABLE bool isImage(const QString &path) const;
    Q_INVOKABLE bool isText(const QString &path) const;
    Q_INVOKABLE QString iconKey(const QString &path) const;
    Q_INVOKABLE bool revealInExplorer(const QString &path) const;
    Q_INVOKABLE void openWithDefault(const QString &path) const;
};
