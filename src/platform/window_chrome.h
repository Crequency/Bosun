#pragma once

#include <QObject>
#include <QtQml/qqmlregistration.h>

class QQuickWindow;

namespace bosun::platform
{

/// 给 frameless 窗口补上系统窗口装饰（仅 Windows）：DWM 阴影、圆角、Snap Layouts 悬停面板、
/// 最小化/最大化动画，以及窗口 Active 时的系统强调色边框。
///
/// 为什么需要它：Qt 的 frameless 窗口是 WS_POPUP，DWM 既不画阴影/圆角，也不给贴靠布局。
/// 做法是把窗口样式补成标准可缩放窗口（WS_THICKFRAME | WS_CAPTION），再用 WndProc 子类化
/// 接管 WM_NCCALCSIZE（客户区覆盖整窗）——DWM 仍按"有边框窗口"绘制装饰，客户区仍然是
/// 应用自己的内容；WM_NCHITTEST 负责缩放边与最大化按钮的 HTMAXBUTTON。
///
/// 关键取舍（都是实测结论，细节见 docs/notes-mica.md 第 11 节）：
///  - 必须用 SetWindowLongPtr(GWLP_WNDPROC) 子类化，不能挂在 QAbstractNativeEventFilter 上：
///    过滤器截 WM_NCCALCSIZE 会让 Qt 错过最大化时的尺寸变化，QML 不重排。
///  - 最大化/还原用系统 ShowWindow，不用 QWindow::showMaximized()（后者不同步 QWindow 尺寸）。
///  - 补样式不会破坏 WS_EX_LAYERED，所以 Mica 与这些装饰可以同时存在。
///
/// 约束：
///  - 必须在窗口 show 之后调用（需要原生 HWND）；之后不要再改 Qt 的 window flags，
///    改 flags 会让 Qt 重建窗口、装饰随之丢失。
///  - 只对 frameless 窗口生效；--native-frame 下系统自己就有装饰，不该调用。
///  - 非 Windows / 窗口为空 / 系统拒绝时返回 false，窗口保持原样，不崩。
bool enableSystemDecorations(QQuickWindow *window);

} // namespace bosun::platform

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
