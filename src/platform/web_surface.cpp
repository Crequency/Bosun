#include "platform/web_surface.h"

#include "platform/pdf_render.h"
#include "platform/webview2_abi.h"

#include <QCoreApplication>
#include <QBuffer>
#include <QDateTime>
#include <QDir>
#include <QEventLoop>
#include <QFile>
#include <QFileInfo>
#include <QImage>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QPointer>
#include <QQuickItem>
#include <QQuickWindow>
#include <QTimer>
#include <QThread>
#include <QUrl>
#include <QUrlQuery>
#include <QVariantList>
#include <QVariantMap>

#include <windows.h>
#include <psapi.h>
#include <shlwapi.h>

#include <cstring>
#include <functional>
#include <thread>
#include <vector>
#include <memory>

namespace {

/// P2 空闲销毁：面板可见但 5 分钟无活动，或不可见 1 分钟，就整个拆掉 WebView2。
constexpr qint64 kIdleDestroyMs = 5 * 60 * 1000;
constexpr qint64 kHiddenDestroyMs = 60 * 1000;
const GUID kIidController3 = {0xf9614724, 0x5d2b, 0x41dc, {0xae, 0xf7, 0x73, 0xd6, 0x2b, 0x51, 0x54, 0x3b}};

QString fromWide(const wchar_t *text)
{
    return text != nullptr ? QString::fromWCharArray(text) : QString();
}

std::wstring toWide(const QString &text)
{
    return text.toStdWString();
}

qint64 currentRss()
{
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    using GetProcessMemoryInfoFn = BOOL(WINAPI *)(HANDLE, PROCESS_MEMORY_COUNTERS *, DWORD);
    GetProcessMemoryInfoFn function = nullptr;
    if (kernel != nullptr) {
        const FARPROC address = GetProcAddress(kernel, "K32GetProcessMemoryInfo");
        static_assert(sizeof(function) == sizeof(address), "FARPROC 必须与函数指针同宽");
        std::memcpy(&function, &address, sizeof(function));
    }
    if (function == nullptr) {
        return -1;
    }
    PROCESS_MEMORY_COUNTERS counters{};
    if (!function(GetCurrentProcess(), &counters, sizeof(counters))) {
        return -1;
    }
    return static_cast<qint64>(counters.WorkingSetSize);
}

QString contentTypeFor(const QString &path)
{
    const QString suffix = QFileInfo(path).suffix().toLower();
    if (suffix == QStringLiteral("html") || suffix == QStringLiteral("htm")) {
        return QStringLiteral("text/html; charset=utf-8");
    }
    if (suffix == QStringLiteral("js")) {
        return QStringLiteral("text/javascript; charset=utf-8");
    }
    if (suffix == QStringLiteral("css")) {
        return QStringLiteral("text/css; charset=utf-8");
    }
    if (suffix == QStringLiteral("png")) {
        return QStringLiteral("image/png");
    }
    if (suffix == QStringLiteral("jpg") || suffix == QStringLiteral("jpeg")) {
        return QStringLiteral("image/jpeg");
    }
    if (suffix == QStringLiteral("svg")) {
        return QStringLiteral("image/svg+xml");
    }
    if (suffix == QStringLiteral("pdf")) {
        return QStringLiteral("application/pdf");
    }
    if (suffix == QStringLiteral("mp4")) {
        return QStringLiteral("video/mp4");
    }
    return QStringLiteral("application/octet-stream");
}

QString jsonEscape(const QString &text)
{
    QString escaped = text;
    escaped.replace(QLatin1Char('\\'), QStringLiteral("\\\\"));
    escaped.replace(QLatin1Char('"'), QStringLiteral("\\\""));
    return escaped;
}

/// 白名单比较用的路径归一化：**所有路径与白名单根都走这里**。
/// cleanPath 之前先 fromNativeSeparators，保证正/反斜杠输入结果一致；
/// 然后去掉尾部多余分隔符（盘符根 "D:/" 保留成 "D:"，匹配时靠「前缀 + '/'」）。
QString normalizedPathForCompare(const QString &path)
{
    QString normalized = QDir::fromNativeSeparators(path.trimmed());
    normalized = QDir::cleanPath(normalized);
    while (normalized.size() > 2 && normalized.endsWith(QLatin1Char('/'))) {
        normalized.chop(1);
    }
    return normalized;
}

bool parseRange(const QString &header, qint64 total, qint64 *start, qint64 *end)
{
    static const QRegularExpression pattern(QStringLiteral("bytes=(\\d*)-(\\d*)"));
    const QRegularExpressionMatch match = pattern.match(header);
    if (!match.hasMatch()) {
        return false;
    }
    const QString startText = match.captured(1);
    const QString endText = match.captured(2);
    if (startText.isEmpty() && endText.isEmpty()) {
        return false;
    }
    if (startText.isEmpty()) {
        const qint64 suffix = endText.toLongLong();
        *start = qMax<qint64>(0, total - suffix);
        *end = total - 1;
        return true;
    }
    *start = startText.toLongLong();
    *end = endText.isEmpty() ? total - 1 : qMin(endText.toLongLong(), total - 1);
    return *start >= 0 && *start <= *end && *start < total;
}

QByteArray rangeSlice(const QByteArray &data, qint64 start, qint64 end)
{
    return data.mid(static_cast<int>(start), static_cast<int>(end - start + 1));
}

/// CapturePreview 的完成回调（异步一次）。
class CapturePreviewHandler : public ICoreWebView2CapturePreviewCompletedHandler
{
public:
    CapturePreviewHandler(HRESULT *result, bool *finished) : m_result(result), m_finished(finished) {}
    virtual ~CapturePreviewHandler() = default;

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **object) override
    {
        if (object == nullptr) {
            return E_POINTER;
        }
        *object = static_cast<ICoreWebView2CapturePreviewCompletedHandler *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++m_ref; }
    ULONG STDMETHODCALLTYPE Release() override
    {
        const ULONG remaining = --m_ref;
        if (remaining == 0) {
            delete this;
        }
        return remaining;
    }
    HRESULT STDMETHODCALLTYPE Invoke(HRESULT result) override
    {
        *m_result = result;
        *m_finished = true;
        return S_OK;
    }

private:
    LONG m_ref = 1;
    HRESULT *m_result = nullptr;
    bool *m_finished = nullptr;
};

} // namespace

struct WebSurface::Private
{
    using CreateEnvironmentFn = HRESULT(WINAPI *)(PCWSTR, PCWSTR, ICoreWebView2EnvironmentOptions *,
                                                  ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler *);

    class EnvironmentCompletedHandler;
    class ControllerCompletedHandler;
    class WebResourceRequestedHandler;
    class NavigationCompletedHandler;
    class AcceleratorKeyHandler;
    class WebMessageReceivedHandler;

    WebSurface *owner = nullptr;
    HMODULE loaderModule = nullptr;
    CreateEnvironmentFn createEnvironment = nullptr;
    ICoreWebView2Environment *environment = nullptr;
    ICoreWebView2Controller *controller = nullptr;
    ICoreWebView2Controller3 *controller3 = nullptr;
    ICoreWebView2 *webview = nullptr;

    EventRegistrationToken navigationToken{};
    EventRegistrationToken resourceToken{};
    EventRegistrationToken acceleratorToken{};
    EventRegistrationToken webMessageToken{};

    QPointer<QQuickItem> container;
    QPointer<QQuickWindow> window;
    QTimer *geometryTimer = nullptr;
    QRect boundsDip;
    double rasterScale = 1.0;

    // ---- DPI 诊断（task-72）----
    double rasterScaleRequested = 1.0; ///< 我方打算设置的 RasterizationScale
    double rasterScaleEffective = 1.0; ///< WebView2 读回的实际值（put 被忽略时会是 1.0）
    int boundsModeEffective = -1;      ///< COREWEBVIEW2_BOUNDS_MODE 读回值
    QString boundsModeName;
    HRESULT controller3QiResult = E_NOINTERFACE;
    QRect hwndRect;         ///< WebView 子窗口屏幕矩形（物理像素）
    QRect expectedPhysical; ///< DIP bounds 换算出的期望物理矩形
    QSize lastCaptureSize;  ///< captureToFile 输出的 PNG 尺寸（物理像素）
    QString lastCaptureError; ///< 最近一次 captureToFile 失败原因（超时/句柄/写盘）
    bool pageReady = false;   ///< 页面发过 {type:"ready"} 消息

