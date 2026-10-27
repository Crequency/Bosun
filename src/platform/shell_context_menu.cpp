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

// ---------------- 基础 ----------------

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
constexpr int kMenuWidthDip = 300;
constexpr int kMenuMaxWidthDip = 460;
constexpr int kRowHeightDip = 34;
constexpr int kSeparatorHeightDip = 9;
constexpr int kActionBarHeightDip = 74;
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
constexpr int kSubmenuTimerId = 1;
constexpr UINT kSubmenuDelayMs = 260;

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
        theme.background = QColor(32, 32, 32);
        theme.text = QColor(255, 255, 255);
        theme.textDisabled = QColor(138, 138, 138);
        theme.hover = QColor(51, 51, 51);
        theme.separator = QColor(61, 61, 61);
        theme.border = QColor(70, 70, 70);
        theme.arrow = QColor(200, 200, 200);
    } else {
        theme.background = QColor(249, 249, 249);
        theme.text = QColor(26, 26, 26);
        theme.textDisabled = QColor(150, 150, 150);
        theme.hover = QColor(233, 233, 233);
        theme.separator = QColor(229, 229, 229);
        theme.border = QColor(214, 214, 214);
        theme.arrow = QColor(90, 90, 90);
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
            const int corner = 2; // DWMWCP_ROUND
            setDwmAttribute(window, 33 /* DWMWA_WINDOW_CORNER_PREFERENCE */, &corner, sizeof(corner));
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
            if (depth >= 3) {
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

        if (info.wID >= kCustomIdBase) {
            continue; // 我们自己追加到原生菜单里的项，不要重复枚举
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

struct PopupState
{
    HWND hwnd = nullptr;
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
    int selected = -1;
    int selectedAction = -1;
    int pendingSubmenu = -1;
    std::vector<int> rowTops;
    std::vector<int> rowHeights;
    bool isRoot = true;
    bool done = false;
    bool canceled = true;
    bool closeAll = true;
    bool submenuOpen = false;
    bool ignoreDeactivate = false;
    UINT command = 0;
    QImage canvas;
    bool dirty = true;
};

struct PopupResult
{
    UINT command = 0;
    bool canceled = true;
    bool closeAll = true;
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

QImage renderPopup(PopupState &state)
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

    // ---- 顶部动作条 ----
    const int actionCount = state.actions != nullptr ? static_cast<int>(state.actions->size()) : 0;
    if (actionCount > 0 && state.actionBarHeight > 0) {
        const int cellWidth = state.width / actionCount;
        for (int index = 0; index < actionCount; ++index) {
            const MenuAction &action = state.actions->at(index);
            const QRectF cell(index * cellWidth, 0, cellWidth, state.actionBarHeight);
            const QColor color = action.enabled ? state.theme.text : state.theme.textDisabled;
            if (index == state.selectedAction && action.enabled) {
                const QRectF highlight =
                    cell.adjusted(dip(4, dpi), dip(6, dpi), -dip(4, dpi), -dip(6, dpi));
                painter.setPen(Qt::NoPen);
                painter.setBrush(state.theme.hover);
                painter.drawRoundedRect(highlight, dip(6, dpi), dip(6, dpi));
            }
            const int glyphSize = dip(kActionGlyphDip, dpi);
            const QRectF glyphRect(cell.left(), cell.top() + dip(10, dpi), cell.width(),
                                   glyphSize + dip(2, dpi));
            if (!action.icon.isNull()) {
                const QRectF iconRect(cell.center().x() - glyphSize / 2.0, glyphRect.top(),
                                      glyphSize, glyphSize);
                painter.drawImage(iconRect, action.icon);
            } else if (!action.glyph.isNull()) {
                const QFont glyphs = glyphFont(dpi);
                if (!glyphs.family().isEmpty()) {
                    painter.setFont(glyphs);
                    painter.setPen(color);
                    painter.drawText(glyphRect, Qt::AlignCenter, QString(action.glyph));
                }
            }
            painter.setFont(actionFont(dpi));
            painter.setPen(color);
            const QRectF labelRect(cell.left(), glyphRect.bottom() + dip(4, dpi), cell.width(),
                                   dip(16, dpi));
            painter.drawText(labelRect, Qt::AlignHCenter | Qt::AlignTop,
                             QString::fromStdWString(action.text));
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
        if (static_cast<int>(index) == state.selected && row.enabled) {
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

void blitImage(HDC dc, const QImage &image)
{
    const QImage source = image.convertToFormat(QImage::Format_ARGB32);
    BITMAPINFO header{};
    header.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    header.bmiHeader.biWidth = source.width();
    header.bmiHeader.biHeight = -source.height();
    header.bmiHeader.biPlanes = 1;
    header.bmiHeader.biBitCount = 32;
    header.bmiHeader.biCompression = BI_RGB;
    StretchDIBits(dc, 0, 0, source.width(), source.height(), 0, 0, source.width(), source.height(),
                  source.constBits(), &header, DIB_RGB_COLORS, SRCCOPY);
}

PopupResult runPopup(const std::vector<MenuEntry> &rows, const std::vector<MenuAction> &actions,
                     POINT anchor, const MenuTheme &theme, UINT dpi, HWND owner, bool isRoot);

void openSubmenu(PopupState &state, int rowIndex)
{
    if (rowIndex < 0 || rowIndex >= static_cast<int>(state.rows->size())) {
        return;
    }
    const MenuEntry &entry = state.rows->at(rowIndex);
    if (entry.children.empty()) {
        return;
    }
    RECT windowRect{};
    GetWindowRect(state.hwnd, &windowRect);
    POINT anchor{windowRect.left + state.width - dip(4, state.dpi),
                 windowRect.top + state.listTop + state.rowTops[rowIndex] - state.scroll};
    state.submenuOpen = true;
    state.ignoreDeactivate = true;
    const PopupResult result = runPopup(entry.children, std::vector<MenuAction>{}, anchor, state.theme,
                                        static_cast<UINT>(state.dpi), state.hwnd, false);
    state.submenuOpen = false;
    SetFocus(state.hwnd);
    if (result.command != 0) {
        state.command = result.command;
        state.done = true;
        state.canceled = false;
        return;
    }
    if (result.canceled && result.closeAll) {
        state.done = true;
        state.canceled = true;
        state.closeAll = true;
    }
}

void chooseRow(PopupState &state, int rowIndex)
{
    if (rowIndex < 0 || rowIndex >= static_cast<int>(state.rows->size())) {
        return;
    }
    const MenuEntry &entry = state.rows->at(rowIndex);
    if (entry.separator || !entry.enabled) {
        return;
    }
    if (!entry.children.empty()) {
        openSubmenu(state, rowIndex);
        return;
    }
    state.command = entry.command;
    state.done = true;
    state.canceled = false;
}

void chooseAction(PopupState &state, int index)
{
    if (state.actions == nullptr || index < 0 || index >= static_cast<int>(state.actions->size())) {
        return;
    }
    const MenuAction &action = state.actions->at(index);
    if (!action.enabled) {
        return;
    }
    state.command = action.command;
    state.done = true;
    state.canceled = false;
}

void moveSelection(PopupState &state, int step)
{
    if (state.rows == nullptr || state.rows->empty()) {
        return;
    }
    int index = state.selected;
    const int count = static_cast<int>(state.rows->size());
    for (int attempts = 0; attempts < count; ++attempts) {
        index += step;
        if (index < 0) {
            index = count - 1;
        } else if (index >= count) {
            index = 0;
        }
        if (!state.rows->at(index).separator) {
            state.selected = index;
            state.selectedAction = -1;
            ensureVisible(state, index);
            state.dirty = true;
            return;
        }
    }
}

LRESULT CALLBACK popupProc(HWND hwnd, UINT message, WPARAM wParam, LPARAM lParam)
{
    auto *state = reinterpret_cast<PopupState *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (message == WM_CREATE) {
        auto *create = reinterpret_cast<CREATESTRUCTW *>(lParam);
        state = static_cast<PopupState *>(create->lpCreateParams);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(state));
        state->hwnd = hwnd;
        return 0;
    }
    if (state == nullptr) {
        return DefWindowProcW(hwnd, message, wParam, lParam);
    }

    switch (message) {
    case WM_ERASEBKGND:
        return 1;

    case WM_PAINT: {
        PAINTSTRUCT paint{};
        const HDC dc = BeginPaint(hwnd, &paint);
        if (state->dirty || state->canvas.isNull()) {
            state->canvas = renderPopup(*state);
            state->dirty = false;
        }
        blitImage(dc, state->canvas);
        EndPaint(hwnd, &paint);
        return 0;
    }

    case WM_MOUSEMOVE: {
        const int x = GET_X_LPARAM(lParam);
        const int y = GET_Y_LPARAM(lParam);
        if (state->actionBarHeight > 0 && y < state->actionBarHeight) {
            const int action = actionAt(*state, x);
            if (action != state->selectedAction) {
                state->selectedAction = action;
                state->selected = -1;
                state->dirty = true;
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        }
        const int row = rowAt(*state, x, y);
        if (row != state->selected) {
            state->selected = row;
            state->selectedAction = -1;
            state->dirty = true;
            InvalidateRect(hwnd, nullptr, FALSE);
            KillTimer(hwnd, kSubmenuTimerId);
            const bool hasChildren = row >= 0 && !state->rows->at(row).children.empty();
            if (hasChildren) {
                state->pendingSubmenu = row;
                SetTimer(hwnd, kSubmenuTimerId, kSubmenuDelayMs, nullptr);
            } else {
                state->pendingSubmenu = -1;
            }
        }
        return 0;
    }

    case WM_TIMER:
        if (wParam == kSubmenuTimerId && state->pendingSubmenu >= 0 && !state->submenuOpen) {
            KillTimer(hwnd, kSubmenuTimerId);
            const int row = state->pendingSubmenu;
            state->pendingSubmenu = -1;
            openSubmenu(*state, row);
            InvalidateRect(hwnd, nullptr, FALSE);
        }
        return 0;

    case WM_LBUTTONDOWN: {
        const int x = GET_X_LPARAM(lParam);
        const int y = GET_Y_LPARAM(lParam);
        if (x < 0 || x >= state->width || y < 0 || y >= state->height) {
            state->done = true;
            state->canceled = true;
            state->closeAll = true;
            return 0;
        }
        if (state->actionBarHeight > 0 && y < state->actionBarHeight) {
            const int action = actionAt(*state, x);
            state->selectedAction = action;
            state->dirty = true;
            chooseAction(*state, action);
            if (!state->done) {
                InvalidateRect(hwnd, nullptr, FALSE);
            }
            return 0;
        }
        const int row = rowAt(*state, x, y);
        if (row >= 0) {
            state->selected = row;
            state->dirty = true;
            chooseRow(*state, row);
            InvalidateRect(hwnd, nullptr, FALSE);
        }
        return 0;
    }

    case WM_RBUTTONDOWN:
    case WM_MBUTTONDOWN:
        state->done = true;
        state->canceled = true;
        state->closeAll = true;
        return 0;

    case WM_MOUSEWHEEL: {
        const int delta = GET_WHEEL_DELTA_WPARAM(wParam);
        const int step = dip(kRowHeightDip, state->dpi) * 3;
        state->scroll -= (delta / WHEEL_DELTA) * step;
        state->scroll = std::clamp(state->scroll, 0, state->maxScroll);
        state->dirty = true;
        InvalidateRect(hwnd, nullptr, FALSE);
        return 0;
    }

    case WM_KEYDOWN: {
        switch (wParam) {
        case VK_UP:
            moveSelection(*state, -1);
            break;
        case VK_DOWN:
            moveSelection(*state, 1);
            break;
        case VK_HOME:
            state->selected = -1;
            moveSelection(*state, 1);
            break;
        case VK_END:
            state->selected = static_cast<int>(state->rows->size());
            moveSelection(*state, -1);
            break;
        case VK_PRIOR:
            state->scroll = std::clamp(state->scroll - state->listHeight, 0, state->maxScroll);
            state->dirty = true;
            break;
        case VK_NEXT:
            state->scroll = std::clamp(state->scroll + state->listHeight, 0, state->maxScroll);
            state->dirty = true;
            break;
        case VK_RETURN:
        case VK_SPACE:
            if (state->selectedAction >= 0) {
                chooseAction(*state, state->selectedAction);
            } else {
                chooseRow(*state, state->selected);
            }
            break;
        case VK_RIGHT:
            if (state->selected >= 0) {
                openSubmenu(*state, state->selected);
            }
            break;
        case VK_LEFT:
            state->done = true;
            state->canceled = true;
            state->closeAll = !state->isRoot;
            break;
        case VK_ESCAPE:
            state->done = true;
            state->canceled = true;
            state->closeAll = true;
            break;
        default:
            break;
        }
        if (state->dirty) {
            InvalidateRect(hwnd, nullptr, FALSE);
        }
        return 0;
    }

    case WM_ACTIVATE:
        if (LOWORD(wParam) == WA_INACTIVE) {
            if (state->ignoreDeactivate) {
                state->ignoreDeactivate = false;
                return 0;
            }
            if (state->submenuOpen) {
                return 0;
            }
            state->done = true;
            state->canceled = true;
            state->closeAll = true;
        }
        return 0;

    default:
        break;
    }
    return DefWindowProcW(hwnd, message, wParam, lParam);
}

PopupResult runPopup(const std::vector<MenuEntry> &rows, const std::vector<MenuAction> &actions,
                     POINT anchor, const MenuTheme &theme, UINT dpi, HWND owner, bool isRoot)
{
    PopupResult result;
    PopupState state;
    state.rows = &rows;
    state.actions = &actions;
    state.theme = theme;
    state.dpi = static_cast<int>(dpi);
    state.isRoot = isRoot;

    // 布局：动作条 + 可滚动列表（54 项也能在屏幕内走完）
    state.actionBarHeight = actions.empty() ? 0 : dip(kActionBarHeightDip, state.dpi);
    const QFontMetrics metrics(rowFont(state.dpi));
    int textWidth = 0;
    for (const MenuEntry &row : rows) {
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
    for (const MenuEntry &row : rows) {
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
    const int listMax = std::max(dip(kRowHeightDip, state.dpi),
                                 availableHeight - state.actionBarHeight - dip(kListPaddingDip * 2, state.dpi));
    state.listHeight = std::min(state.contentHeight, listMax);
    state.maxScroll = std::max(0, state.contentHeight - state.listHeight);
    state.listTop = state.actionBarHeight + dip(kListPaddingDip, state.dpi);
    state.height = state.actionBarHeight + state.listHeight + dip(kListPaddingDip * 2, state.dpi);

    int x = anchor.x;
    int y = anchor.y;
    if (x + state.width > monitor.rcWork.right) {
        x = monitor.rcWork.right - state.width;
    }
    if (x < monitor.rcWork.left) {
        x = monitor.rcWork.left;
    }
    if (y + state.height > monitor.rcWork.bottom) {
        y = monitor.rcWork.bottom - state.height;
    }
    if (y < monitor.rcWork.top) {
        y = monitor.rcWork.top;
    }

    static const bool registered = []() {
        WNDCLASSEXW windowClass{};
        windowClass.cbSize = sizeof(windowClass);
        windowClass.style = CS_DROPSHADOW;
        windowClass.lpfnWndProc = &popupProc;
        windowClass.hInstance = GetModuleHandleW(nullptr);
        windowClass.lpszClassName = L"BosunMenuPopup";
        RegisterClassExW(&windowClass);
        return true;
    }();
    (void)registered;

    HWND hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, L"BosunMenuPopup", L"", WS_POPUP, x, y,
                                state.width, state.height, owner, nullptr, GetModuleHandleW(nullptr),
                                &state);
    if (hwnd == nullptr) {
        return result;
    }
    state.hwnd = hwnd;
    const int radius = dip(kCornerDip, state.dpi);
    HRGN region = CreateRoundRectRgn(0, 0, state.width + 1, state.height + 1, radius * 2, radius * 2);
    SetWindowRgn(hwnd, region, TRUE);
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, state.width, state.height, SWP_SHOWWINDOW);
    SetForegroundWindow(hwnd);
    SetFocus(hwnd);

    while (!state.done) {
        MSG message{};
        if (!GetMessageW(&message, nullptr, 0, 0)) {
            break;
        }
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }

    if (state.hwnd != nullptr) {
        DestroyWindow(state.hwnd);
        state.hwnd = nullptr;
    }
    result.command = state.command;
    result.canceled = state.canceled;
    result.closeAll = state.closeAll;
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
        // 先枚举（此时原生菜单还是 Shell 原始内容），再追加我们的自定义项当兜底菜单。
        const MenuModel model = buildModel(nativeMenu, folderBackground, includeTerminal);
        appendCustomNativeItems(nativeMenu);
        const POINT anchor{physical.x(), physical.y()};
        const PopupResult result =
            runPopup(model.rows, model.actions, anchor, theme, dpi, host, true);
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
    SetForegroundWindow(qtWindow);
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
