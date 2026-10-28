#include "core/session_store.h"

#include "core/app_paths.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>

namespace {

QString sessionFilePath()
{
    return bosun::AppPaths::sessionFile();
}

} // namespace

SessionStore::SessionStore(QObject *parent)
    : QObject(parent)
{
}

QString SessionStore::location() const
{
    return sessionFilePath();
}

QVariantMap SessionStore::load() const
{
    QFile file(sessionFilePath());
    if (!file.open(QIODevice::ReadOnly)) {
        return {};
    }

    const QJsonDocument document = QJsonDocument::fromJson(file.readAll());
    if (!document.isObject()) {
        return {};
    }
    return document.object().toVariantMap();
}

void SessionStore::save(const QVariantMap &state)
{
    QDir().mkpath(QFileInfo(sessionFilePath()).absolutePath());

    QFile file(sessionFilePath());
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        qWarning().noquote() << "[Bosun] session save failed:" << sessionFilePath();
        return;
    }

    const QJsonDocument document(QJsonObject::fromVariantMap(state));
    file.write(document.toJson(QJsonDocument::Indented));
}
