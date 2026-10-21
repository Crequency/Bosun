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

/// 窗口四边/四角缩放热区（DIP）。装饰之后客户区覆盖了整窗，系统默认的边框命中被
/// WM_NCCALCSIZE 抹掉了，只能自己回答；8 DIP 是 Windows 常见的缩放边宽度。
constexpr int kResizeBorderDip = 8;

/// 系统原生 caption 按钮的布局（DIP）。Win11 的 caption 按钮不用 SM_CXSIZE 那套旧度量：
/// 实机像素测量得到每个 46×32、右起依次关闭/最大化/最小化、右边距约 8 DIP（窗口边框宽度）、
/// 顶边贴客户区顶边。最大化时窗口矩形比工作区外扩一圈，按钮会跟着贴到屏幕右缘。
constexpr int kCaptionButtonWidthDip = 46;
constexpr int kCaptionButtonHeightDip = 32;
constexpr int kCaptionRightMarginDip = 8;
/// Main.qml 标题栏右侧给原生按钮预留的宽度（3 × 46 + 余量）。
constexpr int kCaptionStripWidthDip = 150;
/// Main.qml 的 header 高度，HTCAPTION 只在这个高度内生效。
constexpr int kTitleBarHeightDip = 48;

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

/// 原生 caption 按钮在客户区坐标系里的位置。客户区覆盖整窗（WM_NCCALCSIZE 的结果），
/// 所以客户区坐标与窗口坐标只差一个原点；按钮右边缘按窗口矩形算，最大化时窗口外扩的一圈
/// 刚好让按钮贴到屏幕右缘。
struct CaptionMetrics
{
    int closeRight = 0;
    int stripLeft = 0;
    int stripRight = 0;
    int buttonWidth = 0;
    int buttonHeight = 0;
};

bool captionMetrics(QWindow *window, HWND hwnd, CaptionMetrics *metrics)
{
    if (window == nullptr || metrics == nullptr) {
        return false;
    }
    RECT windowRect{};
    if (!GetWindowRect(hwnd, &windowRect)) {
        return false;
    }
    POINT clientOrigin{0, 0};
    if (!ClientToScreen(hwnd, &clientOrigin)) {
        return false;
    }

    const qreal dpr = window->devicePixelRatio();
    metrics->buttonWidth = qRound(kCaptionButtonWidthDip * dpr);
    metrics->buttonHeight = qRound(kCaptionButtonHeightDip * dpr);
    metrics->stripRight = windowRect.right - clientOrigin.x;
    metrics->stripLeft = metrics->stripRight - qRound(kCaptionStripWidthDip * dpr);
    metrics->closeRight = metrics->stripRight - qRound(kCaptionRightMarginDip * dpr);
    return true;
}

enum class CaptionButton
{
    None,
    Minimize,
    Maximize,
    Close
};

/// point 是客户区坐标（物理像素）。三键紧邻、右起关闭/最大化/最小化。
CaptionButton captionButtonAt(const CaptionMetrics &metrics, const POINT &point)
{
    if (point.y < 0 || point.y >= metrics.buttonHeight) {
        return CaptionButton::None;
    }
    const int closeLeft = metrics.closeRight - metrics.buttonWidth;
    const int maximizeLeft = closeLeft - metrics.buttonWidth;
    const int minimizeLeft = maximizeLeft - metrics.buttonWidth;
    if (point.x >= closeLeft && point.x < metrics.closeRight) {
        return CaptionButton::Close;
    }
    if (point.x >= maximizeLeft && point.x < closeLeft) {
        return CaptionButton::Maximize;
    }
    if (point.x >= minimizeLeft && point.x < maximizeLeft) {
        return CaptionButton::Minimize;
    }
    return CaptionButton::None;
}

/// 四边/四角缩放（只在非最大化/全屏时生效）。point 是客户区坐标（物理像素），
/// 热区限定在最外 8 DIP，避免吞掉 caption 按钮和标题栏的点击。
bool resizeBorderHit(QWindow *window, const RECT &client, const POINT &point, qintptr *result)
{
    if ((window->flags() & Qt::FramelessWindowHint) == 0
        || window->visibility() == QWindow::Maximized
        || window->visibility() == QWindow::FullScreen) {
        return false;
    }

    const int border = qRound(kResizeBorderDip * window->devicePixelRatio());
    const bool onLeft = point.x >= client.left && point.x < client.left + border;
    const bool onRight = point.x < client.right && point.x >= client.right - border;
    const bool onTop = point.y >= client.top && point.y < client.top + border;
    const bool onBottom = point.y < client.bottom && point.y >= client.bottom - border;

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
        if (window == nullptr || (window->flags() & Qt::FramelessWindowHint) == 0) {
            break;
        }
        POINT point{GET_X_LPARAM(lParam), GET_Y_LPARAM(lParam)};
        if (!ScreenToClient(hwnd, &point)) {
            break;
        }
        RECT client{};
        if (!GetClientRect(hwnd, &client)) {
            break;
        }

        // 1) 边框缩放优先（最外 8 DIP）；最大化/全屏时自动跳过。
        qintptr hit = HTCLIENT;
        if (resizeBorderHit(window, client, point, &hit)) {
            return hit;
        }

        // 2) 原生 caption 按钮：DWM 画在右上角，点击必须交回系统执行
        //    SC_CLOSE / SC_MINIMIZE / SC_MAXIMIZE（最大化时系统会当成还原）。
        CaptionMetrics metrics;
        if (!captionMetrics(window, hwnd, &metrics)) {
            break;
        }
        switch (captionButtonAt(metrics, point)) {
        case CaptionButton::Close:
            return HTCLOSE;
        case CaptionButton::Maximize:
            return HTMAXBUTTON;
        case CaptionButton::Minimize:
            return HTMINBUTTON;
        case CaptionButton::None:
            break;
        }

        // 3) 右侧给原生按钮预留的空白条：交给系统当标题栏，拖动/双击最大化走原生行为。
        //    其余标题栏不能返回 HTCAPTION —— Main.qml 的 header 里还有搜索框和品牌按钮，
        //    返回 HTCAPTION 会把它们变成纯拖动区。
        if (point.y >= 0 && point.y < qRound(kTitleBarHeightDip * window->devicePixelRatio())
            && point.x >= metrics.stripLeft && point.x < metrics.stripRight) {
            return HTCAPTION;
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
