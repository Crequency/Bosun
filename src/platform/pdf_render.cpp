#include "platform/pdf_render.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDir>
#include <QFileInfo>
#include <QHash>
#include <QImage>
#include <QUrl>
#include <QUrlQuery>
#include <QVariantMap>

#include <windows.h>
#include <objidl.h>
#include <roapi.h>
#include <shcore.h>
#include <winstring.h>

#include <cstring>
#include <future>
#include <mutex>
#include <string>

namespace {

// ---- WinRT ABI（手写；顺序来自 Windows SDK winmd 生成的 IDL）----

const GUID kIidAsyncInfo = {0x00000036, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
const GUID kIidStorageFileStatics = {0x5984C710, 0xDAF2, 0x43C8, {0x8B, 0xB4, 0xA4, 0xD3, 0xEA, 0xCF, 0xD0, 0x3F}};
const GUID kIidPdfDocumentStatics = {0x433A0B5F, 0xC007, 0x4788, {0x90, 0xF2, 0x08, 0x14, 0x3D, 0x92, 0x25, 0x99}};
const GUID kIidPdfDocument = {0xAC7EBEDD, 0x80FA, 0x4089, {0x84, 0x6E, 0x81, 0xB7, 0x7F, 0xF5, 0xA8, 0x6C}};
const GUID kIidPdfPage = {0x9DB4B0C8, 0x5320, 0x4CFC, {0xAD, 0x76, 0x49, 0x3F, 0xDA, 0xD0, 0xE5, 0x94}};
const GUID kIidPdfPageRenderOptions = {0x3C98056F, 0xB7CF, 0x4C29, {0x9A, 0x04, 0x52, 0xD9, 0x02, 0x67, 0xF4, 0x25}};
const GUID kIidRandomAccessStream = {0x905A0FE1, 0xBC53, 0x11DF, {0x8C, 0x49, 0x00, 0x1E, 0x4F, 0xC6, 0x86, 0xDA}};

constexpr int kAsyncTimeoutMs = 15000;
constexpr int kMaxRenderWidth = 1600;
constexpr qint64 kMaxEncodedBytes = 64 * 1024 * 1024;

constexpr int kDocumentCacheLimit = 4;
constexpr int kPageCacheLimit = 32;
constexpr qint64 kPageCacheBytesLimit = 64LL * 1024 * 1024;

struct IUnknownAbi
{
    virtual HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void **object) = 0;
    virtual ULONG STDMETHODCALLTYPE AddRef() = 0;
    virtual ULONG STDMETHODCALLTYPE Release() = 0;
};

struct IInspectableAbi : IUnknownAbi
{
    virtual HRESULT STDMETHODCALLTYPE GetIids(ULONG *count, IID **iids) = 0;
    virtual HRESULT STDMETHODCALLTYPE GetRuntimeClassName(HSTRING *name) = 0;
    virtual HRESULT STDMETHODCALLTYPE GetTrustLevel(int *level) = 0;
};

/// IAsyncInfo 只能单独 QI：IAsyncOperation 的 vtable 上没有 get_Status。
struct AsyncInfoAbi : IInspectableAbi
{
    virtual HRESULT STDMETHODCALLTYPE get_Id(UINT32 *id) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Status(int *status) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_ErrorCode(HRESULT *code) = 0;
    virtual HRESULT STDMETHODCALLTYPE Cancel() = 0;
    virtual HRESULT STDMETHODCALLTYPE Close() = 0;
};

struct AsyncOperationAbi : IInspectableAbi
{
    virtual HRESULT STDMETHODCALLTYPE put_Completed(void *handler) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Completed(void **handler) = 0;
    virtual HRESULT STDMETHODCALLTYPE GetResults(void **results) = 0;
};

struct AsyncActionAbi : IInspectableAbi
{
    virtual HRESULT STDMETHODCALLTYPE put_Completed(void *handler) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Completed(void **handler) = 0;
};

struct StorageFileStaticsAbi : IInspectableAbi
{
    virtual HRESULT STDMETHODCALLTYPE GetFileFromPathAsync(HSTRING path,
                                                           AsyncOperationAbi **operation) = 0;
};

struct PdfDocumentStaticsAbi : IInspectableAbi
{
    virtual HRESULT STDMETHODCALLTYPE LoadFromFileAsync(IInspectableAbi *file,
                                                        AsyncOperationAbi **operation) = 0;
};

struct PdfDocumentAbi : IInspectableAbi
{
    virtual HRESULT STDMETHODCALLTYPE GetPage(UINT32 index, IInspectableAbi **page) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_PageCount(UINT32 *count) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsPasswordProtected(unsigned char *value) = 0;
};

struct SizeF
{
    float width = 0;
    float height = 0;
};

struct PdfPageAbi : IInspectableAbi
{
    virtual HRESULT STDMETHODCALLTYPE RenderToStreamAsync(IInspectableAbi *outputStream,
                                                          AsyncActionAbi **action) = 0;
    virtual HRESULT STDMETHODCALLTYPE RenderWithOptionsToStreamAsync(
        IInspectableAbi *outputStream, IInspectableAbi *options, AsyncActionAbi **action) = 0;
    virtual HRESULT STDMETHODCALLTYPE PreparePageAsync(AsyncActionAbi **action) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Index(UINT32 *index) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Size(SizeF *size) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Dimensions(IInspectableAbi **dimensions) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Rotation(int *rotation) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_PreferredZoom(float *zoom) = 0;
};

struct PdfPageRenderOptionsAbi : IInspectableAbi
{
    virtual HRESULT STDMETHODCALLTYPE get_SourceRect(void *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_SourceRect(const void *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_DestinationWidth(UINT32 *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_DestinationWidth(UINT32 value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_DestinationHeight(UINT32 *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_DestinationHeight(UINT32 value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_BackgroundColor(void *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_BackgroundColor(const void *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsIgnoringHighContrast(unsigned char *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsIgnoringHighContrast(unsigned char value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_BitmapEncoderId(GUID *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_BitmapEncoderId(GUID value) = 0;
};

struct RandomAccessStreamAbi : IInspectableAbi
{
    virtual HRESULT STDMETHODCALLTYPE get_Size(UINT64 *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_Size(UINT64 value) = 0;
    virtual HRESULT STDMETHODCALLTYPE GetInputStreamAt(UINT64 position, IInspectableAbi **stream) = 0;
    virtual HRESULT STDMETHODCALLTYPE GetOutputStreamAt(UINT64 position, IInspectableAbi **stream) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Position(UINT64 *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE Seek(UINT64 position) = 0;
    virtual HRESULT STDMETHODCALLTYPE CloneStream(IInspectableAbi **stream) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_CanRead(unsigned char *value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_CanWrite(unsigned char *value) = 0;
};

using CreateRandomAccessStreamOverStreamFn = HRESULT(WINAPI *)(IStream *stream, int options,
                                                             REFIID riid, void **object);

QString hresultText(HRESULT result)
{
    return QStringLiteral("0x%1").arg(static_cast<quint32>(result), 8, 16, QLatin1Char('0'));
}

class HString
{
public:
    explicit HString(const QString &text)
    {
        WindowsCreateString(reinterpret_cast<LPCWSTR>(text.utf16()),
                            static_cast<UINT32>(text.size()), &m_value);
    }
    ~HString() { WindowsDeleteString(m_value); }
    HString(const HString &) = delete;
    HString &operator=(const HString &) = delete;

    HSTRING value() const { return m_value; }

private:
    HSTRING m_value = nullptr;
};

bool waitForAsync(IInspectableAbi *asyncBase, HRESULT *errorCode)
{
    AsyncInfoAbi *info = nullptr;
    const HRESULT qiResult = asyncBase->QueryInterface(kIidAsyncInfo,
                                                       reinterpret_cast<void **>(&info));
    if (FAILED(qiResult) || info == nullptr) {
        *errorCode = qiResult;
        return false;
    }

    const ULONGLONG deadline = GetTickCount64() + kAsyncTimeoutMs;
    for (;;) {
        int status = 0;
        const HRESULT statusResult = info->get_Status(&status);
        if (FAILED(statusResult)) {
            info->Release();
            *errorCode = statusResult;
            return false;
        }
        if (status == 1) { // AsyncStatus.Completed
            info->Release();
            return true;
        }
        if (status != 0) { // Error / Canceled
            info->get_ErrorCode(errorCode);
            info->Release();
            return false;
        }
        if (GetTickCount64() > deadline) {
            info->Release();
            *errorCode = HRESULT_FROM_WIN32(ERROR_TIMEOUT);
            return false;
        }
        Sleep(5);
    }
}

struct WinRtSession
{
    bool ownsInitialization = false;
};

bool enterMta(WinRtSession *session)
{
    const HRESULT result = RoInitialize(RO_INIT_MULTITHREADED);
    if (result == RPC_E_CHANGED_MODE) {
        return true; // 线程已经是 STA；WinRT 仍可调用
    }
    if (FAILED(result)) {
        return false;
    }
    session->ownsInitialization = (result == S_OK);
    return true;
}

void leaveMta(WinRtSession *session)
{
    if (session->ownsInitialization) {
        RoUninitialize();
    }
    session->ownsInitialization = false;
}

IStream *createMemoryStream()
{
    IStream *stream = nullptr;
    if (FAILED(CreateStreamOnHGlobal(nullptr, TRUE, &stream))) {
        return nullptr;
    }
    return stream;
}

CreateRandomAccessStreamOverStreamFn randomAccessStreamFactory()
{
    static const auto function = []() -> CreateRandomAccessStreamOverStreamFn {
        const HMODULE module = LoadLibraryW(L"shcore.dll");
        if (module == nullptr) {
            return nullptr;
        }
        const FARPROC address = GetProcAddress(module, "CreateRandomAccessStreamOverStream");
        CreateRandomAccessStreamOverStreamFn resolved = nullptr;
        static_assert(sizeof(resolved) == sizeof(address), "FARPROC 必须与函数指针同宽");
        std::memcpy(&resolved, &address, sizeof(resolved));
        return resolved;
    }();
    return function;
}

QByteArray readStreamBytes(IStream *stream)
{
    LARGE_INTEGER zero{};
    stream->Seek(zero, STREAM_SEEK_SET, nullptr);

    QByteArray bytes;
    char buffer[64 * 1024];
    for (;;) {
        ULONG read = 0;
        const HRESULT result = stream->Read(buffer, sizeof(buffer), &read);
        if (read > 0) {
            bytes.append(buffer, static_cast<int>(read));
        }
        if (result != S_OK || read == 0) {
            break;
        }
        if (bytes.size() > kMaxEncodedBytes) {
            break;
        }
    }
    return bytes;
}

/// 一次渲染的结果，以及分项耗时/缓存命中（供 renderPageInfo 与自测用）。
struct RenderOutcome
{
    QImage image;
    int pageCount = 0;
    QString error;
    qint64 docLoadMs = 0;
    qint64 pageRenderMs = 0;
    bool cached = false;
};

} // namespace

/// 缓存状态：文档缓存 + 页位图缓存 + 统计。所有访问都在 mutex 内。
class PdfRender::Private
{
public:
    struct DocumentEntry
    {
        PdfDocumentAbi *document = nullptr;
        int pageCount = 0;
        quint64 tick = 0;
    };

    struct PageEntry
    {
        QImage image;
        qint64 bytes = 0;
        quint64 tick = 0;
    };

    ~Private()
    {
        for (auto &entry : documents) {
            if (entry.document != nullptr) {
                entry.document->Release();
            }
        }
    }

    std::mutex mutex;
    QHash<QString, DocumentEntry> documents;
    QHash<QString, PageEntry> pages;
    qint64 pageBytes = 0;
    quint64 documentTick = 0;
    quint64 pageTick = 0;
    quint64 documentHits = 0;
    quint64 documentMisses = 0;
    quint64 pageHits = 0;
    quint64 pageMisses = 0;
};

namespace {

/// 缓存键：路径统一成原生分隔符 + 小写（Windows 路径大小写不敏感），页号与宽度各占一段。
QString documentKey(const QString &path)
{
    return QDir::toNativeSeparators(path).toLower();
}

QString pageKeyOf(const QString &documentKeyText, int pageIndex, int width)
{
    return documentKeyText + QLatin1Char('|') + QString::number(pageIndex) + QLatin1Char('|')
           + QString::number(width);
}

/// LRU：按 tick 找最旧的一条（缓存只有几十条，线性扫描足够，省掉链表维护）。
template <typename Hash>
typename Hash::iterator oldestEntry(Hash &cache)
{
    auto oldest = cache.begin();
    for (auto it = cache.begin(); it != cache.end(); ++it) {
        if (it.value().tick < oldest.value().tick) {
            oldest = it;
        }
    }
    return oldest;
}

void evictDocuments(PdfRender::Private &state)
{
    while (state.documents.size() > kDocumentCacheLimit) {
        auto oldest = oldestEntry(state.documents);
        if (oldest.value().document != nullptr) {
            oldest.value().document->Release();
        }
        state.documents.erase(oldest);
    }
}

void evictPages(PdfRender::Private &state)
{
    while (state.pages.size() > kPageCacheLimit || state.pageBytes > kPageCacheBytesLimit) {
        auto oldest = oldestEntry(state.pages);
        state.pageBytes -= oldest.value().bytes;
        state.pages.erase(oldest);
    }
}

/// 加载文档（调用方已持有 mutex），成功时插入缓存并做 LRU 淘汰；失败只写 outcome->error。
bool loadDocument(PdfRender::Private &state, const QString &path, RenderOutcome *outcome)
{
    PDF_TRACE("TRACE load: factory StorageFile");
    HString storageClass(QStringLiteral("Windows.Storage.StorageFile"));
    StorageFileStaticsAbi *storageStatics = nullptr;
    HRESULT hr = RoGetActivationFactory(storageClass.value(), kIidStorageFileStatics,
                                        reinterpret_cast<void **>(&storageStatics));
    if (FAILED(hr) || storageStatics == nullptr) {
        outcome->error = QStringLiteral("无法获取 StorageFile 激活工厂 %1").arg(hresultText(hr));
        return false;
    }

    PDF_TRACE("TRACE load: GetFileFromPathAsync");
    HString nativePath(QDir::toNativeSeparators(path));
    AsyncOperationAbi *fileOperation = nullptr;
    hr = storageStatics->GetFileFromPathAsync(nativePath.value(), &fileOperation);
    storageStatics->Release();
    if (FAILED(hr) || fileOperation == nullptr) {
        outcome->error = QStringLiteral("无法创建 StorageFile %1").arg(hresultText(hr));
        return false;
    }
    PDF_TRACE("TRACE load: waiting file async");
    HRESULT asyncError = S_OK;
    if (!waitForAsync(fileOperation, &asyncError)) {
        fileOperation->Release();
        outcome->error = QStringLiteral("打开文件超时/失败 %1").arg(hresultText(asyncError));
        return false;
    }
    IInspectableAbi *storageFile = nullptr;
    hr = fileOperation->GetResults(reinterpret_cast<void **>(&storageFile));
    fileOperation->Release();
    if (FAILED(hr) || storageFile == nullptr) {
        outcome->error = QStringLiteral("StorageFile 结果无效 %1").arg(hresultText(hr));
        return false;
    }

    HString pdfClass(QStringLiteral("Windows.Data.Pdf.PdfDocument"));
    PdfDocumentStaticsAbi *pdfStatics = nullptr;
    hr = RoGetActivationFactory(pdfClass.value(), kIidPdfDocumentStatics,
                                reinterpret_cast<void **>(&pdfStatics));
    if (FAILED(hr) || pdfStatics == nullptr) {
        storageFile->Release();
        outcome->error = QStringLiteral("无法获取 PdfDocument 激活工厂 %1").arg(hresultText(hr));
        return false;
    }
    PDF_TRACE("TRACE load: LoadFromFileAsync");
    AsyncOperationAbi *documentOperation = nullptr;
    hr = pdfStatics->LoadFromFileAsync(storageFile, &documentOperation);
    pdfStatics->Release();
    storageFile->Release();
    if (FAILED(hr) || documentOperation == nullptr) {
        outcome->error = QStringLiteral("PdfDocument.LoadFromFileAsync 失败 %1")
                            .arg(hresultText(hr));
        return false;
    }
    if (!waitForAsync(documentOperation, &asyncError)) {
        documentOperation->Release();
        outcome->error = QStringLiteral("加载 PDF 失败 %1").arg(hresultText(asyncError));
        return false;
    }
    IInspectableAbi *documentBase = nullptr;
    hr = documentOperation->GetResults(reinterpret_cast<void **>(&documentBase));
    documentOperation->Release();
    if (FAILED(hr) || documentBase == nullptr) {
        outcome->error = QStringLiteral("PDF 文档结果无效 %1").arg(hresultText(hr));
        return false;
    }
    PdfDocumentAbi *document = nullptr;
    hr = documentBase->QueryInterface(kIidPdfDocument, reinterpret_cast<void **>(&document));
    documentBase->Release();
    if (FAILED(hr) || document == nullptr) {
        outcome->error = QStringLiteral("不是可用的 PDF 文档 %1").arg(hresultText(hr));
        return false;
    }

    UINT32 pageCount = 0;
    document->get_PageCount(&pageCount);

    PdfRender::Private::DocumentEntry entry;
    entry.document = document;
    entry.pageCount = static_cast<int>(pageCount);
    entry.tick = ++state.documentTick;
    state.documents.insert(documentKey(path), entry);
    evictDocuments(state);
    outcome->pageCount = entry.pageCount;
    return true;
}

/// 从已加载的文档渲染一页（调用方已持有 mutex）。
QImage renderPageFromDocument(PdfRender::Private::DocumentEntry &entry, int pageIndex, int width,
                              RenderOutcome *outcome)
{
    if (pageIndex < 0 || pageIndex >= entry.pageCount) {
        outcome->error = QStringLiteral("页码超出范围（共 %1 页）").arg(entry.pageCount);
        return {};
    }

    IInspectableAbi *pageBase = nullptr;
    HRESULT hr = entry.document->GetPage(static_cast<UINT32>(pageIndex), &pageBase);
    if (FAILED(hr) || pageBase == nullptr) {
        outcome->error = QStringLiteral("取页失败 %1").arg(hresultText(hr));
        return {};
    }
    PdfPageAbi *page = nullptr;
    hr = pageBase->QueryInterface(kIidPdfPage, reinterpret_cast<void **>(&page));
    pageBase->Release();
    if (FAILED(hr) || page == nullptr) {
        outcome->error = QStringLiteral("不是可用的 PDF 页 %1").arg(hresultText(hr));
        return {};
    }

    SizeF pageSize;
    page->get_Size(&pageSize);
    if (pageSize.width <= 0 || pageSize.height <= 0) {
        page->Release();
        outcome->error = QStringLiteral("页面尺寸无效");
        return {};
    }

    int destinationWidth = width > 0 ? width : static_cast<int>(pageSize.width);
    destinationWidth = qBound(32, destinationWidth, kMaxRenderWidth);
    const int destinationHeight =
        qMax(1, qRound(destinationWidth * pageSize.height / pageSize.width));

    HString optionsClass(QStringLiteral("Windows.Data.Pdf.PdfPageRenderOptions"));
    IInspectableAbi *optionsBase = nullptr;
    hr = RoActivateInstance(optionsClass.value(), reinterpret_cast<IInspectable **>(&optionsBase));
    if (FAILED(hr) || optionsBase == nullptr) {
        page->Release();
        outcome->error = QStringLiteral("无法创建渲染选项 %1").arg(hresultText(hr));
        return {};
    }
    PdfPageRenderOptionsAbi *options = nullptr;
    hr = optionsBase->QueryInterface(kIidPdfPageRenderOptions, reinterpret_cast<void **>(&options));
    optionsBase->Release();
    if (FAILED(hr) || options == nullptr) {
        page->Release();
        outcome->error = QStringLiteral("渲染选项接口无效 %1").arg(hresultText(hr));
        return {};
    }
    options->put_DestinationWidth(static_cast<UINT32>(destinationWidth));
    options->put_DestinationHeight(static_cast<UINT32>(destinationHeight));

    IStream *stream = createMemoryStream();
    RandomAccessStreamAbi *randomAccess = nullptr;
    if (stream == nullptr) {
        options->Release();
        page->Release();
        outcome->error = QStringLiteral("创建内存流失败");
        return {};
    }
    const CreateRandomAccessStreamOverStreamFn createOverStream = randomAccessStreamFactory();
    if (createOverStream == nullptr
        || FAILED(createOverStream(stream, 0, kIidRandomAccessStream,
                                   reinterpret_cast<void **>(&randomAccess)))
        || randomAccess == nullptr) {
        stream->Release();
        options->Release();
        page->Release();
        outcome->error = QStringLiteral("创建随机访问流失败");
        return {};
    }

    AsyncActionAbi *renderAction = nullptr;
    hr = page->RenderWithOptionsToStreamAsync(randomAccess, options, &renderAction);
    options->Release();
    if (FAILED(hr) || renderAction == nullptr) {
        randomAccess->Release();
        stream->Release();
        page->Release();
        outcome->error = QStringLiteral("启动渲染失败 %1").arg(hresultText(hr));
        return {};
    }
    HRESULT asyncError = S_OK;
    if (!waitForAsync(renderAction, &asyncError)) {
        renderAction->Release();
        randomAccess->Release();
        stream->Release();
        page->Release();
        outcome->error = QStringLiteral("渲染超时/失败 %1").arg(hresultText(asyncError));
        return {};
    }
    renderAction->Release();
    randomAccess->Release();
    page->Release();

    const QByteArray encoded = readStreamBytes(stream);
    stream->Release();
    if (encoded.isEmpty()) {
        outcome->error = QStringLiteral("渲染没有产生图像数据");
        return {};
    }
    QImage image = QImage::fromData(encoded);
    if (image.isNull()) {
        outcome->error = QStringLiteral("无法解码渲染结果（%1 字节）").arg(encoded.size());
        return {};
    }
    if (image.width() != destinationWidth) {
        image = image.scaledToWidth(destinationWidth, Qt::SmoothTransformation);
    }
    return image;
}

/// 后台线程：整条链路（含缓存读写）都在锁内跑，保证 cached 文档不会被并发 Release。
#define PDF_TRACE(...) do { std::fprintf(stderr, __VA_ARGS__); std::fprintf(stderr, "\n"); std::fflush(stderr); } while (0)

RenderOutcome renderOnWorkerThread(PdfRender::Private &state, const QString &path, int pageIndex,
                                   int targetWidth)
{
    RenderOutcome outcome;
    PDF_TRACE("TRACE worker start");
    WinRtSession session;
    if (!enterMta(&session)) {
        outcome.error = QStringLiteral("RoInitialize 失败（无法进入 WinRT）");
        return outcome;
    }

    PDF_TRACE("TRACE mta ok");
    std::lock_guard<std::mutex> lock(state.mutex);
    PDF_TRACE("TRACE locked");
    const QString key = documentKey(path);

    auto documentIt = state.documents.find(key);
    PDF_TRACE("TRACE doc lookup done");
    if (documentIt == state.documents.end()) {
        PDF_TRACE("TRACE loading document");
        const qint64 loadStarted = QDateTime::currentMSecsSinceEpoch();
        ++state.documentMisses;
        if (!loadDocument(state, path, &outcome)) {
            leaveMta(&session);
            return outcome;
        }
        outcome.docLoadMs = QDateTime::currentMSecsSinceEpoch() - loadStarted;
        documentIt = state.documents.find(key);
        if (documentIt == state.documents.end()) {
            outcome.error = QStringLiteral("文档缓存插入失败");
            leaveMta(&session);
            return outcome;
        }
    } else {
        ++state.documentHits;
        documentIt.value().tick = ++state.documentTick;
        outcome.pageCount = documentIt.value().pageCount;
    }
    PdfRender::Private::DocumentEntry &document = documentIt.value();

    const QString bitmapKey = pageKeyOf(key, pageIndex, targetWidth);
    auto pageIt = state.pages.find(bitmapKey);
    if (pageIt != state.pages.end() && !pageIt.value().image.isNull()) {
        ++state.pageHits;
        pageIt.value().tick = ++state.pageTick;
        outcome.image = pageIt.value().image;
        outcome.cached = true;
        outcome.pageCount = document.pageCount;
        leaveMta(&session);
        return outcome;
    }

    const qint64 renderStarted = QDateTime::currentMSecsSinceEpoch();
    ++state.pageMisses;
    QImage image = renderPageFromDocument(document, pageIndex, targetWidth, &outcome);
    outcome.pageRenderMs = QDateTime::currentMSecsSinceEpoch() - renderStarted;
    outcome.pageCount = document.pageCount;
    if (image.isNull()) {
        leaveMta(&session);
        return outcome;
    }

    PdfRender::Private::PageEntry entry;
    entry.image = image;
    entry.bytes = static_cast<qint64>(image.sizeInBytes());
    entry.tick = ++state.pageTick;
    state.pageBytes += entry.bytes;
    state.pages.insert(bitmapKey, entry);
    evictPages(state);

    outcome.image = image;
    leaveMta(&session);
    return outcome;
}

} // namespace

PdfRender::PdfRender(QObject *parent)
    : QObject(parent)
    , d(std::make_unique<Private>())
{
}

PdfRender::~PdfRender() = default;

PdfRender *PdfRender::instance()
{
    static PdfRender *render = new PdfRender(QCoreApplication::instance());
    return render;
}

QImage PdfRender::renderPage(const QString &path, int pageIndex, int targetWidth, QString *error)
{
    const qint64 started = QDateTime::currentMSecsSinceEpoch();

    auto future = std::async(std::launch::async, [this, path, pageIndex, targetWidth]() {
        return renderOnWorkerThread(*d, path, pageIndex, targetWidth);
    });
    const RenderOutcome outcome = future.get();

    m_lastRenderMs = QDateTime::currentMSecsSinceEpoch() - started;
    m_lastPageCount = outcome.pageCount;
    m_lastError = outcome.error;
    m_lastCached = outcome.cached;
    m_lastDocLoadMs = outcome.docLoadMs;
    m_lastPageRenderMs = outcome.pageRenderMs;
    emit statusChanged();

    if (error != nullptr) {
        *error = outcome.error;
    }
    return outcome.image;
}

QVariantMap PdfRender::renderPageInfo(const QString &path, int pageIndex, int targetWidth)
{
    QString error;
    const QImage image = renderPage(path, pageIndex, targetWidth, &error);

    QVariantMap info;
    info.insert(QStringLiteral("ok"), !image.isNull());
    info.insert(QStringLiteral("width"), image.width());
    info.insert(QStringLiteral("height"), image.height());
    info.insert(QStringLiteral("pageCount"), m_lastPageCount);
    info.insert(QStringLiteral("ms"), m_lastRenderMs);
    info.insert(QStringLiteral("cached"), m_lastCached);
    info.insert(QStringLiteral("docLoadMs"), m_lastDocLoadMs);
    info.insert(QStringLiteral("pageRenderMs"), m_lastPageRenderMs);
    info.insert(QStringLiteral("error"), error);
    return info;
}

QVariantMap PdfRender::cacheStats() const
{
    std::lock_guard<std::mutex> lock(d->mutex);
    QVariantMap stats;
    stats.insert(QStringLiteral("documentCount"), d->documents.size());
    stats.insert(QStringLiteral("pageCount"), d->pages.size());
    stats.insert(QStringLiteral("pageBytes"), d->pageBytes);
    stats.insert(QStringLiteral("documentHits"), static_cast<qulonglong>(d->documentHits));
    stats.insert(QStringLiteral("documentMisses"), static_cast<qulonglong>(d->documentMisses));
    stats.insert(QStringLiteral("pageHits"), static_cast<qulonglong>(d->pageHits));
    stats.insert(QStringLiteral("pageMisses"), static_cast<qulonglong>(d->pageMisses));
    return stats;
}

void PdfRender::clearCaches()
{
    std::lock_guard<std::mutex> lock(d->mutex);
    for (auto &entry : d->documents) {
        if (entry.document != nullptr) {
            entry.document->Release();
            entry.document = nullptr;
        }
    }
    d->documents.clear();
    d->pages.clear();
    d->pageBytes = 0;
}

PdfPageImageProvider::PdfPageImageProvider(PdfRender *render)
    : QQuickImageProvider(QQuickImageProvider::Image)
    , m_render(render)
{
}

QImage PdfPageImageProvider::requestImage(const QString &id, QSize *size,
                                          const QSize &requestedSize)
{
    if (m_render == nullptr) {
        return {};
    }

    const QString decoded = QUrl::fromPercentEncoding(id.toUtf8());
    const int queryIndex = decoded.indexOf(QLatin1Char('?'));
    const QString path = queryIndex >= 0 ? decoded.left(queryIndex) : decoded;
    const QString query = queryIndex >= 0 ? decoded.mid(queryIndex + 1) : QString();

    const QUrlQuery parameters(query);
    const int pageIndex = parameters.queryItemValue(QStringLiteral("page")).toInt();
    int width = parameters.queryItemValue(QStringLiteral("width")).toInt();
    if (width <= 0 && requestedSize.isValid()) {
        width = requestedSize.width();
    }

    QString error;
    const QImage image = m_render->renderPage(path, pageIndex, width, &error);
    if (size != nullptr) {
        *size = image.size();
    }
    return image;
}
