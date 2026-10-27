#include "platform/shell_context_menu.h"

#include <QClipboard>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QFont>
#include <QFontDatabase>
#include <QFontMetrics>
#include <QGuiApplication>
#include <QImage>
#include <QPainter>
#include <QPainterPath>
#include <QPoint>
#include <QQuickWindow>
#include <QScreen>
#include <QTimer>

#include <windows.h>
#include <windowsx.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <shellapi.h>

#include <algorithm>
#include <cstring>
#include <cwctype>
#include <functional>
#include <iterator>
#include <memory>
#include <string>
#include <vector>

namespace {

#ifndef TPM_SCREENCOORD
constexpr UINT TPM_SCREENCOORD = 0x0100;
#endif

/// Shell 命令 id 的范围（QueryContextMenu 的 idCmdFirst/idCmdLast）。
constexpr UINT kShellIdFirst = 1;
constexpr UINT kShellIdLast = 0x6FFF;

/// 自定义命令 id：避开 Shell 的区间。
constexpr UINT kCustomIdBase = 0x7000;
constexpr UINT kCustomRename = kCustomIdBase + 1;
constexpr UINT kCustomTerminal = kCustomIdBase + 2;
constexpr UINT kCustomCopyPath = kCustomIdBase + 3;
constexpr UINT kCustomReveal = kCustomIdBase + 4;
constexpr UINT kCustomShowMore = kCustomIdBase + 5;
constexpr UINT kCustomOpen = kCustomIdBase + 6;

// 菜单尺寸全部按 DIP 定义，绘制时再乘 DPI；和 Win11 的观感对齐。
constexpr int kMenuWidthDip = 320;
constexpr int kMenuMaxWidthDip = 480;
constexpr int kRowHeightDip = 34;
constexpr int kSeparatorHeightDip = 9;
constexpr int kActionBarHeightDip = 76;
constexpr int kListPaddingDip = 4;
constexpr int kIconDip = 16;
constexpr int kActionGlyphDip = 20;
constexpr int kIconLeftDip = 12;
constexpr int kIconTextGapDip = 10;
constexpr int kArrowRightDip = 14;
constexpr int kCornerDip = 8;
constexpr int kEdgeMarginDip = 8;
constexpr int kTextSizeDip = 13;
constexpr int kActionLabelSizeDip = 11;
constexpr UINT kSubmenuDelayMs = 260;
constexpr UINT kMenuTimerId = 1;
constexpr UINT kMenuTimerTickMs = 90;
constexpr int kMenuMaxSubmenuDepth = 3;

int dip(int value, int dpi)
{
    return MulDiv(value, dpi, 96);
}

struct PidlList
{
    std::vector<PIDLIST_ABSOLUTE> items;

    ~PidlList()
    {
        for (PIDLIST_ABSOLUTE pidl : items) {
            if (pidl) {
                ILFree(pidl);
            }
        }
    }
};

HWND windowHandle(QQuickItem *source)
{
    QQuickWindow *window = source ? source->window() : nullptr;
    return window ? reinterpret_cast<HWND>(window->winId()) : nullptr;
}

bool shiftPressed()
{
    // 直接读物理键盘状态：QML 签名不变，Shift+右键 自然回落到系统原始菜单。
    return (GetKeyState(VK_SHIFT) & 0x8000) != 0;
}

/// QML 的 mapToGlobal 给的是 Qt 逻辑坐标；Win32 要物理像素。
QPoint toPhysicalPoint(QQuickItem *source, int logicalX, int logicalY)
{
    qreal dpr = 1.0;
    if (QScreen *screen = QGuiApplication::screenAt(QPoint(logicalX, logicalY))) {
        dpr = screen->devicePixelRatio();
    } else if (QQuickWindow *window = source ? source->window() : nullptr) {
        dpr = window->devicePixelRatio();
    }
    return QPoint(qRound(logicalX * dpr), qRound(logicalY * dpr));
}

// ---------------- 主题 ----------------

bool systemAppsDarkMode()
{
    HKEY key = nullptr;
    DWORD light = 1;
    DWORD size = sizeof(light);
    DWORD type = 0;
    if (RegOpenKeyExW(HKEY_CURRENT_USER,
                      L"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize", 0,
                      KEY_QUERY_VALUE, &key)
        == ERROR_SUCCESS) {
        RegQueryValueExW(key, L"AppsUseLightTheme", nullptr, &type,
                         reinterpret_cast<LPBYTE>(&light), &size);
        RegCloseKey(key);
    }
    return light == 0;
}

/// 菜单配色。底色带 alpha：菜单窗口启用了 DWM 系统背景（Transient/Acrylic），
/// 纯不透明底色会把系统材质整个盖住，这里留出透明度让它透出来。
struct MenuTheme
{
    bool dark = true;
    QColor background;
    QColor text;
    QColor textDisabled;
    QColor hover;
    QColor separator;
    QColor border;
    QColor arrow;
};

MenuTheme currentMenuTheme()
{
    MenuTheme theme;
    theme.dark = systemAppsDarkMode();
    if (theme.dark) {
        theme.background = QColor(30, 30, 30, 200);
        theme.text = QColor(255, 255, 255);
        theme.textDisabled = QColor(150, 150, 150, 220);
        theme.hover = QColor(255, 255, 255, 26);
        theme.separator = QColor(255, 255, 255, 36);
        theme.border = QColor(255, 255, 255, 46);
        theme.arrow = QColor(215, 215, 215);
    } else {
        theme.background = QColor(250, 250, 250, 205);
        theme.text = QColor(24, 24, 24);
        theme.textDisabled = QColor(130, 130, 130, 220);
        theme.hover = QColor(0, 0, 0, 22);
        theme.separator = QColor(0, 0, 0, 30);
        theme.border = QColor(0, 0, 0, 35);
        theme.arrow = QColor(80, 80, 80);
    }
    return theme;
}

using SetWindowThemeFn = HRESULT(WINAPI *)(HWND, LPCWSTR, LPCWSTR);
using SetPreferredAppModeFn = int(WINAPI *)(int);
using FlushMenuThemesFn = void(WINAPI *)();

template <typename Function>
Function resolveFunction(HMODULE module, const char *name)
{
    const FARPROC address = GetProcAddress(module, name);
    Function function = nullptr;
    static_assert(sizeof(function) == sizeof(address), "FARPROC 必须与函数指针同宽");
    std::memcpy(&function, &address, sizeof(function));
    return function;
}

template <typename Function>
Function resolveOrdinal(HMODULE module, WORD ordinal)
{
    const FARPROC address = GetProcAddress(module, MAKEINTRESOURCEA(ordinal));
    Function function = nullptr;
    std::memcpy(&function, &address, sizeof(function));
    return function;
}

/// uxtheme 的深色菜单开关（SetPreferredAppMode / FlushMenuThemes，序号 135/136）。
/// 必须在创建任何窗口之前调用一次，Qt 的窗口在 main 里就建好了，所以用静态初始化抢在 main 前。
void applyPreferredAppMode(bool dark)
{
    HMODULE uxtheme = LoadLibraryW(L"uxtheme.dll");
    if (uxtheme == nullptr) {
        return;
    }
    if (auto setPreferredAppMode = resolveOrdinal<SetPreferredAppModeFn>(uxtheme, 135)) {
        setPreferredAppMode(dark ? 2 : 3); // 2 = ForceDark，3 = ForceLight
    }
    if (auto flushMenuThemes = resolveOrdinal<FlushMenuThemesFn>(uxtheme, 136)) {
        flushMenuThemes();
    }
}

const bool g_earlyDarkMenuMode = []() {
    applyPreferredAppMode(systemAppsDarkMode());
    return true;
}();

const wchar_t kNativeMenuClass[] = L"#32768";

using DwmSetWindowAttributeFn = HRESULT(WINAPI *)(HWND, DWORD, LPCVOID, DWORD);

/// DwmExtendFrameIntoClientArea 的入参（MARGINS 的布局；MinGW 头里不一定有 dwmapi.h 的 MARGINS）。
struct DwmMargins
{
    int left;
    int right;
    int top;
    int bottom;
};
using DwmExtendFrameIntoClientAreaFn = HRESULT(WINAPI *)(HWND, const DwmMargins *);

void setDwmAttribute(HWND hwnd, DWORD attribute, const void *value, DWORD size)
{
    static const auto dwmSetWindowAttribute = []() {
        HMODULE dwmapi = LoadLibraryW(L"dwmapi.dll");
        if (dwmapi == nullptr) {
            return static_cast<DwmSetWindowAttributeFn>(nullptr);
        }
        return resolveFunction<DwmSetWindowAttributeFn>(dwmapi, "DwmSetWindowAttribute");
    }();
    if (dwmSetWindowAttribute != nullptr) {
        dwmSetWindowAttribute(hwnd, attribute, value, size);
    }
}

void extendFrameIntoClientArea(HWND hwnd)
{
    static const auto extendFrame = []() {
        HMODULE dwmapi = LoadLibraryW(L"dwmapi.dll");
        if (dwmapi == nullptr) {
            return static_cast<DwmExtendFrameIntoClientAreaFn>(nullptr);
        }
        return resolveFunction<DwmExtendFrameIntoClientAreaFn>(dwmapi,
                                                               "DwmExtendFrameIntoClientArea");
    }();
    if (extendFrame == nullptr) {
        return;
    }
    const DwmMargins margins{-1, -1, -1, -1};
    extendFrame(hwnd, &margins);
}

/// DWMWA_SYSTEMBACKDROP_TYPE：2 = Mica（主窗口那种），3 = Acrylic/Transient（瞬态窗口，菜单用它）。
constexpr DWORD kDwmwaSystemBackdropType = 38;
constexpr DWORD kDwmwaWindowCornerPreference = 33;
constexpr int kDwmsbtTransient = 3;
constexpr int kDwmWcpRound = 2;

bool g_nativeMenuDark = true;
HHOOK g_nativeMenuHook = nullptr;

/// 系统菜单窗口（类名 #32768）由 TrackPopupMenu 内部创建，只能挂 CBT 钩子改它的外框。
LRESULT CALLBACK nativeMenuCbtProc(int code, WPARAM wParam, LPARAM lParam)
{
    Q_UNUSED(lParam);
    if (code == HCBT_CREATEWND) {
        wchar_t className[64]{};
        const HWND window = reinterpret_cast<HWND>(wParam);
        if (GetClassNameW(window, className, static_cast<int>(std::size(className))) > 0
            && lstrcmpiW(className, kNativeMenuClass) == 0 && g_nativeMenuDark) {
            const COLORREF border = RGB(61, 61, 61);
            setDwmAttribute(window, 34 /* DWMWA_BORDER_COLOR */, &border, sizeof(border));
            const int corner = kDwmWcpRound;
            setDwmAttribute(window, kDwmwaWindowCornerPreference, &corner, sizeof(corner));
            BOOL immersive = TRUE;
            setDwmAttribute(window, 20 /* DWMWA_USE_IMMERSIVE_DARK_MODE */, &immersive,
                            sizeof(immersive));
        }
    }
    return CallNextHookEx(g_nativeMenuHook, code, wParam, lParam);
}

class NativeMenuHookScope
{
public:
    explicit NativeMenuHookScope(bool dark)
    {
        g_nativeMenuDark = dark;
        g_nativeMenuHook = SetWindowsHookExW(WH_CBT, &nativeMenuCbtProc, nullptr, GetCurrentThreadId());
    }

