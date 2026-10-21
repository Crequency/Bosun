#pragma once

#include <QObject>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

/// 会话持久化：窗口几何、各窗格的标签与历史。
/// 存放在应用自己的配置目录（AppConfigLocation），不写注册表。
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
