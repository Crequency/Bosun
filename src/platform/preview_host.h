#pragma once

#include <QObject>
#include <QString>
#include <QtQml/qqmlregistration.h>

#include <memory>

class QQuickItem;

/// 用 Windows Shell 的 IPreviewHandler 在 QML 里嵌一块原生预览：PDF / Office / 视频 / 邮件，
/// 只要系统里注册了预览处理器就能显示，不必自己写解码器。
///
/// 关键约束（每一条都是实现时绕不开的）：
///  - QQuickItem 没有 HWND，所以自建一个 WS_CHILD 宿主窗口挂到 QQuickWindow::winId() 之下，
///    再把宿主交给 IPreviewHandler::SetWindow；处理器自己的窗口是宿主的子窗口。
///  - 原生子窗口永远盖在 Qt 场景之上，容器只应覆盖"预览内容区"，且不要在该区域上再画 QML 浮层。
///  - 坐标必须是窗口客户区里的物理像素：container->mapToScene() × QQuickWindow::devicePixelRatio()。
///  - Shell 预览处理器要求 STA，并且跨进程处理器的调用依赖消息泵；只能在 GUI 线程 attach。
///  - 容器/窗口的几何、可见性变化都由本类自行跟踪并同步 SetRect，调用方只需给一次容器。
///  - 只保存裸指针但通过 destroyed 信号兜底：容器或窗口销毁时自动 detach，不留悬空 HWND。
class PreviewHost : public QObject
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(State state READ state NOTIFY stateChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY stateChanged)

public:
    enum State { Idle, Previewing, Unsupported, Failed };
    Q_ENUM(State)

    explicit PreviewHost(QObject *parent = nullptr);
    ~PreviewHost() override;

    State state() const { return m_state; }
    QString statusText() const { return m_statusText; }

    /// 在 container 区域内显示 path 的原生预览；返回 false 时调用方必须回退到自己的预览实现，
    /// 且不会留下任何子窗口（Unsupported=系统没有处理器，Failed=有处理器但启动失败）。
    /// 对同一容器重复调用会先完整释放旧处理器，属于安全操作。
    Q_INVOKABLE bool attach(QQuickItem *container, const QString &path);
    Q_INVOKABLE void detach();

    /// 原生宿主窗口句柄（探针与自测用；未 attach 时返回 0）。
    /// 多实例池靠它做 IsWindow 生命周期断言，不需要把 windows.h 泄漏到头文件。
    Q_INVOKABLE quintptr hostWindowHandle() const;

signals:
    void stateChanged();
    /// 原生子窗口的屏幕几何变了：预览池据此重排 z-order，避免后 attach 的槽位总是盖在上面。
    void geometryChanged();

private:
    void setState(State state, const QString &status);

    class Private;
    std::unique_ptr<Private> d;
    State m_state = Idle;
    QString m_statusText;
};