    QStringList allowedRoots;
    QVariantList selection;
    /// 网络请求日志：结构化记录（url/range/status/bytes/contentRange），
    /// 以前的字符串拼接会把响应头塞进 URL（QString::arg 的 %N 二次替换）。
    QJsonArray requestLog;
    QString userDataDir;
    QString backendState = QStringLiteral("idle");
    bool ready = false;
    bool pendingNavigate = false;

    qint64 envCreateStarted = 0;
    qint64 envCreateMs = -1;
    qint64 navigationStarted = 0;
    qint64 navigationMs = -1;
    int commandCount = 0;
    int acceleratorCount = 0;
    qint64 rssBefore = 0;
    qint64 rssBlank = 0;

    // ---- P2 空闲销毁 / 生命周期计数 ----
    qint64 lastActivityMs = 0; ///< 最近一次「预览活动」时间（选择集/导航/页面消息）
    qint64 hiddenSinceMs = 0;  ///< 面板开始不可见的时间点（0 = 当前可见）
    int createCount = 0;       ///< 成功创建 controller 的次数
    int destroyCount = 0;      ///< 销毁 controller 的次数
    bool panelHidden = false;  ///< 面板当前是否不可见（用于 hidden→visible 跳变时的自动重建）
    QTimer *idleTimer = nullptr;
    QTimer *cleanupTimer = nullptr; ///< 异步重试删除 user data 目录（WebView2 子进程退出有延迟）

    QList<QMetaObject::Connection> geometryConnections;
    // 注意：WebView2 在 destroy 之后仍可能持有 handler 的引用并异步 Invoke/Release，
    // 所以 handler 不能用 unique_ptr 在 closeSurface 里 delete（会 UAF 崩溃）。
    // 这里用「退休容器」保活：对象只 new 不 delete，进程生命周期内泄漏几十字节/次，可接受。
    std::vector<void *> retiredHandlers;
    EnvironmentCompletedHandler *environmentHandler = nullptr;
    ControllerCompletedHandler *controllerHandler = nullptr;
    WebResourceRequestedHandler *resourceHandler = nullptr;
    NavigationCompletedHandler *navigationHandler = nullptr;
    AcceleratorKeyHandler *acceleratorHandler = nullptr;
    WebMessageReceivedHandler *webMessageHandler = nullptr;

    void attachContainer(QQuickItem *item);
    void scheduleGeometry();
    void updateGeometry();
    void applyBounds();
    void refreshWindowMetrics();
    void touchActivity();
    void maybeIdleDestroy();
    void ensureStarted();
    void startEnvironment();
    void onEnvironmentCreated(HRESULT result, ICoreWebView2Environment *created);
    void onControllerCreated(HRESULT result, ICoreWebView2Controller *created);
    void onNavigationCompleted(ICoreWebView2NavigationCompletedEventArgs *args);
    void onAcceleratorKey(ICoreWebView2AcceleratorKeyPressedEventArgs *args);
    void onWebMessage(ICoreWebView2WebMessageReceivedEventArgs *args);
    void serveResource(ICoreWebView2WebResourceRequestedEventArgs *args);
    void servePdfAsync(ICoreWebView2WebResourceRequestedEventArgs *args, const QString &path,
                       const QString &kind, int page, int width);
    void finishPdfResponse(ICoreWebView2WebResourceRequestedEventArgs *args,
                           ICoreWebView2Deferral *deferral, const QString &kind,
                           const QString &path, int page, int width, const QImage &image,
                           const QString &error, qint64 elapsedMs, int pages);
    void postSelection();
    void closeSurface(bool removeUserData);
    void setState(const QString &state);
    bool isPathAllowedInternal(const QString &absolutePath) const;
    QString acceleratorActionInternal(int virtualKey, bool control, bool alt, bool shift) const;
};

// ---- COM 回调：QueryInterface 返回自身（运行时只按自己的 IID 查询）----

class WebSurface::Private::EnvironmentCompletedHandler
    : public ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler
{
public:
    explicit EnvironmentCompletedHandler(Private *owner) : m_owner(owner) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **object) override
    {
        if (object == nullptr) {
            return E_POINTER;
        }
        *object = static_cast<ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++m_ref; }
    ULONG STDMETHODCALLTYPE Release() override { return --m_ref; }
    HRESULT STDMETHODCALLTYPE Invoke(HRESULT errorCode, ICoreWebView2Environment *result) override
    {
        m_owner->onEnvironmentCreated(errorCode, result);
        return S_OK;
    }

private:
    LONG m_ref = 1;
    Private *m_owner = nullptr;
};

class WebSurface::Private::ControllerCompletedHandler
    : public ICoreWebView2CreateCoreWebView2ControllerCompletedHandler
{
public:
    explicit ControllerCompletedHandler(Private *owner) : m_owner(owner) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **object) override
    {
        if (object == nullptr) {
            return E_POINTER;
        }
        *object = static_cast<ICoreWebView2CreateCoreWebView2ControllerCompletedHandler *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++m_ref; }
    ULONG STDMETHODCALLTYPE Release() override { return --m_ref; }
    HRESULT STDMETHODCALLTYPE Invoke(HRESULT errorCode, ICoreWebView2Controller *result) override
    {
        m_owner->onControllerCreated(errorCode, result);
        return S_OK;
    }

private:
    LONG m_ref = 1;
    Private *m_owner = nullptr;
};

class WebSurface::Private::WebResourceRequestedHandler
    : public ICoreWebView2WebResourceRequestedEventHandler
{
public:
    explicit WebResourceRequestedHandler(Private *owner) : m_owner(owner) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **object) override
    {
        if (object == nullptr) {
            return E_POINTER;
        }
        *object = static_cast<ICoreWebView2WebResourceRequestedEventHandler *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++m_ref; }
    ULONG STDMETHODCALLTYPE Release() override { return --m_ref; }
    HRESULT STDMETHODCALLTYPE Invoke(ICoreWebView2 *, ICoreWebView2WebResourceRequestedEventArgs *args) override
    {
        m_owner->serveResource(args);
        return S_OK;
    }

private:
    LONG m_ref = 1;
    Private *m_owner = nullptr;
};

class WebSurface::Private::NavigationCompletedHandler
    : public ICoreWebView2NavigationCompletedEventHandler
{
public:
    explicit NavigationCompletedHandler(Private *owner) : m_owner(owner) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **object) override
    {
        if (object == nullptr) {
            return E_POINTER;
        }
        *object = static_cast<ICoreWebView2NavigationCompletedEventHandler *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++m_ref; }
    ULONG STDMETHODCALLTYPE Release() override { return --m_ref; }
    HRESULT STDMETHODCALLTYPE Invoke(ICoreWebView2 *, ICoreWebView2NavigationCompletedEventArgs *args) override
    {
        m_owner->onNavigationCompleted(args);
        return S_OK;
    }

private:
    LONG m_ref = 1;
    Private *m_owner = nullptr;
};

class WebSurface::Private::AcceleratorKeyHandler
    : public ICoreWebView2AcceleratorKeyPressedEventHandler
{
public:
    explicit AcceleratorKeyHandler(Private *owner) : m_owner(owner) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **object) override
    {
        if (object == nullptr) {
            return E_POINTER;
        }
        *object = static_cast<ICoreWebView2AcceleratorKeyPressedEventHandler *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++m_ref; }
    ULONG STDMETHODCALLTYPE Release() override { return --m_ref; }
    HRESULT STDMETHODCALLTYPE Invoke(ICoreWebView2Controller *, ICoreWebView2AcceleratorKeyPressedEventArgs *args) override
    {
        m_owner->onAcceleratorKey(args);
        return S_OK;
    }

private:
    LONG m_ref = 1;
    Private *m_owner = nullptr;
};

class WebSurface::Private::WebMessageReceivedHandler
    : public ICoreWebView2WebMessageReceivedEventHandler
{
public:
    explicit WebMessageReceivedHandler(Private *owner) : m_owner(owner) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **object) override
    {
        if (object == nullptr) {
            return E_POINTER;
        }
        *object = static_cast<ICoreWebView2WebMessageReceivedEventHandler *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++m_ref; }
    ULONG STDMETHODCALLTYPE Release() override { return --m_ref; }
    HRESULT STDMETHODCALLTYPE Invoke(ICoreWebView2 *, ICoreWebView2WebMessageReceivedEventArgs *args) override
    {
        m_owner->onWebMessage(args);
        return S_OK;
    }

