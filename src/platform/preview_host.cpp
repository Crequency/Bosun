#include "platform/preview_host.h"

#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QQuickItem>
#include <QQuickWindow>
#include <QTimer>
#include <QWindow>

#include <windows.h>
#include <ole2.h>
#include <propsys.h>
#include <shlwapi.h>
#include <shobjidl.h>

namespace {

/// 预览处理器在注册表里的固定关联 GUID：HKCR\<.ext>\ShellEx\{...} 的值就是处理器 CLSID。
/// 它同时是 IPreviewHandler 的接口 IID，所以这一整条链路只用一个 GUID 就够。
constexpr wchar_t kPreviewHandlerGuid[] = L"{8895b1c6-b41f-4c1c-a562-0d564250836f}";
constexpr wchar_t kHostWindowClass[] = L"BosunPreviewHostWindow";

/// 宿主窗口自身的背景：处理器绘制之前先铺面板底色，避免出现白色闪屏或上一帧残影。
HBRUSH hostBackgroundBrush()
{
    static HBRUSH brush = CreateSolidBrush(RGB(0x1b, 0x1b, 0x1b));
    return brush;
}

LRESULT CALLBACK hostWindowProc(HWND hwnd, UINT message, WPARAM wParam, LPARAM lParam)
{
    switch (message) {
    case WM_ERASEBKGND: {
        RECT rect{};
        GetClientRect(hwnd, &rect);
        FillRect(reinterpret_cast<HDC>(wParam), &rect, hostBackgroundBrush());
        return 1;
    }
    case WM_PAINT: {
        PAINTSTRUCT paint{};
        HDC dc = BeginPaint(hwnd, &paint);
        FillRect(dc, &paint.rcPaint, hostBackgroundBrush());
        EndPaint(hwnd, &paint);
        return 0;
    }
    default:
        break;
    }
    return DefWindowProcW(hwnd, message, wParam, lParam);
}

bool ensureHostWindowClass()
{
    static const bool registered = []() {
        WNDCLASSEXW windowClass{};
        windowClass.cbSize = sizeof(windowClass);
        windowClass.style = CS_DBLCLKS;
        windowClass.lpfnWndProc = hostWindowProc;
        windowClass.hInstance = GetModuleHandleW(nullptr);
        windowClass.hCursor = LoadCursorW(nullptr, IDC_ARROW);
        windowClass.lpszClassName = kHostWindowClass;
        if (RegisterClassExW(&windowClass) != 0) {
            return true;
        }
        return GetLastError() == ERROR_CLASS_ALREADY_EXISTS;
    }();
    return registered;
}

QString hresultText(HRESULT result)
{
    return QStringLiteral("0x%1").arg(static_cast<quint32>(result), 8, 16, QLatin1Char('0'));
}

QString readRegistryString(const QString &subKey)
{
    HKEY key = nullptr;
    if (RegOpenKeyExW(HKEY_CLASSES_ROOT, reinterpret_cast<LPCWSTR>(subKey.utf16()), 0, KEY_READ, &key)
        != ERROR_SUCCESS) {
        return QString();
    }

    wchar_t buffer[512] = {};
    DWORD size = sizeof(buffer) - sizeof(wchar_t);
    DWORD type = 0;
    const LONG status =
        RegQueryValueExW(key, nullptr, nullptr, &type, reinterpret_cast<LPBYTE>(buffer), &size);
    RegCloseKey(key);
    if (status != ERROR_SUCCESS || (type != REG_SZ && type != REG_EXPAND_SZ)) {
        return QString();
    }
    buffer[sizeof(buffer) / sizeof(wchar_t) - 1] = L'\0';
    return QString::fromWCharArray(buffer).trimmed();
}

/// 找 .ext 的预览处理器 CLSID：直接读注册表而不是走 IQueryAssociations ——
/// 预览处理器只认 ShellEx\{8895b1c6-...} 这一处，扩展名 / ProgID / SystemFileAssociations
/// 是仅有的三个落点，没必要为此再引入一套 Shell 关联接口。
bool resolveHandlerClsid(const QString &path, CLSID *clsid)
{
    const QString suffix = QFileInfo(path).suffix().toLower();
    if (suffix.isEmpty()) {
        return false;
    }

    const QString association = QString::fromWCharArray(kPreviewHandlerGuid);
    QStringList candidates;
    candidates << QStringLiteral(".") + suffix + QStringLiteral("\\ShellEx\\") + association;
    candidates << QStringLiteral("SystemFileAssociations\\.") + suffix + QStringLiteral("\\ShellEx\\")
                      + association;

    const QString progId = readRegistryString(QStringLiteral(".") + suffix);
    if (!progId.isEmpty()) {
        candidates << progId + QStringLiteral("\\ShellEx\\") + association;
    }

    for (const QString &candidate : candidates) {
        const QString value = readRegistryString(candidate);
        if (value.isEmpty()) {
            continue;
        }
        if (SUCCEEDED(CLSIDFromString(reinterpret_cast<LPCOLESTR>(value.utf16()), clsid))) {
            return true;
        }
    }
    return false;
}

} // namespace