    ~NativeMenuHookScope()
    {
        if (g_nativeMenuHook != nullptr) {
            UnhookWindowsHookEx(g_nativeMenuHook);
            g_nativeMenuHook = nullptr;
        }
    }

    NativeMenuHookScope(const NativeMenuHookScope &) = delete;
    NativeMenuHookScope &operator=(const NativeMenuHookScope &) = delete;
};

UINT windowDpi(HWND hwnd)
{
    using GetDpiForWindowFn = UINT(WINAPI *)(HWND);
    static const auto getDpiForWindow =
        resolveFunction<GetDpiForWindowFn>(GetModuleHandleW(L"user32.dll"), "GetDpiForWindow");
    if (getDpiForWindow != nullptr && hwnd != nullptr) {
        return getDpiForWindow(hwnd);
    }
    const HDC dc = GetDC(nullptr);
    const UINT dpi = dc ? static_cast<UINT>(GetDeviceCaps(dc, LOGPIXELSX)) : 96;
    if (dc) {
        ReleaseDC(nullptr, dc);
    }
    return dpi;
}

// ---------------- 系统原生菜单（兜底路径） ----------------

HWND nativeMenuHost()
{
    static const HWND host = []() -> HWND {
        WNDCLASSEXW windowClass{};
        windowClass.cbSize = sizeof(windowClass);
        windowClass.lpfnWndProc = DefWindowProcW;
        windowClass.hInstance = GetModuleHandleW(nullptr);
        windowClass.lpszClassName = L"BosunShellMenuHost";
        RegisterClassExW(&windowClass);
        return CreateWindowExW(0, windowClass.lpszClassName, L"", WS_POPUP, 0, 0, 0, 0, nullptr,
                               nullptr, windowClass.hInstance, nullptr);
    }();
    return host;
}

HMENU buildNativeMenu(IContextMenu *menu)
{
    HMENU hmenu = CreatePopupMenu();
    if (hmenu == nullptr) {
        return nullptr;
    }
    menu->QueryContextMenu(hmenu, 0, kShellIdFirst, kShellIdLast, CMF_NORMAL | CMF_EXPLORE);
    return hmenu;
}

void appendCustomNativeItems(HMENU hmenu)
{
    AppendMenuW(hmenu, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(hmenu, MF_STRING, kCustomCopyPath, L"复制路径");
    AppendMenuW(hmenu, MF_STRING, kCustomReveal, L"在资源管理器中显示");
}

UINT trackNativeMenu(HWND host, HMENU menu, const QPoint &physical)
{
    const UINT flags = TPM_RETURNCMD | TPM_LEFTBUTTON | TPM_RIGHTBUTTON | TPM_SCREENCOORD;
    SetForegroundWindow(host);
    const UINT command = static_cast<UINT>(
        TrackPopupMenu(menu, flags, physical.x(), physical.y(), 0, host, nullptr));
    PostMessageW(host, WM_NULL, 0, 0);
    return command;
}

// ---------------- 图标 ----------------

/// 菜单项图标是 32bpp HBITMAP（实测 16×16）。转成 QImage 后由 QPainter 直接画。
QImage imageFromBitmap(HBITMAP bitmap)
{
    if (bitmap == nullptr) {
        return {};
    }
    const ULONG_PTR raw = reinterpret_cast<ULONG_PTR>(bitmap);
    if (raw < 0x10000) {
        return {}; // HBMMENU_CALLBACK / HBMMENU_SYSTEM 之类哨兵，不能当位图取
    }
    BITMAP info{};
    if (GetObjectW(bitmap, sizeof(info), &info) != sizeof(info) || info.bmWidth <= 0
        || info.bmHeight <= 0) {
        return {};
    }
    BITMAPINFO header{};
    header.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    header.bmiHeader.biWidth = info.bmWidth;
    header.bmiHeader.biHeight = -info.bmHeight; // 负数 = top-down，省一次翻转
    header.bmiHeader.biPlanes = 1;
    header.bmiHeader.biBitCount = 32;
    header.bmiHeader.biCompression = BI_RGB;
    std::vector<uchar> pixels(static_cast<size_t>(info.bmWidth) * info.bmHeight * 4);
    const HDC dc = GetDC(nullptr);
    const int lines = GetDIBits(dc, bitmap, 0, static_cast<UINT>(info.bmHeight), pixels.data(),
                                &header, DIB_RGB_COLORS);
    ReleaseDC(nullptr, dc);
    if (lines == 0) {
        return {};
    }

    QImage image(info.bmWidth, info.bmHeight, QImage::Format_ARGB32_Premultiplied);
    bool hasAlpha = false;
    for (int y = 0; y < info.bmHeight; ++y) {
        const uchar *source = pixels.data() + static_cast<size_t>(y) * info.bmWidth * 4;
        QRgb *target = reinterpret_cast<QRgb *>(image.scanLine(y));
        for (int x = 0; x < info.bmWidth; ++x) {
            const uchar blue = source[x * 4 + 0];
            const uchar green = source[x * 4 + 1];
            const uchar red = source[x * 4 + 2];
            const uchar alpha = source[x * 4 + 3];
            if (alpha != 0) {
                hasAlpha = true;
            }
            target[x] = qPremultiply(qRgba(red, green, blue, alpha));
        }
    }
    if (!hasAlpha) {
        // shell 有些图标是 32bpp 但 alpha 全 0（靠掩码透明），这里当作不透明处理。
        for (int y = 0; y < image.height(); ++y) {
            QRgb *target = reinterpret_cast<QRgb *>(image.scanLine(y));
            for (int x = 0; x < image.width(); ++x) {
                const QRgb pixel = target[x];
                target[x] = qPremultiply(qRgba(qRed(pixel), qGreen(pixel), qBlue(pixel), 255));
            }
        }
    }
    return image;
}

QImage iconFromMenuItem(HMENU menu, int index)
{
    MENUITEMINFOW info{};
    info.cbSize = sizeof(info);
    info.fMask = MIIM_BITMAP;
    if (!GetMenuItemInfoW(menu, static_cast<UINT>(index), TRUE, &info)) {
        return {};
    }
    return imageFromBitmap(info.hbmpItem);
}

// ---------------- 菜单模型 ----------------

struct MenuEntry
{
    std::wstring text;
    UINT command = 0;
    bool enabled = true;
    bool checked = false;
    bool separator = false;
    QImage icon;
    std::vector<MenuEntry> children;
};

struct MenuAction
{
    std::wstring text;
    UINT command = 0;
    QImage icon;
    QChar glyph; // 图标字体里的字形（没有位图图标时用）
    bool enabled = true;
};

struct MenuModel
{
    std::vector<MenuAction> actions;
    std::vector<MenuEntry> rows;
};

std::wstring lowerCase(std::wstring text)
{
    std::transform(text.begin(), text.end(), text.begin(),
                   [](wchar_t ch) { return static_cast<wchar_t>(std::towlower(ch)); });
    return text;
}

std::wstring menuItemText(HMENU menu, int index)
{
    wchar_t buffer[1024]{};
    GetMenuStringW(menu, static_cast<UINT>(index), buffer, static_cast<int>(std::size(buffer)),
                   MF_BYPOSITION);
    std::wstring text(buffer);
    // 自绘菜单不显示 & 助记符；\t 之后的快捷键 Win11 新菜单也不显示。
    text.erase(std::remove(text.begin(), text.end(), L'&'), text.end());
    const std::wstring::size_type tab = text.find(L'\t');
    if (tab != std::wstring::npos) {
        text.erase(tab);
    }
    return text;
}

void enumerateMenu(HMENU hmenu, int depth, std::vector<MenuEntry> &out)
{
    const int count = GetMenuItemCount(hmenu);
    for (int index = 0; index < count; ++index) {
        MENUITEMINFOW info{};
        info.cbSize = sizeof(info);
        info.fMask = MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_SUBMENU;
        if (!GetMenuItemInfoW(hmenu, static_cast<UINT>(index), TRUE, &info)) {
            continue;
        }
        if (info.wID >= kCustomIdBase) {
            continue; // 我们自己追加到原生菜单里的项，不要重复枚举
        }
        if ((info.fType & MFT_SEPARATOR) != 0) {
            MenuEntry separator;
            separator.separator = true;
            out.push_back(std::move(separator));
            continue;
        }

        MenuEntry entry;
        entry.text = menuItemText(hmenu, index);
        entry.enabled = (info.fState & (MFS_DISABLED | MFS_GRAYED)) == 0;
        entry.checked = (info.fState & MFS_CHECKED) != 0;

        if (info.hSubMenu != nullptr) {
            if (depth >= kMenuMaxSubmenuDepth) {
                continue; // 子菜单层级过深，直接舍弃
            }
            enumerateMenu(info.hSubMenu, depth + 1, entry.children);
            if (entry.children.empty()) {
                continue;
            }
            entry.command = 0;
            entry.icon = iconFromMenuItem(hmenu, index);
            out.push_back(std::move(entry));
            continue;
        }

        if (entry.text.empty() || info.wID == 0) {
            // id 0 是 Shell 的"默认命令"占位，没法 InvokeCommand（打开在菜单里通常有独立 id）。
            continue;
        }
        entry.command = info.wID;
        entry.icon = iconFromMenuItem(hmenu, index);
        out.push_back(std::move(entry));
    }
}

void normalizeSeparators(std::vector<MenuEntry> &rows)
{
    std::vector<MenuEntry> cleaned;
    cleaned.reserve(rows.size());
    for (MenuEntry &row : rows) {
        if (row.separator) {
            if (cleaned.empty() || cleaned.back().separator) {
                continue;
            }
            cleaned.push_back(std::move(row));
            continue;
        }
        cleaned.push_back(std::move(row));
    }
    while (!cleaned.empty() && cleaned.back().separator) {
        cleaned.pop_back();
    }
    rows = std::move(cleaned);
}

std::wstring stripAcceleratorSuffix(std::wstring text)
{
    // "复制(C)" -> "复制"；只吃掉结尾 1~3 个字符的括号内容（加速键），不影响正文里的括号。
    while (!text.empty() && text.back() == L' ') {
        text.pop_back();
    }
    if (text.size() >= 3 && text.back() == L')') {
        const std::wstring::size_type open = text.rfind(L'(');
        if (open != std::wstring::npos && text.size() - open <= 4) {
            text.erase(open);
            while (!text.empty() && text.back() == L' ') {
                text.pop_back();
            }
        }
    }
    return text;
}

/// 整串匹配（"复制(C)" == "复制"），"复制文件地址(A)" 不会被误判成「复制」。
bool matchesExactLabel(const std::wstring &text, const wchar_t *chinese, const wchar_t *english)
{
    const std::wstring normalized = lowerCase(stripAcceleratorSuffix(text));
    const std::wstring zh = lowerCase(std::wstring(chinese));
    const std::wstring en = lowerCase(std::wstring(english));
    return normalized == zh || normalized == en;
}

/// 在行里找最像"剪切/复制/删除"的那个（文字匹配，避免 GetCommandString 在第三方扩展上崩溃）。
int promoteRow(const std::vector<MenuEntry> &rows, const wchar_t *chinese, const wchar_t *english)
{
    int best = -1;
    for (size_t index = 0; index < rows.size(); ++index) {
        const MenuEntry &row = rows[index];
        if (row.separator || !row.children.empty() || row.command == 0) {
            continue;
        }
        if (!matchesExactLabel(row.text, chinese, english)) {
            continue;
        }
        if (best < 0 || row.text.size() < rows[best].text.size()) {
            best = static_cast<int>(index);
        }
    }
    return best;
}

MenuModel buildModel(HMENU nativeMenu, bool folderBackground, bool includeTerminal)
{
    MenuModel model;
    std::vector<MenuEntry> rows;
    enumerateMenu(nativeMenu, 0, rows);

    auto promote = [&rows, &model](const wchar_t *zh, const wchar_t *en, const wchar_t *label,
                                   QChar glyph) {
        const int index = promoteRow(rows, zh, en);
        if (index < 0) {
            return;
        }
        MenuEntry entry = std::move(rows[static_cast<size_t>(index)]);
        rows.erase(rows.begin() + index);
        MenuAction action;
        action.text = label;
        action.command = entry.command;
        action.icon = entry.icon;
        action.glyph = glyph;
        action.enabled = entry.enabled;
        model.actions.push_back(std::move(action));
    };

    promote(L"剪切", L"cut", L"剪切", QChar(0xE8C6));
    promote(L"复制", L"copy", L"复制", QChar(0xE8C8));
    promote(L"删除", L"delete", L"删除", QChar(0xE74D));

    if (folderBackground) {
        // 文件夹背景菜单里没有剪切/复制/重命名，粘贴是唯一值得提到动作条的。
        promote(L"粘贴", L"paste", L"粘贴", QChar(0xE77F));
    }

    // 重命名不在 IContextMenu 里（Explorer 的 DefView 提供），走 QML 的重命名流程。
    if (!folderBackground) {
        MenuAction rename;
        rename.text = L"重命名";
        rename.command = kCustomRename;
        rename.glyph = QChar(0xE8AC);
        model.actions.push_back(std::move(rename));
    }

    // 打开：Shell 的默认命令项常常是「空文本 + id 0」，没法枚举成行（也没法 Invoke），
    // 这里补一条自己的「打开」，执行时用 verb "open" 调 Shell（多选和文件夹都适用）。
    bool hasOpen = false;
    for (const MenuEntry &row : rows) {
        if (!row.separator && matchesExactLabel(row.text, L"打开", L"open")) {
            hasOpen = true;
            break;
        }
    }
    if (!hasOpen) {
        MenuEntry open;
        open.text = L"打开";
        open.command = kCustomOpen;
        rows.insert(rows.begin(), std::move(open));
    }

    if (includeTerminal) {
        MenuEntry terminal;
        terminal.text = L"在终端中打开";
        terminal.command = kCustomTerminal;
        rows.push_back(std::move(terminal));
    }

    MenuEntry separator;
    separator.separator = true;
    rows.push_back(separator);

    MenuEntry copyPath;
    copyPath.text = L"复制路径";
    copyPath.command = kCustomCopyPath;
    rows.push_back(std::move(copyPath));

    MenuEntry reveal;
    reveal.text = L"在资源管理器中显示";
    reveal.command = kCustomReveal;
    rows.push_back(std::move(reveal));

    rows.push_back(separator);

    MenuEntry showMore;
    showMore.text = L"显示更多选项";
    showMore.command = kCustomShowMore;
    rows.push_back(std::move(showMore));

    normalizeSeparators(rows);
    model.rows = std::move(rows);
    return model;
}

// ---------------- 自绘弹窗菜单 ----------------

QFont rowFont(int dpi)
{
    QFont font(QStringLiteral("Segoe UI"));
    font.setPixelSize(std::max(11, dip(kTextSizeDip, dpi)));
    return font;
}

QFont actionFont(int dpi)
{
    QFont font(QStringLiteral("Segoe UI"));
    font.setPixelSize(std::max(9, dip(kActionLabelSizeDip, dpi)));
    return font;
}

QFont glyphFont(int dpi)
{
    static const QStringList families = QFontDatabase::families();
    const QStringList candidates{QStringLiteral("Segoe Fluent Icons"),
                                 QStringLiteral("Segoe MDL2 Assets")};
    for (const QString &candidate : candidates) {
        if (families.contains(candidate, Qt::CaseInsensitive)) {
            QFont font(candidate);
            font.setPixelSize(std::max(12, dip(kActionGlyphDip, dpi)));
            return font;
        }
    }
    return {};
}

/// 单个弹窗的布局/绘制状态（不含交互：悬停、子菜单由 MenuSession 统一管）。
struct PopupState
{
    const std::vector<MenuEntry> *rows = nullptr;
    const std::vector<MenuAction> *actions = nullptr;
    MenuTheme theme;
    int dpi = 96;
    int width = 0;
    int height = 0;
    int actionBarHeight = 0;
    int listTop = 0;
    int listHeight = 0;
    int contentHeight = 0;
    int scroll = 0;
    int maxScroll = 0;
    std::vector<int> rowTops;
    std::vector<int> rowHeights;
    QImage canvas;
};

struct PopupWindow;

/// 一次菜单会话：根菜单 + 最多一条子菜单链，统一在一段消息循环里跑。
///
/// 为什么改成单循环：以前每个子菜单各跑一段模态循环，父菜单的消息被阻塞，
/// 子菜单只能在"自己收到消息"时才知道该关，鼠标移开后就成了幽灵窗口；
/// 现在所有窗口共用一段循环 + 一个低层鼠标钩子，任意时刻每个父项最多一个子菜单，
/// 鼠标离开「父项矩形 ∪ 子菜单矩形」立即关掉。
struct MenuSession
{
    std::vector<std::unique_ptr<PopupWindow>> windows; // [0] 根菜单，后面是子菜单
    HHOOK mouseHook = nullptr;
    HHOOK keyboardHook = nullptr;
    HWND timerWindow = nullptr;
    bool done = false;
    bool canceled = true;
    UINT command = 0;
    PopupWindow *pendingWindow = nullptr; // 260ms 展开计时中的父窗口
    int pendingRow = -1;
    ULONGLONG pendingSince = 0;
    POINT lastCursor{};
    bool hasCursor = false;
};

struct PopupWindow
{
    PopupState state;
    HWND hwnd = nullptr;
    PopupWindow *parent = nullptr;
    int parentRow = -1;
    int hoverRow = -1;
    int hoverAction = -1;
};

MenuSession *g_session = nullptr;
const wchar_t kPopupClass[] = L"BosunMenuPopup";

struct PopupGeometry
{
    int x = 0;
    int y = 0;
    int width = 0;
    int height = 0;
};

int rowAt(const PopupState &state, int x, int y)
{
    if (x < 0 || x >= state.width || y < state.listTop || y >= state.listTop + state.listHeight) {
        return -1;
    }
    const int contentY = y - state.listTop + state.scroll;
    for (size_t index = 0; index < state.rowTops.size(); ++index) {
        if (contentY >= state.rowTops[index] && contentY < state.rowTops[index] + state.rowHeights[index]) {
            return static_cast<int>(index);
        }
    }
    return -1;
}

int actionAt(const PopupState &state, int x)
{
    if (state.actionBarHeight <= 0 || state.actions == nullptr || state.actions->empty()) {
        return -1;
    }
    const int count = static_cast<int>(state.actions->size());
    const int cellWidth = state.width / count;
    if (cellWidth <= 0) {
        return -1;
    }
    return std::clamp(x / cellWidth, 0, count - 1);
}

void ensureVisible(PopupState &state, int rowIndex)
{
    if (rowIndex < 0 || rowIndex >= static_cast<int>(state.rowTops.size())) {
        return;
    }
    const int top = state.rowTops[rowIndex];
    const int bottom = top + state.rowHeights[rowIndex];
    if (top < state.scroll) {
        state.scroll = top;
    } else if (bottom > state.scroll + state.listHeight) {
        state.scroll = bottom - state.listHeight;
    }
    state.scroll = std::clamp(state.scroll, 0, state.maxScroll);
}

void drawArrow(QPainter &painter, const QRectF &rect, const QColor &color)
{
    const qreal size = rect.height() * 0.28;
    const QPointF center = rect.center();
    QPainterPath path;
    path.moveTo(center.x() - size * 0.5, center.y() - size);
    path.lineTo(center.x() + size * 0.5, center.y());
    path.lineTo(center.x() - size * 0.5, center.y() + size);
    painter.setPen(QPen(color, 1.5, Qt::SolidLine, Qt::RoundCap, Qt::RoundJoin));
    painter.setBrush(Qt::NoBrush);
    painter.drawPath(path);
}

QImage renderPopup(const PopupState &state, int hoverRow, int hoverAction)
{
    const int dpi = state.dpi;
    QImage image(state.width, state.height, QImage::Format_ARGB32_Premultiplied);
    image.fill(Qt::transparent);
    QPainter painter(&image);
    painter.setRenderHint(QPainter::Antialiasing, true);
    painter.setRenderHint(QPainter::TextAntialiasing, true);

    const qreal radius = dip(kCornerDip, dpi);
    QPainterPath frame;
    frame.addRoundedRect(QRectF(0.5, 0.5, state.width - 1.0, state.height - 1.0), radius, radius);
    painter.fillPath(frame, state.theme.background);
    painter.setPen(QPen(state.theme.border, 1.0));
    painter.drawPath(frame);

    // ---- 顶部动作条：单元格等宽，图标在上、文字在下，整组在单元格里水平垂直居中 ----
    const int actionCount = state.actions != nullptr ? static_cast<int>(state.actions->size()) : 0;
    if (actionCount > 0 && state.actionBarHeight > 0) {
        const int glyphSize = dip(kActionGlyphDip, dpi);
        const QFont labelFont = actionFont(dpi);
        const QFontMetrics labelMetrics(labelFont);
        const int labelHeight = labelMetrics.height();
        const int gap = dip(4, dpi);
        const int groupHeight = glyphSize + gap + labelHeight;
        const int groupTop = (state.actionBarHeight - groupHeight) / 2;
        for (int index = 0; index < actionCount; ++index) {
            const MenuAction &action = state.actions->at(index);
            // 整数等分：left/right 各自算，避免 cellWidth 除不尽时整体左偏。
            const int cellLeft = static_cast<int>(static_cast<int64_t>(state.width) * index / actionCount);
            const int cellRight =
                static_cast<int>(static_cast<int64_t>(state.width) * (index + 1) / actionCount);
            const int cellWidth = cellRight - cellLeft;
            const QColor color = action.enabled ? state.theme.text : state.theme.textDisabled;
            if (index == hoverAction && action.enabled) {
                const QRectF highlight(cellLeft + dip(4, dpi), dip(6, dpi),
                                       cellWidth - dip(8, dpi),
                                       state.actionBarHeight - dip(12, dpi));
                painter.setPen(Qt::NoPen);
                painter.setBrush(state.theme.hover);
                painter.drawRoundedRect(highlight, dip(6, dpi), dip(6, dpi));
            }
            const qreal centerX = cellLeft + cellWidth / 2.0;
            if (!action.icon.isNull()) {
                const QRectF iconRect(centerX - glyphSize / 2.0, groupTop, glyphSize, glyphSize);
                painter.drawImage(iconRect, action.icon);
            } else if (!action.glyph.isNull()) {
                const QFont glyphs = glyphFont(dpi);
                if (!glyphs.family().isEmpty()) {
                    painter.setFont(glyphs);
                    painter.setPen(color);
                    const QRectF glyphRect(cellLeft, groupTop, cellWidth, glyphSize);
                    painter.drawText(glyphRect, Qt::AlignHCenter | Qt::AlignVCenter,
                                     QString(action.glyph));
                }
            }
            painter.setFont(labelFont);
            painter.setPen(color);
            const QString label = labelMetrics.elidedText(
                QString::fromStdWString(action.text), Qt::ElideRight,
                std::max(1, cellWidth - dip(8, dpi)));
            const QRectF labelRect(cellLeft, groupTop + glyphSize + gap, cellWidth, labelHeight);
            painter.drawText(labelRect, Qt::AlignHCenter | Qt::AlignVCenter, label);
        }
        const qreal lineY = state.actionBarHeight - 0.5;
        painter.setPen(QPen(state.theme.separator, 1.0));
        painter.drawLine(QPointF(dip(10, dpi), lineY), QPointF(state.width - dip(10, dpi), lineY));
    }

    // ---- 列表 ----
    painter.save();
    painter.setClipRect(QRectF(0, state.listTop, state.width, state.listHeight));
    const QFont font = rowFont(dpi);
    const QFontMetrics metrics(font);
    painter.setFont(font);
    const int iconSize = dip(kIconDip, dpi);
    const int iconLeft = dip(kIconLeftDip, dpi);
    const int textLeft = iconLeft + iconSize + dip(kIconTextGapDip, dpi);
    const int arrowWidth = dip(kArrowRightDip, dpi);

    for (size_t index = 0; index < state.rows->size(); ++index) {
        const MenuEntry &row = state.rows->at(index);
        const int top = state.listTop + state.rowTops[index] - state.scroll;
        const int bottom = top + state.rowHeights[index];
        if (bottom < state.listTop || top > state.listTop + state.listHeight) {
            continue;
        }
        if (row.separator) {
            const int lineY = top + state.rowHeights[index] / 2;
            painter.setPen(QPen(state.theme.separator, 1.0));
            painter.drawLine(QPointF(iconLeft, lineY), QPointF(state.width - iconLeft, lineY));
            continue;
        }
        const QRectF rect(0, top, state.width, state.rowHeights[index]);
        if (static_cast<int>(index) == hoverRow && row.enabled) {
            const QRectF highlight = rect.adjusted(dip(4, dpi), dip(1, dpi), -dip(4, dpi), 0);
            painter.setPen(Qt::NoPen);
            painter.setBrush(state.theme.hover);
            painter.drawRoundedRect(highlight, dip(6, dpi), dip(6, dpi));
        }
        if (!row.icon.isNull()) {
            const QRectF iconRect(iconLeft, rect.top() + (rect.height() - iconSize) / 2.0, iconSize,
                                  iconSize);
            painter.drawImage(iconRect, row.icon);
        }
        const QColor color = row.enabled ? state.theme.text : state.theme.textDisabled;
        const int rightReserve =
            arrowWidth + (!row.children.empty() ? dip(8, dpi) : 0) + (row.checked ? iconSize : 0);
        const QRectF textRect(textLeft, rect.top(), state.width - textLeft - rightReserve,
                              rect.height());
        painter.setPen(color);
        const QString label = metrics.elidedText(QString::fromStdWString(row.text), Qt::ElideRight,
                                                 static_cast<int>(textRect.width()));
        painter.drawText(textRect, Qt::AlignLeft | Qt::AlignVCenter, label);
        if (row.checked) {
            painter.setFont(glyphFont(dpi));
            painter.setPen(color);
            const QRectF checkRect(state.width - rightReserve, rect.top(), iconSize, rect.height());
            painter.drawText(checkRect, Qt::AlignCenter, QString(QChar(0xE73E)));
            painter.setFont(font);
        }
        if (!row.children.empty()) {
            drawArrow(painter, QRectF(state.width - arrowWidth - dip(6, dpi), rect.top(), arrowWidth,
                                      rect.height()),
                      state.theme.arrow);
        }
    }

    if (state.scroll > 0) {
        QPainterPath up;
        const qreal cx = state.width / 2.0;
        up.moveTo(cx - dip(5, dpi), state.listTop + dip(7, dpi));
        up.lineTo(cx + dip(5, dpi), state.listTop + dip(7, dpi));
        up.lineTo(cx, state.listTop + dip(1, dpi));
        painter.setPen(Qt::NoPen);
        painter.setBrush(state.theme.arrow);
        painter.drawPath(up);
    }
    if (state.scroll < state.maxScroll) {
        QPainterPath down;
        const qreal cx = state.width / 2.0;
        const qreal base = state.listTop + state.listHeight - dip(2, dpi);
        down.moveTo(cx - dip(5, dpi), base - dip(6, dpi));
        down.lineTo(cx + dip(5, dpi), base - dip(6, dpi));
        down.lineTo(cx, base);
        painter.setPen(Qt::NoPen);
        painter.setBrush(state.theme.arrow);
        painter.drawPath(down);
    }

    painter.restore();
    return image;
}

/// 把画布贴到分层窗口上：WS_EX_LAYERED 窗口用 UpdateLayeredWindow 才能保留逐像素 alpha，
/// 这也是系统材质（DWM transient/acrylic）能从半透明底色里透出来的前提。
void updateLayeredWindow(HWND hwnd, const QImage &image)
{
    const QImage source = image.convertToFormat(QImage::Format_ARGB32_Premultiplied);
    BITMAPINFO header{};
    header.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    header.bmiHeader.biWidth = source.width();
    header.bmiHeader.biHeight = -source.height();
    header.bmiHeader.biPlanes = 1;
    header.bmiHeader.biBitCount = 32;
    header.bmiHeader.biCompression = BI_RGB;

    const HDC screen = GetDC(nullptr);
    const HDC memory = CreateCompatibleDC(screen);
    void *bits = nullptr;
    HBITMAP bitmap = CreateDIBSection(screen, &header, DIB_RGB_COLORS, &bits, nullptr, 0);
    if (bitmap != nullptr && bits != nullptr) {
        std::memcpy(bits, source.constBits(), static_cast<size_t>(source.sizeInBytes()));
        const HGDIOBJ previous = SelectObject(memory, bitmap);
        SIZE size{source.width(), source.height()};
        POINT sourcePoint{0, 0};
        BLENDFUNCTION blend{};
        blend.BlendOp = AC_SRC_OVER;
        blend.SourceConstantAlpha = 255;
        blend.AlphaFormat = AC_SRC_ALPHA;
        UpdateLayeredWindow(hwnd, screen, nullptr, &size, memory, &sourcePoint, 0, &blend,
                            ULW_ALPHA);
        SelectObject(memory, previous);
        DeleteObject(bitmap);
    }
    DeleteDC(memory);
    ReleaseDC(nullptr, screen);
}

void repaintPopup(PopupWindow *window)
{
    if (window == nullptr || window->hwnd == nullptr) {
        return;
    }
    window->state.canvas = renderPopup(window->state, window->hoverRow, window->hoverAction);
    updateLayeredWindow(window->hwnd, window->state.canvas);
}

PopupGeometry layoutPopup(PopupState &state, POINT anchor)
{
    state.actionBarHeight = (state.actions != nullptr && !state.actions->empty())
                                ? dip(kActionBarHeightDip, state.dpi)
                                : 0;
    const QFontMetrics metrics(rowFont(state.dpi));
    int textWidth = 0;
    for (const MenuEntry &row : *state.rows) {
        if (!row.separator) {
            textWidth =
                std::max(textWidth, metrics.horizontalAdvance(QString::fromStdWString(row.text)));
        }
    }
    int width = textWidth + dip(kIconLeftDip + kIconDip + kIconTextGapDip + kArrowRightDip + 20,
                                state.dpi);
    width = std::clamp(width, dip(kMenuWidthDip, state.dpi), dip(kMenuMaxWidthDip, state.dpi));
    state.width = width;

    int totalHeight = 0;
    state.rowTops.clear();
    state.rowHeights.clear();
    for (const MenuEntry &row : *state.rows) {
        state.rowTops.push_back(totalHeight);
        const int height =
            row.separator ? dip(kSeparatorHeightDip, state.dpi) : dip(kRowHeightDip, state.dpi);
        state.rowHeights.push_back(height);
        totalHeight += height;
    }
    state.contentHeight = totalHeight;

    MONITORINFO monitor{};
    monitor.cbSize = sizeof(monitor);
    GetMonitorInfoW(MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST), &monitor);
    const int availableHeight =
        monitor.rcWork.bottom - monitor.rcWork.top - dip(kEdgeMarginDip * 2, state.dpi);
    const int listMax =
        std::max(dip(kRowHeightDip, state.dpi),
                 availableHeight - state.actionBarHeight - dip(kListPaddingDip * 2, state.dpi));
    state.listHeight = std::min(state.contentHeight, listMax);
    state.maxScroll = std::max(0, state.contentHeight - state.listHeight);
    state.listTop = state.actionBarHeight + dip(kListPaddingDip, state.dpi);
    state.height = state.actionBarHeight + state.listHeight + dip(kListPaddingDip * 2, state.dpi);

    PopupGeometry geometry;
    geometry.width = state.width;
    geometry.height = state.height;
    geometry.x = anchor.x;
    geometry.y = anchor.y;
    if (geometry.x + state.width > monitor.rcWork.right) {
        geometry.x = monitor.rcWork.right - state.width;
    }
    if (geometry.x < monitor.rcWork.left) {
        geometry.x = monitor.rcWork.left;
    }
    if (geometry.y + state.height > monitor.rcWork.bottom) {
        geometry.y = monitor.rcWork.bottom - state.height;
    }
    if (geometry.y < monitor.rcWork.top) {
        geometry.y = monitor.rcWork.top;
    }
    return geometry;
}

bool pointInWindow(HWND hwnd, POINT point)
{
    RECT rect{};
    if (hwnd == nullptr || !GetWindowRect(hwnd, &rect)) {
        return false;
    }
    return PtInRect(&rect, point) != 0;
}

RECT rowScreenRect(const PopupWindow &window, int row)
{
    RECT windowRect{};
    GetWindowRect(window.hwnd, &windowRect);
    RECT rect{};
    rect.left = windowRect.left;
    rect.right = windowRect.right;
    rect.top = windowRect.top + window.state.listTop + window.state.rowTops[row]
               - window.state.scroll;
    rect.bottom = rect.top + window.state.rowHeights[row];
    return rect;
}

/// 子菜单的"热区"= 子菜单矩形 ∪ 父项那一行的矩形。鼠标离开这个并集就关掉它。
bool inHotZone(const PopupWindow *child, POINT point)
{
    if (pointInWindow(child->hwnd, point)) {
        return true;
    }
    if (child->parent == nullptr || child->parent->hwnd == nullptr || child->parentRow < 0
        || child->parentRow >= static_cast<int>(child->parent->state.rowTops.size())) {
        return false;
    }
    const RECT parentRow = rowScreenRect(*child->parent, child->parentRow);
    return PtInRect(&parentRow, point) != 0;
}

void closeWindow(MenuSession &session, PopupWindow *window);

void closeAll(MenuSession &session)
{
    while (!session.windows.empty()) {
        closeWindow(session, session.windows.back().get());
    }
}

void closeWindow(MenuSession &session, PopupWindow *window)
{
    if (window == nullptr) {
        return;
    }
    // 先级联销毁它的下级，父菜单关掉时不能留孤儿窗口。
    for (;;) {
        PopupWindow *child = nullptr;
        for (auto &candidate : session.windows) {
            if (candidate->parent == window) {
                child = candidate.get();
                break;
            }
        }
        if (child == nullptr) {
            break;
        }
        closeWindow(session, child);
    }
    if (window->hwnd != nullptr) {
        DestroyWindow(window->hwnd);
        window->hwnd = nullptr;
    }
    session.windows.erase(
        std::remove_if(session.windows.begin(), session.windows.end(),
                       [window](const std::unique_ptr<PopupWindow> &candidate) {
                           return candidate.get() == window;
                       }),
        session.windows.end());
    if (session.pendingWindow == window) {
        session.pendingWindow = nullptr;
        session.pendingRow = -1;
    }
}

void cancelSession(MenuSession &session)
{
    session.done = true;
    session.canceled = true;
}

void chooseCommand(MenuSession &session, UINT command)
{
    session.command = command;
    session.done = true;
    session.canceled = false;
}

const std::vector<MenuAction> &emptyActions()
{
    static const std::vector<MenuAction> empty;
    return empty;
}

PopupWindow *addPopupWindow(MenuSession &session, const std::vector<MenuEntry> &rows,
                            const std::vector<MenuAction> &actions, POINT anchor,
                            const MenuTheme &theme, int dpi, HWND owner, PopupWindow *parent,
                            int parentRow)
{
    auto window = std::make_unique<PopupWindow>();
    window->state.rows = &rows;
    window->state.actions = &actions;
    window->state.theme = theme;
    window->state.dpi = dpi;
    window->parent = parent;
    window->parentRow = parentRow;

    const PopupGeometry geometry = layoutPopup(window->state, anchor);
    window->hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST, kPopupClass, L"",
        WS_POPUP, geometry.x, geometry.y, geometry.width, geometry.height, owner, nullptr,
        GetModuleHandleW(nullptr), window.get());
    if (window->hwnd == nullptr) {
        return nullptr;
    }

