#include "platform/window_chrome.h"

#include "platform/mica_effect.h"

#include <QCoreApplication>
#include <QQuickWindow>
#include <QThread>
#include <QtGlobal>

#ifdef Q_OS_WIN

#    include <QGuiApplication>
#    include <QHash>
#    include <QSet>

#    ifndef WIN32_LEAN_AND_MEAN
#        define WIN32_LEAN_AND_MEAN
#    endif
#    ifndef NOMINMAX
#        define NOMINMAX
#    endif
#    include <windows.h>
#    include <windowsx.h>

namespace
{

/// 窗口四边/四角缩放热区（物理像素）。装饰之后客户区覆盖了整窗，
/// 系统默认的边框命中被 WM_NCCALCSIZE 抹掉了，只能自己回答。
constexpr int kResizeBorder = 6;

/// Main.qml 标题栏右侧 caption 按钮的布局：CaptionButton 46×32、右 6、上 8（48 高的标题栏里居中）、
/// 间距 8。QML 不归本模块改，所以按约定写死常量；布局改了必须同步，否则 Snap Layouts
/// 的悬停热区会错位。
constexpr int kCaptionButtonWidth = 46;
constexpr int kCaptionButtonHeight = 32;
constexpr int kCaptionButtonSpacing = 8;
constexpr int kCaptionRightMargin = 6;
constexpr int kCaptionTopMargin = 8;

QSet<quintptr> &decoratedHandles()
{
    static QSet<quintptr> handles;
    return handles;
}

/// 被替换掉的原窗口过程（Qt 的），所有不处理的消息都链式交回给它。
QHash<quintptr, WNDPROC> &originalProcedures()
{
    static QHash<quintptr, WNDPROC> procedures;
    return procedures;
}

QWindow *windowForHandle(quintptr handle)
{
    const auto windows = QGuiApplication::topLevelWindows();
    for (QWindow *window : windows) {
        if (window->winId() == reinterpret_cast<WId>(handle)) {
            return window;
        }
    }
    return nullptr;
}

/// 最大化/还原与激活状态变化时刷新 DWM 边框属性。
/// 最大化的窗口贴着屏幕边缘：必须去掉边框、切成直角，否则边缘会露出 1~2 px 亮线。
void updateFrameState(QWindow *window)
{
    if (window == nullptr) {
        return;
    }
    const bool maximized = window->visibility() == QWindow::Maximized;
    bosun::platform::setRoundedCorners(window, !maximized);
    if (maximized) {
        bosun::platform::setWindowBorder(window, bosun::platform::WindowBorder::None);
    } else {
        bosun::platform::setWindowBorder(window,
                                         window->isActive() ? bosun::platform::WindowBorder::Accent
                                                            : bosun::platform::WindowBorder::Default);
    }
}

/// 最大化按钮的 HTMAXBUTTON：只有把这一块交还给系统，Win11 才会在悬停时弹 Snap Layouts。
/// 最大化状态下没有贴靠面板（按钮变成还原），交回 Qt 处理。
bool hitTestMaximizeButton(QWindow *window, HWND hwnd, LPARAM lParam, qintptr *result)
{
    if ((window->flags() & Qt::FramelessWindowHint) == 0
        || window->visibility() == QWindow::Maximized
        || window->visibility() == QWindow::FullScreen) {
        return false;
    }

    POINT point{GET_X_LPARAM(lParam), GET_Y_LPARAM(lParam)};
    if (!ScreenToClient(hwnd, &point)) {
        return false;
    }
    RECT client{};
    if (!GetClientRect(hwnd, &client)) {
        return false;
    }

    const qreal dpr = window->devicePixelRatio();
    const int buttonWidth = qRound(kCaptionButtonWidth * dpr);
    const int buttonHeight = qRound(kCaptionButtonHeight * dpr);
    const int spacing = qRound(kCaptionButtonSpacing * dpr);
    const int rightMargin = qRound(kCaptionRightMargin * dpr);
    const int top = qRound(kCaptionTopMargin * dpr);

    // 从右往左：关闭、最大化、最小化。
    const int maximizeRight = client.right - rightMargin - buttonWidth - spacing;
    const int maximizeLeft = maximizeRight - buttonWidth;
    if (point.x >= maximizeLeft && point.x < maximizeRight && point.y >= top
        && point.y < top + buttonHeight) {
        *result = HTMAXBUTTON;
        return true;
    }
    return false;
}

/// 四边/四角缩放。客户区坐标（装饰后客户区 = 整窗），全部用物理像素。
bool hitTestResizeBorder(QWindow *window, HWND hwnd, LPARAM lParam, qintptr *result)
{
    if ((window->flags() & Qt::FramelessWindowHint) == 0
        || window->visibility() == QWindow::Maximized
        || window->visibility() == QWindow::FullScreen) {
        return false;
    }

    POINT point{GET_X_LPARAM(lParam), GET_Y_LPARAM(lParam)};
    if (!ScreenToClient(hwnd, &point)) {
        return false;
    }
    RECT client{};
    if (!GetClientRect(hwnd, &client)) {
        return false;
    }

    const bool onLeft = point.x >= client.left && point.x < client.left + kResizeBorder;
    const bool onRight = point.x < client.right && point.x >= client.right - kResizeBorder;
    const bool onTop = point.y >= client.top && point.y < client.top + kResizeBorder;
    const bool onBottom = point.y < client.bottom && point.y >= client.bottom - kResizeBorder;

    if (!onLeft && !onRight && !onTop && !onBottom) {
        return false;
    }

    if (onTop && onLeft) {
        *result = HTTOPLEFT;
    } else if (onTop && onRight) {
        *result = HTTOPRIGHT;
    } else if (onBottom && onLeft) {
        *result = HTBOTTOMLEFT;
    } else if (onBottom && onRight) {
        *result = HTBOTTOMRIGHT;
    } else if (onLeft) {
        *result = HTLEFT;
    } else if (onRight) {
        *result = HTRIGHT;
    } else if (onTop) {
        *result = HTTOP;
    } else {
        *result = HTBOTTOM;
    }
    return true;
}

/// 自定义窗口过程：用子类化（而不是 QAbstractNativeEventFilter）接管 NC 计算。
/// 过滤器会在 Qt 处理窗口消息之前截走 WM_NCCALCSIZE，实测会让 Qt 错过那次尺寸变化
/// （最大化后 QWindow 停在旧尺寸、QML 不重排）；子类化只改客户区，其余消息原样交回 Qt。
LRESULT CALLBACK chromeWindowProc(HWND hwnd, UINT message, WPARAM wParam, LPARAM lParam)
{
    const quintptr handle = reinterpret_cast<quintptr>(hwnd);
    const auto previous = originalProcedures().value(handle, nullptr);
    QWindow *window = windowForHandle(handle);

    switch (message) {
    case WM_NCCALCSIZE:
        if (wParam == TRUE) {
            auto *params = reinterpret_cast<NCCALCSIZE_PARAMS *>(lParam);
            RECT windowRect{};
            if (params == nullptr || !GetWindowRect(hwnd, &windowRect)) {
                break;
            }
            // 客户区覆盖整窗：DWM 仍按"有边框窗口"画阴影/圆角/贴靠布局。
            params->rgrc[0] = windowRect;
            if (IsZoomed(hwnd)) {
                MONITORINFO monitor{};
                monitor.cbSize = sizeof(monitor);
                if (GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &monitor)) {
                    params->rgrc[0] = monitor.rcWork;
                }
            }
            return 0;
        }
        break;
    case WM_NCHITTEST: {
        qintptr hit = HTCLIENT;
        if (window != nullptr && hitTestMaximizeButton(window, hwnd, lParam, &hit)) {
            return hit;
        }
        if (window != nullptr && hitTestResizeBorder(window, hwnd, lParam, &hit)) {
            return hit;
        }
        break;
    }
    case WM_WINDOWPOSCHANGED:
    case WM_ACTIVATE:
    case WM_DWMCOLORIZATIONCOLORCHANGED: {
        // 先让 Qt 处理（激活状态、几何都要更新），再按最新状态刷新 DWM 边框属性。
        const LRESULT result = previous != nullptr
                                   ? CallWindowProcW(previous, hwnd, message, wParam, lParam)
                                   : DefWindowProcW(hwnd, message, wParam, lParam);
        updateFrameState(window);
        return result;
    }
    default:
        break;
    }

