#include "platform/crash_reporter.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QStringList>

#include <windows.h>

#include <csignal>
#include <cstdio>
#include <cstring>
#include <exception>
#include <string>

namespace bosun::platform
{
namespace
{

constexpr int kLogTailLines = 40;
constexpr int kLogTailLineBytes = 240;
constexpr int kDefaultLogRetentionDays = 7;

/// 日志目录与保留天数在 initializeLogging() 里由调用方（core::AppPaths + 设置）给定。
QString g_logDirectory;
int g_logRetentionDays = kDefaultLogRetentionDays;

CRITICAL_SECTION g_logLock;
bool g_logLockReady = false;

// 最近若干行日志的环形缓冲：崩溃处理器里不能分配内存，只在这里按字节复制。
char g_logTail[kLogTailLines][kLogTailLineBytes];
int g_logTailCount = 0;
int g_logTailNext = 0;

wchar_t g_logDirectoryPath[MAX_PATH] = L"";
char g_versionText[64] = "unknown";
bool g_crashHandlerInstalled = false;

void ensureLogLock()
{
    if (!g_logLockReady) {
        InitializeCriticalSection(&g_logLock);
        g_logLockReady = true;
    }
}

void rememberLogLine(const QByteArray &utf8Line)
{
    if (!g_logLockReady) {
        return;
    }
    QByteArray clipped = utf8Line;
    if (clipped.size() >= kLogTailLineBytes) {
        clipped.truncate(kLogTailLineBytes - 1);
    }
    clipped.replace('\r', ' ');
    clipped.replace('\n', ' ');
    EnterCriticalSection(&g_logLock);
    std::memcpy(g_logTail[g_logTailNext], clipped.constData(),
                static_cast<size_t>(clipped.size()));
    g_logTail[g_logTailNext][clipped.size()] = '\0';
    g_logTailNext = (g_logTailNext + 1) % kLogTailLines;
    if (g_logTailCount < kLogTailLines) {
        ++g_logTailCount;
    }
    LeaveCriticalSection(&g_logLock);
}

/// 崩溃处理器里复制最近的日志尾巴；拿不到锁就返回空（宁可少信息也不能死锁）。
std::string collectLogTail()
{
    std::string tail;
    if (!g_logLockReady) {
        return tail;
    }
    if (!TryEnterCriticalSection(&g_logLock)) {
        return tail;
    }
    for (int index = 0; index < g_logTailCount; ++index) {
        const int slot = (g_logTailNext - g_logTailCount + index + kLogTailLines) % kLogTailLines;
        tail += g_logTail[slot];
        tail += '\n';
    }
    LeaveCriticalSection(&g_logLock);
    return tail;
}

std::string jsonEscape(const char *text)
{
    std::string escaped;
    if (text == nullptr) {
        return escaped;
    }
    for (const char *cursor = text; *cursor != '\0'; ++cursor) {
        switch (*cursor) {
        case '\\':
            escaped += "\\\\";
            break;
        case '"':
            escaped += "\\\"";
            break;
        case '\n':
            escaped += "\\n";
            break;
        case '\r':
            escaped += "\\r";
            break;
        case '\t':
            escaped += "\\t";
            break;
        default:
            if (static_cast<unsigned char>(*cursor) < 0x20) {
                escaped += ' ';
            } else {
                escaped += *cursor;
            }
            break;
        }
    }
    return escaped;
}

std::string wideToUtf8(const wchar_t *text)
{
    if (text == nullptr) {
        return {};
    }
    const int bytes = WideCharToMultiByte(CP_UTF8, 0, text, -1, nullptr, 0, nullptr, nullptr);
    if (bytes <= 1) {
        return {};
    }
    std::string utf8(static_cast<size_t>(bytes - 1), '\0');
    WideCharToMultiByte(CP_UTF8, 0, text, -1, utf8.data(), bytes - 1, nullptr, nullptr);
    return utf8;
}

/// "模块名+偏移"。用 GetModuleHandleExW 从地址反查模块，避免 EnumProcessModules 的开销。
std::string describeAddress(const void *address)
{
    if (address == nullptr) {
        return "-";
    }
    HMODULE module = nullptr;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                                | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                            reinterpret_cast<LPCWSTR>(address), &module)
        || module == nullptr) {
        return "-";
    }
    wchar_t modulePath[MAX_PATH]{};
    if (GetModuleFileNameW(module, modulePath, MAX_PATH) == 0) {
        return "-";
    }
    const unsigned long long offset =
        static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(address))
        - static_cast<unsigned long long>(reinterpret_cast<uintptr_t>(module));
    std::string text = wideToUtf8(modulePath);
    char offsetText[64]{};
    std::snprintf(offsetText, sizeof(offsetText), "+0x%llx", offset);
    text += offsetText;
    return text;
}