    // 系统材质：框架扩到整个客户区 + Transient(Acrylic) 背景 + 圆角。底色由半透明画布负责，
    // 两者叠起来才是"能透出背后内容的菜单"；这里不动主窗口的任何 DWM 属性。
    extendFrameIntoClientArea(window->hwnd);
    const int backdrop = kDwmsbtTransient;
    setDwmAttribute(window->hwnd, kDwmwaSystemBackdropType, &backdrop, sizeof(backdrop));
    const int corner = kDwmWcpRound;
    setDwmAttribute(window->hwnd, kDwmwaWindowCornerPreference, &corner, sizeof(corner));

    window->state.canvas = renderPopup(window->state, -1, -1);
    updateLayeredWindow(window->hwnd, window->state.canvas);
    SetWindowPos(window->hwnd, HWND_TOPMOST, geometry.x, geometry.y, geometry.width,
                 geometry.height, SWP_NOACTIVATE | SWP_SHOWWINDOW);

    // 关键：不调用 SetForegroundWindow / SetFocus。菜单窗口是 WS_EX_NOACTIVATE，
    // 弹出时不抢激活，主窗口保持激活态 —— Win11 的 Mica 只在窗口"激活"时才是活的，
    // 一旦主窗口失活，DWM 会把 backdrop 画成平的失活色，看起来就是"Mica 消失了"。
    PopupWindow *raw = window.get();
    session.windows.push_back(std::move(window));
    return raw;
}

