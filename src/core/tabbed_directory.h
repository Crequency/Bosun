#pragma once

#include <QObject>
#include <QStringList>
#include <QVariantList>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

#include <vector>

#include "core/directory_model.h"

/// 一个窗格里的多个标签页。每个标签持有独立的目录模型与前进后退历史。
class TabbedDirectory : public QObject
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(DirectoryModel *current READ current NOTIFY currentChanged)
    Q_PROPERTY(int currentIndex READ currentIndex WRITE setCurrentIndex NOTIFY currentIndexChanged)
    Q_PROPERTY(int count READ count NOTIFY countChanged)
    Q_PROPERTY(QString currentPath READ currentPath NOTIFY currentPathChanged)
    Q_PROPERTY(bool canGoBack READ canGoBack NOTIFY historyChanged)
    Q_PROPERTY(bool canGoForward READ canGoForward NOTIFY historyChanged)
    Q_PROPERTY(QStringList titles READ titles NOTIFY tabsChanged)
    Q_PROPERTY(QVariantList breadcrumbs READ breadcrumbs NOTIFY currentPathChanged)

public:
    explicit TabbedDirectory(QObject *parent = nullptr);

    DirectoryModel *current() const;
    int currentIndex() const { return m_currentIndex; }
    void setCurrentIndex(int index);
    int count() const { return int(m_tabs.size()); }
    QString currentPath() const;
    bool canGoBack() const;
    bool canGoForward() const;
    QStringList titles() const;
    QVariantList breadcrumbs() const;

    Q_INVOKABLE int addTab(const QString &path);
    Q_INVOKABLE void closeTab(int index);
    Q_INVOKABLE QString titleAt(int index) const;
    Q_INVOKABLE QString pathAt(int index) const;
    Q_INVOKABLE void navigate(const QString &path);
    Q_INVOKABLE void goBack();
    Q_INVOKABLE void goForward();
    Q_INVOKABLE void goUp();
    Q_INVOKABLE void reload();
    Q_INVOKABLE QVariantList serialize() const;
    Q_INVOKABLE void restore(const QVariantList &state);

signals:
    void currentChanged();
    void currentIndexChanged();
    void countChanged();
    void currentPathChanged();
    void historyChanged();
    void tabsChanged();

private:
    struct Tab
    {
        DirectoryModel *model = nullptr;
        QStringList history;
        int historyIndex = -1;
    };

    Tab &tabAt(int index);
    void connectModel(const Tab &tab);
    void pushHistory(Tab &tab, const QString &path);
    void emitCurrentState();
    void ensureNonEmpty();

    std::vector<Tab> m_tabs;
    int m_currentIndex = -1;
};
