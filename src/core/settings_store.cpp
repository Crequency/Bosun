#include "core/settings_store.h"

#include "core/app_paths.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QSaveFile>
#include <QQmlEngine>

#include <algorithm>

namespace bosun {

const QVector<SettingsStore::Definition> &SettingsStore::definitions()
{
    // 顺序 = settings.json 的书写顺序（QJsonObject 内部会按 key 排序，这里只管语义分组）。
    static const QVector<Definition> table = {
        {QStringLiteral("appearance.mica"), true},
        {QStringLiteral("appearance.wallpaperTint"), true},
        {QStringLiteral("view.mode"), QStringLiteral("details")},
        {QStringLiteral("view.zoomLevel"), -1},
        {QStringLiteral("view.rememberZoomPerFolder"), true},
        {QStringLiteral("view.showHidden"), false},
        {QStringLiteral("view.foldersFirst"), true},
        {QStringLiteral("scroll.smooth"), true},
        {QStringLiteral("scroll.wheelStep"), 0.7},
        {QStringLiteral("scroll.adaptive"), true},
        {QStringLiteral("scroll.speedLow"), 0.5},
        {QStringLiteral("scroll.speedHigh"), 2.5},
        {QStringLiteral("scroll.durationSlow"), 200},
        {QStringLiteral("scroll.durationFast"), 90},
        {QStringLiteral("scroll.idleOpacity"), 0.35},
        {QStringLiteral("scroll.fadeDelay"), 1200},
        {QStringLiteral("sidebar.width"), 280},
        {QStringLiteral("preview.videoFrames"), true},
        // 预览后端：默认 web（WebView2 渲染面）；native（内置 QML 工具栈）是回退路径，
        // 页面/资源异常（backendState 以 failed: 开头）时自动切过去。
        {QStringLiteral("preview.backend"), QStringLiteral("web")},
        {QStringLiteral("files.confirmTrash"), false},
        {QStringLiteral("files.permanentDeleteConfirm"), true},
        {QStringLiteral("search.resultLimit"), 300},
        {QStringLiteral("advanced.logRetentionDays"), 7},
        {QStringLiteral("advanced.crashHelper"), true},
    };
    return table;
}

const SettingsStore::Definition *SettingsStore::definitionFor(const QString &key)
{
    for (const Definition &definition : definitions()) {
        if (definition.key == key) {
            return &definition;
        }
    }
    return nullptr;
}

SettingsStore::SettingsStore(QObject *parent)
    : QObject(parent)
{
    load();
}

SettingsStore::SettingsStore(const QString &configFile, QObject *parent)
    : QObject(parent)
{
    m_configFile = configFile;
    load();
}

SettingsStore &SettingsStore::instance()
{
    // 进程级单例：main.cpp（日志保留天数 / 看门狗）与 QML 设置窗口必须是同一份状态。
    static SettingsStore *store = new SettingsStore();
    return *store;
}

SettingsStore *SettingsStore::create(QQmlEngine *engine, QJSEngine *scriptEngine)
{
    Q_UNUSED(engine)
    Q_UNUSED(scriptEngine)
    SettingsStore *store = &instance();
    // 单例的生命周期由进程持有，QML 引擎不能删它。
    QQmlEngine::setObjectOwnership(store, QQmlEngine::CppOwnership);
    return store;
}

QVariant SettingsStore::normalize(const QString &key, const QVariant &raw)
{
    const Definition *definition = definitionFor(key);
    if (definition == nullptr) {
        return raw;
    }

    const QVariant &fallback = definition->defaultValue;
    QVariant result;
    switch (fallback.typeId()) {
    case QMetaType::Bool:
        result = raw.toBool();
        break;
    case QMetaType::Int:
        result = raw.toInt();
        break;
    case QMetaType::Double:
        result = raw.toDouble();
        break;
    case QMetaType::QString:
        result = raw.toString().trimmed();
        break;
    default:
        return fallback;
    }
    if (!result.isValid()) {
        return fallback;
    }

    // 逐项夹紧：手改文件或设置窗口传错范围都不该把运行期搞坏（例如结果为 0 的动画时长）。
    if (key == QLatin1String("view.mode")) {
        const QString mode = result.toString();
        if (mode != QLatin1String("details") && mode != QLatin1String("icons")) {
            return fallback;
        }
    } else if (key == QLatin1String("view.zoomLevel")) {
        result = std::clamp(result.toInt(), -2, 5);
    } else if (key == QLatin1String("scroll.wheelStep")) {
        result = std::clamp(result.toDouble(), 0.1, 5.0);
    } else if (key == QLatin1String("scroll.speedLow")) {
        result = std::clamp(result.toDouble(), 0.05, 10.0);
    } else if (key == QLatin1String("scroll.speedHigh")) {
        result = std::clamp(result.toDouble(), 0.1, 20.0);
    } else if (key == QLatin1String("scroll.durationSlow")
               || key == QLatin1String("scroll.durationFast")) {
        result = std::clamp(result.toInt(), 0, 2000);
    } else if (key == QLatin1String("scroll.idleOpacity")) {
        result = std::clamp(result.toDouble(), 0.0, 1.0);
    } else if (key == QLatin1String("scroll.fadeDelay")) {
        result = std::clamp(result.toInt(), 0, 10000);
    } else if (key == QLatin1String("sidebar.width")) {
        result = std::clamp(result.toInt(), 160, 800);
    } else if (key == QLatin1String("preview.backend")) {
        const QString backend = result.toString();
        if (backend != QLatin1String("web") && backend != QLatin1String("native")) {
            return fallback;
        }
    } else if (key == QLatin1String("search.resultLimit")) {
        result = std::clamp(result.toInt(), 1, 10000);
    } else if (key == QLatin1String("advanced.logRetentionDays")) {
        result = std::clamp(result.toInt(), 0, 365);
    }
    return result;
}

QVariant SettingsStore::value(const QString &key) const
{
    const Definition *definition = definitionFor(key);
    if (definition == nullptr) {
        return {};
    }
    return m_values.value(key, definition->defaultValue);
}

bool SettingsStore::store(const QString &key, const QVariant &raw)
{
    const Definition *definition = definitionFor(key);
    if (definition == nullptr) {
        return false;
    }
    const QVariant normalized = normalize(key, raw);
    if (normalized == m_values.value(key, definition->defaultValue)) {
        return false;
    }
    m_values.insert(key, normalized);
    return true;
}

void SettingsStore::emitItemChanged(const QString &key)
{
    if (key == QLatin1String("appearance.mica")) {
        emit micaChanged();
    } else if (key == QLatin1String("appearance.wallpaperTint")) {
        emit wallpaperTintChanged();
    } else if (key == QLatin1String("view.mode")) {
        emit viewModeChanged();
    } else if (key == QLatin1String("view.zoomLevel")) {
        emit zoomLevelChanged();
    } else if (key == QLatin1String("view.rememberZoomPerFolder")) {
        emit rememberZoomPerFolderChanged();
    } else if (key == QLatin1String("view.showHidden")) {
        emit showHiddenChanged();
    } else if (key == QLatin1String("view.foldersFirst")) {
        emit foldersFirstChanged();
    } else if (key == QLatin1String("scroll.smooth")) {
        emit smoothScrollChanged();
    } else if (key == QLatin1String("scroll.wheelStep")) {
        emit wheelStepChanged();
    } else if (key == QLatin1String("scroll.adaptive")) {
        emit adaptiveScrollChanged();
    } else if (key == QLatin1String("scroll.speedLow")) {
        emit speedLowChanged();
    } else if (key == QLatin1String("scroll.speedHigh")) {
        emit speedHighChanged();
    } else if (key == QLatin1String("scroll.durationSlow")) {
        emit durationSlowChanged();
    } else if (key == QLatin1String("scroll.durationFast")) {
        emit durationFastChanged();
    } else if (key == QLatin1String("scroll.idleOpacity")) {
        emit idleOpacityChanged();
    } else if (key == QLatin1String("scroll.fadeDelay")) {
        emit fadeDelayChanged();
    } else if (key == QLatin1String("sidebar.width")) {
        emit sidebarWidthChanged();
    } else if (key == QLatin1String("preview.videoFrames")) {
        emit videoFramesChanged();
    } else if (key == QLatin1String("preview.backend")) {
        emit previewBackendChanged();
    } else if (key == QLatin1String("files.confirmTrash")) {
        emit confirmTrashChanged();
    } else if (key == QLatin1String("files.permanentDeleteConfirm")) {
        emit permanentDeleteConfirmChanged();
    } else if (key == QLatin1String("search.resultLimit")) {
        emit searchResultLimitChanged();
    } else if (key == QLatin1String("advanced.logRetentionDays")) {
        emit logRetentionDaysChanged();
    } else if (key == QLatin1String("advanced.crashHelper")) {
        emit crashHelperChanged();
    } else {
        return;
    }
    emit changed(key);
}

// ---- 取值 ----

bool SettingsStore::mica() const
{
    return value(QStringLiteral("appearance.mica")).toBool();
}

bool SettingsStore::wallpaperTint() const
{
    return value(QStringLiteral("appearance.wallpaperTint")).toBool();
}

QString SettingsStore::viewMode() const
{
    return value(QStringLiteral("view.mode")).toString();
}

int SettingsStore::zoomLevel() const
{
    return value(QStringLiteral("view.zoomLevel")).toInt();
}

bool SettingsStore::rememberZoomPerFolder() const
{
    return value(QStringLiteral("view.rememberZoomPerFolder")).toBool();
}

bool SettingsStore::showHidden() const
{
    return value(QStringLiteral("view.showHidden")).toBool();
}

bool SettingsStore::foldersFirst() const
{
    return value(QStringLiteral("view.foldersFirst")).toBool();
}

bool SettingsStore::smoothScroll() const
{
    return value(QStringLiteral("scroll.smooth")).toBool();
}

double SettingsStore::wheelStep() const
{
    return value(QStringLiteral("scroll.wheelStep")).toDouble();
}

bool SettingsStore::adaptiveScroll() const
{
    return value(QStringLiteral("scroll.adaptive")).toBool();
}

double SettingsStore::speedLow() const
{
    return value(QStringLiteral("scroll.speedLow")).toDouble();
}

double SettingsStore::speedHigh() const
{
    return value(QStringLiteral("scroll.speedHigh")).toDouble();
}

int SettingsStore::durationSlow() const
{
    return value(QStringLiteral("scroll.durationSlow")).toInt();
}

int SettingsStore::durationFast() const
{
    return value(QStringLiteral("scroll.durationFast")).toInt();
}

double SettingsStore::idleOpacity() const
{
    return value(QStringLiteral("scroll.idleOpacity")).toDouble();
}

int SettingsStore::fadeDelay() const
{
    return value(QStringLiteral("scroll.fadeDelay")).toInt();
}

int SettingsStore::sidebarWidth() const
{
    return value(QStringLiteral("sidebar.width")).toInt();
}

bool SettingsStore::videoFrames() const
{
    return value(QStringLiteral("preview.videoFrames")).toBool();
}

QString SettingsStore::previewBackend() const
{
    return value(QStringLiteral("preview.backend")).toString();
}

bool SettingsStore::confirmTrash() const
{
    return value(QStringLiteral("files.confirmTrash")).toBool();
}

bool SettingsStore::permanentDeleteConfirm() const
{
    return value(QStringLiteral("files.permanentDeleteConfirm")).toBool();
}

int SettingsStore::searchResultLimit() const
{
    return value(QStringLiteral("search.resultLimit")).toInt();
}

int SettingsStore::logRetentionDays() const
{
    return value(QStringLiteral("advanced.logRetentionDays")).toInt();
}

bool SettingsStore::crashHelper() const
{
    return value(QStringLiteral("advanced.crashHelper")).toBool();
}

QString SettingsStore::dataDir() const
{
    return AppPaths::dataDir();
}

bool SettingsStore::devInstance() const
{
    return AppPaths::isDevInstance();
}

QString SettingsStore::appVersion() const
{
    return QCoreApplication::applicationVersion();
}

QString SettingsStore::configFile() const
{
    return m_configFile.isEmpty() ? AppPaths::settingsFile() : m_configFile;
}

bool SettingsStore::isDevInstance() const
{
    return AppPaths::isDevInstance();
}

// ---- 写入 ----

void SettingsStore::setMica(bool enabled)
{
    commit(QStringLiteral("appearance.mica"), enabled);
}

void SettingsStore::setWallpaperTint(bool enabled)
{
    commit(QStringLiteral("appearance.wallpaperTint"), enabled);
}

void SettingsStore::setViewMode(const QString &mode)
{
    commit(QStringLiteral("view.mode"), mode);
}

void SettingsStore::setZoomLevel(int level)
{
    commit(QStringLiteral("view.zoomLevel"), level);
}

void SettingsStore::setRememberZoomPerFolder(bool enabled)
{
    commit(QStringLiteral("view.rememberZoomPerFolder"), enabled);
}

void SettingsStore::setShowHidden(bool enabled)
{
    commit(QStringLiteral("view.showHidden"), enabled);
}

void SettingsStore::setFoldersFirst(bool enabled)
{
    commit(QStringLiteral("view.foldersFirst"), enabled);
}

void SettingsStore::setSmoothScroll(bool enabled)
{
    commit(QStringLiteral("scroll.smooth"), enabled);
}

void SettingsStore::setWheelStep(double step)
{
    commit(QStringLiteral("scroll.wheelStep"), step);
}

void SettingsStore::setAdaptiveScroll(bool enabled)
{
    commit(QStringLiteral("scroll.adaptive"), enabled);
}

void SettingsStore::setSpeedLow(double value)
{
    commit(QStringLiteral("scroll.speedLow"), value);
}

void SettingsStore::setSpeedHigh(double value)
{
    commit(QStringLiteral("scroll.speedHigh"), value);
}

void SettingsStore::setDurationSlow(int milliseconds)
{
    commit(QStringLiteral("scroll.durationSlow"), milliseconds);
}

void SettingsStore::setDurationFast(int milliseconds)
{
    commit(QStringLiteral("scroll.durationFast"), milliseconds);
}

void SettingsStore::setIdleOpacity(double opacity)
{
    commit(QStringLiteral("scroll.idleOpacity"), opacity);
}

void SettingsStore::setFadeDelay(int milliseconds)
{
    commit(QStringLiteral("scroll.fadeDelay"), milliseconds);
}

void SettingsStore::setSidebarWidth(int width)
{
    commit(QStringLiteral("sidebar.width"), width);
}

void SettingsStore::setVideoFrames(bool enabled)
{
    commit(QStringLiteral("preview.videoFrames"), enabled);
}

void SettingsStore::setPreviewBackend(const QString &backend)
{
    commit(QStringLiteral("preview.backend"), backend);
}

void SettingsStore::setConfirmTrash(bool enabled)
{
    commit(QStringLiteral("files.confirmTrash"), enabled);
}

void SettingsStore::setPermanentDeleteConfirm(bool enabled)
{
    commit(QStringLiteral("files.permanentDeleteConfirm"), enabled);
}

void SettingsStore::setSearchResultLimit(int limit)
{
    commit(QStringLiteral("search.resultLimit"), limit);
}

void SettingsStore::setLogRetentionDays(int days)
{
    commit(QStringLiteral("advanced.logRetentionDays"), days);
}

void SettingsStore::setCrashHelper(bool enabled)
{
    commit(QStringLiteral("advanced.crashHelper"), enabled);
}

// ---- 批量 / 恢复默认 / 落盘 ----

void SettingsStore::commit(const QString &key, const QVariant &raw)
{
    if (!store(key, raw)) {
        return;
    }
    emitItemChanged(key);
    save();
}

QVariantMap SettingsStore::snapshot() const
{
    return m_values;
}

QVariantMap SettingsStore::defaults() const
{
    QVariantMap result;
    for (const Definition &definition : definitions()) {
        result.insert(definition.key, definition.defaultValue);
    }
    return result;
}

void SettingsStore::apply(const QVariantMap &values)
{
    QStringList changedKeys;
    for (const Definition &definition : definitions()) {
        if (!values.contains(definition.key)) {
            continue;
        }
        if (store(definition.key, values.value(definition.key))) {
            changedKeys.append(definition.key);
        }
    }
    if (changedKeys.isEmpty()) {
        return;
    }
    for (const QString &key : changedKeys) {
        emitItemChanged(key);
    }
    // 批量修改只写一次盘：设置窗口「应用」按钮连改十几项时不该产生十几次 IO。
    save();
}

void SettingsStore::reset(const QString &key)
{
    const Definition *definition = definitionFor(key);
    if (definition == nullptr) {
        return;
    }
    commit(key, definition->defaultValue);
}

void SettingsStore::resetAll()
{
    QStringList changedKeys;
    for (const Definition &definition : definitions()) {
        if (store(definition.key, definition.defaultValue)) {
            changedKeys.append(definition.key);
        }
    }
    if (changedKeys.isEmpty()) {
        return;
    }
    for (const QString &key : changedKeys) {
        emitItemChanged(key);
    }
    save();
}

bool SettingsStore::reload()
{
    const QVariantMap before = m_values;
    load();

    QStringList changedKeys;
    for (const Definition &definition : definitions()) {
        if (before.value(definition.key) != m_values.value(definition.key)) {
            changedKeys.append(definition.key);
        }
    }
    if (changedKeys.isEmpty()) {
        return false;
    }
    for (const QString &key : changedKeys) {
        emitItemChanged(key);
    }
    return true;
}

void SettingsStore::ensureFile()
{
    if (QFileInfo::exists(configFile())) {
        return;
    }
    // 首次启动就把默认值写出来：用户/设置窗口/CI 都能直接看到"实际生效的配置",
    // 而不是靠"文件不存在 = 全默认"去猜。
    save();
}

void SettingsStore::load()
{
    m_values.clear();
    const QVariantMap disk = loadFromDisk();
    for (const Definition &definition : definitions()) {
        m_values.insert(definition.key,
                        disk.contains(definition.key)
                            ? normalize(definition.key, disk.value(definition.key))
                            : definition.defaultValue);
    }
    qInfo().noquote() << "[settings]" << definitions().size() << "keys loaded from"
                      << configFile();
}

QVariantMap SettingsStore::loadFromDisk() const
{
    const QString path = configFile();
    QFile file(path);
    if (!file.exists()) {
        return {};
    }
    if (!file.open(QIODevice::ReadOnly)) {
        qWarning().noquote() << "[settings] 无法读取配置文件，改用默认值：" << path;
        return {};
    }
    const QByteArray payload = file.readAll();
    file.close();

    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(payload, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        // 坏文件留一份 .bad 方便排查，然后按默认值工作；下一次 setter 写盘会重建正常文件。
        qWarning().noquote() << "[settings] 配置解析失败，改用默认值："
                             << parseError.errorString();
        const QString backup = path + QStringLiteral(".bad");
        QFile::remove(backup);
        QFile::rename(path, backup);
        return {};
    }
    return document.object().toVariantMap();
}

void SettingsStore::save()
{
    const QString path = configFile();
    if (path.isEmpty()) {
        return;
    }
    QDir().mkpath(QFileInfo(path).absolutePath());

    // QSaveFile：先写临时文件再原子替换，断电/崩溃不会留下半个 JSON。
    QSaveFile file(path);
    file.setDirectWriteFallback(true);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        qWarning().noquote() << "[settings] 无法写入配置文件：" << path;
        return;
    }

    QJsonObject object;
    for (auto it = m_values.constBegin(); it != m_values.constEnd(); ++it) {
        object.insert(it.key(), QJsonValue::fromVariant(it.value()));
    }
    file.write(QJsonDocument(object).toJson(QJsonDocument::Indented));
    if (!file.commit()) {
        qWarning().noquote() << "[settings] 配置落盘失败：" << path;
    }
}

} // namespace bosun
