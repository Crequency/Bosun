// CrashHelper.exe —— Bosun 的崩溃看门狗（纯 Win32，不链接 Qt）。
//
// 工作方式：Bosun 启动时用 CreateProcessW 拉起它并传入 --watch <pid>；它等父进程退出，
// 然后判断"退出码非 0 且 logs 目录里有本次 watch 之后新生成的 crash-*.json"才弹窗。
// 正常退出、任务管理器强杀、被调试器 detach 都不会打扰用户。
//
// 为什么单独一个 exe：崩溃弹窗必须在 Bosun 已经死掉之后还能活着；同时它不能依赖 Qt
// （Qt DLL 可能正是崩溃的那一环），所以整个文件只用 <windows.h> 系列头。

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <commctrl.h>
#include <shellapi.h>

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

namespace
{

constexpr wchar_t kAppTitle[] = L"Bosun";
constexpr wchar_t kMutexPrefix[] = L"Local\\BosunCrashHelper-";
constexpr int kButtonOpenLogs = 101;
constexpr int kButtonCopyDetails = 102;
constexpr int kButtonRestart = 103;

struct Options
{
    DWORD watchPid = 0;
    std::wstring logDir;
    std::wstring exePath;
    std::wstring version;
    bool verbose = false;
    bool selfCheck = false;
    bool valid = true;
    std::wstring error;
};

struct CrashReport
{
    std::wstring path;
    std::wstring time;
    std::wstring kind;
    std::wstring code;
    std::wstring address;
    std::wstring module;
    std::wstring version;
    std::wstring logTail;
    std::wstring raw;
};

std::wstring g_verboseLogPath;

std::string toUtf8(const std::wstring &wide)
{
    if (wide.empty()) {
        return {};
    }
    const int bytes = WideCharToMultiByte(CP_UTF8, 0, wide.c_str(), -1, nullptr, 0, nullptr, nullptr);
    if (bytes <= 1) {
        return {};
    }
    std::string utf8(static_cast<size_t>(bytes - 1), '\0');
    WideCharToMultiByte(CP_UTF8, 0, wide.c_str(), -1, utf8.data(), bytes - 1, nullptr, nullptr);
    return utf8;
}

void appendVerbose(const std::wstring &line)
{
    if (g_verboseLogPath.empty()) {
        return;
    }
    SYSTEMTIME now{};
    GetLocalTime(&now);
    wchar_t stamp[64]{};
    swprintf(stamp, std::size(stamp), L"%04u-%02u-%02u %02u:%02u:%02u.%03u ", now.wYear, now.wMonth,
             now.wDay, now.wHour, now.wMinute, now.wSecond, now.wMilliseconds);
    // 统一写 UTF-8：和 bosun-*.log 保持一致，外部工具直接 Get-Content 就能读。
    const std::string text = toUtf8(std::wstring(stamp) + line + L"\r\n");
    const HANDLE file = CreateFileW(g_verboseLogPath.c_str(), FILE_APPEND_DATA, FILE_SHARE_READ,
                                    nullptr, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE) {
        return;
    }
    DWORD written = 0;
    WriteFile(file, text.data(), static_cast<DWORD>(text.size()), &written, nullptr);
    CloseHandle(file);
}

std::wstring toWide(const char *utf8)
{
    if (utf8 == nullptr || *utf8 == '\0') {
        return {};
    }
    const int chars = MultiByteToWideChar(CP_UTF8, 0, utf8, -1, nullptr, 0);
    if (chars <= 1) {
        return {};
    }
    std::wstring wide(static_cast<size_t>(chars - 1), L'\0');
    MultiByteToWideChar(CP_UTF8, 0, utf8, -1, wide.data(), chars - 1);
    return wide;
}

std::wstring readFileText(const std::wstring &path)
{
    const HANDLE file = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE,
                                    nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE) {
        return {};
    }
    LARGE_INTEGER size{};
    if (!GetFileSizeEx(file, &size) || size.QuadPart <= 0 || size.QuadPart > 4 * 1024 * 1024) {
        CloseHandle(file);
        return {};
    }
    std::string bytes(static_cast<size_t>(size.QuadPart), '\0');
    DWORD read = 0;
    const BOOL ok = ReadFile(file, bytes.data(), static_cast<DWORD>(bytes.size()), &read, nullptr);
    CloseHandle(file);
    if (!ok) {
        return {};
    }
    bytes.resize(read);
    return toWide(bytes.c_str());
}