void openSubmenu(MenuSession &session, PopupWindow *parent, int rowIndex)
{
    if (parent == nullptr || rowIndex < 0
        || rowIndex >= static_cast<int>(parent->state.rows->size())) {
        return;
    }
    const MenuEntry &entry = parent->state.rows->at(static_cast<size_t>(rowIndex));
    if (entry.children.empty()) {
        return;
    }
    // 任意时刻最多一个子菜单：先关掉同一父项的旧子菜单（连同它的下级）。
    for (;;) {
        PopupWindow *child = nullptr;
        for (auto &candidate : session.windows) {
            if (candidate->parent == parent) {
                child = candidate.get();
                break;
            }
        }
        if (child == nullptr) {
            break;
        }
        closeWindow(session, child);
    }
    RECT parentRect{};
    GetWindowRect(parent->hwnd, &parentRect);
    const POINT anchor{parentRect.left + parent->state.width - dip(6, parent->state.dpi),
                       parentRect.top + parent->state.listTop + parent->state.rowTops[rowIndex]
                           - parent->state.scroll};
    addPopupWindow(session, entry.children, emptyActions(), anchor, parent->state.theme,
                   parent->state.dpi, parent->hwnd, parent, rowIndex);
}

void updateHover(MenuSession &session, PopupWindow *window)
{
    POINT point{};
    GetCursorPos(&point);
    POINT local = point;
    ScreenToClient(window->hwnd, &local);
    int row = -1;
    int action = -1;
    if (window->state.actionBarHeight > 0 && local.y < window->state.actionBarHeight) {
        action = actionAt(window->state, local.x);
    } else {
        row = rowAt(window->state, local.x, local.y);
    }
    const bool changed = row != window->hoverRow || action != window->hoverAction;
    window->hoverRow = row;
    window->hoverAction = action;
    if (changed) {
        repaintPopup(window);
    }
    if (row >= 0 && !window->state.rows->at(static_cast<size_t>(row)).children.empty()) {
        if (session.pendingWindow != window || session.pendingRow != row) {
            session.pendingWindow = window;
            session.pendingRow = row;
            session.pendingSince = GetTickCount64();
        }
    } else if (session.pendingWindow == window) {
        session.pendingWindow = nullptr;
        session.pendingRow = -1;
    }
}

