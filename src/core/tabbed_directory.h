#pragma once

#include "core/directory_model.h"
#include "core/location.h"

#include <QObject>
#include <QStringList>
#include <QVariantList>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

#include <vector>

/// 一个窗格里的多个标签页。每个标签持有独立的目录模型、位置（Location）与前进后退历史。
///
/// v0.4.0 起标签记录的是 Location 而不是裸路径，于是「此电脑」「回收站」也能是一个标签页：
/// 历史、会话恢复、面包屑都只搬 location.toUri()，不需要再判断「这条路径是不是虚拟的」。
///
/// 对外仍保留 v0.3.0 的 path 形状接口（currentPath / navigate(path) / addTab(path)）：
///   - fs 位置：currentPath 是绝对路径（正斜杠），与 v0.3.0 完全一致；
///   - 虚拟位置：currentPath 是 displayName（"此电脑"），因为虚拟位置没有文件系统路径。
///   因此调用方若要用 path 去做 Shell 操作，必须先判断 locationScheme（QML 侧待 W1.4 接入）。
class TabbedDirectory : public QObject
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(DirectoryModel *current READ current NOTIFY currentChanged)
    Q_PROPERTY(int currentIndex READ currentIndex WRITE setCurrentIndex NOTIFY currentIndexChanged)
    Q_PROPERTY(int count READ count NOTIFY countChanged)
    Q_PROPERTY(QString currentPath READ currentPath NOTIFY currentPathChanged)
    Q_PROPERTY(QString currentLocationUri READ currentLocationUri NOTIFY currentLocationChanged)
    Q_PROPERTY(bool canGoBack READ canGoBack NOTIFY historyChanged)
    Q_PROPERTY(bool canGoForward READ canGoForward NOTIFY historyChanged)
    Q_PROPERTY(QStringList titles READ titles NOTIFY tabsChanged)
    Q_PROPERTY(QVariantList breadcrumbs READ breadcrumbs NOTIFY currentPathChanged)

public:
    explicit TabbedDirectory(QObject *parent = nullptr);
    ~TabbedDirectory() override;

    /// 进程内所有存活实例（调试接口的 state.location 靠它定位窗格）。
    /// 为什么不用 window->findChildren：QML 用 setParentItem 挂上去的项不保证同步 QObject
    /// parent，实测窗口树下根本找不到这些对象；实例自己登记最可靠。
    static const QList<TabbedDirectory *> &instances();

    DirectoryModel *current() const;
    int currentIndex() const { return m_currentIndex; }
    void setCurrentIndex(int index);
    int count() const { return int(m_tabs.size()); }
    QString currentPath() const;
    QString currentLocationUri() const;
    bool canGoBack() const;
    bool canGoForward() const;
    QStringList titles() const;
    QVariantList breadcrumbs() const;

    /// target 既可以是文件系统路径（"D:/Temp"），也可以是 Location URI（"thispc:"）：
    /// 地址栏和会话恢复走同一个入口，由 Location::fromUri 的宽容解析决定。
    ///
    /// **位置字符串约定（防再犯）**：从 Location 派生出来的值（locationUri、serialize 的
    /// history/location、paneStates 里的位置字段）必须保持 URI 形式；只有"用户输入的裸
    /// fs 路径"才允许不带 fs: 前缀。QML 侧要写 URI 时一律先过 normalizeUri()，
    /// 不要把 URI 塞进 path 字段、也不要拿 URI 去拼文件系统路径。
    Q_INVOKABLE int addTab(const QString &target);

    /// 把"fs 路径或 Location URI"统一归一成 Location URI（无效返回空串）。
    /// 分栏/paneStates/历史等需要长期保存的位置都走它，避免两套表示混用。
    Q_INVOKABLE QString normalizeUri(const QString &target) const;
    Q_INVOKABLE void closeTab(int index);
    Q_INVOKABLE QString titleAt(int index) const;
    Q_INVOKABLE QString pathAt(int index) const;
    Q_INVOKABLE QString locationAt(int index) const;
    Q_INVOKABLE void navigate(const QString &target);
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
    void currentLocationChanged();
    void historyChanged();
    void tabsChanged();

private:
    struct Tab
    {
        DirectoryModel *model = nullptr;
        bosun::Location location;
        QStringList history; ///< Location URI 序列（v0.3.0 的会话里是裸路径，fromUri 也认）
        int historyIndex = -1;
    };

    Tab &tabAt(int index);
    void connectModel(const Tab &tab);
    void applyLocation(Tab &tab, const bosun::Location &location, bool recordHistory);
    void pushHistory(Tab &tab, const bosun::Location &location);
    void ensureNonEmpty();

    std::vector<Tab> m_tabs;
    int m_currentIndex = -1;
};
