#include "core/tabbed_directory.h"

#include "core/settings_store.h"

#include <QList>

using namespace bosun;

namespace {

QList<TabbedDirectory *> &instanceRegistry()
{
    static QList<TabbedDirectory *> registry;
    return registry;
}

} // namespace

TabbedDirectory::TabbedDirectory(QObject *parent)
    : QObject(parent)
{
    instanceRegistry().append(this);
    ensureNonEmpty();
}

TabbedDirectory::~TabbedDirectory()
{
    instanceRegistry().removeAll(this);
}

const QList<TabbedDirectory *> &TabbedDirectory::instances()
{
    return instanceRegistry();
}

TabbedDirectory::Tab &TabbedDirectory::tabAt(int index)
{
    return m_tabs[static_cast<size_t>(index)];
}

void TabbedDirectory::connectModel(const Tab &tab)
{
    connect(tab.model, &DirectoryModel::pathChanged, this, [this, model = tab.model]() {
        // 模型也可能被 QML 直接改 path（历史记录、会话恢复里就这样用过）：把位置同步回标签，
        // 否则 Tab 里的 location 会与模型悄悄分叉。
        for (Tab &candidate : m_tabs) {
            if (candidate.model != model) {
                continue;
            }
            candidate.location = model->location();
            break;
        }
        if (model == current()) {
            emit currentPathChanged();
            emit currentLocationChanged();
            emit historyChanged();
        }
        emit tabsChanged();
    });
}

void TabbedDirectory::ensureNonEmpty()
{
    if (!m_tabs.empty()) {
        return;
    }

    Tab tab;
    tab.model = new DirectoryModel(this);
    tab.model->setShowHidden(SettingsStore::instance().showHidden());
    connectModel(tab);
    m_tabs.push_back(tab);
    m_currentIndex = 0;

    emit countChanged();
    emit currentIndexChanged();
    emit currentChanged();
    emit currentPathChanged();
    emit currentLocationChanged();
    emit historyChanged();
}

DirectoryModel *TabbedDirectory::current() const
{
    if (m_currentIndex < 0 || m_currentIndex >= int(m_tabs.size())) {
        return nullptr;
    }
    return m_tabs[static_cast<size_t>(m_currentIndex)].model;
}

QString TabbedDirectory::currentPath() const
{
    DirectoryModel *model = current();
    return model ? model->path() : QString();
}

QString TabbedDirectory::currentLocationUri() const
{
    if (m_currentIndex < 0 || m_currentIndex >= int(m_tabs.size())) {
        return {};
    }
    return m_tabs[static_cast<size_t>(m_currentIndex)].location.toUri();
}

bool TabbedDirectory::canGoBack() const
{
    if (m_currentIndex < 0 || m_currentIndex >= int(m_tabs.size())) {
        return false;
    }
    const Tab &tab = m_tabs[static_cast<size_t>(m_currentIndex)];
    return tab.historyIndex > 0;
}

bool TabbedDirectory::canGoForward() const
{
    if (m_currentIndex < 0 || m_currentIndex >= int(m_tabs.size())) {
        return false;
    }
    const Tab &tab = m_tabs[static_cast<size_t>(m_currentIndex)];
    return tab.historyIndex >= 0 && tab.historyIndex < tab.history.size() - 1;
}

void TabbedDirectory::setCurrentIndex(int index)
{
    if (index < 0 || index >= int(m_tabs.size()) || index == m_currentIndex) {
        return;
    }
    m_currentIndex = index;
    emit currentIndexChanged();
    emit currentChanged();
    emit currentPathChanged();
    emit currentLocationChanged();
    emit historyChanged();
}

QString TabbedDirectory::normalizeUri(const QString &target) const
{
    const Location location = Location::fromUri(target);
    return location.isValid() ? location.toUri() : QString();
}

int TabbedDirectory::addTab(const QString &target)
{
    Tab tab;
    tab.model = new DirectoryModel(this);
    // 新页签的隐藏项开关必须与全局设置一致，且要在 navigate() 之前设置：否则 10 万项目录
    // 会先按 false 枚举一遍、收到 currentChanged 后再 reload 一遍，切页签时白抖一次。
    tab.model->setShowHidden(SettingsStore::instance().showHidden());
    connectModel(tab);
    m_tabs.push_back(tab);

    const int index = int(m_tabs.size()) - 1;
    emit countChanged();
    emit tabsChanged();

    m_currentIndex = index;
    emit currentIndexChanged();
    emit currentChanged();

    if (!target.isEmpty()) {
        navigate(target);
    } else {
        emit currentPathChanged();
        emit currentLocationChanged();
    }
    return index;
}

