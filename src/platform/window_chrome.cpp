#include "platform/window_chrome.h"

#include <QCoreApplication>
#include <QQuickWindow>
#include <QtGlobal>

#ifdef Q_OS_WIN

#    include <QAbstractNativeEventFilter>
#    include <QGuiApplication>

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

/// frameless 窗口的四边/四角热区（物理像素）。Qt 的 frameless 窗口没有 WS_THICKFRAME，
/// 系统不会自己给缩放边，只能在 WM_NCHITTEST 里自己回答。
constexpr int kResizeBorder = 6;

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

/// WM_NCHITTEST 拦截器：只处理自绘标题栏窗口的边框缩放，其余一律放行给 Qt。
/// 这样不需要在 QML 里铺一圈 MouseArea，滚动/点击热区也不会被吞掉。
class FramelessResizeFilter : public QAbstractNativeEventFilter
{
public:
    bool nativeEventFilter(const QByteArray &eventType, void *message, qintptr *result) override
    {
        if (eventType != QByteArrayLiteral("windows_generic_MSG")
            && eventType != QByteArrayLiteral("windows_dispatcher_MSG")) {
            return false;
        }
        auto *msg = static_cast<MSG *>(message);
        if (msg->message != WM_NCHITTEST) {
            return false;
        }
        QWindow *window = windowForHandle(reinterpret_cast<quintptr>(msg->hwnd));
        if (window == nullptr || window->visibility() == QWindow::Maximized
            || window->visibility() == QWindow::FullScreen) {
            return false;
        }
        if (!(window->flags() & Qt::FramelessWindowHint)) {
            return false;
        }

        RECT rect{};
        if (!GetWindowRect(msg->hwnd, &rect)) {
            return false;
        }
        // 命中测试用屏幕坐标（lParam 已含虚拟屏偏移）。
        const int x = GET_X_LPARAM(msg->lParam);
        const int y = GET_Y_LPARAM(msg->lParam);
        const int left = rect.left;
        const int top = rect.top;
        const int right = rect.right;
        const int bottom = rect.bottom;

        const bool onLeft = x >= left && x < left + kResizeBorder;
        const bool onRight = x <= right - 1 && x > right - 1 - kResizeBorder;
        const bool onTop = y >= top && y < top + kResizeBorder;
        const bool onBottom = y <= bottom - 1 && y > bottom - 1 - kResizeBorder;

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
};

FramelessResizeFilter &resizeFilter()
{
    static FramelessResizeFilter filter;
    return filter;
}

} // namespace

#endif // Q_OS_WIN

WindowChrome::WindowChrome(QObject *parent)
    : QObject(parent)
{
#ifdef Q_OS_WIN
    // 过滤器只需要装一次；放在构造函数里而不是静态初始化，保证 QCoreApplication 已经存在。
    static bool installed = false;
    if (!installed) {
        installed = true;
        QCoreApplication::instance()->installNativeEventFilter(&resizeFilter());
    }
#endif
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
    if (window->visibility() == QWindow::Maximized) {
        window->showNormal();
    } else {
        window->showMaximized();
    }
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

#ifdef Q_OS_WIN
/// 首次构造 WindowChrome 时挂上原生事件过滤器；只在 GUI 线程安装一次，随进程存活。
static const bool g_filterInstalled = []() {
    QCoreApplication::instance()->installNativeEventFilter(&resizeFilter());
    return true;
}();
#else
static const bool g_filterInstalled = false;
#endif