private:
    LONG m_ref = 1;
    Private *m_owner = nullptr;
};

// ---- Private 实现 ----

void WebSurface::Private::attachContainer(QQuickItem *item)
{
    for (const auto &connection : geometryConnections) {
        QObject::disconnect(connection);
    }
    geometryConnections.clear();
    container = item;
    window = item != nullptr ? item->window() : nullptr;
    if (item == nullptr) {
        return;
    }
    const auto schedule = [this]() { scheduleGeometry(); };
    geometryConnections << QObject::connect(item, &QQuickItem::xChanged, owner, schedule);
    geometryConnections << QObject::connect(item, &QQuickItem::yChanged, owner, schedule);
    geometryConnections << QObject::connect(item, &QQuickItem::widthChanged, owner, schedule);
    geometryConnections << QObject::connect(item, &QQuickItem::heightChanged, owner, schedule);
    geometryConnections << QObject::connect(item, &QQuickItem::visibleChanged, owner, schedule);
    geometryConnections << QObject::connect(item, &QQuickItem::windowChanged, owner, schedule);
    geometryConnections << QObject::connect(item, &QObject::destroyed, owner, [this]() {
        container = nullptr;
        window = nullptr;
        closeSurface(false);
    });
    if (window != nullptr) {
        geometryConnections << QObject::connect(window, &QWindow::screenChanged, owner, schedule);
        geometryConnections << QObject::connect(window, &QWindow::visibleChanged, owner, schedule);
    }
    updateGeometry();
}

void WebSurface::Private::scheduleGeometry()
{
    if (geometryTimer != nullptr) {
        geometryTimer->start();
    } else {
        updateGeometry();
    }
}

void WebSurface::Private::updateGeometry()
{
    if (container == nullptr || window == nullptr) {
        return;
    }
    // scene 坐标就是 DIP；不要乘 devicePixelRatio（那是 RasterizationScale 的事）。
    // 即使当前不可见也要算好 bounds：这样一开始可见就能立刻对上容器，不用等下一拍。
    const QRectF sceneRect =
        container->mapRectToScene(QRectF(0, 0, container->width(), container->height()));
    const QRect windowRect(0, 0, window->width(), window->height());
    const QRect dip = sceneRect.toAlignedRect().intersected(windowRect);
    if (dip.width() >= 1 && dip.height() >= 1) {
        boundsDip = dip;
        rasterScale = window->effectiveDevicePixelRatio();
        applyBounds();
    }
    const bool minimized = (window->windowState() & Qt::WindowMinimized) != 0;
    const bool visible = window->isVisible() && !minimized && container->isVisible()
                         && container->width() >= 1 && container->height() >= 1;
    if (!visible) {
        panelHidden = true;
    } else if (panelHidden) {
        // 面板从不可见恢复：如果空闲销毁过且已有选择集，立刻重建并重放。
        panelHidden = false;
        if (!ready && loaderModule == nullptr && !selection.isEmpty()) {
            pendingNavigate = true;
            ensureStarted();
            return;
        }
    }
    if (controller != nullptr) {
        controller->put_IsVisible(visible ? TRUE : FALSE);
    }
}

void WebSurface::Private::applyBounds()
{
    if (controller == nullptr) {
        return;
    }
    rasterScaleRequested = rasterScale;
    if (controller3 != nullptr && boundsModeEffective == COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS) {
        // 组合 B（本工程采用）：BoundsMode=USE_RAW_PIXELS，bounds 传物理像素（DIP×DPR）。
        // RasterizationScale 只用于渲染清晰度，不参与 bounds 换算。
        controller3->put_RasterizationScale(rasterScale);
        controller3->get_RasterizationScale(&rasterScaleEffective);
        const double scale = rasterScale > 0 ? rasterScale : 1.0;
        const RECT rect{qRound(boundsDip.left() * scale), qRound(boundsDip.top() * scale),
                        qRound((boundsDip.right() + 1) * scale),
                        qRound((boundsDip.bottom() + 1) * scale)};
        controller->put_Bounds(rect);
    } else if (controller3 != nullptr) {
        // 组合 A（保留的备选，不混用）：mode=USE_RASTERIZATION_SCALE，bounds 传 DIP。
        controller3->put_RasterizationScale(rasterScale);
        controller3->get_RasterizationScale(&rasterScaleEffective);
        const RECT rect{boundsDip.left(), boundsDip.top(), boundsDip.right() + 1,
                        boundsDip.bottom() + 1};
        controller->put_Bounds(rect);
    } else {
        // Controller3 缺失：只能按物理像素摆，渲染清晰度交给系统 DPI。
        const double scale = rasterScale > 0 ? rasterScale : 1.0;
        const RECT rect{qRound(boundsDip.left() * scale), qRound(boundsDip.top() * scale),
                        qRound((boundsDip.right() + 1) * scale),
                        qRound((boundsDip.bottom() + 1) * scale)};
        controller->put_Bounds(rect);
    }
    refreshWindowMetrics();
}

namespace {
struct ChildWindowSearch
{
    HWND parent = nullptr;
    HWND direct = nullptr; ///< 直接挂在父窗口下的 Chrome_WidgetWin（controller 宿主）
    HWND nested = nullptr; ///< 更深层的兜底候选
    QString directClass;
    QString nestedClass;
};

BOOL CALLBACK enumChildProc(HWND hwnd, LPARAM parameter)
{
    auto *search = reinterpret_cast<ChildWindowSearch *>(parameter);
    wchar_t className[128] = {};
    GetClassNameW(hwnd, className, 128);
    const QString name = QString::fromWCharArray(className);
    if (!name.contains(QStringLiteral("Chrome_WidgetWin"), Qt::CaseInsensitive)) {
        return TRUE;
    }
    RECT rect{};
    if (!GetWindowRect(hwnd, &rect) || rect.right <= rect.left) {
        return TRUE;
    }
    // WebView2 的 controller 宿主是父窗口的直接子窗口；只认直接子窗口，避免把浏览器
    // 进程里其它顶层/深层窗口（DevTools、渲染子窗口）当成渲染面。
    if (GetParent(hwnd) == search->parent) {
        if (search->direct == nullptr || name == QStringLiteral("Chrome_WidgetWin_1")) {
            search->direct = hwnd;
            search->directClass = name;
        }
    } else if (search->nested == nullptr) {
        search->nested = hwnd;
        search->nestedClass = name;
    }
    return TRUE;
}
} // namespace

void WebSurface::Private::refreshWindowMetrics()
{
    hwndRect = QRect();
    expectedPhysical = QRect();
    if (window == nullptr) {
        return;
    }
    const HWND parent = reinterpret_cast<HWND>(window->winId());
    POINT origin{0, 0};
    ClientToScreen(parent, &origin);
    const double effective = rasterScaleEffective > 0.0 ? rasterScaleEffective : rasterScale;
    expectedPhysical =
        QRect(origin.x + qRound(boundsDip.x() * effective),
              origin.y + qRound(boundsDip.y() * effective),
              qRound(boundsDip.width() * effective), qRound(boundsDip.height() * effective));

    ChildWindowSearch search;
    search.parent = parent;
    EnumChildWindows(parent, enumChildProc, reinterpret_cast<LPARAM>(&search));
    const HWND candidate = search.direct != nullptr ? search.direct : search.nested;
    if (candidate != nullptr) {
        RECT rect{};
        if (GetWindowRect(candidate, &rect)) {
            hwndRect = QRect(rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top);
        }
    }
}

void WebSurface::Private::setState(const QString &state)
{
    backendState = state;
    emit owner->stateChanged();
}

void WebSurface::Private::touchActivity()
{
    lastActivityMs = QDateTime::currentMSecsSinceEpoch();
}