/// 原生宿主的全部 Windows 状态都在这里：头文件不暴露 windows.h，也让 attach/detach 的
/// 资源顺序集中在一处可审。
class PreviewHost::Private
{
public:
    void attachSignals();
    void scheduleGeometry();
    void applyGeometry();
    void restoreParentFocus();
    void teardown();
    bool hasResources() const
    {
        return handler || hostWindow || container || window || ownsOle;
    }

    PreviewHost *owner = nullptr;
    QQuickItem *container = nullptr;
    QQuickWindow *window = nullptr;
    HWND hostWindow = nullptr;
    IPreviewHandler *handler = nullptr;
    QTimer *geometryTimer = nullptr;
    QList<QMetaObject::Connection> connections;
    bool handlerWindowSet = false;
    bool ownsOle = false;
    bool tearingDown = false;
};

void PreviewHost::Private::attachSignals()
{
    const auto schedule = [this]() { scheduleGeometry(); };

    connections << QObject::connect(container, &QQuickItem::widthChanged, owner, schedule);
    connections << QObject::connect(container, &QQuickItem::heightChanged, owner, schedule);
    connections << QObject::connect(container, &QQuickItem::xChanged, owner, schedule);
    connections << QObject::connect(container, &QQuickItem::yChanged, owner, schedule);
    connections << QObject::connect(container, &QQuickItem::visibleChanged, owner, schedule);
    connections << QObject::connect(container, &QQuickItem::windowChanged, owner, schedule);
    connections << QObject::connect(container, &QObject::destroyed, owner, [this]() {
        container = nullptr;
        owner->detach();
    });

    connections << QObject::connect(window, &QWindow::widthChanged, owner, schedule);
    connections << QObject::connect(window, &QWindow::heightChanged, owner, schedule);
    connections << QObject::connect(window, &QWindow::xChanged, owner, schedule);
    connections << QObject::connect(window, &QWindow::yChanged, owner, schedule);
    connections << QObject::connect(window, &QWindow::screenChanged, owner, schedule);
    connections << QObject::connect(window, &QWindow::visibleChanged, owner, schedule);
    connections << QObject::connect(window, &QObject::destroyed, owner, [this]() {
        window = nullptr;
        owner->detach();
    });
}

void PreviewHost::Private::scheduleGeometry()
{
    if (!geometryTimer) {
        applyGeometry();
        return;
    }
    geometryTimer->start();
}

void PreviewHost::Private::applyGeometry()
{
    if (!handler || !hostWindow || !IsWindow(hostWindow) || !container) {
        return;
    }

    if (!window || !window->isVisible() || !container->isVisible() || container->width() < 1
        || container->height() < 1) {
        ShowWindow(hostWindow, SW_HIDE);
        return;
    }

    const HWND parent = reinterpret_cast<HWND>(window->winId());
    if (parent && GetParent(hostWindow) != parent) {
        SetParent(hostWindow, parent);
    }

    const qreal ratio = window->devicePixelRatio();
    const QPointF scenePos = container->mapToScene(QPointF(0, 0));
    const int left = qRound(scenePos.x() * ratio);
    const int top = qRound(scenePos.y() * ratio);
    const int width = qMax(1, qRound((scenePos.x() + container->width()) * ratio) - left);
    const int height = qMax(1, qRound((scenePos.y() + container->height()) * ratio) - top);

    // 裁剪：容器可能被 ScrollView/父项 clip 掉一部分（滚动到半截、面板收起中）。
    // 原生子窗口不认 Qt 的裁剪，所以自己算「容器 scene 矩形 ∩ 所有 clip 祖先 ∩ 窗口」
    // 的可见部分：完全不可见就隐藏，部分可见就用 SetWindowRgn 把窗口裁到可见区，
    // 否则会在面板外留下残影。
    QRectF visible = QRectF(scenePos, QSizeF(container->width(), container->height()));
    for (QQuickItem *ancestor = container->parentItem(); ancestor != nullptr;
         ancestor = ancestor->parentItem()) {
        if (!ancestor->clip()) {
            continue;
        }
        const QPointF ancestorOrigin = ancestor->mapToScene(QPointF(0, 0));
        visible = visible.intersected(
            QRectF(ancestorOrigin, QSizeF(ancestor->width(), ancestor->height())));
    }
    visible = visible.intersected(QRectF(0, 0, window->width(), window->height()));
    if (visible.width() < 1 || visible.height() < 1) {
        ShowWindow(hostWindow, SW_HIDE);
        return;
    }

    SetWindowPos(hostWindow, nullptr, left, top, width, height, SWP_NOZORDER | SWP_NOACTIVATE);

    const QRect visiblePhysical(
        qRound((visible.left() - scenePos.x()) * ratio),
        qRound((visible.top() - scenePos.y()) * ratio),
        qMax(1, qRound(visible.width() * ratio)),
        qMax(1, qRound(visible.height() * ratio)));
    if (visiblePhysical == QRect(0, 0, width, height)) {
        SetWindowRgn(hostWindow, nullptr, TRUE); // 完全可见：清掉旧 region
    } else {
        HRGN region = CreateRectRgn(visiblePhysical.left(), visiblePhysical.top(),
                                    visiblePhysical.right() + 1, visiblePhysical.bottom() + 1);
        if (SetWindowRgn(hostWindow, region, TRUE) == 0) {
            DeleteObject(region);
        }
    }

    RECT rect{0, 0, width, height};
    if (!handlerWindowSet) {
        handler->SetWindow(hostWindow, &rect);
        handlerWindowSet = true;
    }
    handler->SetRect(&rect);
    ShowWindow(hostWindow, SW_SHOWNA);
    emit owner->geometryChanged();
}