void sessionMouseMove(MenuSession &session, POINT point)
{
    session.lastCursor = point;
    session.hasCursor = true;
    // 1) 由深到浅：不在「父项矩形 ∪ 子菜单矩形」里的子菜单立即关掉。
    for (;;) {
        PopupWindow *victim = nullptr;
        for (auto &window : session.windows) {
            if (window->parent != nullptr && !inHotZone(window.get(), point)) {
                victim = window.get();
                break;
            }
        }
        if (victim == nullptr) {
            break;
        }
        closeWindow(session, victim);
    }
    // 2) 命中最上层的弹窗（windows 里越靠后越新）。
    PopupWindow *hit = nullptr;
    for (auto &window : session.windows) {
        if (pointInWindow(window->hwnd, point)) {
            hit = window.get();
        }
    }
    // 3) 其它窗口清掉 hover。
    for (auto &window : session.windows) {
        if (window.get() == hit) {
            continue;
        }
        if (window->hoverRow != -1 || window->hoverAction != -1) {
            window->hoverRow = -1;
            window->hoverAction = -1;
            repaintPopup(window.get());
        }
    }
    if (hit != nullptr) {
        updateHover(session, hit);
        return;
    }
    session.pendingWindow = nullptr;
    session.pendingRow = -1;
}