void WebSurface::Private::maybeIdleDestroy()
{
    if (!ready || controller == nullptr) {
        return;
    }
    const qint64 now = QDateTime::currentMSecsSinceEpoch();
    // 注意：Windows 上最小化时 isVisible() 仍为 true，必须同时看 windowState()。
    const bool minimized = window != nullptr
                           && (window->windowState() & Qt::WindowMinimized) != 0;
    const bool hidden = window == nullptr || !window->isVisible() || minimized
                        || container == nullptr || !container->isVisible();
    if (hidden) {
        if (hiddenSinceMs == 0) {
            hiddenSinceMs = now;
        }
        if (now - hiddenSinceMs >= kHiddenDestroyMs) {
            closeSurface(true);
        }
        return;
    }
    hiddenSinceMs = 0;
    if (lastActivityMs > 0 && now - lastActivityMs >= kIdleDestroyMs) {
        closeSurface(true);
    }
}

void WebSurface::Private::ensureStarted()
{
    if (controller != nullptr || loaderModule != nullptr) {
        return;
    }
    if (container == nullptr || window == nullptr) {
        setState(QStringLiteral("failed: 还没有挂载容器"));
        return;
    }
    startEnvironment();
}

void WebSurface::Private::startEnvironment()
{
    rssBefore = currentRss();
    envCreateStarted = QDateTime::currentMSecsSinceEpoch();
    const QString loaderPath =
        QCoreApplication::applicationDirPath() + QStringLiteral("/WebView2Loader.dll");
    loaderModule = LoadLibraryW(toWide(loaderPath).c_str());
    if (loaderModule == nullptr) {
        setState(QStringLiteral("failed: 无法加载 WebView2Loader.dll（GetLastError=%1）")
                     .arg(GetLastError()));
        return;
    }
    const FARPROC address = GetProcAddress(loaderModule, "CreateCoreWebView2EnvironmentWithOptions");
    CreateEnvironmentFn create = nullptr;
    static_assert(sizeof(create) == sizeof(address), "FARPROC 必须与函数指针同宽");
    std::memcpy(&create, &address, sizeof(create));
    createEnvironment = create;
    if (createEnvironment == nullptr) {
        setState(QStringLiteral("failed: WebView2Loader.dll 缺少 CreateCoreWebView2EnvironmentWithOptions"));
        return;
    }

    const HRESULT comResult = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    if (FAILED(comResult) && comResult != RPC_E_CHANGED_MODE) {
        setState(QStringLiteral("failed: CoInitializeEx 0x%1")
                     .arg(static_cast<quint32>(comResult), 8, 16, QLatin1Char('0')));
        return;
    }

    userDataDir = QDir::tempPath()
                  + QStringLiteral("/bosun-webview-%1").arg(QCoreApplication::applicationPid());
    QDir().mkpath(userDataDir);

    setState(QStringLiteral("loading"));
    environmentHandler = new EnvironmentCompletedHandler(this);
    const HRESULT hr = createEnvironment(nullptr, toWide(userDataDir).c_str(), nullptr,
                                         environmentHandler);
    if (FAILED(hr)) {
        setState(QStringLiteral("failed: CreateCoreWebView2EnvironmentWithOptions 0x%1")
                     .arg(static_cast<quint32>(hr), 8, 16, QLatin1Char('0')));
    }
}

void WebSurface::Private::onEnvironmentCreated(HRESULT result, ICoreWebView2Environment *created)
{
    envCreateMs = QDateTime::currentMSecsSinceEpoch() - envCreateStarted;
    if (FAILED(result) || created == nullptr) {
        setState(QStringLiteral("failed: WebView2 环境创建失败 0x%1")
                     .arg(static_cast<quint32>(result), 8, 16, QLatin1Char('0')));
        return;
    }
    environment = created;
    environment->AddRef();
    if (container == nullptr || window == nullptr) {
        setState(QStringLiteral("failed: 容器已失效"));
        return;
    }
    controllerHandler = new ControllerCompletedHandler(this);
    const HRESULT hr = environment->CreateCoreWebView2Controller(
        reinterpret_cast<HWND>(window->winId()), controllerHandler);
    if (FAILED(hr)) {
        setState(QStringLiteral("failed: CreateCoreWebView2Controller 0x%1")
                     .arg(static_cast<quint32>(hr), 8, 16, QLatin1Char('0')));
    }
}

void WebSurface::Private::onControllerCreated(HRESULT result, ICoreWebView2Controller *created)
{
    if (FAILED(result) || created == nullptr) {
        setState(QStringLiteral("failed: WebView2 控制器创建失败 0x%1")
                     .arg(static_cast<quint32>(result), 8, 16, QLatin1Char('0')));
        return;
    }
    controller = created;
    controller->AddRef();
    ICoreWebView2Controller3 *controller3Interface = nullptr;
    controller3QiResult = controller->QueryInterface(kIidController3,
                                                     reinterpret_cast<void **>(&controller3Interface));
    if (SUCCEEDED(controller3QiResult)) {
        controller3 = controller3Interface;
        // 组合 A：DIP bounds + RasterizationScale。先关掉自动检测（否则它会在显示器切换时
        // 覆盖我们设的 scale），再显式设 USE_RASTERIZATION_SCALE，最后设 scale 并读回验证。
        // 组合 B：BoundsMode=USE_RAW_PIXELS，bounds 直接传物理像素。
        // task-72 实测：组合 A（USE_RASTERIZATION_SCALE + DIP bounds）在 WebView2 runtime
        // 156.0.4314.50 上只把「尺寸」乘了 RasterizationScale，「位置」仍按 DIP 数值摆，
        // 导致 150% 下子窗口位置偏左上（1139,81 而不是 1708,121）。所以固定用 B：
        // hwndRect 与 expectedPhysical 实测 0px 偏差。
        // RasterizationScale 在 B 里不影响 bounds 尺寸，但影响渲染位图清晰度，仍按 DPR 设置。
        controller3->put_ShouldDetectMonitorScaleChanges(FALSE);
        controller3->put_BoundsMode(COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS);
        COREWEBVIEW2_BOUNDS_MODE mode = COREWEBVIEW2_BOUNDS_MODE_USE_RAW_PIXELS;
        if (SUCCEEDED(controller3->get_BoundsMode(&mode))) {
            boundsModeEffective = static_cast<int>(mode);
            boundsModeName = mode == COREWEBVIEW2_BOUNDS_MODE_USE_RASTERIZATION_SCALE
                                 ? QStringLiteral("USE_RASTERIZATION_SCALE")
                                 : QStringLiteral("USE_RAW_PIXELS");
        }
        controller3->put_RasterizationScale(rasterScale);
        double readBack = 0.0;
        if (SUCCEEDED(controller3->get_RasterizationScale(&readBack))) {
            rasterScaleEffective = readBack;
        }
    }
    if (FAILED(controller->get_CoreWebView2(&webview)) || webview == nullptr) {
        setState(QStringLiteral("failed: get_CoreWebView2 失败"));
        return;
    }

    resourceHandler = new WebResourceRequestedHandler(this);
    navigationHandler = new NavigationCompletedHandler(this);
    acceleratorHandler = new AcceleratorKeyHandler(this);
    webMessageHandler = new WebMessageReceivedHandler(this);

    webview->AddWebResourceRequestedFilter(L"https://bosun.local/*",
                                           COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL);
    webview->add_WebResourceRequested(resourceHandler, &resourceToken);
    webview->add_NavigationCompleted(navigationHandler, &navigationToken);
    webview->add_WebMessageReceived(webMessageHandler, &webMessageToken);
    controller->add_AcceleratorKeyPressed(acceleratorHandler, &acceleratorToken);

    rssBlank = currentRss();
    ready = true;
    ++createCount;
    touchActivity();
    hiddenSinceMs = 0;
    updateGeometry();
    setState(QStringLiteral("ready"));

    if (pendingNavigate) {
        pendingNavigate = false;
        navigationStarted = QDateTime::currentMSecsSinceEpoch();
        webview->Navigate(L"https://bosun.local/app/index.html");
    }
    if (!selection.isEmpty()) {
        postSelection();
    }
}