/// 预览处理器在 DoPreview 时可能把焦点抢到自己的窗口，之后左右键就不再进 QML。
/// 这里在首次显示后检查一次：焦点落在宿主窗口或其子窗口上就还给 Qt 主窗口。
void PreviewHost::Private::restoreParentFocus()
{
    if (!hostWindow || !IsWindow(hostWindow)) {
        return;
    }
    const HWND focus = GetFocus();
    if (focus == nullptr) {
        return;
    }
    if (focus == hostWindow || IsChild(hostWindow, focus)) {
        if (window) {
            SetFocus(reinterpret_cast<HWND>(window->winId()));
        }
    }
}

void PreviewHost::Private::teardown()
{
    if (tearingDown) {
        return;
    }
    tearingDown = true;

    if (geometryTimer) {
        geometryTimer->stop();
    }
    for (const QMetaObject::Connection &connection : connections) {
        QObject::disconnect(connection);
    }
    connections.clear();

    // 顺序不能换：Unload 让处理器自己收尾（它会销毁自己创建的窗口、断开可能存在的跨进程连接），
    // 之后才能 Release；宿主窗口要等处理器释放后再销毁，否则处理器可能向已死的父窗口发消息。
    if (handler) {
        handler->Unload();
        handler->Release();
        handler = nullptr;
    }
    handlerWindowSet = false;

    if (hostWindow) {
        if (IsWindow(hostWindow)) {
            DestroyWindow(hostWindow);
        }
        hostWindow = nullptr;
    }

    container = nullptr;
    window = nullptr;

    if (ownsOle) {
        OleUninitialize();
        ownsOle = false;
    }

    tearingDown = false;
}

PreviewHost::PreviewHost(QObject *parent)
    : QObject(parent)
    , d(std::make_unique<Private>())
{
    d->owner = this;
    d->geometryTimer = new QTimer(this);
    d->geometryTimer->setSingleShot(true);
    d->geometryTimer->setInterval(0);
    connect(d->geometryTimer, &QTimer::timeout, this, [this]() { d->applyGeometry(); });
}

PreviewHost::~PreviewHost()
{
    detach();
}

