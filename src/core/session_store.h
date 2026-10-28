#pragma once

#include <QObject>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

/// 会话持久化：窗口几何、各窗格的标签与历史。
///
/// 路径统一由 AppPaths 决定（<dataDir>/session.json），不写注册表：这样 --data-dir
/// 与开发实例（<dataDir> = ~/.dev/bosun）才能把会话隔离开，也才能整体迁移/备份。
class SessionStore : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit SessionStore(QObject *parent = nullptr);

    Q_INVOKABLE QVariantMap load() const;
    Q_INVOKABLE void save(const QVariantMap &state);
    Q_INVOKABLE QString location() const;
};