void ensureLogDirectory()
{
    const QString directory = logDirectory();
    if (directory.isEmpty()) {
        return;
    }
    QDir().mkpath(directory);
    const std::wstring wide = QDir::toNativeSeparators(directory).toStdWString();
    if (wide.size() < std::size(g_logDirectoryPath)) {
        std::wmemcpy(g_logDirectoryPath, wide.c_str(), wide.size() + 1);
    }
}

/// 启动时清理超过保留期的日志与崩溃报告（文件名里的日期优先，失败退回 mtime）。
/// 保留天数来自设置（advanced.logRetentionDays），0 表示不清理。
void pruneOldLogs()
{
    if (g_logRetentionDays <= 0) {
        return;
    }
    const QDir directory(logDirectory());
    if (!directory.exists()) {
        return;
    }
    const QDateTime cutoff = QDateTime::currentDateTime().addDays(-g_logRetentionDays);
    const QStringList filters{QStringLiteral("bosun-*.log"), QStringLiteral("crash-*.json")};
    for (const QFileInfo &info : directory.entryInfoList(filters, QDir::Files)) {
        const QDateTime modified = info.lastModified();
        if (modified.isValid() && modified < cutoff) {
            QFile::remove(info.absoluteFilePath());
        }
    }
}

/// 崩溃报告：直接 CreateFileW + WriteFile，不经过 Qt（崩溃后 Qt 的堆状态不可信）。
void writeCrashReport(const char *kind, const char *code, const char *address,
                      const char *module, unsigned long threadId)
{
    ensureLogDirectory();
    if (g_logDirectoryPath[0] == L'\0') {
        return;
    }

    SYSTEMTIME local{};
    GetLocalTime(&local);
    wchar_t fileName[128]{};
    std::swprintf(fileName, std::size(fileName), L"crash-%04u%02u%02u-%02u%02u%02u.json",
                  local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond);

    std::string path = wideToUtf8(g_logDirectoryPath);
    path += '\\';
    path += wideToUtf8(fileName);

    char timeText[64]{};
    std::snprintf(timeText, sizeof(timeText), "%04u-%02u-%02u %02u:%02u:%02u.%03u", local.wYear,
                  local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond,
                  local.wMilliseconds);

    const std::string tail = collectLogTail();
    std::string json;
    json.reserve(tail.size() + 512);
    json += "{\"time\":\"";
    json += jsonEscape(timeText);
    json += "\",\"kind\":\"";
    json += jsonEscape(kind);
    json += "\",\"code\":\"";
    json += jsonEscape(code);
    json += "\",\"address\":\"";
    json += jsonEscape(address);
    json += "\",\"module\":\"";
    json += jsonEscape(module);
    json += "\",\"thread\":";
    json += std::to_string(threadId);
    json += ",\"version\":\"";
    json += jsonEscape(g_versionText);
    json += "\",\"logTail\":\"";
    json += jsonEscape(tail.c_str());
    json += "\"}";

    const std::wstring widePath = std::wstring(g_logDirectoryPath) + L"\\" + fileName;
    HANDLE file = CreateFileW(widePath.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS,
                              FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE) {
        return;
    }
    DWORD written = 0;
    WriteFile(file, json.data(), static_cast<DWORD>(json.size()), &written, nullptr);
    CloseHandle(file);
}

LONG WINAPI unhandledExceptionFilter(EXCEPTION_POINTERS *info)
{
    const EXCEPTION_RECORD *record = info != nullptr ? info->ExceptionRecord : nullptr;
    char code[32] = "0x00000000";
    char address[32] = "0x0000000000000000";
    std::string module = "-";
    UINT exitCode = 3;
    if (record != nullptr) {
        std::snprintf(code, sizeof(code), "0x%08lX",
                      static_cast<unsigned long>(record->ExceptionCode));
        std::snprintf(address, sizeof(address), "0x%p", record->ExceptionAddress);
        module = describeAddress(record->ExceptionAddress);
        exitCode = static_cast<UINT>(record->ExceptionCode);
    }
    writeCrashReport("seh", code, address, module.c_str(), GetCurrentThreadId());
    TerminateProcess(GetCurrentProcess(), exitCode);
    return EXCEPTION_EXECUTE_HANDLER;
}

void onTerminate()
{
    writeCrashReport("terminate", "0x00000000", "0x0000000000000000", "-", GetCurrentThreadId());
    TerminateProcess(GetCurrentProcess(), 3);
    std::abort();
}

void onAbort(int)
{
    writeCrashReport("abort", "0x00000000", "0x0000000000000000", "abort()", GetCurrentThreadId());
    TerminateProcess(GetCurrentProcess(), 3);
}