void TabbedDirectory::closeTab(int index)
{
    if (index < 0 || index >= int(m_tabs.size())) {
        return;
    }

    Tab &tab = m_tabs[static_cast<size_t>(index)];
    if (tab.model) {
        tab.model->deleteLater();
    }
    m_tabs.erase(m_tabs.begin() + index);

    if (m_currentIndex >= int(m_tabs.size())) {
        m_currentIndex = int(m_tabs.size()) - 1;
    }

    emit countChanged();
    emit tabsChanged();

    if (m_tabs.empty()) {
        m_currentIndex = -1;
        ensureNonEmpty();
        return;
    }

    emit currentIndexChanged();
    emit currentChanged();
    emit currentPathChanged();
    emit currentLocationChanged();
    emit historyChanged();
}

QVariantList TabbedDirectory::breadcrumbs() const
{
    if (m_currentIndex < 0 || m_currentIndex >= int(m_tabs.size())) {
        return {};
    }
    const Tab &tab = m_tabs[static_cast<size_t>(m_currentIndex)];

    if (tab.location.isVirtual()) {
        // 虚拟位置只有一个整块面包屑：点它回到该位置本身。
        QVariantMap entry;
        entry.insert(QStringLiteral("label"), tab.location.displayName);
        entry.insert(QStringLiteral("path"), tab.location.toUri());
        QVariantList single;
        single.append(entry);
        return single;
    }

    const QString path = tab.location.path;
    if (path.isEmpty()) {
        return {};
    }

    const QStringList parts = path.split(QLatin1Char('/'), Qt::SkipEmptyParts);
    QVariantList result;
    result.reserve(parts.size());

    QString accumulated;
    for (int i = 0; i < parts.size(); ++i) {
        if (i == 0) {
            accumulated = parts.at(0) + QLatin1Char('/');
        } else {
            accumulated = accumulated + parts.at(i) + QLatin1Char('/');
        }
        QVariantMap entry;
        entry.insert(QStringLiteral("label"), parts.at(i));
        entry.insert(QStringLiteral("path"), accumulated);
        result.append(entry);
    }
    return result;
}

QStringList TabbedDirectory::titles() const
{
    QStringList result;
    result.reserve(int(m_tabs.size()));
    for (int i = 0; i < int(m_tabs.size()); ++i) {
        result.append(titleAt(i));
    }
    return result;
}

QString TabbedDirectory::titleAt(int index) const
{
    if (index < 0 || index >= int(m_tabs.size())) {
        return {};
    }
    const Tab &tab = m_tabs[static_cast<size_t>(index)];
    if (!tab.location.isValid()) {
        return QStringLiteral("新标签");
    }
    return tab.location.displayName;
}

QString TabbedDirectory::pathAt(int index) const
{
    if (index < 0 || index >= int(m_tabs.size())) {
        return {};
    }
    const Tab &tab = m_tabs[static_cast<size_t>(index)];
    return tab.model ? tab.model->path() : QString();
}

QString TabbedDirectory::locationAt(int index) const
{
    if (index < 0 || index >= int(m_tabs.size())) {
        return {};
    }
    return m_tabs[static_cast<size_t>(index)].location.toUri();
}

void TabbedDirectory::pushHistory(Tab &tab, const Location &location)
{
    const QString uri = location.toUri();
    if (tab.historyIndex >= 0 && tab.historyIndex < tab.history.size()
        && tab.history[tab.historyIndex] == uri) {
        return;
    }
    while (tab.history.size() > tab.historyIndex + 1) {
        tab.history.removeLast();
    }
    tab.history.append(uri);
    tab.historyIndex = int(tab.history.size()) - 1;
}

void TabbedDirectory::applyLocation(Tab &tab, const Location &location, bool recordHistory)
{
    if (tab.model == nullptr || !location.isValid()) {
        return;
    }
    if (tab.location == location) {
        // 同一个位置：navigate 不该重新枚举（v0.3.0 的行为），历史前进/后退到同一位置也不动。
        return;
    }

    tab.location = location;
    if (recordHistory) {
        pushHistory(tab, location);
    }
    tab.model->setLocation(location);
}