bool PreviewHost::attach(QQuickItem *container, const QString &path)
{
    detach();

    if (!container) {
        setState(Failed, QStringLiteral("预览容器为空"));
        return false;
    }
    QQuickWindow *window = container->window();
    if (!window) {
        setState(Failed, QStringLiteral("预览容器尚未挂到窗口"));
        return false;
    }
    if (path.isEmpty() || !QFileInfo::exists(path)) {
        setState(Unsupported, QStringLiteral("文件不存在"));
        return false;
    }

    // Shell 的解析接口只认原生分隔符：QML/调试接口传进来的可能是 "D:/a/b.pdf"，
    // 直接喂 SHCreateItemFromParsingName 会得到 E_INVALIDARG。
    const QString nativePath = QDir::toNativeSeparators(path);

    const auto fail = [this, &path](State state, const QString &status) {
        // Unsupported 是正常降级（例如本机没有 mp4 处理器），只有真正的失败值得留在日志里。
        if (state == Failed) {
            qWarning().noquote() << "[preview]" << status << "path:" << path;
        }
        d->teardown();
        setState(state, status);
        return false;
    };

    // Shell 预览处理器是 STA 组件：Qt 的拖放通常已经把 OLE 初始化过了（此时返回 S_FALSE），
    // 但启动早期或 --self-test 路径未必，所以自己补一次并记住是否由我方初始化。
    const HRESULT oleResult = OleInitialize(nullptr);
    if (oleResult == RPC_E_CHANGED_MODE) {
        setState(Failed, QStringLiteral("线程处于 MTA，无法承载 STA 预览处理器"));
        return false;
    }
    if (FAILED(oleResult)) {
        setState(Failed, QStringLiteral("OleInitialize 失败 %1").arg(hresultText(oleResult)));
        return false;
    }
    d->ownsOle = (oleResult == S_OK);

    IShellItem *item = nullptr;
    HRESULT result = SHCreateItemFromParsingName(
        reinterpret_cast<LPCWSTR>(nativePath.utf16()), nullptr, IID_PPV_ARGS(&item));
    if (FAILED(result) || !item) {
        return fail(Failed, QStringLiteral("无法解析 Shell 项目 %1").arg(hresultText(result)));
    }

    IPreviewHandler *handler = nullptr;
    CLSID handlerClsid{};
    // 少数 Shell 扩展直接由 IShellItem 暴露 IPreviewHandler；绝大多数情况要走注册表 CLSID。
    if (FAILED(item->QueryInterface(IID_PPV_ARGS(&handler)))) {
        handler = nullptr;
        if (!resolveHandlerClsid(path, &handlerClsid)) {
            item->Release();
            return fail(Unsupported, QStringLiteral("系统没有 .%1 的预览处理器")
                                        .arg(QFileInfo(path).suffix()));
        }
        result = CoCreateInstance(handlerClsid, nullptr, CLSCTX_INPROC_SERVER | CLSCTX_LOCAL_SERVER,
                                  IID_PPV_ARGS(&handler));
        if (FAILED(result) || !handler) {
            item->Release();
            return fail(Failed, QStringLiteral("预览处理器启动失败 %1").arg(hresultText(result)));
        }
    } else {
        qInfo().noquote() << "[preview] IShellItem 直接提供 IPreviewHandler:" << path;
    }

    bool initialized = false;
    IInitializeWithItem *withItem = nullptr;
    if (SUCCEEDED(handler->QueryInterface(IID_PPV_ARGS(&withItem)))) {
        initialized = SUCCEEDED(withItem->Initialize(item, 0));
        withItem->Release();
    }
    if (!initialized) {
        IInitializeWithFile *withFile = nullptr;
        if (SUCCEEDED(handler->QueryInterface(IID_PPV_ARGS(&withFile)))) {
            initialized = SUCCEEDED(
                withFile->Initialize(reinterpret_cast<LPCWSTR>(nativePath.utf16()), 0));
            withFile->Release();
        }
    }
    item->Release();
    if (!initialized) {
        handler->Release();
        return fail(Failed, QStringLiteral("预览处理器初始化失败"));
    }

    HWND parent = reinterpret_cast<HWND>(window->winId());
    if (!parent) {
        handler->Release();
        return fail(Failed, QStringLiteral("窗口尚未创建"));
    }
    if (!ensureHostWindowClass()) {
        handler->Release();
        return fail(Failed, QStringLiteral("注册宿主窗口类失败"));
    }
    HWND host = CreateWindowExW(0, kHostWindowClass, L"", WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                                0, 0, 1, 1, parent, nullptr, GetModuleHandleW(nullptr), nullptr);
    if (!host) {
        handler->Release();
        return fail(Failed, QStringLiteral("创建宿主窗口失败"));
    }

    d->handler = handler;
    d->hostWindow = host;
    d->container = container;
    d->window = window;

    // 深色面板里处理器默认会刷白底，先给出面板底色让首帧不刺眼。
    IPreviewHandlerVisuals *visuals = nullptr;
    if (SUCCEEDED(handler->QueryInterface(IID_PPV_ARGS(&visuals)))) {
        visuals->SetBackgroundColor(RGB(0x1b, 0x1b, 0x1b));
        visuals->Release();
    }

    d->applyGeometry();

    result = handler->DoPreview();
    if (FAILED(result)) {
        return fail(Failed, QStringLiteral("预览渲染失败 %1").arg(hresultText(result)));
    }

    d->attachSignals();
    ShowWindow(host, SW_SHOWNA);
    d->restoreParentFocus();
    setState(Previewing, QStringLiteral("原生预览"));
    qInfo().noquote() << "[preview] attached" << path << "host=" << reinterpret_cast<quintptr>(host)
                      << "dpr=" << window->devicePixelRatio();
    return true;
}

void PreviewHost::detach()
{
    if (!d || (!d->hasResources() && m_state == Idle)) {
        return;
    }
    d->teardown();
    setState(Idle, QString());
}

quintptr PreviewHost::hostWindowHandle() const
{
    return d && d->hostWindow != nullptr ? reinterpret_cast<quintptr>(d->hostWindow) : 0;
}

void PreviewHost::setState(State state, const QString &status)
{
    if (m_state == state && m_statusText == status) {
        return;
    }
    m_state = state;
    m_statusText = status;
    emit stateChanged();
}
