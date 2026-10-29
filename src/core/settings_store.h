#pragma once

#include <QObject>
#include <QVariantMap>
#include <QVector>
#include <QtQml/qqmlregistration.h>

class QJSEngine;
class QQmlEngine;

namespace bosun {

/// v0.3.2 的强类型设置存储（唯一真相源）。
///
/// 为什么自写 JSON 而不是 QSettings(INI)：
///   - 契约要求配置文件就叫 <dataDir>/settings.json、扁平点号 key、缺失即默认值、pretty
///     输出便于 diff 与自动化断言；QSettings 会把文件名固定成 .ini、把点号 key 拆成 section，
///     还要额外做一层 QVariant 翻译才能给设置窗口 / debug state 用；
///   - 需要「批量 apply 只写一次盘」「逐项 xxxChanged 信号」「reset(key)」，自写 JSON 更直接。
///
/// 线程模型：只在主线程使用（QML 单例 + 启动期读）。所有值在构造时从磁盘加载并按默认值的
/// 类型/范围归一化；写盘是整体重写（QSaveFile 原子替换），不会写出半个文件。
///
/// QML 里两种拿法都可用：
///   SettingsStore.viewMode   （QML_SINGLETON）
///   settings.viewMode        （main.cpp 注册的 context property 别名）
class SettingsStore : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

    Q_PROPERTY(bool mica READ mica WRITE setMica NOTIFY micaChanged)
    Q_PROPERTY(bool wallpaperTint READ wallpaperTint WRITE setWallpaperTint NOTIFY wallpaperTintChanged)
    Q_PROPERTY(QString viewMode READ viewMode WRITE setViewMode NOTIFY viewModeChanged)
    Q_PROPERTY(int zoomLevel READ zoomLevel WRITE setZoomLevel NOTIFY zoomLevelChanged)
    Q_PROPERTY(bool rememberZoomPerFolder READ rememberZoomPerFolder WRITE setRememberZoomPerFolder NOTIFY rememberZoomPerFolderChanged)
    Q_PROPERTY(bool showHidden READ showHidden WRITE setShowHidden NOTIFY showHiddenChanged)
    Q_PROPERTY(bool foldersFirst READ foldersFirst WRITE setFoldersFirst NOTIFY foldersFirstChanged)
    Q_PROPERTY(bool smoothScroll READ smoothScroll WRITE setSmoothScroll NOTIFY smoothScrollChanged)
    Q_PROPERTY(double wheelStep READ wheelStep WRITE setWheelStep NOTIFY wheelStepChanged)
    Q_PROPERTY(bool adaptiveScroll READ adaptiveScroll WRITE setAdaptiveScroll NOTIFY adaptiveScrollChanged)
    Q_PROPERTY(double speedLow READ speedLow WRITE setSpeedLow NOTIFY speedLowChanged)
    Q_PROPERTY(double speedHigh READ speedHigh WRITE setSpeedHigh NOTIFY speedHighChanged)
    Q_PROPERTY(int durationSlow READ durationSlow WRITE setDurationSlow NOTIFY durationSlowChanged)
    Q_PROPERTY(int durationFast READ durationFast WRITE setDurationFast NOTIFY durationFastChanged)
    Q_PROPERTY(double idleOpacity READ idleOpacity WRITE setIdleOpacity NOTIFY idleOpacityChanged)
    Q_PROPERTY(int fadeDelay READ fadeDelay WRITE setFadeDelay NOTIFY fadeDelayChanged)
    Q_PROPERTY(int sidebarWidth READ sidebarWidth WRITE setSidebarWidth NOTIFY sidebarWidthChanged)
    Q_PROPERTY(bool videoFrames READ videoFrames WRITE setVideoFrames NOTIFY videoFramesChanged)
    /// 预览后端："web"（WebView2 渲染面，默认）/ "native"（内置 QML 工具栈回退）。
    Q_PROPERTY(QString previewBackend READ previewBackend WRITE setPreviewBackend NOTIFY previewBackendChanged)
    Q_PROPERTY(bool confirmTrash READ confirmTrash WRITE setConfirmTrash NOTIFY confirmTrashChanged)
    Q_PROPERTY(bool permanentDeleteConfirm READ permanentDeleteConfirm WRITE setPermanentDeleteConfirm NOTIFY permanentDeleteConfirmChanged)
    Q_PROPERTY(int searchResultLimit READ searchResultLimit WRITE setSearchResultLimit NOTIFY searchResultLimitChanged)
    Q_PROPERTY(int logRetentionDays READ logRetentionDays WRITE setLogRetentionDays NOTIFY logRetentionDaysChanged)
    Q_PROPERTY(bool crashHelper READ crashHelper WRITE setCrashHelper NOTIFY crashHelperChanged)

    /// 只读展示项（设置窗口「关于/高级」页）：当前生效的数据目录 / 是否开发实例 /
    /// 版本号 / settings.json 绝对路径。
    Q_PROPERTY(QString dataDir READ dataDir CONSTANT)
    Q_PROPERTY(bool devInstance READ devInstance CONSTANT)
    Q_PROPERTY(QString appVersion READ appVersion CONSTANT)
    Q_PROPERTY(QString configFile READ configFile CONSTANT)

public:
    explicit SettingsStore(QObject *parent = nullptr);
    /// 测试/自测专用：指定配置文件路径构造一个独立实例（不碰单例、不碰真实 <dataDir>）。
    explicit SettingsStore(const QString &configFile, QObject *parent = nullptr);

