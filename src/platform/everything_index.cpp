#include "platform/everything_index.h"

#include <QByteArray>
#include <QDateTime>

#include <windows.h>

#include <algorithm>
#include <chrono>
#include <condition_variable>
#include <cstring>
#include <mutex>
#include <thread>

namespace bosun::platform {
namespace {

// ---- Everything IPC 协议常量 -----------------------------------------------------------
// 照抄 Everything SDK 的 include/everything_ipc.h，只取用得到的部分。刻意不把 SDK 的头文件
// 或 DLL 放进仓库：这里用的是它稳定的窗口消息协议，而不是 C API，少一份第三方二进制，
// 也就少一份「随程序分发 lib」的麻烦。
constexpr wchar_t kEverythingIpcWindowClass[] = L"EVERYTHING_TASKBAR_NOTIFICATION";
constexpr wchar_t kReplyWindowClass[] = L"BosunEverythingIpcReply";

// EVERYTHING_WM_IPC = WM_USER：同步读版本号用，wParam 是下面四个字段之一。
constexpr UINT kEverythingIpcMessage = WM_USER;
constexpr WPARAM kIpcGetMajorVersion = 0;
constexpr WPARAM kIpcGetMinorVersion = 1;
constexpr WPARAM kIpcGetRevision = 2;
constexpr WPARAM kIpcGetBuildNumber = 3;

// WM_COPYDATA 的 dwData。QUERYW 是 1.3 起就有的老查询；QUERY2W 是 1.4.1 起的新查询，
// 多给一个 request_flags，能顺带要回文件大小。
constexpr ULONG_PTR kCopyDataQueryW = 2;
constexpr ULONG_PTR kCopyDataQuery2W = 18;

constexpr DWORD kItemFolder = 0x00000001;             // EVERYTHING_IPC_FOLDER
constexpr DWORD kRequestFullPathAndName = 0x00000004; // QUERY2_REQUEST_FULL_PATH_AND_NAME
constexpr DWORD kRequestSize = 0x00000010;            // QUERY2_REQUEST_SIZE
constexpr DWORD kSortNameAscending = 1;               // EVERYTHING_IPC_SORT_NAME_ASCENDING

// 超时预算：IPC 线程等回包 800 ms，调用方多给 400 ms 余量（含发送查询本身的 200 ms）。
// 探测要读四段版本号再跑一次空查询，所以给它更长的等待；失败后 5 s 内不再重探。
constexpr DWORD kSendTimeoutMs = 200;
constexpr int kReplyTimeoutMs = 800;
constexpr int kQueryWaitMs = 1200;
constexpr int kProbeWaitMs = 2000;
constexpr int kProbeCooldownMs = 5000;
constexpr int kSlotWaitMs = 300;
constexpr int kStartupWaitMs = 3000;

enum class Protocol
{
    None,
    Query2, ///< Everything 1.4.1+：完整路径 + 文件大小
    Query1, ///< 更老的版本：名字 + 父路径，没有大小
};

void setError(QString *error, const QString &message)
{
    if (error != nullptr) {
        *error = message;
    }
}

void appendU32(QByteArray &out, quint32 value)
{
    out.append(char(value & 0xFFu));
    out.append(char((value >> 8) & 0xFFu));
    out.append(char((value >> 16) & 0xFFu));
    out.append(char((value >> 24) & 0xFFu));
}

// 回复是 Everything 直接 PostMessage 过来的原始字节，按 pack(1) 排布、长度也不可全信。
// 所以一律按偏移读、绝不 reinterpret_cast 成结构体：未对齐访问和越界读两头都是坑。
bool readU32(const QByteArray &blob, qsizetype offset, quint32 *value)
{
    if (offset < 0 || offset > blob.size() - 4) {
        return false;
    }
    const auto *bytes = reinterpret_cast<const uchar *>(blob.constData()) + offset;
    *value = quint32(bytes[0]) | (quint32(bytes[1]) << 8) | (quint32(bytes[2]) << 16)
        | (quint32(bytes[3]) << 24);
    return true;
}

bool readI64(const QByteArray &blob, qsizetype offset, qint64 *value)
{
    quint32 low = 0;
    quint32 high = 0;
    if (!readU32(blob, offset, &low) || !readU32(blob, offset + 4, &high)) {
        return false;
    }
    *value = qint64((quint64(high) << 32) | quint64(low));
    return true;
}

bool readUtf16(const QByteArray &blob, qsizetype offset, qsizetype units, QString *text)
{
    if (units < 0 || offset < 0 || offset > blob.size() - units * 2) {
        return false;
    }
    QString value;
    value.resize(units);
    if (units != 0) {
        std::memcpy(value.data(), blob.constData() + offset, size_t(units * 2));
    }
    *text = value;
    return true;
}

/// QUERY2 的字符串字段：DWORD 字符数 + NUL 结尾的 UTF-16（也就是 (len + 1) 个字符），
/// 读完把游标推到下一个字段。忘了那个 NUL 就会把 8 字节的大小读偏两个字节——实测踩过。
bool readQuery2String(const QByteArray &blob, qsizetype *cursor, QString *text)
{
    quint32 units = 0;
    if (!readU32(blob, *cursor, &units)) {
        return false;
    }
    const qsizetype offset = *cursor + 4;
    if (!readUtf16(blob, offset, qsizetype(units), text)) {
        return false;
    }
    *cursor = offset + qsizetype(units) * 2 + 2;
    return true;
}

/// QUERYW 的字符串字段：没有长度前缀，只有 NUL 结尾的 UTF-16，偏移由条目给出。
bool readZeroTerminatedUtf16(const QByteArray &blob, quint32 offset, QString *text)
{
    const qsizetype begin = qsizetype(offset);
    if (begin < 0 || begin + 2 > blob.size()) {
        return false;
    }
    qsizetype cursor = begin;
    while (cursor + 1 < blob.size() && (blob.at(cursor) != '\0' || blob.at(cursor + 1) != '\0')) {
        cursor += 2;
    }
    if (cursor + 1 >= blob.size()) {
        return false; // 没有结尾 NUL，说明回包被截断了
    }
    return readUtf16(blob, begin, (cursor - begin) / 2, text);
}

QString nameOfPath(const QString &fullPath)
{
    QString trimmed = fullPath;
    while (trimmed.size() > 3 && trimmed.endsWith(QLatin1Char('\\'))) {
        trimmed.chop(1);
    }
    const qsizetype slash = trimmed.lastIndexOf(QLatin1Char('\\'));
    if (slash < 0) {
        return trimmed;
    }
    const QString name = trimmed.mid(slash + 1);
    return name.isEmpty() ? trimmed : name; // 盘根 "C:\" 没有最后一段，名字就用它自己
}

QString joinDirectory(const QString &directory, const QString &name)
{
    if (directory.isEmpty()) {
        return name;
    }
    if (name.isEmpty()) {
        return directory;
    }
    if (directory.endsWith(QLatin1Char('\\')) || directory.endsWith(QLatin1Char('/'))) {
        return directory + name;
    }
    return directory + QLatin1Char('\\') + name;
}

bool parseQuery2Reply(const QByteArray &blob, QVector<EverythingIndex::Hit> *hits, quint64 *total,
                      QString &error)
{
    constexpr qsizetype kHeaderBytes = 20; // totitems, numitems, offset, request_flags, sort_type
    constexpr qsizetype kItemBytes = 8;    // flags, data_offset

    quint32 totalItems = 0;
    quint32 numItems = 0;
    quint32 offset = 0;
    quint32 requestFlags = 0;
    quint32 sortType = 0;
    if (!readU32(blob, 0, &totalItems) || !readU32(blob, 4, &numItems) || !readU32(blob, 8, &offset)
        || !readU32(blob, 12, &requestFlags) || !readU32(blob, 16, &sortType)) {
        error = QStringLiteral("Everything 回包过短");
        return false;
    }
    if ((requestFlags & (kRequestFullPathAndName | kRequestSize))
        != (kRequestFullPathAndName | kRequestSize)) {
        error = QStringLiteral("Everything 回包缺字段");
        return false;
    }
    if (total != nullptr) {
        *total = totalItems;
    }
    if (hits == nullptr) {
        return true;
    }

    // 条目数按缓冲区实际容量收敛：宁可少给几条，也不能读出去。
    const qsizetype fits = blob.size() > kHeaderBytes ? (blob.size() - kHeaderBytes) / kItemBytes : 0;
    const quint32 count = quint32(std::min<qsizetype>(numItems, fits));
    hits->reserve(int(count));
    for (quint32 index = 0; index < count; ++index) {
        const qsizetype itemOffset = kHeaderBytes + qsizetype(index) * kItemBytes;
        quint32 flags = 0;
        quint32 dataOffset = 0;
        if (!readU32(blob, itemOffset, &flags) || !readU32(blob, itemOffset + 4, &dataOffset)) {
            break;
        }
        qsizetype cursor = qsizetype(dataOffset);
        EverythingIndex::Hit hit;
        if (!readQuery2String(blob, &cursor, &hit.path)) {
            continue; // 单条损坏不该毁掉整批结果
        }
        qint64 size = 0;
        if (!readI64(blob, cursor, &size)) {
            size = 0;
        }
        hit.name = nameOfPath(hit.path);
        hit.isDir = (flags & kItemFolder) != 0;
        hit.sizeKnown = !hit.isDir;
        hit.size = hit.isDir ? 0 : quint64(std::max<qint64>(size, 0));
        hits->append(hit);
    }
    return true;
}

bool parseQuery1Reply(const QByteArray &blob, QVector<EverythingIndex::Hit> *hits, quint64 *total,
                      QString &error)
{
    constexpr qsizetype kHeaderBytes = 28; // totfolders, totfiles, totitems, numfolders, ...
    constexpr qsizetype kItemBytes = 12;   // flags, filename_offset, path_offset

    quint32 totalFolders = 0;
    quint32 totalFiles = 0;
    quint32 totalItems = 0;
    quint32 numFolders = 0;
    quint32 numFiles = 0;
    quint32 numItems = 0;
    quint32 offset = 0;
    if (!readU32(blob, 0, &totalFolders) || !readU32(blob, 4, &totalFiles)
        || !readU32(blob, 8, &totalItems) || !readU32(blob, 12, &numFolders)
        || !readU32(blob, 16, &numFiles) || !readU32(blob, 20, &numItems)
        || !readU32(blob, 24, &offset)) {
        error = QStringLiteral("Everything 回包过短");
        return false;
    }
    if (total != nullptr) {
        *total = totalItems;
    }
    if (hits == nullptr) {
        return true;
    }

    const qsizetype fits = blob.size() > kHeaderBytes ? (blob.size() - kHeaderBytes) / kItemBytes : 0;
    const quint32 count = quint32(std::min<qsizetype>(numItems, fits));
    hits->reserve(int(count));
    for (quint32 index = 0; index < count; ++index) {
        const qsizetype itemOffset = kHeaderBytes + qsizetype(index) * kItemBytes;
        quint32 flags = 0;
        quint32 nameOffset = 0;
        quint32 pathOffset = 0;
        if (!readU32(blob, itemOffset, &flags) || !readU32(blob, itemOffset + 4, &nameOffset)
            || !readU32(blob, itemOffset + 8, &pathOffset)) {
            break;
        }
        QString name;
        QString directory;
        if (!readZeroTerminatedUtf16(blob, nameOffset, &name)
            || !readZeroTerminatedUtf16(blob, pathOffset, &directory)) {
            continue;
        }
        EverythingIndex::Hit hit;
        hit.path = joinDirectory(directory, name);
        hit.name = name;
        hit.isDir = (flags & kItemFolder) != 0;
        hit.sizeKnown = false; // 老协议不回报大小，展示层用「—」占位
        hits->append(hit);
    }
    return true;
}

} // namespace

struct EverythingIndex::Impl
{
    Impl() = default;

