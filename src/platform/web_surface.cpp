#include "platform/web_surface.h"

#include "platform/webview2_abi.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QEventLoop>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QImage>
#include <QRegularExpression>
#include <QStandardPaths>
#include <QStringList>
#include <QUrl>
#include <QVariantMap>

#include <windows.h>
#include <psapi.h>
#include <shlwapi.h>

#include <cstring>
#include <functional>
#include <memory>

namespace {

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

QString contentTypeFor(const QString &path)
{
    const QString suffix = QFileInfo(path).suffix().toLower();
    if (suffix == QStringLiteral("html") || suffix == QStringLiteral("htm")) {
        return QStringLiteral("text/html; charset=utf-8");
    }
    if (suffix == QStringLiteral("png")) {
        return QStringLiteral("image/png");
    }
    if (suffix == QStringLiteral("jpg") || suffix == QStringLiteral("jpeg")) {
        return QStringLiteral("image/jpeg");
    }
    if (suffix == QStringLiteral("pdf")) {
        return QStringLiteral("application/pdf");
    }
    if (suffix == QStringLiteral("css")) {
        return QStringLiteral("text/css");
    }
    if (suffix == QStringLiteral("js")) {
        return QStringLiteral("text/javascript");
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

/// 从 Range: bytes=start-end 里解析；返回 false 表示没有 Range 头。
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

} // namespace

/// 所有 WebView2 状态与回调都挂在这里；向外只暴露 WebSurface 的薄接口。
struct WebSurface::Private
{
    using CreateEnvironmentFn = HRESULT(WINAPI *)(PCWSTR, PCWSTR, ICoreWebView2EnvironmentOptions *,
                                                  ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler *);

    class EnvironmentCompletedHandler;
    class ControllerCompletedHandler;
    class WebResourceRequestedHandler;
    class NavigationCompletedHandler;
    class AcceleratorKeyHandler;

    void start(HWND parentWindow, const QRect &boundsPx, double scale,
               std::function<void(bool, const QString &)> readyCallback);
    void onEnvironmentCreated(HRESULT result, ICoreWebView2Environment *created);
    void onControllerCreated(HRESULT result, ICoreWebView2Controller *created);
    void onNavigationCompleted(ICoreWebView2NavigationCompletedEventArgs *args);
    void onAcceleratorKey(ICoreWebView2AcceleratorKeyPressedEventArgs *args);
    void serveResource(ICoreWebView2WebResourceRequestedEventArgs *args);
    void applyBounds();
    void fail(const QString &message);
    void close();
    QString indexHtml() const;

    HMODULE loaderModule = nullptr;
    CreateEnvironmentFn createEnvironment = nullptr;
    ICoreWebView2Environment *environment = nullptr;
    ICoreWebView2Controller *controller = nullptr;
    ICoreWebView2Controller3 *controller3 = nullptr;
    ICoreWebView2 *webview = nullptr;

    EventRegistrationToken navigationToken{};
    EventRegistrationToken resourceToken{};
    EventRegistrationToken acceleratorToken{};

    HWND parent = nullptr;
    QRect bounds;
    double rasterScale = 1.0;
    QString webRoot;
    QString pageBase; ///< 页面自身的 scheme 前缀（bosun:// 或 https://bosun.local）
    QStringList requestLog;

    qint64 envCreateStarted = 0;
    qint64 envCreateMs = -1;
    qint64 navigationStarted = 0;
    qint64 navigationMs = -1;
    bool ready = false;
    bool navigationFinished = false;
    bool navigationOk = false;
    int webErrorStatus = -1;
    int acceleratorEvents = 0;
    int lastVirtualKey = 0;
    QImage lastCapture;
    int lastNonBackgroundPercent = -1;
    qint64 rssBefore = 0; ///< 还没创建 WebView2
    qint64 rssBlank = 0;  ///< 创建好控制器、还没导航（空白）
    QString error;
    bool failed = false;

    std::function<void(bool, const QString &)> onReady;
    std::unique_ptr<EnvironmentCompletedHandler> environmentHandler;
    std::unique_ptr<ControllerCompletedHandler> controllerHandler;
    std::unique_ptr<WebResourceRequestedHandler> resourceHandler;
    std::unique_ptr<NavigationCompletedHandler> navigationHandler;
    std::unique_ptr<AcceleratorKeyHandler> acceleratorHandler;
};

// ---- COM 回调对象：只实现 Invoke，QueryInterface 返回自身（运行时只按自己的 IID 查询）----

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

// ---- Private 实现 ----

void WebSurface::Private::fail(const QString &message)
{
    failed = true;
    error = message;
    if (onReady) {
        onReady(false, message);
        onReady = nullptr;
    }
}

QString WebSurface::Private::indexHtml() const
{
    return QStringLiteral(
               "<!doctype html><html><head><meta charset=\"utf-8\">"
               "<style>body{margin:0;background:#202020;color:#e6e6e6;"
               "font-family:'Segoe UI',sans-serif}h2{margin:8px 12px 6px;font-size:18px}"
               "img{display:block;margin:0 12px 8px;width:180px;border:1px solid #3a3a3a}"
               "video{display:block;margin:0 12px 8px;width:260px}"
               "iframe{display:block;margin:0 12px;width:calc(100% - 24px);height:340px;border:1px solid #3a3a3a}"
               "</style></head><body><h2>Bosun WebView2 spike</h2>"
               "<img src=\"%1/file/photo-00.png\">"
               "<video controls preload=\"metadata\" src=\"%1/file/range-probe.mp4\"></video>"
               "<iframe src=\"%1/file/pdf-large.pdf\"></iframe>"
               "</body></html>")
        .arg(pageBase);
}

void WebSurface::Private::start(HWND parentWindow, const QRect &boundsPx, double scale,
                                std::function<void(bool, const QString &)> readyCallback)
{
    parent = parentWindow;
    bounds = boundsPx;
    rasterScale = scale;
    onReady = std::move(readyCallback);
    rssBefore = currentRss();
    envCreateStarted = QDateTime::currentMSecsSinceEpoch();

    const QString loaderPath = QCoreApplication::applicationDirPath() + QStringLiteral("/WebView2Loader.dll");
    loaderModule = LoadLibraryW(toWide(loaderPath).c_str());
    if (loaderModule == nullptr) {
        fail(QStringLiteral("无法加载 WebView2Loader.dll（%1，GetLastError=%2）")
                 .arg(loaderPath)
                 .arg(GetLastError()));
        return;
    }
    const FARPROC address = GetProcAddress(loaderModule, "CreateCoreWebView2EnvironmentWithOptions");
    CreateEnvironmentFn create = nullptr;
    static_assert(sizeof(create) == sizeof(address), "FARPROC 必须与函数指针同宽");
    std::memcpy(&create, &address, sizeof(create));
    createEnvironment = create;
    if (createEnvironment == nullptr) {
        fail(QStringLiteral("WebView2Loader.dll 缺少 CreateCoreWebView2EnvironmentWithOptions"));
        return;
    }

    // WebView2 需要调用线程至少初始化过 COM；Qt 主线程通常已经是 STA（拖放），这里补一次。
    const HRESULT comResult = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    if (FAILED(comResult) && comResult != RPC_E_CHANGED_MODE) {
        fail(QStringLiteral("CoInitializeEx 失败 0x%1")
                 .arg(static_cast<quint32>(comResult), 8, 16, QLatin1Char('0')));
        return;
    }

    QString userData = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    if (userData.isEmpty()) {
        userData = QDir::tempPath() + QStringLiteral("/bosun-webview2");
    }
    userData += QStringLiteral("/webview2");
    QDir().mkpath(userData);

    environmentHandler = std::make_unique<EnvironmentCompletedHandler>(this);
    const HRESULT hr = createEnvironment(nullptr, toWide(userData).c_str(), nullptr,
                                         environmentHandler.get());
    if (FAILED(hr)) {
        fail(QStringLiteral("CreateCoreWebView2EnvironmentWithOptions 失败 0x%1")
                 .arg(static_cast<quint32>(hr), 8, 16, QLatin1Char('0')));
    }
}

void WebSurface::Private::onEnvironmentCreated(HRESULT result, ICoreWebView2Environment *created)
{
    envCreateMs = QDateTime::currentMSecsSinceEpoch() - envCreateStarted;
    if (FAILED(result) || created == nullptr) {
        fail(QStringLiteral("WebView2 环境创建失败 0x%1")
                 .arg(static_cast<quint32>(result), 8, 16, QLatin1Char('0')));
        return;
    }
    environment = created;
    environment->AddRef();

    if (parent == nullptr) {
        fail(QStringLiteral("父窗口句柄为空"));
        return;
    }
    controllerHandler = std::make_unique<ControllerCompletedHandler>(this);
    const HRESULT hr = environment->CreateCoreWebView2Controller(parent, controllerHandler.get());
    if (FAILED(hr)) {
        fail(QStringLiteral("CreateCoreWebView2Controller 失败 0x%1")
                 .arg(static_cast<quint32>(hr), 8, 16, QLatin1Char('0')));
    }
}

void WebSurface::Private::onControllerCreated(HRESULT result, ICoreWebView2Controller *created)
{
    if (FAILED(result) || created == nullptr) {
        fail(QStringLiteral("WebView2 控制器创建失败 0x%1")
                 .arg(static_cast<quint32>(result), 8, 16, QLatin1Char('0')));
        return;
    }
    controller = created;
    controller->AddRef();

    ICoreWebView2Controller3 *controller3Interface = nullptr;
    if (SUCCEEDED(controller->QueryInterface(kIidController3,
                                             reinterpret_cast<void **>(&controller3Interface)))) {
        controller3 = controller3Interface;
        controller3->put_RasterizationScale(rasterScale);
    }

    controller->put_IsVisible(TRUE);
    applyBounds();

    if (FAILED(controller->get_CoreWebView2(&webview)) || webview == nullptr) {
        fail(QStringLiteral("get_CoreWebView2 失败"));
        return;
    }

    resourceHandler = std::make_unique<WebResourceRequestedHandler>(this);
    navigationHandler = std::make_unique<NavigationCompletedHandler>(this);
    acceleratorHandler = std::make_unique<AcceleratorKeyHandler>(this);

    webview->AddWebResourceRequestedFilter(L"*", COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL);
    webview->add_WebResourceRequested(resourceHandler.get(), &resourceToken);
    webview->add_NavigationCompleted(navigationHandler.get(), &navigationToken);
    const HRESULT acceleratorResult =
        controller->add_AcceleratorKeyPressed(acceleratorHandler.get(), &acceleratorToken);

    requestLog.append(QStringLiteral("controller ready (accelerator hook=%1)")
                          .arg(SUCCEEDED(acceleratorResult) ? QStringLiteral("ok")
                                                            : QStringLiteral("failed")));
    rssBlank = currentRss();
    ready = true;
    if (onReady) {
        onReady(true, QString());
        onReady = nullptr;
    }
}

void WebSurface::Private::applyBounds()
{
    if (controller == nullptr) {
        return;
    }
    RECT rect{bounds.left(), bounds.top(), bounds.right() + 1, bounds.bottom() + 1};
    controller->put_Bounds(rect);
}

void WebSurface::Private::onNavigationCompleted(ICoreWebView2NavigationCompletedEventArgs *args)
{
    if (args == nullptr) {
        return;
    }
    navigationMs = QDateTime::currentMSecsSinceEpoch() - navigationStarted;
    BOOL success = FALSE;
    args->get_IsSuccess(&success);
    navigationOk = success != FALSE;
    COREWEBVIEW2_WEB_ERROR_STATUS status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
    args->get_WebErrorStatus(&status);
    webErrorStatus = static_cast<int>(status);
    navigationFinished = true;
}

void WebSurface::Private::onAcceleratorKey(ICoreWebView2AcceleratorKeyPressedEventArgs *args)
{
    if (args == nullptr) {
        return;
    }
    ++acceleratorEvents;
    UINT virtualKey = 0;
    args->get_VirtualKey(&virtualKey);
    lastVirtualKey = static_cast<int>(virtualKey);
    BOOL handled = FALSE;
    args->put_Handled(handled); // 让 QML/宿主仍然能拿到按键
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
    const QString scheme = url.scheme();
    const QString host = url.host();
    const QString path = url.path();

    const bool isBosunApp = scheme == QStringLiteral("bosun") && host == QStringLiteral("app");
    const bool isBosunFile = scheme == QStringLiteral("bosun") && host == QStringLiteral("file");
    const bool isHttpsHost = scheme == QStringLiteral("https") && host == QStringLiteral("bosun.local");
    if (!isBosunApp && !isBosunFile && !isHttpsHost) {
        request->Release();
        return; // 其它请求（about:blank、devtools 等）不拦截
    }

    const bool isAppRequest =
        isBosunApp
        || (isHttpsHost
            && (path.isEmpty() || path == QStringLiteral("/") || path == QStringLiteral("/app/")
                || path == QStringLiteral("/app/index.html")));

    QString relative;
    if (isBosunFile) {
        relative = path;
    } else if (isHttpsHost && path.startsWith(QStringLiteral("/file/"))) {
        relative = path.mid(5);
    }
    relative = QUrl::fromPercentEncoding(relative.toUtf8());
    while (relative.startsWith(QLatin1Char('/'))) {
        relative.remove(0, 1);
    }

    // 页面里的子资源前缀：页面是哪种 scheme 加载的，就用哪种（WebView2 不认未注册的 bosun://，
    // 探测到失败会退回 https://bosun.local，见 main.cpp 的 fallback）。
    pageBase = isBosunApp || isBosunFile ? QStringLiteral("bosun://app")
                                         : QStringLiteral("https://bosun.local");

    QByteArray body;
    QString contentType = QStringLiteral("text/html; charset=utf-8");
    int statusCode = 200;
    QString reason = QStringLiteral("OK");

    if (isAppRequest) {
        body = indexHtml().toUtf8();
    } else if (!relative.isEmpty()) {
        // 白名单：只允许 --web-root 下的相对路径，且不能逃出目录。
        bool served = false;
        if (!webRoot.isEmpty() && !relative.contains(QStringLiteral(".."))) {
            const QFileInfo info(QDir(webRoot).filePath(relative));
            const QString canonicalRoot = QFileInfo(webRoot).canonicalFilePath();
            const QString canonicalFile = info.canonicalFilePath();
            if (!canonicalRoot.isEmpty() && !canonicalFile.isEmpty()
                && canonicalFile.startsWith(canonicalRoot + QLatin1Char('/'))) {
                QFile file(canonicalFile);
                if (file.open(QIODevice::ReadOnly)) {
                    body = file.readAll();
                    contentType = contentTypeFor(canonicalFile);
                    served = true;
                }
            }
        }
        if (!served) {
            statusCode = 404;
            reason = QStringLiteral("Not Found");
            body = "not found";
            contentType = QStringLiteral("text/plain");
        }
    } else {
        statusCode = 404;
        reason = QStringLiteral("Not Found");
        body = "not found";
        contentType = QStringLiteral("text/plain");
    }

    QByteArray payload = body;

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

    QString extraHeaders;
    if (!rangeHeader.isEmpty()) {
        qint64 start = 0;
        qint64 end = 0;
        if (parseRange(rangeHeader, body.size(), &start, &end)) {
            payload = rangeSlice(body, start, end);
            statusCode = 206;
            reason = QStringLiteral("Partial Content");
            extraHeaders = QStringLiteral(",\"Content-Range\":\"bytes %1-%2/%3\"")
                               .arg(start)
                               .arg(end)
                               .arg(body.size());
        }
    }

    const QString headersJson = QStringLiteral("{\"Content-Type\":\"%1\",\"Cache-Control\":\"no-store\","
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

    requestLog.append(QStringLiteral("%1 %2 -> %3 bytes=%4%5")
                          .arg(uri)
                          .arg(rangeHeader.isEmpty() ? QStringLiteral("(no range)") : rangeHeader)
                          .arg(statusCode)
                          .arg(payload.size())
                          .arg(extraHeaders.isEmpty() ? QString()
                                                      : QStringLiteral(" %1").arg(extraHeaders)));
}

void WebSurface::Private::close()
{
    if (controller != nullptr) {
        if (SUCCEEDED(controller->remove_AcceleratorKeyPressed(acceleratorToken))) {
            acceleratorToken = {};
        }
        controller->Close();
    }
    if (webview != nullptr) {
        webview->remove_WebResourceRequested(resourceToken);
        webview->remove_NavigationCompleted(navigationToken);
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
    ready = false;
}

// ---- WebSurface 公开接口 ----

WebSurface::WebSurface()
    : d(std::make_unique<Private>())
{
}

WebSurface::~WebSurface()
{
    d->close();
}

void WebSurface::shutdown()
{
    d->close();
}

void WebSurface::setWebRoot(const QString &root)
{
    d->webRoot = QDir::toNativeSeparators(root);
}

void WebSurface::start(HWND parentHwnd, const QRect &boundsPx, double rasterizationScale,
                       std::function<void(bool, const QString &)> onReady)
{
    d->start(parentHwnd, boundsPx, rasterizationScale, std::move(onReady));
}

void WebSurface::setBounds(const QRect &boundsPx)
{
    d->bounds = boundsPx;
    d->applyBounds();
}

bool WebSurface::setRasterizationScale(double scale)
{
    d->rasterScale = scale;
    if (d->controller3 == nullptr) {
        return false;
    }
    return SUCCEEDED(d->controller3->put_RasterizationScale(scale));
}

void WebSurface::navigate(const QString &uri)
{
    if (d->webview == nullptr) {
        return;
    }
    d->navigationStarted = QDateTime::currentMSecsSinceEpoch();
    d->navigationFinished = false;
    d->webview->Navigate(toWide(uri).c_str());
}

bool WebSurface::isReady() const
{
    return d->ready;
}

bool WebSurface::navigationFinished() const
{
    return d->navigationFinished;
}

bool WebSurface::navigationSucceeded() const
{
    return d->navigationOk;
}

int WebSurface::webErrorStatus() const
{
    return d->webErrorStatus;
}

QImage WebSurface::capture(int *nonBackgroundPercent) const
{
    if (d->controller == nullptr) {
        return {};
    }
    // 优先用官方 CapturePreview：它是 WebView 自己的帧缓冲，不受「窗口是否在前台/被遮挡」影响。
    if (d->webview != nullptr) {
        IStream *stream = nullptr;
        if (SUCCEEDED(CreateStreamOnHGlobal(nullptr, TRUE, &stream)) && stream != nullptr) {
            HRESULT previewResult = E_PENDING;
            bool finished = false;
            auto *handler = new CapturePreviewHandler(&previewResult, &finished);
            const HRESULT startResult = d->webview->CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, stream, handler);
            if (SUCCEEDED(startResult)) {
                for (int attempt = 0; attempt < 500 && !finished; ++attempt) {
                    QCoreApplication::processEvents(QEventLoop::AllEvents, 10);
                    Sleep(10);
                }
            }
            QImage preview;
            if (finished && SUCCEEDED(previewResult)) {
                LARGE_INTEGER zero{};
                stream->Seek(zero, STREAM_SEEK_SET, nullptr);
                QByteArray bytes;
                char buffer[64 * 1024];
                for (;;) {
                    ULONG read = 0;
                    const HRESULT readResult = stream->Read(buffer, sizeof(buffer), &read);
                    if (read > 0) {
                        bytes.append(buffer, static_cast<int>(read));
                    }
                    if (readResult != S_OK || read == 0) {
                        break;
                    }
                }
                if (!bytes.isEmpty()) {
                    preview = QImage::fromData(bytes);
                }
            }
            handler->Release();
            stream->Release();
            if (!preview.isNull()) {
                if (nonBackgroundPercent != nullptr) {
                    int nonBackground = 0;
                    const int total = preview.width() * preview.height();
                    for (int y = 0; y < preview.height(); ++y) {
                        const auto *line = reinterpret_cast<const QRgb *>(preview.constScanLine(y));
                        for (int x = 0; x < preview.width(); ++x) {
                            const QRgb pixel = line[x];
                            const int delta = qAbs(qRed(pixel) - 0x20)
                                              + qAbs(qGreen(pixel) - 0x20)
                                              + qAbs(qBlue(pixel) - 0x20);
                            if (delta > 30) {
                                ++nonBackground;
                            }
                        }
                    }
                    *nonBackgroundPercent = total > 0 ? (nonBackground * 100) / total : 0;
                }
                return preview;
            }
        }
    }

    // 回退：屏幕 BitBlt（CapturePreview 不受支持时）。
    // put_Bounds / get_Bounds 的坐标系是 DIP（官方语义），截屏要乘 RasterizationScale 换成物理像素。
    RECT rect{};
    d->controller->get_Bounds(&rect);
    const double scale = d->rasterScale > 0 ? d->rasterScale : 1.0;
    const int width = qRound((rect.right - rect.left) * scale);
    const int height = qRound((rect.bottom - rect.top) * scale);
    if (width <= 0 || height <= 0) {
        return {};
    }
    // 只抓父窗口客户区里与 bounds 的交集：越界会把桌面/别的窗口拍进来。
    int left = qRound(rect.left * scale);
    int top = qRound(rect.top * scale);
    int capturedWidth = width;
    int capturedHeight = height;
    if (d->parent != nullptr) {
        RECT client{};
        GetClientRect(d->parent, &client);
        const int maxWidth = client.right - client.left;
        const int maxHeight = client.bottom - client.top;
        left = qBound(0, left, qMax(0, maxWidth - 1));
        top = qBound(0, top, qMax(0, maxHeight - 1));
        capturedWidth = qBound(1, width, maxWidth - left);
        capturedHeight = qBound(1, height, maxHeight - top);
    }
    POINT origin{left, top};
    if (d->parent != nullptr) {
        ClientToScreen(d->parent, &origin);
    }

    HDC screen = GetDC(nullptr);
    HDC memory = CreateCompatibleDC(screen);
    HBITMAP bitmap = CreateCompatibleBitmap(screen, capturedWidth, capturedHeight);
    HGDIOBJ previous = SelectObject(memory, bitmap);
    const BOOL copied = BitBlt(memory, 0, 0, capturedWidth, capturedHeight, screen, origin.x,
                               origin.y, SRCCOPY);

    QImage image(capturedWidth, capturedHeight, QImage::Format_RGB32);
    if (copied) {
        BITMAPINFO info{};
        info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
        info.bmiHeader.biWidth = capturedWidth;
        info.bmiHeader.biHeight = -capturedHeight;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        GetDIBits(memory, bitmap, 0, static_cast<UINT>(capturedHeight), image.bits(), &info,
                  DIB_RGB_COLORS);
    }

    SelectObject(memory, previous);
    DeleteObject(bitmap);
    DeleteDC(memory);
    ReleaseDC(nullptr, screen);

    if (!copied) {
        return {};
    }

    // 非背景占比：把接近 #202020 的像素视为背景。
    int nonBackground = 0;
    const int total = capturedWidth * capturedHeight;
    for (int y = 0; y < capturedHeight; ++y) {
        const auto *line = reinterpret_cast<const QRgb *>(image.constScanLine(y));
        for (int x = 0; x < capturedWidth; ++x) {
            const QRgb pixel = line[x];
            const int delta = qAbs(qRed(pixel) - 0x20) + qAbs(qGreen(pixel) - 0x20)
                              + qAbs(qBlue(pixel) - 0x20);
            if (delta > 30) {
                ++nonBackground;
            }
        }
    }
    if (nonBackgroundPercent != nullptr) {
        *nonBackgroundPercent = total > 0 ? (nonBackground * 100) / total : 0;
    }
    return image;
}

QVariantMap WebSurface::probeReport() const
{
    QVariantMap report;
    report.insert(QStringLiteral("ok"), d->ready && d->navigationFinished && d->navigationOk);
    report.insert(QStringLiteral("hwnd"), static_cast<qulonglong>(reinterpret_cast<quintptr>(d->parent)));
    report.insert(QStringLiteral("bounds"),
                  QVariantList{d->bounds.x(), d->bounds.y(), d->bounds.width(), d->bounds.height()});
    report.insert(QStringLiteral("rasterizationScale"), d->rasterScale);
    report.insert(QStringLiteral("envCreateMs"), d->envCreateMs);
    report.insert(QStringLiteral("navMs"), d->navigationMs);
    report.insert(QStringLiteral("navigationOk"), d->navigationOk);
    report.insert(QStringLiteral("webErrorStatus"), d->webErrorStatus);
    report.insert(QStringLiteral("rssBefore"), d->rssBefore);
    report.insert(QStringLiteral("rssBlank"), d->rssBlank);
    report.insert(QStringLiteral("rssAfter"), currentRss());
    report.insert(QStringLiteral("acceleratorEvents"), d->acceleratorEvents);
    report.insert(QStringLiteral("lastVirtualKey"), d->lastVirtualKey);
    report.insert(QStringLiteral("requests"), d->requestLog);
    report.insert(QStringLiteral("error"), d->error);
    return report;
}
