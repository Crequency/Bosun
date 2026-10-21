#pragma once

#include <QObject>
#include <QtQml/qqmlregistration.h>

class QQuickWindow;

/// 自绘标题栏需要的最小窗口操作。
///
/// 为什么需要这层包装：QWindow::startSystemMove / startSystemResize 不是 Q_INVOKABLE，QML 调不到；
/// 而自己搬坐标会丢掉 Aero Snap、跨屏拖动、系统最小尺寸、最大化动画这些原生行为。
///
/// 约束：
///  - 只接受已创建的顶层窗口；window 为空时全部静默忽略，不会崩。
///  - startSystemMove 必须在鼠标按下的同一次事件里调用：Qt 把这次按下交给系统的移动循环，
///    调用后不要再在同一事件里改窗口几何。
///  - --native-frame 下调用同样安全：系统用自己的标题栏，这些操作只是多余。
class WindowChrome : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit WindowChrome(QObject *parent = nullptr);

    /// 把当前这次按下交给系统的窗口移动循环（保留 Aero Snap 等原生行为）。
    Q_INVOKABLE void startSystemMove(QQuickWindow *window);

    /// edges 取 Qt::Edges 的位掩码（Qt.LeftEdge / Qt.TopEdge / ...），由系统负责缩放。
    Q_INVOKABLE void startSystemResize(QQuickWindow *window, int edges);

    Q_INVOKABLE void minimize(QQuickWindow *window);
    Q_INVOKABLE void toggleMaximize(QQuickWindow *window);
    Q_INVOKABLE void close(QQuickWindow *window);
    Q_INVOKABLE bool isMaximized(QQuickWindow *window) const;
};