/// 极简 JSON 取值：只认本程序自己写的扁平结构，够用且不引入第三方解析器。
std::wstring jsonString(const std::wstring &json, const wchar_t *key)
{
    const std::wstring pattern = std::wstring(L"\"") + key + L"\":\"";
    const size_t start = json.find(pattern);
    if (start == std::wstring::npos) {
        return {};
    }
    size_t cursor = start + pattern.size();
    std::wstring value;
    while (cursor < json.size()) {
        const wchar_t ch = json[cursor++];
        if (ch == L'"') {
            break;
        }
        if (ch == L'\\' && cursor < json.size()) {
            const wchar_t escaped = json[cursor++];
            switch (escaped) {
            case L'n':
                value += L'\n';
                break;
            case L'r':
                value += L'\r';
                break;
            case L't':
                value += L'\t';
                break;
            default:
                value += escaped;
                break;
            }
            continue;
        }
        value += ch;
    }
    return value;
}

CrashReport parseCrashReport(const std::wstring &path)
{
    CrashReport report;
    report.path = path;
    report.raw = readFileText(path);
    if (report.raw.empty()) {
        return report;
    }
    report.time = jsonString(report.raw, L"time");
    report.kind = jsonString(report.raw, L"kind");
    report.code = jsonString(report.raw, L"code");
    report.address = jsonString(report.raw, L"address");
    report.module = jsonString(report.raw, L"module");
    report.version = jsonString(report.raw, L"version");
    report.logTail = jsonString(report.raw, L"logTail");
    return report;
}