    ~Impl()
    {
        {
            std::lock_guard lock(mutex);
            stop = true;
            wakeup.notify_all();
        }
        if (worker.joinable()) {
            worker.join();
        }
    }

    Impl(const Impl &) = delete;
    Impl &operator=(const Impl &) = delete;

    /// 交给 IPC 线程的两类作业。探测和查询必须串行：Everything 每个回复窗口同时只处理
    /// 一个查询，排队发只会让两边互相取消。
    enum class Job
    {
        Probe,
        Query
    };

    bool submit(Job job, const QString &text, int limit, QVector<Hit> *hits, QString *error);

    void run();
    bool probeEverything(QString *versionText, quint64 *total, QString &error);
    bool performQuery(const QString &text, int limit, QVector<Hit> *hits, quint64 *total,
                      QString &error);
    bool transact(const QString &text, int limit, QByteArray *reply, QString &error);
    HWND createReplyWindow();

    static LRESULT CALLBACK replyWindowProc(HWND hwnd, UINT message, WPARAM wParam, LPARAM lParam);

    std::thread worker;
    std::mutex mutex;
    std::condition_variable wakeup;

    bool stop = false;
    bool workerRunning = false;
    bool workerFailed = false; ///< 连回复窗口都建不出来：这个客户端报废了