void messageHandler(QtMsgType type, const QMessageLogContext &context, const QString &message)
{
    Q_UNUSED(context);
    const char level = type == QtDebugMsg     ? 'D'
                       : type == QtInfoMsg    ? 'I'
                       : type == QtWarningMsg ? 'W'
                       : type == QtCriticalMsg ? 'C'
                                               : 'F';
    const QString stamp =
        QDateTime::currentDateTime().toString(QStringLiteral("yyyy-MM-dd HH:mm:ss.zzz"));
    const QString line = QStringLiteral("%1 [%2] %3").arg(stamp).arg(QChar::fromLatin1(level)).arg(message);
    const QByteArray utf8 = line.toUtf8();

    if (g_logLockReady && !g_logDirectory.isEmpty()) {
        const QString path =
            QDir(logDirectory())
                .filePath(QStringLiteral("bosun-%1.log")
                              .arg(QDate::currentDate().toString(QStringLiteral("yyyyMMdd"))));
        QFile file(path);
        if (file.open(QIODevice::WriteOnly | QIODevice::Append)) {
            file.write(utf8);
            file.write("\n");
        }
    }
    rememberLogLine(utf8);

    // 保留 stderr：CI 与本地调试都靠它（WIN32 子系统下要靠 QT_ASSUME_STDERR_HAS_CONSOLE=1）。
    std::fwrite(utf8.constData(), 1, static_cast<size_t>(utf8.size()), stderr);
    std::fputc('\n', stderr);
    std::fflush(stderr);

    if (type == QtFatalMsg) {
        writeCrashReport("fatal", "0x00000000", "0x0000000000000000", "qFatal",
                         GetCurrentThreadId());
        TerminateProcess(GetCurrentProcess(), 3);
    }
}

} // namespace

QString logDirectory()
{
    return g_logDirectory;
}

void initializeLogging(const QString &directory, int retentionDays)
{
    g_logDirectory = QDir::cleanPath(directory);
    g_logRetentionDays = retentionDays > 0 ? retentionDays : 0;
    ensureLogLock();
    ensureLogDirectory();
    pruneOldLogs();
    qInstallMessageHandler(&messageHandler);
    if (!g_logDirectory.isEmpty()) {
        qInfo().noquote() << "[log] directory:" << g_logDirectory
                          << "retentionDays:" << g_logRetentionDays;
    }
}

void installCrashHandler(const QString &version)
{
    if (g_crashHandlerInstalled) {
        return;
    }
    const QByteArray utf8 = version.toUtf8();
    std::snprintf(g_versionText, sizeof(g_versionText), "%s", utf8.constData());
    SetUnhandledExceptionFilter(&unhandledExceptionFilter);
    std::set_terminate(&onTerminate);
    std::signal(SIGABRT, &onAbort);
    g_crashHandlerInstalled = true;
}

bool launchCrashHelper(bool verbose)
{
    ensureLogDirectory();
    const QString helper =
        QDir(QCoreApplication::applicationDirPath()).filePath(QStringLiteral("CrashHelper.exe"));
    if (!QFileInfo::exists(helper)) {
        qWarning().noquote() << "[crash] CrashHelper.exe 不在程序目录，崩溃弹窗不可用：" << helper;
        return false;
    }

    QString command = QStringLiteral("\"%1\"").arg(QDir::toNativeSeparators(helper));
    command += QStringLiteral(" --watch %1").arg(QCoreApplication::applicationPid());
    command += QStringLiteral(" --log-dir \"%1\"").arg(QDir::toNativeSeparators(logDirectory()));
    command += QStringLiteral(" --exe \"%1\"")
                   .arg(QDir::toNativeSeparators(QCoreApplication::applicationFilePath()));
    command += QStringLiteral(" --version \"%1\"").arg(QCoreApplication::applicationVersion());
    if (verbose) {
        command += QStringLiteral(" --verbose");
    }

    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION process{};
    std::wstring mutableCommand = command.toStdWString();
    if (!CreateProcessW(nullptr, mutableCommand.data(), nullptr, nullptr, FALSE,
                        CREATE_NO_WINDOW, nullptr, nullptr, &startup, &process)) {
        qWarning().noquote() << "[crash] 启动 CrashHelper 失败，错误码：" << GetLastError();
        return false;
    }
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    return true;
}

void runCrashTest(const QString &kind)
{
    qWarning().noquote() << "[crash-test] 触发开发用崩溃：" << kind;
    if (kind == QStringLiteral("access")) {
        volatile int *invalid = reinterpret_cast<volatile int *>(static_cast<uintptr_t>(0x10));
        *invalid = 1;
        return;
    }
    if (kind == QStringLiteral("terminate")) {
        std::terminate();
        return;
    }
    if (kind == QStringLiteral("fatal")) {
        qFatal("crash-test: qFatal");
        return;
    }
    qWarning().noquote() << "[crash-test] 未知类型（支持 access / terminate / fatal）：" << kind;
}

} // namespace bosun::platform