/// 返回 true 表示这次点击落在菜单外面、已被吞掉（只关菜单，不激活其它窗口）。
bool sessionMouseDown(MenuSession &session, POINT point)
{
    for (auto &window : session.windows) {
        if (pointInWindow(window->hwnd, point)) {
            return false;
        }
    }
    cancelSession(session);
    return true;
}

void sessionTick(MenuSession &session)
{
    POINT point{};
    GetCursorPos(&point);
    // 只有指针真的动了才刷新 hover：否则定时器会把键盘选中的高亮当成"鼠标不在菜单上"清掉。
    if (!session.hasCursor || point.x != session.lastCursor.x || point.y != session.lastCursor.y) {
        sessionMouseMove(session, point);
    }
    if (session.pendingWindow != nullptr && session.pendingRow >= 0
        && GetTickCount64() - session.pendingSince >= kSubmenuDelayMs) {
        PopupWindow *window = session.pendingWindow;
        const int row = session.pendingRow;
        session.pendingWindow = nullptr;
        session.pendingRow = -1;
        openSubmenu(session, window, row);
    }
}

void moveHover(MenuSession &session, PopupWindow *window, int step)
{
    if (window == nullptr || window->state.rows == nullptr || window->state.rows->empty()) {
        return;
    }
    const int count = static_cast<int>(window->state.rows->size());
    int index = window->hoverRow;
    for (int attempt = 0; attempt < count; ++attempt) {
        index += step;
        if (index < 0) {
            index = count - 1;
        } else if (index >= count) {
            index = 0;
        }
        if (!window->state.rows->at(static_cast<size_t>(index)).separator) {
            window->hoverRow = index;
            window->hoverAction = -1;
            ensureVisible(window->state, index);
            repaintPopup(window);
            session.pendingWindow = nullptr;
            session.pendingRow = -1;
            return;
        }
    }
}

void sessionKeyDown(MenuSession &session, PopupWindow *window, WPARAM key)
{
    if (window == nullptr) {
        return;
    }
    switch (key) {
    case VK_UP:
        moveHover(session, window, -1);
        break;
    case VK_DOWN:
        moveHover(session, window, 1);
        break;
    case VK_HOME:
        window->hoverRow = -1;
        moveHover(session, window, 1);
        break;
    case VK_END:
        window->hoverRow = static_cast<int>(window->state.rows->size());
        moveHover(session, window, -1);
        break;
    case VK_PRIOR:
        window->state.scroll =
            std::clamp(window->state.scroll - window->state.listHeight, 0, window->state.maxScroll);
        repaintPopup(window);
        break;
    case VK_NEXT:
        window->state.scroll =
            std::clamp(window->state.scroll + window->state.listHeight, 0, window->state.maxScroll);
        repaintPopup(window);
        break;
    case VK_RIGHT:
        if (window->hoverRow >= 0) {
            openSubmenu(session, window, window->hoverRow);
        }
        break;
    case VK_LEFT:
        if (window->parent != nullptr) {
            closeWindow(session, window);
        }
        break;
    case VK_RETURN:
    case VK_SPACE:
        if (window->hoverAction >= 0 && window->state.actions != nullptr) {
            const MenuAction &action =
                window->state.actions->at(static_cast<size_t>(window->hoverAction));
            if (action.enabled) {
                chooseCommand(session, action.command);
            }
        } else if (window->hoverRow >= 0) {
            const MenuEntry &entry =
                window->state.rows->at(static_cast<size_t>(window->hoverRow));
            if (!entry.enabled) {
                break;
            }
            if (!entry.children.empty()) {
                openSubmenu(session, window, window->hoverRow);
            } else {
                chooseCommand(session, entry.command);
            }
        }
        break;
    case VK_ESCAPE:
        cancelSession(session);
        break;
    default:
        break;
    }
}