/// 在日志目录里找"比本次 watch 开始时间更新"的 crash-*.json，返回最新的一份。
bool findNewerCrashReport(const std::wstring &logDir, const FILETIME &startTime, CrashReport &out)
{
    const std::wstring pattern = logDir + L"\\crash-*.json";
    WIN32_FIND_DATAW data{};
    const HANDLE find = FindFirstFileW(pattern.c_str(), &data);
    if (find == INVALID_HANDLE_VALUE) {
        return false;
    }
    FILETIME newest{};
    std::wstring newestPath;
    do {
        if ((data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) {
            continue;
        }
        if (CompareFileTime(&data.ftLastWriteTime, &startTime) < 0) {
            continue;
        }
        if (newestPath.empty() || CompareFileTime(&data.ftLastWriteTime, &newest) > 0) {
            newest = data.ftLastWriteTime;
            newestPath = logDir + L"\\" + data.cFileName;
        }
    } while (FindNextFileW(find, &data));
    FindClose(find);
    if (newestPath.empty()) {
        return false;
    }
    out = parseCrashReport(newestPath);
    return true;
}

std::wstring describeExitCode(DWORD code)
{
    wchar_t text[32]{};
    swprintf(text, std::size(text), L"0x%08lX", code);
    return text;
}

void copyTextToClipboard(HWND owner, const std::wstring &text)
{
    if (!OpenClipboard(owner)) {
        return;
    }
    EmptyClipboard();
    const size_t bytes = (text.size() + 1) * sizeof(wchar_t);
    HGLOBAL memory = GlobalAlloc(GMEM_MOVEABLE, bytes);
    if (memory != nullptr) {
        void *target = GlobalLock(memory);
        if (target != nullptr) {
            memcpy(target, text.c_str(), bytes);
            GlobalUnlock(memory);
            SetClipboardData(CF_UNICODETEXT, memory);
        } else {
            GlobalFree(memory);
        }
    }
    CloseClipboard();
}

void openLogDirectory(const std::wstring &logDir)
{
    ShellExecuteW(nullptr, L"open", logDir.c_str(), nullptr, nullptr, SW_SHOWNORMAL);
}

void restartBosun(const std::wstring &exePath)
{
    if (exePath.empty()) {
        return;
    }
    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION process{};
    std::wstring command = L"\"" + exePath + L"\"";
    if (CreateProcessW(exePath.c_str(), command.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr,
                       &startup, &process)) {
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
}

struct DialogContext
{
    CrashReport report;
    std::wstring logDir;
    std::wstring exePath;
};

std::wstring buildContent(const CrashReport &report)
{
    std::wstring content;
    content += L"异常代码：" + (report.code.empty() ? L"未知" : report.code) + L"\n";
    content += L"出错模块：" + (report.module.empty() ? L"未知" : report.module) + L"\n";
    content += L"发生时间：" + (report.time.empty() ? L"未知" : report.time) + L"\n";
    content += L"程序版本：" + (report.version.empty() ? L"未知" : report.version);
    return content;
}

std::wstring buildFallbackText(const CrashReport &report, const std::wstring &logDir)
{
    std::wstring text = L"Bosun 意外退出。\n\n";
    text += buildContent(report);
    text += L"\n\n日志目录：\n" + logDir;
    return text;
}

using TaskDialogIndirectFn = HRESULT(WINAPI *)(const TASKDIALOGCONFIG *, int *, int *, BOOL *);

HRESULT CALLBACK taskDialogCallback(HWND hwnd, UINT notification, WPARAM wParam, LPARAM lParam,
                                    LONG_PTR referenceData)
{
    (void)lParam;
    auto *context = reinterpret_cast<DialogContext *>(referenceData);
    if (notification == TDN_BUTTON_CLICKED && context != nullptr) {
        const int id = static_cast<int>(wParam);
        if (id == kButtonOpenLogs) {
            openLogDirectory(context->logDir);
            return S_OK;
        }
        if (id == kButtonCopyDetails) {
            copyTextToClipboard(hwnd, context->report.raw);
            return S_OK;
        }
        if (id == kButtonRestart) {
            restartBosun(context->exePath);
            return S_OK;
        }
    }
    return S_FALSE;
}

bool showCrashDialog(const CrashReport &report, const std::wstring &logDir,
                     const std::wstring &exePath)
{
    DialogContext context{report, logDir, exePath};
    const std::wstring content = buildContent(report);
    std::wstring logTail = report.logTail;
    if (logTail.empty()) {
        logTail = L"(没有可用的日志尾巴)";
    }

    const TASKDIALOG_BUTTON buttons[] = {
        {kButtonOpenLogs, L"打开日志目录"},
        {kButtonCopyDetails, L"复制详情"},
        {kButtonRestart, L"重新启动 Bosun"},
        {IDCANCEL, L"关闭"},
    };

    TASKDIALOGCONFIG config{};
    config.cbSize = sizeof(config);
    config.hInstance = GetModuleHandleW(nullptr);
    config.dwFlags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT;
    config.pszWindowTitle = kAppTitle;
    config.pszMainIcon = TD_ERROR_ICON;
    config.pszMainInstruction = L"Bosun 意外退出";
    config.pszContent = content.c_str();
    config.cButtons = static_cast<UINT>(std::size(buttons));
    config.pButtons = buttons;
    config.nDefaultButton = IDCANCEL;
    config.cRadioButtons = 0;
    config.pszExpandedInformation = logTail.c_str();
    config.pszExpandedControlText = L"详细信息";
    config.pszCollapsedControlText = L"收起详细信息";
    config.pfCallback = &taskDialogCallback;
    config.lpCallbackData = reinterpret_cast<LONG_PTR>(&context);

    const HMODULE comctl = LoadLibraryW(L"comctl32.dll");
    TaskDialogIndirectFn taskDialog = nullptr;
    if (comctl != nullptr) {
        // FARPROC 与函数指针同宽，按位拷贝避免 -Wcast-function-type（与 mica_effect 同款写法）。
        const FARPROC address = GetProcAddress(comctl, "TaskDialogIndirect");
        static_assert(sizeof(taskDialog) == sizeof(address));
        memcpy(&taskDialog, &address, sizeof(taskDialog));
    }
    if (taskDialog != nullptr) {
        int pressed = 0;
        const HRESULT result = taskDialog(&config, &pressed, nullptr, nullptr);
        if (SUCCEEDED(result)) {
            return true;
        }
        appendVerbose(L"TaskDialogIndirect 失败，降级为 MessageBox");
    }

    const std::wstring fallback = buildFallbackText(report, logDir);
    MessageBoxW(nullptr, fallback.c_str(), L"Bosun 意外退出", MB_ICONERROR | MB_OK);
    return false;
}

Options parseArgs(int argc, wchar_t **argv)
{
    Options options;
    for (int index = 1; index < argc; ++index) {
        const std::wstring arg = argv[index];
        auto takeValue = [&](std::wstring &target) {
            if (index + 1 >= argc) {
                options.valid = false;
                options.error = L"缺少参数值：" + arg;
                return false;
            }
            target = argv[++index];
            return true;
        };
        if (arg == L"--watch") {
            std::wstring value;
            if (takeValue(value)) {
                options.watchPid = static_cast<DWORD>(wcstoul(value.c_str(), nullptr, 10));
            }
        } else if (arg == L"--log-dir") {
            takeValue(options.logDir);
        } else if (arg == L"--exe") {
            takeValue(options.exePath);
        } else if (arg == L"--version") {
            takeValue(options.version);
        } else if (arg == L"--verbose") {
            options.verbose = true;
        } else if (arg == L"--self-check") {
            options.selfCheck = true;
        } else if (arg == L"--help" || arg == L"-h") {
            options.selfCheck = true;
        } else {
            options.valid = false;
            options.error = L"未知参数：" + arg;
        }
        if (!options.valid) {
            break;
        }
    }
    return options;
}

bool taskDialogAvailable()
{
    const HMODULE comctl = LoadLibraryW(L"comctl32.dll");
    if (comctl == nullptr) {
        return false;
    }
    return GetProcAddress(comctl, "TaskDialogIndirect") != nullptr;
}

int runSelfCheck(const Options &options)
{
    if (!options.valid) {
        return 2;
    }
    if (!taskDialogAvailable()) {
        return 3;
    }
    // 参数解析 + crash.json 读取路径都走一遍；读不到文件不算失败（自检目录是空的）。
    if (!options.logDir.empty()) {
        std::wstring probe = options.logDir + L"\\crash-selfcheck-probe.json";
        const std::wstring text = L"{\"time\":\"2026-10-28 12:00:00\",\"kind\":\"seh\","
                                  L"\"code\":\"0xC0000005\",\"address\":\"0x10\","
                                  L"\"module\":\"probe+0x0\",\"thread\":1,\"version\":\"0.0.0\","
                                  L"\"logTail\":\"line1\\nline2\"}";
        const HANDLE file = CreateFileW(probe.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS,
                                        FILE_ATTRIBUTE_TEMPORARY, nullptr);
        if (file != INVALID_HANDLE_VALUE) {
            DWORD written = 0;
            const std::string utf8 = toUtf8(text);
            WriteFile(file, utf8.data(), static_cast<DWORD>(utf8.size()), &written, nullptr);
            CloseHandle(file);
            const CrashReport report = parseCrashReport(probe);
            const bool parsed = report.code == L"0xC0000005" && !report.logTail.empty();
            DeleteFileW(probe.c_str());
            if (!parsed) {
                return 4;
            }
        }
    }
    appendVerbose(L"--self-check 通过");
    return 0;
}

} // namespace

int WINAPI WinMain(HINSTANCE, HINSTANCE, LPSTR, int)
{
    int argumentCount = 0;
    LPWSTR *arguments = CommandLineToArgvW(GetCommandLineW(), &argumentCount);
    const Options options = parseArgs(argumentCount, arguments);
    if (arguments != nullptr) {
        LocalFree(arguments);
    }
    if (options.selfCheck) {
        return runSelfCheck(options);
    }
    if (!options.valid) {
        return 2;
    }
    if (options.logDir.empty()) {
        return 2;
    }

    // 单实例：同一个被观察进程只允许一个看门狗。
    wchar_t mutexName[128]{};
    swprintf(mutexName, std::size(mutexName), L"%s%lu", kMutexPrefix, options.watchPid);
    const HANDLE mutex = CreateMutexW(nullptr, TRUE, mutexName);
    if (mutex == nullptr || GetLastError() == ERROR_ALREADY_EXISTS) {
        if (mutex != nullptr) {
            CloseHandle(mutex);
        }
        return 0;
    }

    if (options.verbose) {
        g_verboseLogPath = options.logDir + L"\\crash-helper-" + std::to_wstring(options.watchPid)
                           + L".log";
        DeleteFileW(g_verboseLogPath.c_str());
    }
    appendVerbose(L"CrashHelper 启动，watch pid=" + std::to_wstring(options.watchPid));

    FILETIME startTime{};
    GetSystemTimeAsFileTime(&startTime);

    DWORD exitCode = 0;
    if (options.watchPid != 0) {
        const HANDLE process = OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE,
                                           options.watchPid);
        if (process != nullptr) {
            appendVerbose(L"已打开目标进程，等待退出");
            WaitForSingleObject(process, INFINITE);
            GetExitCodeProcess(process, &exitCode);
            CloseHandle(process);
        } else {
            appendVerbose(L"OpenProcess 失败，目标可能已退出，按已有崩溃标记判断");
            exitCode = 1;
        }
    }
    appendVerbose(L"目标进程退出，exitCode=" + describeExitCode(exitCode));

    if (exitCode == 0) {
        appendVerbose(L"退出码为 0 → 静默退出（正常关闭）");
        CloseHandle(mutex);
        return 0;
    }

    CrashReport report;
    if (!findNewerCrashReport(options.logDir, startTime, report)) {
        appendVerbose(L"没有新的 crash-*.json → 静默退出（强杀/调试器 detach）");
        CloseHandle(mutex);
        return 0;
    }

    appendVerbose(L"发现新的崩溃报告：" + report.path);
    showCrashDialog(report, options.logDir, options.exePath);
    CloseHandle(mutex);
    return 0;
}