void WebSurface::Private::onNavigationCompleted(ICoreWebView2NavigationCompletedEventArgs *args)
{
    if (args == nullptr) {
        return;
    }
    touchActivity();
    navigationMs = QDateTime::currentMSecsSinceEpoch() - navigationStarted;
    BOOL success = FALSE;
    args->get_IsSuccess(&success);
    QJsonObject navEntry;
    navEntry.insert(QStringLiteral("url"), QStringLiteral("(navigation)"));
    navEntry.insert(QStringLiteral("range"), QString());
    navEntry.insert(QStringLiteral("status"), 0);
    navEntry.insert(QStringLiteral("bytes"), 0);
    navEntry.insert(QStringLiteral("contentRange"), QString());
    navEntry.insert(QStringLiteral("note"),
                    QStringLiteral("navigation %1 ms success=%2")
                        .arg(navigationMs)
                        .arg(success != FALSE ? 1 : 0));
    requestLog.append(navEntry);
    // 页面脚本的 message 监听器在 DOM ready 后才挂上：导航完成后再补发一次选择集，
    // 否则首帧可能既没有选中文件、也没有 /file/... 请求（表现为 WebView 一片空白）。
    if (!selection.isEmpty()) {
        postSelection();
    }
    emit owner->stateChanged();
}

QString WebSurface::Private::acceleratorActionInternal(int virtualKey, bool control, bool alt,
                                                       bool shift) const
{
    const bool plain = !control && !alt && !shift;
    if (control && !alt && !shift) {
        if (virtualKey == 0x46) { // F
            return QStringLiteral("find");
        }
        if (virtualKey == 0x41) { // A
            return QStringLiteral("selectAll");
        }
    }
    if (alt && !control && !shift) {
        if (virtualKey == 0x25) { // Left
            return QStringLiteral("navBack");
        }
        if (virtualKey == 0x27) { // Right
            return QStringLiteral("navForward");
        }
    }
    if (plain) {
        if (virtualKey == 0x2E) { // Delete
            return QStringLiteral("delete");
        }
        if (virtualKey == 0x71) { // F2
            return QStringLiteral("rename");
        }
        if (virtualKey == 0x0D) { // Enter
            return QStringLiteral("open");
        }
        if (virtualKey == 0x08) { // Backspace
            return QStringLiteral("back");
        }
    }
    return {};
}

void WebSurface::Private::onAcceleratorKey(ICoreWebView2AcceleratorKeyPressedEventArgs *args)
{
    if (args == nullptr) {
        return;
    }
    COREWEBVIEW2_KEY_EVENT_KIND kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
    args->get_KeyEventKind(&kind);
    if (kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
        && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN) {
        args->put_Handled(FALSE);
        return;
    }
    UINT virtualKey = 0;
    args->get_VirtualKey(&virtualKey);
    const bool control = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
    const bool alt = (GetKeyState(VK_MENU) & 0x8000) != 0;
    const bool shift = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
    const QString action =
        acceleratorActionInternal(static_cast<int>(virtualKey), control, alt, shift);
    if (action.isEmpty()) {
        args->put_Handled(FALSE);
        return;
    }
    args->put_Handled(TRUE);
    ++acceleratorCount;
    emit owner->accelerator(action);
}

void WebSurface::Private::onWebMessage(ICoreWebView2WebMessageReceivedEventArgs *args)
{
    if (args == nullptr) {
        return;
    }
    touchActivity();
    LPWSTR jsonRaw = nullptr;
    QString json;
    if (SUCCEEDED(args->get_WebMessageAsJson(&jsonRaw)) && jsonRaw != nullptr) {
        json = fromWide(jsonRaw);
        CoTaskMemFree(jsonRaw);
    }
    const QJsonDocument document = QJsonDocument::fromJson(json.toUtf8());
    if (!document.isObject()) {
        return;
    }
    const QJsonObject message = document.object();
    const QString type = message.value(QStringLiteral("type")).toString();
    if (type == QStringLiteral("ready")) {
        pageReady = true;
        setState(QStringLiteral("ready"));
        // 页面脚本已就绪：把当前选择集补发给它（首次 navigate 时可能还没挂监听器）。
        if (!selection.isEmpty()) {
            postSelection();
        }
        return;
    }
    if (type == QStringLiteral("command")) {
        const QString name = message.value(QStringLiteral("name")).toString();
        QVariantMap payload;
        for (auto it = message.begin(); it != message.end(); ++it) {
            if (it.key() == QStringLiteral("type") || it.key() == QStringLiteral("name")) {
                continue;
            }
            payload.insert(it.key(), it.value().toVariant());
        }
        ++commandCount;
        emit owner->command(name, payload);
        return;
    }
    emit owner->stateChanged();
}

void WebSurface::Private::postSelection()
{
    if (webview == nullptr) {
        return;
    }
    QJsonObject message;
    message.insert(QStringLiteral("type"), QStringLiteral("selection"));
    message.insert(QStringLiteral("items"), QJsonArray::fromVariantList(selection));
    const QString json = QString::fromUtf8(QJsonDocument(message).toJson(QJsonDocument::Compact));
    webview->PostWebMessageAsJson(toWide(json).c_str());
}

bool WebSurface::Private::isPathAllowedInternal(const QString &absolutePath) const
{
    if (absolutePath.trimmed().isEmpty()) {
        return false;
    }
    // 待校验路径与白名单集合都过同一个归一化函数，避免一边正斜杠一边反斜杠时
    // 前缀比较失败（task-78 的 403 就是 /pdfthumb 传反斜杠路径触发的）。
    const QString candidate = normalizedPathForCompare(absolutePath);
    if (candidate.isEmpty() || !QDir::isAbsolutePath(candidate)) {
        return false;
    }
    for (const QString &root : allowedRoots) {
        const QString normalizedRoot = normalizedPathForCompare(root);
        if (normalizedRoot.isEmpty()) {
            continue;
        }
        if (candidate.compare(normalizedRoot, Qt::CaseInsensitive) == 0) {
            return true;
        }
        // 根匹配必须是「前缀 + 分隔符」：D:/Temp/Bosun-Test 不能放行 D:/Temp/Bosun-Test2。
        if (candidate.size() > normalizedRoot.size()
            && candidate.startsWith(normalizedRoot, Qt::CaseInsensitive)
            && candidate.at(normalizedRoot.size()) == QLatin1Char('/')) {
            return true;
        }
    }
    return false;
}