    if (previous != nullptr) {
        return CallWindowProcW(previous, hwnd, message, wParam, lParam);
    }
    return DefWindowProcW(hwnd, message, wParam, lParam);
}

} // namespace

namespace bosun::platform
{

bool enableSystemDecorations(QQuickWindow *window)
{
    if (window == nullptr) {
        return false;
    }
    if (window->thread() != QThread::currentThread()) {
        qWarning().noquote() << "[chrome] enableSystemDecorations 必须在窗口所属线程调用";
        return false;
    }
    if ((window->flags() & Qt::FramelessWindowHint) == 0) {
        // 原生标题栏已经有系统装饰，重复补样式只会打架。
        return false;
    }

    const HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (hwnd == nullptr) {
        qWarning().noquote() << "[chrome] 窗口没有原生句柄，跳过系统装饰";
        return false;
    }

    const quintptr handle = reinterpret_cast<quintptr>(hwnd);
    decoratedHandles().insert(handle);

    // 先换窗口过程：后面的 SetWindowPos(SWP_FRAMECHANGED) 会立刻触发 WM_NCCALCSIZE。
    const auto previous = reinterpret_cast<WNDPROC>(
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, reinterpret_cast<LONG_PTR>(&chromeWindowProc)));
    if (previous != nullptr) {
        originalProcedures().insert(handle, previous);
    }

