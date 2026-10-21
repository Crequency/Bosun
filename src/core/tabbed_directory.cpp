#include "core/tabbed_directory.h"

#include <QDir>

TabbedDirectory::TabbedDirectory(QObject *parent)
    : QObject(parent)
{
    ensureNonEmpty();
}

TabbedDirectory::Tab &TabbedDirectory::tabAt(int index)
{
    return m_tabs[static_cast<size_t>(index)];
}

void TabbedDirectory::connectModel(const Tab &tab)
{
    connect(tab.model, &DirectoryModel::pathChanged, this, [this, model = tab.model]() {
        if (model == current()) {
            emit currentPathChanged();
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
    connectModel(tab);
    m_tabs.push_back(tab);
    m_currentIndex = 0;

    emit countChanged();
    emit currentIndexChanged();
    emit currentChanged();
    emit currentPathChanged();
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
    emit historyChanged();
}

int TabbedDirectory::addTab(const QString &path)
{
    Tab tab;
    tab.model = new DirectoryModel(this);
    connectModel(tab);
    m_tabs.push_back(tab);

    const int index = int(m_tabs.size()) - 1;
    emit countChanged();
    emit tabsChanged();

    m_currentIndex = index;
    emit currentIndexChanged();
    emit currentChanged();

    if (!path.isEmpty()) {
        navigate(path);
    } else {
        emit currentPathChanged();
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
    emit historyChanged();
}

QVariantList TabbedDirectory::breadcrumbs() const
{
    const QString path = currentPath();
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
    const QString path = m_tabs[static_cast<size_t>(index)].model->path();
    if (path.isEmpty()) {
        return QStringLiteral("新标签");
    }
    const QString name = QDir(path).dirName();
    if (!name.isEmpty()) {
        return name;
    }
    return QDir::toNativeSeparators(path);
}

QString TabbedDirectory::pathAt(int index) const
{
    if (index < 0 || index >= int(m_tabs.size())) {
        return {};
    }
    return m_tabs[static_cast<size_t>(index)].model->path();
}

void TabbedDirectory::pushHistory(Tab &tab, const QString &path)
{
    if (tab.historyIndex >= 0 && tab.historyIndex < tab.history.size()
        && tab.history[tab.historyIndex] == path) {
        return;
    }
    while (tab.history.size() > tab.historyIndex + 1) {
        tab.history.removeLast();
    }
    tab.history.append(path);
    tab.historyIndex = int(tab.history.size()) - 1;
}

void TabbedDirectory::navigate(const QString &path)
{
    DirectoryModel *model = current();
    if (!model) {
        return;
    }
    const QString cleaned = QDir::cleanPath(path);
    if (cleaned.isEmpty() || cleaned == model->path()) {
        return;
    }

    Tab &tab = m_tabs[static_cast<size_t>(m_currentIndex)];
    pushHistory(tab, cleaned);
    model->setPath(cleaned);

    emit currentPathChanged();
    emit historyChanged();
    emit tabsChanged();
}

void TabbedDirectory::goBack()
{
    if (!canGoBack()) {
        return;
    }
    Tab &tab = m_tabs[static_cast<size_t>(m_currentIndex)];
    tab.historyIndex -= 1;
    tab.model->setPath(tab.history[tab.historyIndex]);

    emit currentPathChanged();
    emit historyChanged();
    emit tabsChanged();
}

void TabbedDirectory::goForward()
{
    if (!canGoForward()) {
        return;
    }
    Tab &tab = m_tabs[static_cast<size_t>(m_currentIndex)];
    tab.historyIndex += 1;
    tab.model->setPath(tab.history[tab.historyIndex]);

    emit currentPathChanged();
    emit historyChanged();
    emit tabsChanged();
}

void TabbedDirectory::goUp()
{
    DirectoryModel *model = current();
    if (!model) {
        return;
    }
    const QString up = model->parentPath();
    if (!up.isEmpty() && up != model->path()) {
        navigate(up);
    }
}

QVariantList TabbedDirectory::serialize() const
{
    QVariantList result;
    for (const Tab &tab : m_tabs) {
        QVariantMap entry;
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
        connectModel(tab);
        tab.history = entry.value(QStringLiteral("history")).toStringList();
        tab.historyIndex = entry.value(QStringLiteral("index")).toInt();
        m_tabs.push_back(tab);
    }

    m_currentIndex = 0;
    emit countChanged();
    emit tabsChanged();
    emit currentIndexChanged();
    emit currentChanged();

    for (int i = 0; i < int(m_tabs.size()); ++i) {
        const QVariantMap entry = state.at(i).toMap();
        const QString path = entry.value(QStringLiteral("path")).toString();
        if (!path.isEmpty()) {
            m_tabs[static_cast<size_t>(i)].model->setPath(path);
        }
    }

    emit currentPathChanged();
    emit historyChanged();
}

void TabbedDirectory::reload()
{
    if (DirectoryModel *model = current()) {
        model->reload();
    }
}