void WebSurface::Private::serveResource(ICoreWebView2WebResourceRequestedEventArgs *args)
{
    if (args == nullptr || environment == nullptr) {
        return;
    }
    ICoreWebView2WebResourceRequest *request = nullptr;
    if (FAILED(args->get_Request(&request)) || request == nullptr) {
        return;
    }
    LPWSTR uriRaw = nullptr;
    QString uri;
    if (SUCCEEDED(request->get_Uri(&uriRaw)) && uriRaw != nullptr) {
        uri = fromWide(uriRaw);
        CoTaskMemFree(uriRaw);
    }

    const QUrl url(uri);
    if (url.scheme() != QStringLiteral("https") || url.host() != QStringLiteral("bosun.local")) {
        request->Release();
        return;
    }
    const QString path = url.path();

    QByteArray body;
    QString contentType = QStringLiteral("application/octet-stream");
    int statusCode = 200;
    QString reason = QStringLiteral("OK");

    if (path == QStringLiteral("/app") || path == QStringLiteral("/app/")
        || path == QStringLiteral("/app/index.html")) {
        QFile file(QStringLiteral(":/qt/qml/Bosun/web/preview/index.html"));
        if (file.open(QIODevice::ReadOnly)) {
            body = file.readAll();
            contentType = QStringLiteral("text/html; charset=utf-8");
        } else {
            statusCode = 500;
            reason = QStringLiteral("Internal Server Error");
            body = "qrc index.html missing";
        }
    } else if (path.startsWith(QStringLiteral("/app/"))) {
        const QString relative = path.mid(5);
        QFile file(QStringLiteral(":/qt/qml/Bosun/web/preview/") + relative);
        if (file.open(QIODevice::ReadOnly)) {
            body = file.readAll();
            contentType = contentTypeFor(relative);
        } else {
            statusCode = 404;
            reason = QStringLiteral("Not Found");
            body = "not found";
            contentType = QStringLiteral("text/plain");
        }
    } else if (path.startsWith(QStringLiteral("/pdfthumb/"))
               || path.startsWith(QStringLiteral("/pdfinfo/"))) {
        // PDF 封面/信息端点：和 /file/ 共用同一套白名单；渲染走 deferral + 后台线程，
        // 资源回调立刻返回，不再阻塞 GUI（PdfRender 单页 600-1000ms）。
        const bool isThumb = path.startsWith(QStringLiteral("/pdfthumb/"));
        const QString encoded =
            QUrl::fromPercentEncoding(path.mid(isThumb ? 10 : 9).toUtf8());
        if (!isPathAllowedInternal(encoded)) {
            statusCode = 403;
            reason = QStringLiteral("Forbidden");
            body = "403 path is not under an allowed root";
            contentType = QStringLiteral("text/plain");
        } else {
            int pageIndex = 0;
            int targetWidth = 360;
            if (isThumb) {
                const QUrlQuery query(url);
                bool ok = false;
                const int queryPage = query.queryItemValue(QStringLiteral("page")).toInt(&ok);
                if (ok && queryPage >= 0) {
                    pageIndex = queryPage;
                }
                const int queryWidth = query.queryItemValue(QStringLiteral("w")).toInt(&ok);
                if (ok) {
                    targetWidth = qBound(160, queryWidth, 1200);
                }
            }
            servePdfAsync(args, encoded, isThumb ? QStringLiteral("thumb") : QStringLiteral("info"),
                          pageIndex, targetWidth);
            request->Release();
            return;
        }
    } else if (path.startsWith(QStringLiteral("/file/"))) {
        const QString decoded = QUrl::fromPercentEncoding(path.mid(6).toUtf8());
        if (!isPathAllowedInternal(decoded)) {
            statusCode = 403;
            reason = QStringLiteral("Forbidden");
            body = "403 path is not under an allowed root";
            contentType = QStringLiteral("text/plain");
        } else {
            QFile file(decoded);
            if (file.open(QIODevice::ReadOnly)) {
                body = file.readAll();
                contentType = contentTypeFor(decoded);
            } else {
                statusCode = 404;
                reason = QStringLiteral("Not Found");
                body = "not found";
                contentType = QStringLiteral("text/plain");
            }
        }
    } else {
        statusCode = 404;
        reason = QStringLiteral("Not Found");
        body = "not found";
        contentType = QStringLiteral("text/plain");
    }

    QString rangeHeader;
    ICoreWebView2HttpRequestHeaders *headers = nullptr;
    if (SUCCEEDED(request->get_Headers(&headers)) && headers != nullptr) {
        LPWSTR rangeRaw = nullptr;
        if (SUCCEEDED(headers->GetHeader(L"Range", &rangeRaw)) && rangeRaw != nullptr) {
            rangeHeader = fromWide(rangeRaw);
            CoTaskMemFree(rangeRaw);
        }
        headers->Release();
    }

    QByteArray payload = body;
    QString extraHeaders;
    qint64 rangeStart = -1;
    qint64 rangeEnd = -1;
    if (statusCode == 200 && !rangeHeader.isEmpty()) {
        qint64 start = 0;
        qint64 end = 0;
        if (parseRange(rangeHeader, body.size(), &start, &end)) {
            payload = rangeSlice(body, start, end);
            statusCode = 206;
            reason = QStringLiteral("Partial Content");
            rangeStart = start;
            rangeEnd = end;
            extraHeaders = QStringLiteral(",\"Content-Range\":\"bytes %1-%2/%3\"")
                               .arg(start)
                               .arg(end)
                               .arg(body.size());
        }
    }

    const QString headersJson =
        QStringLiteral("{\"Content-Type\":\"%1\",\"Cache-Control\":\"no-store\","
                       "\"Accept-Ranges\":\"bytes\",\"Content-Length\":\"%2\"%3}")
            .arg(jsonEscape(contentType))
            .arg(payload.size())
            .arg(extraHeaders);

    IStream *stream = SHCreateMemStream(reinterpret_cast<const BYTE *>(payload.constData()),
                                        static_cast<UINT>(payload.size()));
    if (stream == nullptr) {
        request->Release();
        return;
    }
    ICoreWebView2WebResourceResponse *response = nullptr;
    const HRESULT createResult = environment->CreateWebResourceResponse(
        stream, statusCode, toWide(reason).c_str(), toWide(headersJson).c_str(), &response);
    if (SUCCEEDED(createResult) && response != nullptr) {
        args->put_Response(response);
        response->Release();
    }
    stream->Release();
    request->Release();

    QJsonObject entry;
    entry.insert(QStringLiteral("url"), uri);
    entry.insert(QStringLiteral("range"), rangeHeader);
    entry.insert(QStringLiteral("status"), statusCode);
    entry.insert(QStringLiteral("bytes"), static_cast<int>(payload.size()));
    entry.insert(QStringLiteral("contentRange"),
                 rangeStart >= 0
                     ? QStringLiteral("bytes %1-%2/%3").arg(rangeStart).arg(rangeEnd).arg(body.size())
                     : QString());
    requestLog.append(entry);
}

void WebSurface::Private::servePdfAsync(
    ICoreWebView2WebResourceRequestedEventArgs *args, const QString &path, const QString &kind,
    int page, int width)
{
    if (args == nullptr) {
        return;
    }
    // 用 deferral 把响应延后到后台渲染完成：资源回调必须尽快返回，否则 GUI 卡住。
    ICoreWebView2Deferral *deferral = nullptr;
    if (FAILED(args->GetDeferral(&deferral)) || deferral == nullptr) {
        return;
    }
    args->AddRef();
    const QString targetPath = path;
    const QString targetKind = kind;
    const int targetPage = page;
    const int targetWidth = width;
    std::thread([this, args, deferral, targetPath, targetKind, targetPage, targetWidth]() {
        const qint64 started = QDateTime::currentMSecsSinceEpoch();
        QString renderError;
        QImage image;
        if (targetKind == QStringLiteral("info")) {
            // 首页原始尺寸（targetWidth 0 = 页面原始宽度，受 1600 上限保护）。
            image = PdfRender::instance()->renderPage(targetPath, 0, 0, &renderError);
        } else {
            image = PdfRender::instance()->renderPage(targetPath, targetPage, targetWidth,
                                                      &renderError);
        }
        const int pages = PdfRender::instance()->lastPageCount();
        const qint64 elapsed = QDateTime::currentMSecsSinceEpoch() - started;
        QMetaObject::invokeMethod(
            owner,
            [this, args, deferral, targetKind, targetPath, targetPage, targetWidth, image,
             renderError, elapsed, pages]() {
                finishPdfResponse(args, deferral, targetKind, targetPath, targetPage, targetWidth,
                                  image, renderError, elapsed, pages);
            },
            Qt::QueuedConnection);
    }).detach();
}

void WebSurface::Private::finishPdfResponse(
    ICoreWebView2WebResourceRequestedEventArgs *args, ICoreWebView2Deferral *deferral,
    const QString &kind, const QString &path, int page, int width, const QImage &image,
    const QString &error, qint64 elapsedMs, int pages)
{
    if (args == nullptr) {
        if (deferral != nullptr) {
            deferral->Release();
        }
        return;
    }

    QByteArray body;
    QString contentType = QStringLiteral("text/plain; charset=utf-8");
    QString reason = QStringLiteral("OK");
    int statusCode = 200;

    const bool pageOutOfRange = image.isNull() && pages > 0 && page >= pages;
    const bool timedOut = image.isNull() && elapsedMs > 5000;
    if (!image.isNull()) {
        if (kind == QStringLiteral("info")) {
            QJsonObject info;
            info.insert(QStringLiteral("ok"), true);
            info.insert(QStringLiteral("pages"), pages);
            info.insert(QStringLiteral("width"), image.width());
            info.insert(QStringLiteral("height"), image.height());
            body = QJsonDocument(info).toJson(QJsonDocument::Compact);
            contentType = QStringLiteral("application/json");
        } else {
            QBuffer buffer(&body);
            buffer.open(QIODevice::WriteOnly);
            if (!image.save(&buffer, "PNG")) {
                statusCode = 500;
                reason = QStringLiteral("Internal Server Error");
                body = "png encode failed";
            } else {
                contentType = QStringLiteral("image/png");
            }
        }
    } else {
        statusCode = pageOutOfRange ? 416 : (timedOut ? 504 : 500);
        reason = pageOutOfRange ? QStringLiteral("Range Not Satisfiable")
                                : (timedOut ? QStringLiteral("Gateway Timeout")
                                            : QStringLiteral("Internal Server Error"));
        if (kind == QStringLiteral("info")) {
            QJsonObject info;
            info.insert(QStringLiteral("ok"), false);
            info.insert(QStringLiteral("status"), statusCode);
            info.insert(QStringLiteral("error"), error.isEmpty() ? reason : error);
            body = QJsonDocument(info).toJson(QJsonDocument::Compact);
            contentType = QStringLiteral("application/json");
        } else {
            body = (error.isEmpty() ? reason : error).toUtf8();
        }
    }

    const QString headersJson =
        QStringLiteral("{\"Content-Type\":\"%1\",\"Cache-Control\":\"no-store\",\"Content-Length\":\"%2\"}")
            .arg(jsonEscape(contentType))
            .arg(body.size());
    IStream *stream = SHCreateMemStream(reinterpret_cast<const BYTE *>(body.constData()),
                                        static_cast<UINT>(body.size()));
    if (stream != nullptr && environment != nullptr) {
        ICoreWebView2WebResourceResponse *response = nullptr;
        const HRESULT createResult = environment->CreateWebResourceResponse(
            stream, statusCode, toWide(reason).c_str(), toWide(headersJson).c_str(), &response);
        if (SUCCEEDED(createResult) && response != nullptr) {
            args->put_Response(response);
            response->Release();
        }
    }
    if (stream != nullptr) {
        stream->Release();
    }

    QJsonObject entry;
    entry.insert(QStringLiteral("url"),
                 QStringLiteral("https://bosun.local/%1/…").arg(kind == QStringLiteral("info")
                                                                    ? QStringLiteral("pdfinfo")
                                                                    : QStringLiteral("pdfthumb")));
    entry.insert(QStringLiteral("range"), QString());
    entry.insert(QStringLiteral("status"), statusCode);
    entry.insert(QStringLiteral("bytes"), body.size());
    entry.insert(QStringLiteral("contentRange"), QString());
    entry.insert(QStringLiteral("note"),
                 QStringLiteral("%1 page=%2 w=%3 ms=%4 pages=%5")
                     .arg(path)
                     .arg(page)
                     .arg(width)
                     .arg(elapsedMs)
                     .arg(pages));
    requestLog.append(entry);

    if (deferral != nullptr) {
        deferral->Complete();
        deferral->Release();
    }
    args->Release();
}