void TabbedDirectory::navigate(const QString &target)
{
    if (m_currentIndex < 0 || m_currentIndex >= int(m_tabs.size())) {
        return;
    }

    const Location location = Location::fromUri(target);
    if (!location.isValid()) {
        return;
    }

    Tab &tab = tabAt(m_currentIndex);
    applyLocation(tab, location, true);

    emit currentPathChanged();
    emit currentLocationChanged();
    emit historyChanged();
    emit tabsChanged();
}

void TabbedDirectory::goBack()
{
    if (!canGoBack()) {
        return;
    }
    Tab &tab = tabAt(m_currentIndex);
    tab.historyIndex -= 1;
    applyLocation(tab, Location::fromUri(tab.history.at(tab.historyIndex)), false);

    emit currentPathChanged();
    emit currentLocationChanged();
    emit historyChanged();
    emit tabsChanged();
}

void TabbedDirectory::goForward()
{
    if (!canGoForward()) {
        return;
    }
    Tab &tab = tabAt(m_currentIndex);
    tab.historyIndex += 1;
    applyLocation(tab, Location::fromUri(tab.history.at(tab.historyIndex)), false);

    emit currentPathChanged();
    emit currentLocationChanged();
    emit historyChanged();
    emit tabsChanged();
}

void TabbedDirectory::goUp()
{
    if (m_currentIndex < 0 || m_currentIndex >= int(m_tabs.size())) {
        return;
    }
    Tab &tab = tabAt(m_currentIndex);
    if (tab.location.scheme != LocationScheme::Fs || tab.model == nullptr) {
        // 虚拟位置没有"上一级"：此电脑就是根。
        return;
    }
    const QString up = tab.model->parentPath();
    if (!up.isEmpty() && up != tab.location.path) {
        navigate(Location::fs(up).toUri());
    }
}

QVariantList TabbedDirectory::serialize() const
{
    QVariantList result;
    for (const Tab &tab : m_tabs) {
        QVariantMap entry;
        entry.insert(QStringLiteral("location"), tab.location.isValid() ? tab.location.toUri()
                                                                       : QString());
        // path 只是给人读的会话备份；恢复时优先用 location。
        entry.insert(QStringLiteral("path"), tab.model ? tab.model->path() : QString());
        entry.insert(QStringLiteral("history"), tab.history);
        entry.insert(QStringLiteral("index"), tab.historyIndex);
        result.append(entry);
    }
    return result;
}

void TabbedDirectory::restore(const QVariantList &state)
{
    if (state.isEmpty()) {
        return;
    }

    for (Tab &tab : m_tabs) {
        if (tab.model) {
            tab.model->deleteLater();
        }
    }
    m_tabs.clear();
    m_currentIndex = -1;

    for (const QVariant &item : state) {
        const QVariantMap entry = item.toMap();
        Tab tab;
        tab.model = new DirectoryModel(this);
        // 恢复同理：setLocation 之前设好，避免"先按默认过滤枚举、再 reload"。
        tab.model->setShowHidden(SettingsStore::instance().showHidden());
        connectModel(tab);
        tab.history = entry.value(QStringLiteral("history")).toStringList();
        tab.historyIndex = entry.value(QStringLiteral("index")).toInt();
        // v0.4.0 起写 location；v0.3.0 的会话只有 path。两者都认，保证升级后不丢布局。
        const QString uri = entry.value(QStringLiteral("location")).toString();
        tab.location = uri.isEmpty() ? Location::fs(entry.value(QStringLiteral("path")).toString())
                                     : Location::fromUri(uri);
        m_tabs.push_back(tab);
    }

    m_currentIndex = 0;
    emit countChanged();
    emit tabsChanged();
    emit currentIndexChanged();
    emit currentChanged();

    for (Tab &tab : m_tabs) {
        if (tab.location.isValid()) {
            tab.model->setLocation(tab.location);
        }
    }

    emit currentPathChanged();
    emit currentLocationChanged();
    emit historyChanged();
}

void TabbedDirectory::reload()
{
    if (DirectoryModel *model = current()) {
        model->reload();
    }
}
