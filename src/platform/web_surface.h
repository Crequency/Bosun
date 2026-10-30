#pragma once

#include <QObject>
#include <QString>
#include <QStringList>
#include <QVariantList>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

#include <memory>

class QQuickItem;
class QQuickWindow;
class QTimer;

/// 预览窗格的 WebView2 渲染面（ADR 0013 / P1 组件化）。
///
/// 与 P0 spike 的区别：不再是 main 里的探针函数，而是一个 QML 可用的组件：
///  - attach(QQuickItem*) 绑定容器，自己跟随容器几何/可见性（滚动仍由页面内部处理）；
///  - 按需创建：attach 不立刻创建 WebView2，第一次 navigatePreview()/setSelection() 才启动；
///  - destroySurface() 手动销毁（P2 再做空闲自动销毁），销毁后可以再次创建；
///  - 资源协议：https://bosun.local/app/* 走 QRC，https://bosun.local/file/<编码后的绝对路径>
///    走宿主白名单（setAllowedRoots），越权一律 403；
///    QRC 前缀由 qt_add_qml_module 的 URI 决定，当前是 `:/qt/qml/Bosun/…`
///    （见 build/<preset>/.qt/rcc/*.qrc 的 <qresource prefix>），改模块 URI 要同步改 .cpp；
///  - 快捷键白名单（Ctrl+F / Ctrl+A / Delete / F2 / Enter / Backspace / Alt+←→）命中后
///    Handled=true 并发 accelerator 信号，其余键放行；
///  - 页面 → 宿主消息走 WebMessageReceived，解析 {type:"ready"|"command"|"state"} 后转成信号。
///
/// 几何约束（和 ADR 的结论一致）：
///  - QQuickItem 的 scene 坐标本来就是 DIP；put_Bounds 也吃 DIP，所以 bounds = mapRectToScene
///    （不要再乘 devicePixelRatio，那是 RasterizationScale 的事）；
///  - 坐标系组合固定为 **B：BoundsMode=USE_RAW_PIXELS + bounds 传物理像素（DIP×DPR）**。
///    task-72 实测：默认 BoundsMode 是 RAW_PIXELS，传 DIP 会得到「尺寸小 1/3、位置偏左上」；
///    组合 A（USE_RASTERIZATION_SCALE + DIP bounds）在本机 runtime 156.0.4314.50 上只缩放了
///    尺寸、没缩放位置（0.67× 偏移），所以固定用 B：hwndRect 与 expectedPhysical 实测 0px 偏差。
///    probeReport 会同时报告 requested/effective RasterizationScale 与读回的 BoundsMode；
///  - 容器/窗口不可见时 put_IsVisible(false)，省掉渲染与合成开销。
class WebSurface : public QObject
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(bool ready READ ready NOTIFY stateChanged)
    Q_PROPERTY(QString backendState READ backendState NOTIFY stateChanged)

public:
    explicit WebSurface(QObject *parent = nullptr);
    ~WebSurface() override;

    /// 应用级实例：debug-pipe 探针与 --self-test 用（QML 侧也可以直接实例化）。
    static WebSurface *instance();

    bool ready() const;
    QString backendState() const;

    Q_INVOKABLE bool attach(QQuickItem *container);
    Q_INVOKABLE void detach();

    Q_INVOKABLE void setAllowedRoots(const QStringList &roots);
    Q_INVOKABLE QStringList allowedRoots() const;
    Q_INVOKABLE bool isPathAllowed(const QString &absolutePath) const;

    Q_INVOKABLE void setSelection(const QVariantList &items);
    Q_INVOKABLE void navigatePreview();
    Q_INVOKABLE void destroySurface();

    /// 空闲销毁（P2）：立刻走一次，忽略 5 分钟计时；探针/自测用。
    /// 空闲判定常量（见 .cpp）：
    ///   IdleDestroyMs = 5 分钟（无选择集/导航/页面消息，且面板可见）；
    ///   HiddenDestroyMs = 1 分钟（容器 visible=false 或窗口最小化，比空闲更激进）。
    Q_INVOKABLE void forceIdleDestroy();

    Q_INVOKABLE QVariantMap probeReport() const;

    /// 把 WebView 当前内容截成 PNG 写到 path（同步等待 CapturePreview，超时 3s）。
    /// WebView2 是独立子窗口：QML 的 grabWindow/shot 抓不到它，屏幕抓取又受前台限制，
    /// 所以 Web 后端的视觉验收只能走这个入口。
    Q_INVOKABLE bool captureToFile(const QString &path);

    /// 同步渲染一次 PDF 首页封面（DEV/验收用）：{ok,bytes,ms,pages,width,height,secondMs,error}。
    /// HTTP 侧 /pdfthumb 走异步 + deferral，不会用这个入口阻塞 GUI。
    Q_INVOKABLE QVariantMap pdfThumbProbe(const QString &path);

    /// 纯函数：白名单按键 → action 名（空串 = 放行）。自测用它覆盖 Handled 分支。
    Q_INVOKABLE QString acceleratorAction(int virtualKey, bool control, bool alt, bool shift) const;

signals:
    void command(const QString &name, const QVariantMap &payload);
    void accelerator(const QString &name);
    void stateChanged();

private:
    struct Private;
    std::unique_ptr<Private> d;
};