void WebSurface::Private::closeSurface(bool removeUserData)
{
    if (controller != nullptr) {
        controller->remove_AcceleratorKeyPressed(acceleratorToken);
        controller->Close();
    }
    if (webview != nullptr) {
        webview->remove_WebResourceRequested(resourceToken);
        webview->remove_NavigationCompleted(navigationToken);
        webview->remove_WebMessageReceived(webMessageToken);
        webview->Release();
        webview = nullptr;
    }
    if (controller3 != nullptr) {
        controller3->Release();
        controller3 = nullptr;
    }
    if (controller != nullptr) {
        controller->Release();
        controller = nullptr;
    }
    if (environment != nullptr) {
        environment->Release();
        environment = nullptr;
    }
    if (loaderModule != nullptr) {
        FreeLibrary(loaderModule);
        loaderModule = nullptr;
    }
    const auto retire = [this](auto *&handler) {
        if (handler != nullptr) {
            retiredHandlers.push_back(static_cast<void *>(handler));
            handler = nullptr;
        }
    };
    retire(environmentHandler);
    retire(controllerHandler);
    retire(resourceHandler);
    retire(navigationHandler);
    retire(acceleratorHandler);
    retire(webMessageHandler);

    if (controller != nullptr || ready) {
        ++destroyCount;
    }
    ready = false;
    pendingNavigate = false;
    navigationMs = -1;
    pageReady = false;
    lastCaptureError.clear();
    lastActivityMs = 0;
    hiddenSinceMs = 0;
    if (removeUserData && !userDataDir.isEmpty()) {
        for (int attempt = 0; attempt < 5; ++attempt) {
            if (QDir(userDataDir).removeRecursively()) {
                break;
            }
            Sleep(100);
        }
        if (!userDataDir.isEmpty() && QDir(userDataDir).exists() && cleanupTimer != nullptr) {
            cleanupTimer->start();
        }
    }
    setState(QStringLiteral("idle"));
}

// ---- WebSurface 公开接口 ----

WebSurface::WebSurface(QObject *parent)
    : QObject(parent)
    , d(std::make_unique<Private>())
{
    d->owner = this;
    d->geometryTimer = new QTimer(this);
    d->geometryTimer->setSingleShot(true);
    d->geometryTimer->setInterval(0);
    connect(d->geometryTimer, &QTimer::timeout, this, [this]() { d->updateGeometry(); });

    // DPR / screen 变化没有统一信号：500ms 校验一次（只在已 attach 时有开销）。
    // P2：每秒检查一次空闲/隐藏计时（5 分钟无活动 / 1 分钟不可见就销毁）。
    d->idleTimer = new QTimer(this);
    connect(d->idleTimer, &QTimer::timeout, this, [this]() { d->maybeIdleDestroy(); });
    d->idleTimer->start(1000);

    // WebView2 子进程退出/释放文件句柄是异步的：销毁时同步删不掉就每 300ms 重试，删掉即停。
    d->cleanupTimer = new QTimer(this);
    d->cleanupTimer->setInterval(300);
    connect(d->cleanupTimer, &QTimer::timeout, this, [this]() {
        if (d->userDataDir.isEmpty() || !QDir(d->userDataDir).exists()) {
            d->cleanupTimer->stop();
            return;
        }
        if (QDir(d->userDataDir).removeRecursively()) {
            d->cleanupTimer->stop();
        }
    });

    auto *validation = new QTimer(this);
    validation->setInterval(500);
    connect(validation, &QTimer::timeout, this, [this]() {
        if (d->container != nullptr && d->window != nullptr) {
            d->updateGeometry();
        }
    });
    validation->start();
}

WebSurface::~WebSurface()
{
    d->closeSurface(true);
}

WebSurface *WebSurface::instance()
{
    static WebSurface *surface = new WebSurface(QCoreApplication::instance());
    return surface;
}

bool WebSurface::ready() const
{
    return d->ready;
}

QString WebSurface::backendState() const
{
    return d->backendState;
}

bool WebSurface::attach(QQuickItem *container)
{
    if (container == nullptr) {
        return false;
    }
    d->attachContainer(container);
    return true;
}

void WebSurface::detach()
{
    d->attachContainer(nullptr);
    if (d->controller != nullptr) {
        d->controller->put_IsVisible(FALSE);
    }
}

void WebSurface::setAllowedRoots(const QStringList &roots)
{
    d->allowedRoots = roots;
}

QStringList WebSurface::allowedRoots() const
{
    return d->allowedRoots;
}

bool WebSurface::isPathAllowed(const QString &absolutePath) const
{
    return d->isPathAllowedInternal(absolutePath);
}

void WebSurface::setSelection(const QVariantList &items)
{
    // 同一份选择集被 QML 重复下发时不要无谓地重建 WebView2：P2 空闲销毁后如果 QML
    // 只是把旧选择再推一遍，应当保持 idle；真正换选择（或面板重新可见）才重建。
    const bool changed = d->selection != items;
    d->selection = items;
    if (!changed) {
        if (d->webview != nullptr) {
            d->postSelection();
        }
        return;
    }
    d->touchActivity();
    if (d->webview == nullptr) {
        // 重建时必须重新导航：否则 WebView 是空白的，postMessage 也没有页面监听器。
        d->pendingNavigate = true;
        d->ensureStarted();
        return;
    }
    d->postSelection();
}

void WebSurface::navigatePreview()
{
    d->touchActivity();
    d->pendingNavigate = true;
    if (d->webview == nullptr) {
        d->ensureStarted();
        return;
    }
    d->pendingNavigate = false;
    d->navigationStarted = QDateTime::currentMSecsSinceEpoch();
    d->webview->Navigate(L"https://bosun.local/app/index.html");
}

void WebSurface::destroySurface()
{
    d->closeSurface(true);
}

void WebSurface::forceIdleDestroy()
{
    d->closeSurface(true);
}