    /// 进程级单例：main.cpp 启动期（日志/看门狗）与 QML 设置窗口拿到的是同一个对象。
    /// 故意不析构（QML 可能在退出阶段还访问）；QML 侧通过 create() 复用同一实例。
    static SettingsStore &instance();
    static SettingsStore *create(QQmlEngine *engine, QJSEngine *scriptEngine);

    bool mica() const;
    bool wallpaperTint() const;
    QString viewMode() const;
    int zoomLevel() const;
    bool rememberZoomPerFolder() const;
    bool showHidden() const;
    bool foldersFirst() const;
    bool smoothScroll() const;
    double wheelStep() const;
    bool adaptiveScroll() const;
    double speedLow() const;
    double speedHigh() const;
    int durationSlow() const;
    int durationFast() const;
    double idleOpacity() const;
    int fadeDelay() const;
    int sidebarWidth() const;
    bool videoFrames() const;
    QString previewBackend() const;
    bool confirmTrash() const;
    bool permanentDeleteConfirm() const;
    int searchResultLimit() const;
    int logRetentionDays() const;
    bool crashHelper() const;

    void setMica(bool enabled);
    void setWallpaperTint(bool enabled);
    void setViewMode(const QString &mode);
    void setZoomLevel(int level);
    void setRememberZoomPerFolder(bool enabled);
    void setShowHidden(bool enabled);
    void setFoldersFirst(bool enabled);
    void setSmoothScroll(bool enabled);
    void setWheelStep(double step);
    void setAdaptiveScroll(bool enabled);
    void setSpeedLow(double value);
    void setSpeedHigh(double value);
    void setDurationSlow(int milliseconds);
    void setDurationFast(int milliseconds);
    void setIdleOpacity(double opacity);
    void setFadeDelay(int milliseconds);
    void setSidebarWidth(int width);
    void setVideoFrames(bool enabled);
    void setPreviewBackend(const QString &backend);
    void setConfirmTrash(bool enabled);
    void setPermanentDeleteConfirm(bool enabled);
    void setSearchResultLimit(int limit);
    void setLogRetentionDays(int days);
    void setCrashHelper(bool enabled);

    QString dataDir() const;
    bool devInstance() const;
    QString appVersion() const;
    QString configFile() const;

    /// 全部可写设置的当前值（点号 key）。给设置窗口与 debug state 用。
    Q_INVOKABLE QVariantMap snapshot() const;
    /// 全部可写设置的默认值（「恢复默认」按钮要能显示默认值）。
    Q_INVOKABLE QVariantMap defaults() const;
    /// 批量写：只处理已知 key，逐项按默认值类型与范围归一化；有任何变化才写一次盘并发信号。
    Q_INVOKABLE void apply(const QVariantMap &values);
    /// 恢复单项默认值；未知 key 忽略。
    Q_INVOKABLE void reset(const QString &key);
    Q_INVOKABLE void resetAll();
    /// 从磁盘重新读取，返回是否有值发生变化（设置窗口「重新载入」）。
    Q_INVOKABLE bool reload();
    /// 首次启动把默认值落盘：让用户与设置窗口看到「实际生效的文件」，而不是"文件不存在"。
    Q_INVOKABLE void ensureFile();
    /// 立即写盘（setter 已经会写；这个给批量修改后手动收尾用）。
    Q_INVOKABLE void save();

    /// 是否开发实例（QML 侧同时可用只读属性 devInstance）。
    Q_INVOKABLE bool isDevInstance() const;

signals:
    void micaChanged();
    void wallpaperTintChanged();
    void viewModeChanged();
    void zoomLevelChanged();
    void rememberZoomPerFolderChanged();
    void showHiddenChanged();
    void foldersFirstChanged();
    void smoothScrollChanged();
    void wheelStepChanged();
    void adaptiveScrollChanged();
    void speedLowChanged();
    void speedHighChanged();
    void durationSlowChanged();
    void durationFastChanged();
    void idleOpacityChanged();
    void fadeDelayChanged();
    void sidebarWidthChanged();
    void videoFramesChanged();
    void previewBackendChanged();
    void confirmTrashChanged();
    void permanentDeleteConfirmChanged();
    void searchResultLimitChanged();
    void logRetentionDaysChanged();
    void crashHelperChanged();
    /// 任一设置变化（key 是点号形式）。设置窗口的「未保存改动」提示用它。
    void changed(const QString &key);

private:
    struct Definition
    {
        QString key;
        QVariant defaultValue;
    };

    static const QVector<Definition> &definitions();
    static const Definition *definitionFor(const QString &key);

    QVariant value(const QString &key) const;
    /// 按默认值的类型与该项的取值范围归一化（手改文件/设置窗口传错类型都不会写坏状态）。
    static QVariant normalize(const QString &key, const QVariant &raw);
    /// 归一化后写入内存；返回是否真的变了。
    bool store(const QString &key, const QVariant &raw);
    /// store + 发该项信号 + 落盘（单个 setter 的统一出口）。
    void commit(const QString &key, const QVariant &raw);
    void emitItemChanged(const QString &key);

    void load();
    QVariantMap loadFromDisk() const;

    QString m_configFile; ///< 空 = 用 AppPaths::settingsFile()
    QVariantMap m_values;
};

} // namespace bosun