/// 低层键盘钩子：菜单窗口不激活（不抢焦点，主窗口保持激活 → Mica 不变成失活色），
/// 键盘输入只能靠全局钩子截获；菜单关心的键直接吞掉，不落到主窗口。
LRESULT CALLBACK menuKeyboardHookProc(int code, WPARAM wParam, LPARAM lParam)
{
    if (code == HC_ACTION && g_session != nullptr) {
        const auto *info = reinterpret_cast<const KBDLLHOOKSTRUCT *>(lParam);
        const bool pressed = wParam == WM_KEYDOWN || wParam == WM_SYSKEYDOWN;
        if (pressed) {
            PopupWindow *window = g_session->windows.empty()
                                      ? nullptr
                                      : g_session->windows.back().get();
            switch (info->vkCode) {
            case VK_UP:
            case VK_DOWN:
            case VK_LEFT:
            case VK_RIGHT:
            case VK_HOME:
            case VK_END:
            case VK_PRIOR:
            case VK_NEXT:
            case VK_RETURN:
            case VK_ESCAPE:
            case VK_SPACE:
                sessionKeyDown(*g_session, window, info->vkCode);
                return 1; // 吞掉，避免按键落到主窗口
            default:
                break;
            }
        }
    }
    return CallNextHookEx(g_session != nullptr ? g_session->keyboardHook : nullptr, code, wParam,
                          lParam);
}

/// 低层鼠标钩子：菜单窗口不激活（主窗口保持前台，Mica 不会切成失活色），
/// 所以"鼠标移开 / 点到外面"只能靠全局钩子观察，顺带实现热区判定。
LRESULT CALLBACK menuMouseHookProc(int code, WPARAM wParam, LPARAM lParam)
{
    if (code == HC_ACTION && g_session != nullptr) {
        const auto *info = reinterpret_cast<const MSLLHOOKSTRUCT *>(lParam);
        if (wParam == WM_MOUSEMOVE) {
            sessionMouseMove(*g_session, info->pt);
        } else if (wParam == WM_LBUTTONDOWN || wParam == WM_RBUTTONDOWN
                   || wParam == WM_MBUTTONDOWN) {
            if (sessionMouseDown(*g_session, info->pt)) {
                return 1; // 点菜单外面：吞掉这次点击，只关菜单
            }
        }
    }
    return CallNextHookEx(g_session != nullptr ? g_session->mouseHook : nullptr, code, wParam,
                          lParam);
}

LRESULT CALLBACK popupProc(HWND hwnd, UINT message, WPARAM wParam, LPARAM lParam)
{
    auto *window = reinterpret_cast<PopupWindow *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (message == WM_CREATE) {
        auto *create = reinterpret_cast<CREATESTRUCTW *>(lParam);
        window = static_cast<PopupWindow *>(create->lpCreateParams);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(window));
        window->hwnd = hwnd;
        return 0;
    }
    if (window == nullptr || g_session == nullptr) {
        return DefWindowProcW(hwnd, message, wParam, lParam);
    }

    switch (message) {
    case WM_MOUSEACTIVATE:
        return MA_NOACTIVATE; // 绝不抢激活
    case WM_ACTIVATE:
        return 0;
    case WM_ERASEBKGND:
        return 1;
    case WM_PAINT:
        ValidateRect(hwnd, nullptr);
        return 0;
    case WM_LBUTTONDOWN: {
        const int x = GET_X_LPARAM(lParam);
        const int y = GET_Y_LPARAM(lParam);
        POINT screen{x, y};
        ClientToScreen(hwnd, &screen);
        sessionMouseMove(*g_session, screen);
        if (window->state.actionBarHeight > 0 && y < window->state.actionBarHeight) {
            const int action = actionAt(window->state, x);
            if (action >= 0 && window->state.actions != nullptr) {
                const MenuAction &item =
                    window->state.actions->at(static_cast<size_t>(action));
                if (item.enabled) {
                    chooseCommand(*g_session, item.command);
                }
            }
            return 0;
        }
        const int row = rowAt(window->state, x, y);
        if (row >= 0) {
            const MenuEntry &entry = window->state.rows->at(static_cast<size_t>(row));
            if (!entry.enabled) {
                return 0;
            }
            if (!entry.children.empty()) {
                openSubmenu(*g_session, window, row);
            } else {
                chooseCommand(*g_session, entry.command);
            }
        }
        return 0;
    }
    case WM_RBUTTONDOWN:
    case WM_MBUTTONDOWN:
        cancelSession(*g_session);
        return 0;
    case WM_MOUSEWHEEL: {
        const int delta = GET_WHEEL_DELTA_WPARAM(wParam);
        const int step = dip(kRowHeightDip, window->state.dpi) * 3;
        window->state.scroll = std::clamp(
            window->state.scroll - (delta / WHEEL_DELTA) * step, 0, window->state.maxScroll);
        repaintPopup(window);
        return 0;
    }
    case WM_KEYDOWN:
        sessionKeyDown(*g_session, window, wParam);
        return 0;
    case WM_TIMER:
        if (wParam == kMenuTimerId) {
            sessionTick(*g_session);
            return 0;
        }
        break;
    default:
        break;
    }
    return DefWindowProcW(hwnd, message, wParam, lParam);
}

struct PopupResult
{
    UINT command = 0;
    bool canceled = true;
};

PopupResult runPopup(const std::vector<MenuEntry> &rows, const std::vector<MenuAction> &actions,
                     POINT anchor, const MenuTheme &theme, UINT dpi, HWND owner)
{
    PopupResult result;
    static const bool registered = []() {
        WNDCLASSEXW windowClass{};
        windowClass.cbSize = sizeof(windowClass);
        windowClass.lpfnWndProc = &popupProc;
        windowClass.hInstance = GetModuleHandleW(nullptr);
        windowClass.lpszClassName = kPopupClass;
        RegisterClassExW(&windowClass);
        return true;
    }();
    (void)registered;

    MenuSession session;
    g_session = &session;
    PopupWindow *rootWindow =
        addPopupWindow(session, rows, actions, anchor, theme, static_cast<int>(dpi), owner, nullptr,
                       -1);
    if (rootWindow == nullptr) {
        g_session = nullptr;
        return result;
    }
    session.timerWindow = rootWindow->hwnd;
    SetTimer(rootWindow->hwnd, kMenuTimerId, kMenuTimerTickMs, nullptr);
    session.mouseHook =
        SetWindowsHookExW(WH_MOUSE_LL, &menuMouseHookProc, GetModuleHandleW(nullptr), 0);
    session.keyboardHook =
        SetWindowsHookExW(WH_KEYBOARD_LL, &menuKeyboardHookProc, GetModuleHandleW(nullptr), 0);

    MSG message{};
    while (!session.done) {
        const BOOL got = GetMessageW(&message, nullptr, 0, 0);
        if (got <= 0) {
            break;
        }
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }

    if (session.mouseHook != nullptr) {
        UnhookWindowsHookEx(session.mouseHook);
        session.mouseHook = nullptr;
    }
    if (session.keyboardHook != nullptr) {
        UnhookWindowsHookEx(session.keyboardHook);
        session.keyboardHook = nullptr;
    }
    if (session.timerWindow != nullptr) {
        KillTimer(session.timerWindow, kMenuTimerId);
        session.timerWindow = nullptr;
    }
    closeAll(session);
    g_session = nullptr;
    result.command = session.command;
    result.canceled = session.canceled;
    return result;
}

// ---------------- 执行命令 ----------------

void invokeShellCommand(IContextMenu *menu, HWND hwnd, UINT command)
{
    if (command == 0 || command >= kCustomIdBase) {
        return;
    }
    CMINVOKECOMMANDINFOEX info{};
    info.cbSize = sizeof(info);
    info.fMask = CMIC_MASK_UNICODE;
    info.hwnd = hwnd;
    info.lpVerb = MAKEINTRESOURCEA(static_cast<WORD>(command - 1));
    info.lpVerbW = MAKEINTRESOURCEW(static_cast<WORD>(command - 1));
    info.nShow = SW_SHOWNORMAL;
    menu->InvokeCommand(reinterpret_cast<LPCMINVOKECOMMANDINFO>(&info));
}

/// 用规范 verb 调 Shell（「打开」这类默认项不在菜单里，但 verb 一定存在）。
void invokeShellVerb(IContextMenu *menu, HWND hwnd, const char *verb)
{
    CMINVOKECOMMANDINFOEX info{};
    info.cbSize = sizeof(info);
    info.fMask = CMIC_MASK_UNICODE;
    info.hwnd = hwnd;
    info.lpVerb = verb;
    const std::wstring wideVerb(verb, verb + std::strlen(verb));
    info.lpVerbW = wideVerb.c_str();
    info.nShow = SW_SHOWNORMAL;
    menu->InvokeCommand(reinterpret_cast<LPCMINVOKECOMMANDINFO>(&info));
}

bool isDirectory(const QString &path)
{
    return QFileInfo(path).isDir();
}

void openTerminal(const QString &directory)
{
    const std::wstring folder = QDir::toNativeSeparators(directory).toStdWString();
    if (folder.empty()) {
        return;
    }
    const std::wstring arguments = L"-d \"" + folder + L"\"";
    HINSTANCE result =
        ShellExecuteW(nullptr, L"open", L"wt.exe", arguments.c_str(), nullptr, SW_SHOWNORMAL);
    if (reinterpret_cast<INT_PTR>(result) <= 32) {
        ShellExecuteW(nullptr, L"open", L"powershell.exe", L"-NoExit", folder.c_str(),
                      SW_SHOWNORMAL);
    }
}