bool WebSurface::captureToFile(const QString &path)
{
    if (!d->webview) {
        d->lastCaptureError = QStringLiteral("no-webview");
        qWarning() << "[web] captureToFile: 还没有创建 WebView";
        return false;
    }
    // 隐藏窗口/合成器没出帧时 CapturePreview 可能一直不回调：重试 3 次 × 1s，
    // 并把最后一次失败原因留在 lastCaptureError（自测输出能区分超时/句柄/写盘）。
    for (int attempt = 0; attempt < 3; ++attempt) {
        if (attempt > 0) {
            QCoreApplication::processEvents(QEventLoop::ExcludeUserInputEvents, 20);
            Sleep(1000);
        }
        IStream *stream = nullptr;
        if (FAILED(CreateStreamOnHGlobal(nullptr, TRUE, &stream)) || stream == nullptr) {
            d->lastCaptureError = QStringLiteral("stream-create-failed");
            qWarning() << "[web] captureToFile: 创建内存流失败";
            continue;
        }
        HRESULT captureResult = E_FAIL;
        bool finished = false;
        auto *handler = new CapturePreviewHandler(&captureResult, &finished);
        const HRESULT startResult = d->webview->CapturePreview(
            COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, stream, handler);
        if (FAILED(startResult)) {
            handler->Release();
            stream->Release();
            d->lastCaptureError = QStringLiteral("start-failed:0x%1")
                                     .arg(static_cast<quint32>(startResult), 8, 16,
                                          QLatin1Char('0'));
            qWarning() << "[web] captureToFile: CapturePreview 启动失败" << Qt::hex
                       << startResult;
            continue;
        }
        const qint64 deadline = QDateTime::currentMSecsSinceEpoch() + 2500;
        while (!finished && QDateTime::currentMSecsSinceEpoch() < deadline) {
            QCoreApplication::processEvents(QEventLoop::ExcludeUserInputEvents, 20);
        }
        bool ok = false;
        if (!finished) {
            d->lastCaptureError = QStringLiteral("timeout");
            qWarning() << "[web] captureToFile: 等待截图超时（attempt" << attempt << "）";
        } else if (FAILED(captureResult)) {
            d->lastCaptureError = QStringLiteral("callback-failed:0x%1")
                                     .arg(static_cast<quint32>(captureResult), 8, 16,
                                          QLatin1Char('0'));
            qWarning() << "[web] captureToFile: 截图失败" << Qt::hex << captureResult;
        } else {
            STATSTG stat{};
            if (SUCCEEDED(stream->Stat(&stat, STATFLAG_NONAME)) && stat.cbSize.QuadPart > 0) {
                const auto size = static_cast<int>(stat.cbSize.QuadPart);
                QByteArray data(size, Qt::Uninitialized);
                LARGE_INTEGER begin{};
                stream->Seek(begin, STREAM_SEEK_SET, nullptr);
                ULONG read = 0;
                if (SUCCEEDED(stream->Read(data.data(), static_cast<ULONG>(size), &read))
                    && read > 0) {
                    const QImage capture = QImage::fromData(data.left(static_cast<int>(read)));
                    if (!capture.isNull()) {
                        d->lastCaptureSize = capture.size();
                    }
                    QFile file(path);
                    if (file.open(QIODevice::WriteOnly)) {
                        file.write(data.constData(), static_cast<qint64>(read));
                        file.close();
                        d->lastCaptureError.clear();
                        ok = true;
                    } else {
                        d->lastCaptureError = QStringLiteral("file-write-failed");
                    }
                } else {
                    d->lastCaptureError = QStringLiteral("stream-read-failed");
                }
            } else {
                d->lastCaptureError = QStringLiteral("empty-stream");
            }
        }
        stream->Release();
        handler->Release();
        if (ok) {
            return true;
        }
    }
    return false;
}

QVariantMap WebSurface::probeReport() const
{
    QVariantMap report;
    report.insert(QStringLiteral("state"), d->backendState);
    report.insert(QStringLiteral("ready"), d->ready);
    report.insert(QStringLiteral("bounds"),
                  QVariantList{d->boundsDip.x(), d->boundsDip.y(), d->boundsDip.width(),
                               d->boundsDip.height()});
    report.insert(QStringLiteral("rasterizationScale"), d->rasterScale);
    report.insert(QStringLiteral("rasterizationScaleRequested"), d->rasterScaleRequested);
    report.insert(QStringLiteral("rasterizationScaleEffective"), d->rasterScaleEffective);
    report.insert(QStringLiteral("boundsMode"), d->boundsModeEffective);
    report.insert(QStringLiteral("boundsModeName"), d->boundsModeName);
    report.insert(QStringLiteral("controller3Qi"), static_cast<int>(d->controller3QiResult));
    report.insert(QStringLiteral("hwndRect"),
                  QVariantList{d->hwndRect.x(), d->hwndRect.y(), d->hwndRect.width(),
                               d->hwndRect.height()});
    report.insert(QStringLiteral("expectedPhysical"),
                  QVariantList{d->expectedPhysical.x(), d->expectedPhysical.y(),
                               d->expectedPhysical.width(), d->expectedPhysical.height()});
    report.insert(QStringLiteral("hwndRectDelta"),
                  QVariantList{d->hwndRect.x() - d->expectedPhysical.x(),
                               d->hwndRect.y() - d->expectedPhysical.y(),
                               d->hwndRect.width() - d->expectedPhysical.width(),
                               d->hwndRect.height() - d->expectedPhysical.height()});
    report.insert(QStringLiteral("captureSize"),
                  QVariantList{d->lastCaptureSize.width(), d->lastCaptureSize.height()});
    report.insert(QStringLiteral("allowedRoots"), d->allowedRoots);
    report.insert(QStringLiteral("requests"), d->requestLog.toVariantList());
    report.insert(QStringLiteral("commandCount"), d->commandCount);
    report.insert(QStringLiteral("acceleratorCount"), d->acceleratorCount);
    report.insert(QStringLiteral("envCreateMs"), d->envCreateMs);
    report.insert(QStringLiteral("navMs"), d->navigationMs);
    report.insert(QStringLiteral("rssBefore"), d->rssBefore);
    report.insert(QStringLiteral("rssBlank"), d->rssBlank);
    report.insert(QStringLiteral("rssNow"), currentRss());
    report.insert(QStringLiteral("pageReady"), d->pageReady);
    report.insert(QStringLiteral("navigationCompleted"), d->navigationMs >= 0);
    report.insert(QStringLiteral("lastCaptureError"), d->lastCaptureError);
    report.insert(QStringLiteral("createCount"), d->createCount);
    report.insert(QStringLiteral("destroyCount"), d->destroyCount);
    report.insert(QStringLiteral("idleSinceMs"),
                  d->ready && d->lastActivityMs > 0
                      ? QDateTime::currentMSecsSinceEpoch() - d->lastActivityMs
                      : -1);
    return report;
}

QVariantMap WebSurface::pdfThumbProbe(const QString &path)
{
    QVariantMap result;
    if (!d->isPathAllowedInternal(path)) {
        result.insert(QStringLiteral("ok"), false);
        result.insert(QStringLiteral("status"), 403);
        result.insert(QStringLiteral("error"), QStringLiteral("403 path is not under an allowed root"));
        return result;
    }
    const qint64 firstStarted = QDateTime::currentMSecsSinceEpoch();
    QString error;
    const QImage first = PdfRender::instance()->renderPage(path, 0, 360, &error);
    const qint64 firstMs = QDateTime::currentMSecsSinceEpoch() - firstStarted;
    const int pages = PdfRender::instance()->lastPageCount();

    QByteArray bytes;
    QBuffer buffer(&bytes);
    buffer.open(QIODevice::WriteOnly);
    if (!first.isNull()) {
        first.save(&buffer, "PNG");
    }

    // 第二次必须走页缓存（键含宽度 360，不会污染主预览尺寸）。
    const qint64 secondStarted = QDateTime::currentMSecsSinceEpoch();
    QString secondError;
    PdfRender::instance()->renderPage(path, 0, 360, &secondError);
    const qint64 secondMs = QDateTime::currentMSecsSinceEpoch() - secondStarted;

    result.insert(QStringLiteral("ok"), !first.isNull());
    result.insert(QStringLiteral("bytes"), bytes.size());
    result.insert(QStringLiteral("ms"), firstMs);
    result.insert(QStringLiteral("secondMs"), secondMs);
    result.insert(QStringLiteral("pages"), pages);
    result.insert(QStringLiteral("width"), first.width());
    result.insert(QStringLiteral("height"), first.height());
    result.insert(QStringLiteral("error"), first.isNull() ? error : QString());
    return result;
}

QString WebSurface::acceleratorAction(int virtualKey, bool control, bool alt, bool shift) const
{
    return d->acceleratorActionInternal(virtualKey, control, alt, shift);
}