    // WS_POPUP 换成标准可缩放窗口，DWM 才会画阴影/圆角/贴靠布局；客户区由上面的
    // WM_NCCALCSIZE 扩回整窗，所以不会出现原生标题栏。
    LONG_PTR style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    style &= ~static_cast<LONG_PTR>(WS_POPUP);
    style |= WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
    SetWindowLongPtrW(hwnd, GWL_STYLE, style);
    SetWindowPos(hwnd, nullptr, 0, 0, 0, 0,
                 SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);

    if (!setRoundedCorners(window, true)) {
        qWarning().noquote() << "[chrome] 系统不支持圆角属性（需要 Win11 22000+），窗口保持直角";
    }
    setWindowBorder(window, window->isActive() ? WindowBorder::Accent : WindowBorder::Default);
    return true;
}

} // namespace bosun::platform

#else // Q_OS_WIN

namespace bosun::platform
{

bool enableSystemDecorations(QQuickWindow *)
{
    // 非 Windows 平台没有 DWM 装饰，窗口保持 Qt 的默认外观。
    return false;
}

} // namespace bosun::platform

#endif // Q_OS_WIN

WindowChrome::WindowChrome(QObject *parent)
    : QObject(parent)
{
}

void WindowChrome::startSystemMove(QQuickWindow *window)
{
    if (window == nullptr) {
        return;
    }
    window->startSystemMove();
}

void WindowChrome::startSystemResize(QQuickWindow *window, int edges)
{
    if (window == nullptr) {
        return;
    }
    window->startSystemResize(Qt::Edges(edges));
}

void WindowChrome::minimize(QQuickWindow *window)
{
    if (window != nullptr) {
        window->showMinimized();
    }
}

void WindowChrome::toggleMaximize(QQuickWindow *window)
{
    if (window == nullptr) {
        return;
    }
#ifdef Q_OS_WIN
    // 补过系统装饰的窗口上，Qt 的 frameless 最大化只改原生 HWND、不同步 QWindow，
    // QML 会停在旧尺寸。直接走系统最大化（ShowWindow）：Windows 会发 WM_SIZE(SIZE_MAXIMIZED)，
    // Qt 自己把窗口状态和尺寸一起更新，最大化/还原动画也交回系统。
    const HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (hwnd == nullptr) {
        return;
    }
    ShowWindow(hwnd, IsZoomed(hwnd) ? SW_RESTORE : SW_MAXIMIZE);
#else
    if (window->visibility() == QWindow::Maximized) {
        window->showNormal();
    } else {
        window->showMaximized();
    }
#endif
}

void WindowChrome::close(QQuickWindow *window)
{
    if (window != nullptr) {
        window->close();
    }
}

bool WindowChrome::isMaximized(QQuickWindow *window) const
{
    return window != nullptr && window->visibility() == QWindow::Maximized;
}