enum class OutcomeKind
{
    None,
    Shell,
    Open,
    Terminal,
    Rename,
    CopyPath,
    Reveal
};

struct MenuOutcome
{
    OutcomeKind kind = OutcomeKind::None;
    UINT command = 0;
};

MenuOutcome runMenu(IContextMenu *menu, HWND qtWindow, const QPoint &physical, bool folderBackground,
                    bool includeTerminal, bool forceNative)
{
    MenuOutcome outcome;
    HMENU nativeMenu = buildNativeMenu(menu);
    if (nativeMenu == nullptr) {
        return outcome;
    }
    HWND host = nativeMenuHost();
    if (host == nullptr) {
        DestroyMenu(nativeMenu);
        return outcome;
    }

    const MenuTheme theme = currentMenuTheme();
    const UINT dpi = windowDpi(qtWindow);
    const NativeMenuHookScope hookScope(theme.dark);

    UINT command = 0;
    if (forceNative || shiftPressed()) {
        appendCustomNativeItems(nativeMenu);
        command = trackNativeMenu(host, nativeMenu, physical);
    } else {
        // 先枚举（此时原生菜单还是 Shell 原始内容），再追加自定义项给兜底菜单用。
        const MenuModel model = buildModel(nativeMenu, folderBackground, includeTerminal);
        appendCustomNativeItems(nativeMenu);
        const POINT anchor{physical.x(), physical.y()};
        const PopupResult result = runPopup(model.rows, model.actions, anchor, theme, dpi, qtWindow);
        command = result.command;
        if (command == kCustomShowMore) {
            command = trackNativeMenu(host, nativeMenu, physical);
        }
    }

    switch (command) {
    case kCustomOpen:
        outcome.kind = OutcomeKind::Open;
        break;
    case kCustomRename:
        outcome.kind = OutcomeKind::Rename;
        break;
    case kCustomTerminal:
        outcome.kind = OutcomeKind::Terminal;
        break;
    case kCustomCopyPath:
        outcome.kind = OutcomeKind::CopyPath;
        break;
    case kCustomReveal:
        outcome.kind = OutcomeKind::Reveal;
        break;
    default:
        if (command >= kShellIdFirst && command <= kShellIdLast) {
            outcome.kind = OutcomeKind::Shell;
            outcome.command = command;
        }
        break;
    }

    DestroyMenu(nativeMenu);
    return outcome;
}

/// 一次右键菜单请求的上下文：QML 在"右键按下"时调用，此时物理按键还没松开，
/// 立刻弹菜单会被随后的 ButtonUp 取消，所以延后一点点；菜单对象要活到那时。
struct MenuRequest
{
    IContextMenu *menu = nullptr;
    HWND hwnd = nullptr;
    QPoint physical;
    QStringList paths;
    QString terminalDirectory;
    bool folderBackground = false;
    bool includeTerminal = false;

    ~MenuRequest()
    {
        if (menu != nullptr) {
            menu->Release();
        }
    }
};

void executeOutcome(IContextMenu *menu, HWND hwnd, const MenuOutcome &outcome,
                    const QStringList &paths, const QString &terminalDirectory,
                    const std::function<void(const QString &, const QStringList &)> &notify,
                    const std::function<void()> &rename)
{
    switch (outcome.kind) {
    case OutcomeKind::Shell:
        invokeShellCommand(menu, hwnd, outcome.command);
        break;
    case OutcomeKind::Open:
        invokeShellVerb(menu, hwnd, "open");
        break;
    case OutcomeKind::Terminal:
        openTerminal(terminalDirectory);
        break;
    case OutcomeKind::Rename:
        rename();
        break;
    case OutcomeKind::CopyPath:
        notify(QStringLiteral("copy-path"), paths);
        break;
    case OutcomeKind::Reveal:
        notify(QStringLiteral("reveal"), paths);
        break;
    case OutcomeKind::None:
        break;
    }
    notify(QStringLiteral("menu-closed"), paths);
}

} // namespace

ShellContextMenu::ShellContextMenu(QObject *parent)
    : QObject(parent)
{
}

void ShellContextMenu::setClipboardText(const QString &text)
{
    if (QClipboard *clipboard = QGuiApplication::clipboard()) {
        clipboard->setText(text);
    }
}

bool ShellContextMenu::show(QQuickItem *source, const QStringList &paths, int screenX, int screenY)
{
    HWND hwnd = windowHandle(source);
    if (!hwnd || paths.isEmpty()) {
        return false;
    }

    PidlList pidls;
    for (const QString &path : paths) {
        const std::wstring wide = QDir::toNativeSeparators(path).toStdWString();
        PIDLIST_ABSOLUTE pidl = ILCreateFromPathW(wide.c_str());
        if (pidl) {
            pidls.items.push_back(pidl);
        }
    }
    if (pidls.items.empty()) {
        qWarning().noquote() << "[menu] abort: ILCreateFromPath failed for" << paths.first();
        return false;
    }

    PIDLIST_ABSOLUTE parentPidl = ILClone(pidls.items.front());
    if (!parentPidl) {
        return false;
    }
    ILRemoveLastID(parentPidl);

    IShellFolder *parentFolder = nullptr;
    HRESULT hr = SHBindToObject(nullptr, parentPidl, nullptr, IID_PPV_ARGS(&parentFolder));
    ILFree(parentPidl);
    if (FAILED(hr) || !parentFolder) {
        qWarning().noquote() << "[menu] abort: SHBindToObject failed, hr=" << Qt::hex << hr;
        return false;
    }

    std::vector<PCUITEMID_CHILD> children;
    children.reserve(pidls.items.size());
    for (PIDLIST_ABSOLUTE pidl : pidls.items) {
        children.push_back(ILFindLastID(pidl));
    }

    IContextMenu *contextMenu = nullptr;
    hr = parentFolder->GetUIObjectOf(hwnd, static_cast<UINT>(children.size()), children.data(),
                                     IID_IContextMenu, nullptr,
                                     reinterpret_cast<void **>(&contextMenu));
    parentFolder->Release();
    if (FAILED(hr) || !contextMenu) {
        qWarning().noquote() << "[menu] GetUIObjectOf failed, hr=" << Qt::hex << hr;
        return false;
    }

    bool includeTerminal = false;
    for (const QString &path : paths) {
        if (isDirectory(path)) {
            includeTerminal = true;
            break;
        }
    }

    auto request = std::make_shared<MenuRequest>();
    request->menu = contextMenu;
    request->hwnd = hwnd;
    request->physical = toPhysicalPoint(source, screenX, screenY);
    request->paths = paths;
    request->includeTerminal = includeTerminal;
    request->folderBackground = false;
    if (includeTerminal) {
        request->terminalDirectory = isDirectory(paths.first())
                                         ? paths.first()
                                         : QFileInfo(paths.first()).absolutePath();
    }

    QTimer::singleShot(80, this, [this, request]() {
        const MenuOutcome outcome =
            runMenu(request->menu, request->hwnd, request->physical, request->folderBackground,
                    request->includeTerminal, false);
        executeOutcome(request->menu, request->hwnd, outcome, request->paths,
                       request->terminalDirectory,
                       [this](const QString &action, const QStringList &triggered) {
                           emit commandTriggered(action, triggered);
                       },
                       [this]() { emit renameRequested(); });
    });
    return true;
}

bool ShellContextMenu::showForFolder(QQuickItem *source, const QString &folderPath, int screenX,
                                     int screenY)
{
    HWND hwnd = windowHandle(source);
    if (!hwnd || folderPath.isEmpty()) {
        return false;
    }

    const std::wstring wide = QDir::toNativeSeparators(folderPath).toStdWString();
    PIDLIST_ABSOLUTE pidl = ILCreateFromPathW(wide.c_str());
    if (!pidl) {
        return false;
    }

    IShellFolder *folder = nullptr;
    HRESULT hr = SHBindToObject(nullptr, pidl, nullptr, IID_PPV_ARGS(&folder));
    ILFree(pidl);

    IContextMenu *contextMenu = nullptr;
    if (SUCCEEDED(hr) && folder) {
        hr = folder->CreateViewObject(hwnd, IID_IContextMenu,
                                      reinterpret_cast<void **>(&contextMenu));
        folder->Release();
    }
    if (FAILED(hr) || !contextMenu) {
        qWarning().noquote() << "[menu] folder background menu unavailable, hr=" << Qt::hex << hr;
        return false;
    }

    auto request = std::make_shared<MenuRequest>();
    request->menu = contextMenu;
    request->hwnd = hwnd;
    request->physical = toPhysicalPoint(source, screenX, screenY);
    request->paths = QStringList{folderPath};
    request->terminalDirectory = folderPath;
    request->includeTerminal = true;
    request->folderBackground = true;

    QTimer::singleShot(80, this, [this, request]() {
        const MenuOutcome outcome =
            runMenu(request->menu, request->hwnd, request->physical, request->folderBackground,
                    request->includeTerminal, false);
        executeOutcome(request->menu, request->hwnd, outcome, request->paths,
                       request->terminalDirectory,
                       [this](const QString &action, const QStringList &triggered) {
                           emit commandTriggered(action, triggered);
                       },
                       [this]() { emit renameRequested(); });
    });
    return true;
}