    // 作业槽：深度刻意只有 1 —— 调用方在等结果，多排队只会把延迟叠给用户。
    bool jobPending = false;
    bool jobDone = false;
    Job jobKind = Job::Probe;
    QString jobText;
    int jobLimit = 0;

    bool jobOk = false;
    QString jobError;
    QVector<Hit> jobHits;
    quint64 jobTotal = 0;

    // 探测结论。写的是 IPC 线程，读的是 GUI 线程，靠 jobDone 的先后关系同步。
    bool available = false;
    QString version;
    quint64 totalItems = 0;
    qint64 lastProbeMs = 0;

    // 以下只在 IPC 线程上使用。
    Protocol protocol = Protocol::None;
    HWND everythingWindow = nullptr;
    HWND replyWindow = nullptr;
    quint32 replyCode = 0;
    quint32 expectedReplyCode = 0;
    QByteArray pendingReply;
};

LRESULT CALLBACK EverythingIndex::Impl::replyWindowProc(HWND hwnd, UINT message, WPARAM wParam,
                                                        LPARAM lParam)
{
    (void)wParam;
    if (message != WM_COPYDATA) {
        return DefWindowProcW(hwnd, message, wParam, lParam);
    }

    auto *self = reinterpret_cast<Impl *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    const auto *copyData = reinterpret_cast<const COPYDATASTRUCT *>(lParam);
    // 只认当前这次查询的回包标识：超时之后迟到的旧回包必须丢掉，否则会把上一次的结果
    // 当成这一次的答案。
    if (self != nullptr && copyData != nullptr && copyData->lpData != nullptr
        && quint32(copyData->dwData) == self->expectedReplyCode) {
        self->pendingReply = QByteArray(static_cast<const char *>(copyData->lpData),
                                        int(copyData->cbData));
    }
    return 1;
}

HWND EverythingIndex::Impl::createReplyWindow()
{
    WNDCLASSEXW windowClass{};
    windowClass.cbSize = sizeof(windowClass);
    windowClass.lpfnWndProc = &Impl::replyWindowProc;
    windowClass.hInstance = GetModuleHandleW(nullptr);
    windowClass.lpszClassName = kReplyWindowClass;
    if (RegisterClassExW(&windowClass) == 0 && GetLastError() != DWORD(ERROR_CLASS_ALREADY_EXISTS)) {
        return nullptr;
    }

    // 隐藏的顶层窗口：Everything 要把结果 PostMessage 到它，所以必须是真的窗口
    // （message-only 窗口既不能被 FindWindow 找到，也不适合当回包目标）。
    HWND window = CreateWindowExW(0, kReplyWindowClass, L"", WS_POPUP, 0, 0, 0, 0, nullptr, nullptr,
                                  windowClass.hInstance, nullptr);
    if (window != nullptr) {
        SetWindowLongPtrW(window, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(this));
    }
    return window;
}

bool EverythingIndex::Impl::transact(const QString &text, int limit, QByteArray *reply,
                                     QString &error)
{
    if (everythingWindow == nullptr || replyWindow == nullptr) {
        error = QStringLiteral("Everything 未连接");
        return false;
    }

    expectedReplyCode = ++replyCode;
    pendingReply.clear();

    QByteArray payload;
    // reply_hwnd 只有 32 位：Win32 用户句柄本身就是 32 位的（x64 上符号扩展），直接截断。
    appendU32(payload, quint32(reinterpret_cast<quintptr>(replyWindow)));
    appendU32(payload, expectedReplyCode);
    appendU32(payload, 0); // search_flags：不加任何限制，语法完全交给 Everything 自己解释
    appendU32(payload, 0); // offset：每次查询都从第一条开始
    appendU32(payload, quint32(std::max(limit, 0)));
    if (protocol == Protocol::Query2) {
        appendU32(payload, kRequestFullPathAndName | kRequestSize);
        appendU32(payload, kSortNameAscending);
    }
    const qsizetype units = text.size();
    payload.append(reinterpret_cast<const char *>(text.utf16()), units * 2);
    payload.append('\0');
    payload.append('\0');

    COPYDATASTRUCT copyData{};
    copyData.dwData = (protocol == Protocol::Query2) ? kCopyDataQuery2W : kCopyDataQueryW;
    copyData.cbData = DWORD(payload.size());
    copyData.lpData = payload.data();

    DWORD_PTR accepted = 0;
    const LRESULT sent = SendMessageTimeoutW(everythingWindow, WM_COPYDATA, WPARAM(replyWindow),
                                             LPARAM(&copyData), SMTO_ABORTIFHUNG | SMTO_BLOCK,
                                             kSendTimeoutMs, &accepted);
    if (sent == 0) {
        error = QStringLiteral("Everything 没有响应");
        return false;
    }
    if (accepted == 0) {
        error = QStringLiteral("Everything 拒绝了查询");
        return false;
    }

    // 回包是 PostMessage 过来的，只等 SendMessage 的返回值什么也拿不到，必须自己泵消息队列。
    // 没有消息时用 MsgWaitForMultipleObjectsEx 睡到「下一条消息到达或超时」：轮询 sleep 会让
    // 每次搜索无谓多花一个调度时间片（实测 20~40 ms，对键入即搜是能感觉到的延迟）。
    const ULONGLONG deadline = GetTickCount64() + ULONGLONG(kReplyTimeoutMs);
    while (pendingReply.isEmpty()) {
        MSG message;
        while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        if (!pendingReply.isEmpty()) {
            break;
        }

        const ULONGLONG now = GetTickCount64();
        if (now >= deadline) {
            error = QStringLiteral("Everything 未在时限内回复");
            return false;
        }
        // 每次最多睡 50 ms：既不被单条消息卡死，也让 stop 请求能在一个短周期内被看到。
        const DWORD slice = DWORD(std::min<ULONGLONG>(deadline - now, 50));
        MsgWaitForMultipleObjectsEx(0, nullptr, slice, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
    }

    *reply = std::move(pendingReply);
    pendingReply.clear();
    return true;
}

bool EverythingIndex::Impl::probeEverything(QString *versionText, quint64 *total, QString &error)
{
    everythingWindow = FindWindowW(kEverythingIpcWindowClass, nullptr);
    if (everythingWindow == nullptr) {
        error = QStringLiteral("未找到 Everything 的 IPC 窗口");
        return false;
    }

    int major = 0;
    int minor = 0;
    int revision = 0;
    int build = 0;
    const WPARAM requests[4] = {kIpcGetMajorVersion, kIpcGetMinorVersion, kIpcGetRevision,
                                kIpcGetBuildNumber};
    int *targets[4] = {&major, &minor, &revision, &build};
    for (int index = 0; index < 4; ++index) {
        DWORD_PTR value = 0;
        if (SendMessageTimeoutW(everythingWindow, kEverythingIpcMessage, requests[index], 0,
                                SMTO_ABORTIFHUNG | SMTO_BLOCK, kSendTimeoutMs, &value)
            == 0) {
            error = QStringLiteral("Everything 没有响应版本查询");
            return false;
        }
        *targets[index] = int(value);
    }
    if (major <= 0) {
        error = QStringLiteral("Everything 版本未知");
        return false;
    }

    *versionText = QStringLiteral("%1.%2.%3.%4").arg(major).arg(minor).arg(revision).arg(build);
    const bool supportsQuery2
        = major > 1 || (major == 1 && (minor > 4 || (minor == 4 && revision >= 1)));
    protocol = supportsQuery2 ? Protocol::Query2 : Protocol::Query1;

    // 空查询 + 0 条结果：Everything 只回报 totitems。用它当索引规模显示，代价是一次查询。
    // 拿不到也不影响搜索，所以这里不判失败。
    *total = 0;
    if (replyWindow == nullptr) {
        return true;
    }
    QByteArray reply;
    QString ignored;
    if (transact(QString(), 0, &reply, ignored)) {
        QVector<Hit> noHits;
        quint64 detected = 0;
        QString parseError;
        const bool parsed = protocol == Protocol::Query2
            ? parseQuery2Reply(reply, &noHits, &detected, parseError)
            : parseQuery1Reply(reply, &noHits, &detected, parseError);
        if (parsed) {
            *total = detected;
        }
    }
    return true;
}

bool EverythingIndex::Impl::performQuery(const QString &text, int limit, QVector<Hit> *hits,
                                         quint64 *total, QString &error)
{
    QByteArray reply;
    if (!transact(text, limit, &reply, error)) {
        return false;
    }
    return protocol == Protocol::Query2 ? parseQuery2Reply(reply, hits, total, error)
                                        : parseQuery1Reply(reply, hits, total, error);
}

void EverythingIndex::Impl::run()
{
    replyWindow = createReplyWindow();
    if (replyWindow == nullptr) {
        std::lock_guard lock(mutex);
        workerFailed = true;
        wakeup.notify_all();
        return;
    }
    {
        std::lock_guard lock(mutex);
        workerRunning = true;
        wakeup.notify_all();
    }

    while (true) {
        Job kind = Job::Probe;
        QString text;
        int limit = 0;
        {
            std::unique_lock lock(mutex);
            wakeup.wait(lock, [this] { return stop || jobPending; });
            if (stop) {
                break;
            }
            kind = jobKind;
            text = jobText;
            limit = jobLimit;
        }

        bool ok = false;
        QString error;
        QString detectedVersion;
        QVector<Hit> hits;
        quint64 total = 0;
        if (kind == Job::Probe) {
            ok = probeEverything(&detectedVersion, &total, error);
        } else {
            ok = performQuery(text, limit, &hits, &total, error);
        }

        std::lock_guard lock(mutex);
        jobOk = ok;
        jobError = error;
        jobHits = std::move(hits);
        jobTotal = total;
        if (kind == Job::Probe) {
            available = ok;
            if (ok) {
                version = detectedVersion;
                totalItems = total;
            }
        } else if (ok && total != 0) {
            totalItems = total;
        }
        jobPending = false;
        jobDone = true;
        wakeup.notify_all();
    }

    if (replyWindow != nullptr) {
        DestroyWindow(replyWindow);
        replyWindow = nullptr;
    }
    std::lock_guard lock(mutex);
    workerRunning = false;
}

bool EverythingIndex::Impl::submit(Job job, const QString &text, int limit, QVector<Hit> *hits,
                                   QString *error)
{
    std::unique_lock lock(mutex);
    if (workerFailed) {
        setError(error, QStringLiteral("Everything IPC 回复窗口创建失败"));
        return false;
    }

    if (!workerRunning) {
        // 第一次用，或者上次的线程已经退出：重新拉起（窗口句柄随线程创建，必须成对）。
        if (worker.joinable()) {
            lock.unlock();
            worker.join();
            lock.lock();
        }
        worker = std::thread([this] { run(); });
        wakeup.wait_for(lock, std::chrono::milliseconds(kStartupWaitMs),
                        [this] { return workerRunning || workerFailed; });
        if (!workerRunning) {
            setError(error, QStringLiteral("Everything IPC 线程没有启动"));
            return false;
        }
    }

    if (jobPending) {
        // 上一次作业被调用方放弃了（超时），IPC 线程还在收尾：给它一点时间腾位置。
        // 界面线程不能为一次搜索无限期等待，等不到就报错让上层显示不可用。
        wakeup.wait_for(lock, std::chrono::milliseconds(kSlotWaitMs),
                        [this] { return !jobPending; });
        if (jobPending) {
            setError(error, QStringLiteral("Everything 正忙"));
            return false;
        }
    }

    jobKind = job;
    jobText = text;
    jobLimit = limit;
    jobPending = true;
    jobDone = false;
    wakeup.notify_all();

    const int waitMs = (job == Job::Probe) ? kProbeWaitMs : kQueryWaitMs;
    if (!wakeup.wait_for(lock, std::chrono::milliseconds(waitMs), [this] { return jobDone; })) {
        setError(error, QStringLiteral("Everything 未在时限内回复"));
        return false;
    }
    if (!jobOk) {
        setError(error, jobError);
        return false;
    }
    if (hits != nullptr) {
        *hits = jobHits;
    }
    return true;
}

EverythingIndex::EverythingIndex()
    : m_impl(std::make_unique<Impl>())
{
}

EverythingIndex::~EverythingIndex()
{
    m_impl.reset();
}

bool EverythingIndex::probe()
{
    Impl &impl = *m_impl;
    {
        std::lock_guard lock(impl.mutex);
        if (impl.available) {
            return true;
        }
        // 失败冷却：Everything 没运行时 FindWindow 很快，但版本查询会等 200 ms×4；
        // 冷却一下，免得用户每敲一个键就在界面上白等一轮。
        const qint64 now = QDateTime::currentMSecsSinceEpoch();
        if (impl.lastProbeMs != 0 && now - impl.lastProbeMs < kProbeCooldownMs) {
            return false;
        }
        impl.lastProbeMs = now;
    }
    return impl.submit(Impl::Job::Probe, QString(), 0, nullptr, nullptr);
}

void EverythingIndex::invalidate()
{
    std::lock_guard lock(m_impl->mutex);
    m_impl->available = false;
    m_impl->lastProbeMs = QDateTime::currentMSecsSinceEpoch();
}

bool EverythingIndex::available() const
{
    return m_impl->available;
}

QString EverythingIndex::version() const
{
    return m_impl->version;
}

QString EverythingIndex::backendText() const
{
    if (!m_impl->available) {
        return QString();
    }
    return QStringLiteral("Everything %1 IPC").arg(m_impl->version);
}

quint64 EverythingIndex::totalItems() const
{
    return m_impl->totalItems;
}

bool EverythingIndex::query(const QString &text, int limit, QVector<Hit> *hits, QString *error)
{
    Impl &impl = *m_impl;
    {
        std::lock_guard lock(impl.mutex);
        if (!impl.available) {
            setError(error, QStringLiteral("Everything 不可用"));
            return false;
        }
    }
    return impl.submit(Impl::Job::Query, text, limit, hits, error);
}

} // namespace bosun::platform