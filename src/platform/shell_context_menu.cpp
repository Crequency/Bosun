#include "platform/shell_context_menu.h"

#include <QClipboard>
#include <QDebug>
#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QPoint>
#include <QQuickWindow>
#include <QScreen>
#include <QTimer>

#include <functional>
#include <memory>

#include <windows.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <shellapi.h>

#include <algorithm>
#include <cstring>
#include <cwctype>
#include <string>
#include <vector>

namespace {

#ifndef TPM_SCREENCOORD
constexpr UINT TPM_SCREENCOORD = 0x0100;
#endif

/// Shell 菜单命令 id 的范围（QueryContextMenu 的参数）。
constexpr UINT kShellIdFirst = 1;
constexpr UINT kShellIdLast = 0x6FFF;

/// 自定义命令 id：避开 Shell 的区间。自绘菜单与原生菜单共用这些 id。
constexpr UINT kCustomIdBase = 0x7000;
constexpr UINT kCustomOpen = kCustomIdBase + 1;
constexpr UINT kCustomTerminal = kCustomIdBase + 2;
constexpr UINT kCustomCopyPath = kCustomIdBase + 3;
constexpr UINT kCustomReveal = kCustomIdBase + 4;
constexpr UINT kCustomShowMore = kCustomIdBase + 5;

constexpr int kMenuWidthDip = 260;
constexpr int kItemHeightDip = 34;
constexpr int kSeparatorHeightDip = 9;
constexpr int kTextLeftDip = 14;
constexpr int kTextRightDip = 12;
constexpr int kCornerRadiusDip = 6;
constexpr int kItemInsetDip = 3;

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
    // 直接读物理键盘状态：QML 的调用签名不用改，Shift+右键 自然回落到系统原始菜单。
    return (GetKeyState(VK_SHIFT) & 0x8000) != 0;
}

/// QML 的 mapToGlobal 给的是 Qt 逻辑坐标；TrackPopupMenu 要物理像素。
/// Qt 的全局逻辑坐标 = 物理坐标 / 所在屏 DPR（多屏含负原点），所以乘回该屏 DPR 即可。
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
    COLORREF background = RGB(32, 32, 32);
    COLORREF text = RGB(255, 255, 255);
    COLORREF textDisabled = RGB(138, 138, 138);
    COLORREF hover = RGB(51, 51, 51);
    COLORREF separator = RGB(61, 61, 61);
};

MenuTheme currentMenuTheme()
{
    MenuTheme theme;
    theme.dark = systemAppsDarkMode();
    if (theme.dark) {
        theme.background = RGB(32, 32, 32);
        theme.text = RGB(255, 255, 255);
        theme.textDisabled = RGB(138, 138, 138);
        theme.hover = RGB(51, 51, 51);
        theme.separator = RGB(61, 61, 61);
    } else {
        theme.background = RGB(249, 249, 249);
        theme.text = RGB(26, 26, 26);
        theme.textDisabled = RGB(150, 150, 150);
        theme.hover = RGB(233, 233, 233);
        theme.separator = RGB(229, 229, 229);
    }
    return theme;
}

using SetWindowThemeFn = HRESULT(WINAPI *)(HWND, LPCWSTR, LPCWSTR);
using SetPreferredAppModeFn = int(WINAPI *)(int);
using FlushMenuThemesFn = void(WINAPI *)();
using AllowDarkModeForWindowFn = BOOL(WINAPI *)(HWND, BOOL);

/// GetProcAddress 返回 FARPROC，直接强转函数指针会被 -Wcast-function-type 判为不兼容；
/// FARPROC 与函数指针同宽，按位拷贝即可（与 mica_effect.cpp 的做法一致）。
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

/// 进程级的深色菜单开关（uxtheme 未文档化的 SetPreferredAppMode / FlushMenuThemes，
/// 序号 135 / 136）。必须在创建任何窗口之前设一次，Qt 的窗口在 main 里就建好了，
/// 所以下面的静态初始化会抢在 main 之前调用；菜单弹出时再按当前系统主题刷新一次。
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

/// 把承载菜单的窗口切成深色：只设 SetPreferredAppMode 不够，窗口本身也要被标记为
/// 允许深色（133）并挂上 DarkMode_Explorer，菜单类才会用深色绘制。
void applyMenuTheme(HWND host, bool dark)
{
    applyPreferredAppMode(dark);
    HMODULE uxtheme = LoadLibraryW(L"uxtheme.dll");
    if (uxtheme == nullptr) {
        return;
    }
    if (auto allowDarkMode = resolveOrdinal<AllowDarkModeForWindowFn>(uxtheme, 133)) {
        allowDarkMode(host, dark ? TRUE : FALSE);
    }
    if (auto setWindowTheme = resolveFunction<SetWindowThemeFn>(uxtheme, "SetWindowTheme")) {
        setWindowTheme(host, dark ? L"DarkMode_Explorer" : L"", L"");
    }
}

/// 静态初始化：抢在 main（以及 Qt 创建任何窗口）之前把深色菜单模式设好。
/// 实测在菜单即将弹出时才调用，Shift 的原生菜单仍然是浅色的。
const bool g_earlyDarkMenuMode = []() {
    applyPreferredAppMode(systemAppsDarkMode());
    return true;
}();

// ---------------- 菜单窗口（系统画外框）的深色处理 ----------------

/// 菜单窗口类名固定为 "#32768"：TrackPopupMenu 内部创建，我们拿不到句柄，
/// 只能挂 WH_CBT 钩子在创建时把它也切成深色（外框、圆角），否则深色菜单外面会有一圈白边。
constexpr wchar_t kMenuWindowClass[] = L"#32768";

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

void styleMenuWindow(HWND menu, bool dark)
{
    if (dark) {
        const COLORREF border = RGB(61, 61, 61);
        setDwmAttribute(menu, 34 /* DWMWA_BORDER_COLOR */, &border, sizeof(border)); // COLORREF
        const int corner = 2; // DWMWCP_ROUND
        setDwmAttribute(menu, 33 /* DWMWA_WINDOW_CORNER_PREFERENCE */, &corner, sizeof(corner));
        BOOL immersive = TRUE;
        setDwmAttribute(menu, 20 /* DWMWA_USE_IMMERSIVE_DARK_MODE */, &immersive,
                        sizeof(immersive));
    } else {
        const DWORD colorDefault = 0xFFFFFFFF;
        setDwmAttribute(menu, 34, &colorDefault, sizeof(colorDefault));
    }
}

bool g_menuHookDark = true;
HHOOK g_menuHook = nullptr;

LRESULT CALLBACK menuCbtProc(int code, WPARAM wParam, LPARAM lParam)
{
    Q_UNUSED(lParam);
    // 不要在这里解引用 CBT_CREATEWND 结构（A/W 版本不保证一致，读过界会直接崩在
    // STATUS_FATAL_USER_CALLBACK_EXCEPTION）；窗口对象此时已经存在，直接查类名更安全。
    if (code == HCBT_CREATEWND) {
        wchar_t className[64]{};
        const HWND window = reinterpret_cast<HWND>(wParam);
        if (GetClassNameW(window, className, static_cast<int>(std::size(className))) > 0
            && lstrcmpiW(className, kMenuWindowClass) == 0) {
            styleMenuWindow(window, g_menuHookDark);
        }
    }
    return CallNextHookEx(g_menuHook, code, wParam, lParam);
}

class MenuHookScope
{
public:
    explicit MenuHookScope(bool dark)
    {
        g_menuHookDark = dark;
        g_menuHook = SetWindowsHookExW(WH_CBT, &menuCbtProc, nullptr, GetCurrentThreadId());
    }

    ~MenuHookScope()
    {
        if (g_menuHook != nullptr) {
            UnhookWindowsHookEx(g_menuHook);
            g_menuHook = nullptr;
        }
    }

    MenuHookScope(const MenuHookScope &) = delete;
    MenuHookScope &operator=(const MenuHookScope &) = delete;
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

// ---------------- owner-draw 菜单 ----------------

struct MenuEntry
{
    std::wstring text;
    UINT command = 0; // Shell 命令 id 或自定义 id
    bool enabled = true;
    bool separator = false;
};

struct MenuPaintState
{
    MenuTheme theme;
    UINT dpi = 96;
    HFONT font = nullptr;
};

MenuPaintState g_paint;

std::wstring lowerCase(std::wstring text)
{
    std::transform(text.begin(), text.end(), text.begin(),
                   [](wchar_t ch) { return static_cast<wchar_t>(std::towlower(ch)); });
    return text;
}

/// Shell 菜单文本带 "&" 快捷键标记和 "\t快捷键"；自绘菜单按 Win11 的样式只显示纯文字。
std::wstring stripAccelerators(std::wstring text)
{
    text.erase(std::remove(text.begin(), text.end(), L'&'), text.end());
    const std::wstring::size_type tab = text.find(L'\t');
    if (tab != std::wstring::npos) {
        text.erase(tab);
    }
    return text;
}

void drawMenuEntry(const DRAWITEMSTRUCT *item, const MenuEntry *entry)
{
    const HDC dc = item->hDC;
    const RECT rect = item->rcItem;
    const int dpi = static_cast<int>(g_paint.dpi);

    HBRUSH background = CreateSolidBrush(g_paint.theme.background);
    FillRect(dc, &rect, background);
    DeleteObject(background);

    if (entry != nullptr && entry->separator) {
        // 分隔线也自绘：系统画的浅色分隔线在深色菜单里会变成一条条白线。
        const int margin = MulDiv(kTextLeftDip, dpi, 96);
        RECT line = rect;
        line.left += margin;
        line.right -= margin;
        line.top = (rect.top + rect.bottom) / 2;
        line.bottom = line.top + 1;
        HBRUSH pen = CreateSolidBrush(g_paint.theme.separator);
        FillRect(dc, &line, pen);
        DeleteObject(pen);
        return;
    }

    const bool selected = (item->itemState & ODS_SELECTED) != 0;
    const bool disabled =
        (item->itemState & ODS_DISABLED) != 0 || (entry != nullptr && !entry->enabled);

    if (selected && !disabled) {
        const int inset = MulDiv(kItemInsetDip, dpi, 96);
        const int radius = MulDiv(kCornerRadiusDip, dpi, 96);
        HRGN region = CreateRoundRectRgn(rect.left + inset, rect.top + 1, rect.right - inset,
                                         rect.bottom, radius, radius);
        HBRUSH hover = CreateSolidBrush(g_paint.theme.hover);
        FillRgn(dc, region, hover);
        DeleteObject(hover);
        DeleteObject(region);
    }

    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, disabled ? g_paint.theme.textDisabled : g_paint.theme.text);
    HFONT previous = static_cast<HFONT>(SelectObject(dc, g_paint.font));
    RECT textRect = rect;
    textRect.left += MulDiv(kTextLeftDip, dpi, 96);
    textRect.right -= MulDiv(kTextRightDip, dpi, 96);
    DrawTextW(dc, entry != nullptr ? entry->text.c_str() : L"", -1, &textRect,
              DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
    SelectObject(dc, previous);
}

LRESULT CALLBACK menuHostProc(HWND hwnd, UINT message, WPARAM wParam, LPARAM lParam)
{
    switch (message) {
    case WM_MEASUREITEM: {
        auto *measure = reinterpret_cast<MEASUREITEMSTRUCT *>(lParam);
        const auto *entry = reinterpret_cast<const MenuEntry *>(measure->itemData);
        const int dpi = static_cast<int>(g_paint.dpi);
        measure->itemWidth = MulDiv(kMenuWidthDip, dpi, 96);
        measure->itemHeight =
            MulDiv(entry != nullptr && entry->separator ? kSeparatorHeightDip : kItemHeightDip,
                   dpi, 96);
        return TRUE;
    }
    case WM_DRAWITEM: {
        auto *draw = reinterpret_cast<DRAWITEMSTRUCT *>(lParam);
        drawMenuEntry(draw, reinterpret_cast<const MenuEntry *>(draw->itemData));
        return TRUE;
    }
    default:
        break;
    }
    return DefWindowProcW(hwnd, message, wParam, lParam);
}

/// 隐藏的菜单宿主窗口：它当 TrackPopupMenu 的 owner，owner-draw 的 measure/draw 才送到这里。
HWND menuHostWindow()
{
    static const HWND host = []() -> HWND {
        WNDCLASSEXW windowClass{};
        windowClass.cbSize = sizeof(windowClass);
        windowClass.lpfnWndProc = &menuHostProc;
        windowClass.hInstance = GetModuleHandleW(nullptr);
        windowClass.lpszClassName = L"BosunShellMenuHost";
        RegisterClassExW(&windowClass);
        HWND window = CreateWindowExW(0, windowClass.lpszClassName, L"", WS_POPUP, 0, 0, 0, 0,
                                      nullptr, nullptr, windowClass.hInstance, nullptr);
        if (window != nullptr) {
            // 宿主一创建就把深色菜单主题立起来，TrackPopupMenu 之后创建的菜单窗口才会跟。
            applyMenuTheme(window, systemAppsDarkMode());
        }
        return window;
    }();
    return host;
}

HFONT createMenuFont(UINT dpi)
{
    LOGFONTW font{};
    font.lfHeight = -MulDiv(9, static_cast<int>(dpi), 72);
    font.lfWeight = FW_NORMAL;
    font.lfCharSet = DEFAULT_CHARSET;
    font.lfQuality = CLEARTYPE_QUALITY;
    lstrcpynW(font.lfFaceName, L"Segoe UI", LF_FACESIZE);
    return CreateFontIndirectW(&font);
}

// ---------------- 系统菜单索引 ----------------

struct SystemMenuItem
{
    UINT id = 0;
    std::wstring label;
    std::wstring verb; // GCS_VERBW 返回的规范动词（小写）
    bool enabled = true;
};

std::wstring commandVerb(IContextMenu *menu, UINT commandId)
{
    wchar_t buffer[256]{};
    if (SUCCEEDED(menu->GetCommandString(commandId - kShellIdFirst, GCS_VERBW, nullptr,
                                         reinterpret_cast<LPSTR>(buffer),
                                         static_cast<UINT>(std::size(buffer))))) {
        return lowerCase(std::wstring(buffer));
    }
    return std::wstring();
}

std::vector<SystemMenuItem> indexSystemMenu(IContextMenu *menu, HMENU hmenu)
{
    std::vector<SystemMenuItem> items;
    const int count = GetMenuItemCount(hmenu);
    for (int index = 0; index < count; ++index) {
        MENUITEMINFOW info{};
        info.cbSize = sizeof(info);
        info.fMask = MIIM_ID | MIIM_STRING | MIIM_FTYPE | MIIM_STATE | MIIM_SUBMENU;
        wchar_t label[512]{};
        info.dwTypeData = label;
        info.cch = static_cast<UINT>(std::size(label));
        if (!GetMenuItemInfoW(hmenu, static_cast<UINT>(index), TRUE, &info)) {
            continue;
        }
        if ((info.fType & MFT_SEPARATOR) != 0 || (info.fType & MFT_OWNERDRAW) != 0) {
            continue;
        }
        // 子菜单（发送到 / 打开方式…）与默认项（id 0）不在这里枚举：
        // 前者整体留在「显示更多选项」，后者用 verb 直接调用。
        if (info.hSubMenu != nullptr || info.wID == 0) {
            continue;
        }
        SystemMenuItem item;
        item.id = info.wID;
        item.label = stripAccelerators(label);
        item.enabled = (info.fState & MFS_DISABLED) == 0;
        if (item.label.empty()) {
            continue;
        }
        item.verb = commandVerb(menu, item.id);
        items.push_back(std::move(item));
    }
    return items;
}

// ---------------- 自绘菜单内容 ----------------

void pushEntry(std::vector<MenuEntry> &entries, std::wstring text, UINT command, bool enabled)
{
    MenuEntry entry;
    entry.text = std::move(text);
    entry.command = command;
    entry.enabled = enabled;
    entries.push_back(std::move(entry));
}

void pushSeparator(std::vector<MenuEntry> &entries)
{
    if (entries.empty() || entries.back().separator) {
        return;
    }
    MenuEntry entry;
    entry.separator = true;
    entries.push_back(entry);
}

/// 去掉连续/首尾分隔线：某些命令在系统菜单里不存在时会留下空 section。
void normalizeSeparators(std::vector<MenuEntry> &entries)
{
    std::vector<MenuEntry> cleaned;
    cleaned.reserve(entries.size());
    for (MenuEntry &entry : entries) {
        if (entry.separator) {
            if (cleaned.empty() || cleaned.back().separator) {
                continue;
            }
            cleaned.push_back(entry);
            continue;
        }
        cleaned.push_back(std::move(entry));
    }
    while (!cleaned.empty() && cleaned.back().separator) {
        cleaned.pop_back();
    }
    entries = std::move(cleaned);
}

std::vector<MenuEntry> buildModernEntries(const std::vector<SystemMenuItem> &items,
                                          bool folderBackground, bool includeTerminal)
{
    std::vector<MenuEntry> entries;

    auto addVerb = [&entries, &items](const wchar_t *verb, const wchar_t *label) {
        for (const SystemMenuItem &item : items) {
            if (item.verb == verb) {
                pushEntry(entries, label, item.id, item.enabled);
                return true;
            }
        }
        return false;
    };

    if (folderBackground) {
        addVerb(L"paste", L"粘贴");
        pushSeparator(entries);
    } else {
        // 「打开」不在 IShellFolder 的菜单里（默认项 id 为 0），用 verb 直接调 Shell。
        pushEntry(entries, L"打开", kCustomOpen, true);
        addVerb(L"openas", L"打开方式");
        pushSeparator(entries);
        addVerb(L"copy", L"复制");
        addVerb(L"cut", L"剪切");
        pushSeparator(entries);
        addVerb(L"paste", L"粘贴");
        pushSeparator(entries);
        // 重命名由资源管理器视图（DefView）提供，IShellFolder 的菜单里没有这个 verb；
        // 为了不给用户一个点了没反应的条目，这里不放「重命名」，需要时走「显示更多选项」
        // （旧菜单同样没有它，行为与之前一致）。
        addVerb(L"delete", L"删除");
        pushSeparator(entries);
    }

    if (includeTerminal) {
        pushEntry(entries, L"在终端中打开", kCustomTerminal, true);
        pushSeparator(entries);
    }

    addVerb(L"properties", L"属性");
    pushSeparator(entries);
    pushEntry(entries, L"复制路径", kCustomCopyPath, true);
    pushEntry(entries, L"在资源管理器中显示", kCustomReveal, true);
    pushSeparator(entries);
    pushEntry(entries, L"显示更多选项", kCustomShowMore, true);

    normalizeSeparators(entries);
    return entries;
}

HMENU buildOwnerDrawMenu(const std::vector<MenuEntry> &entries, HBRUSH *backgroundBrush)
{
    HMENU menu = CreatePopupMenu();
    if (menu == nullptr) {
        return nullptr;
    }
    // 菜单边距/圆角那片区域由系统绘制，但底色必须跟着主题，否则深色菜单外面会有一圈浅边。
    *backgroundBrush = CreateSolidBrush(g_paint.theme.background);
    MENUINFO info{};
    info.cbSize = sizeof(info);
    info.fMask = MIM_BACKGROUND;
    info.hbrBack = *backgroundBrush;
    SetMenuInfo(menu, &info);

    for (size_t index = 0; index < entries.size(); ++index) {
        const MenuEntry &entry = entries[index];
        // 连分隔线也用 owner-draw：系统的分隔线是浅色的，在深色菜单里会变成白线。
        const UINT flags =
            MF_OWNERDRAW | ((entry.enabled || entry.separator) ? MF_ENABLED : MF_GRAYED);
        AppendMenuW(menu, flags, static_cast<UINT_PTR>(index + 1),
                    reinterpret_cast<LPCWSTR>(&entry));
    }
    return menu;
}

UINT trackPopup(HWND host, HMENU menu, const QPoint &physical)
{
    const UINT flags = TPM_RETURNCMD | TPM_LEFTBUTTON | TPM_RIGHTBUTTON | TPM_SCREENCOORD;
    SetForegroundWindow(host);
    const UINT command = static_cast<UINT>(
        TrackPopupMenu(menu, flags, physical.x(), physical.y(), 0, host, nullptr));
    // 文档推荐的清理：菜单关闭后给 owner 补一条空消息，避免菜单残留进消息循环。
    PostMessageW(host, WM_NULL, 0, 0);
    return command;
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
    // 优先 Windows Terminal；没装就退回 PowerShell，保证「在终端中打开」永远可用。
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
    CopyPath,
    Reveal
};

struct MenuOutcome
{
    OutcomeKind kind = OutcomeKind::None;
    UINT command = 0;
};

MenuOutcome runMenu(IContextMenu *menu, HWND qtWindow, const QPoint &physical,
                    bool folderBackground, bool includeTerminal, bool forceNative)
{
    MenuOutcome outcome;

    // 先让 Shell 填一份原始菜单：既用来枚举命令，也作为「显示更多选项」的落点。
    HMENU nativeMenu = buildNativeMenu(menu);
    if (nativeMenu == nullptr) {
        return outcome;
    }
    const std::vector<SystemMenuItem> items = indexSystemMenu(menu, nativeMenu);
    appendCustomNativeItems(nativeMenu);

    HWND host = menuHostWindow();
    if (host == nullptr) {
        DestroyMenu(nativeMenu);
        return outcome;
    }

    g_paint.theme = currentMenuTheme();
    g_paint.dpi = windowDpi(qtWindow);
    g_paint.font = createMenuFont(g_paint.dpi);
    applyMenuTheme(host, g_paint.theme.dark);
    // 系统外框/圆角只能在菜单窗口创建时改（CBT 钩子），覆盖到后面的「显示更多选项」。
    MenuHookScope hookScope(g_paint.theme.dark);

    UINT command = 0;
    HMENU modernMenu = nullptr;
    HBRUSH modernBackground = nullptr;
    std::vector<MenuEntry> entries;

    if (forceNative || shiftPressed()) {
        command = trackPopup(host, nativeMenu, physical);
    } else {
        entries = buildModernEntries(items, folderBackground, includeTerminal);
        modernMenu = buildOwnerDrawMenu(entries, &modernBackground);
        if (modernMenu != nullptr) {
            const UINT chosen = trackPopup(host, modernMenu, physical);
            if (chosen >= 1 && chosen <= entries.size()) {
                command = entries[chosen - 1].command;
            }
        }
        if (command == kCustomShowMore) {
            command = trackPopup(host, nativeMenu, physical);
        }
    }

    if (command == kCustomOpen) {
        outcome.kind = OutcomeKind::Open;
    } else if (command == kCustomTerminal) {
        outcome.kind = OutcomeKind::Terminal;
    } else if (command == kCustomCopyPath) {
        outcome.kind = OutcomeKind::CopyPath;
    } else if (command == kCustomReveal) {
        outcome.kind = OutcomeKind::Reveal;
    } else if (command >= kShellIdFirst && command <= kShellIdLast) {
        outcome.kind = OutcomeKind::Shell;
        outcome.command = command;
    }

    if (modernMenu != nullptr) {
        DestroyMenu(modernMenu);
    }
    if (modernBackground != nullptr) {
        DeleteObject(modernBackground);
    }
    DestroyMenu(nativeMenu);
    if (g_paint.font != nullptr) {
        DeleteObject(g_paint.font);
        g_paint.font = nullptr;
    }
    SetForegroundWindow(qtWindow);
    return outcome;
}

/// 一次右键菜单请求的上下文。QML 在“右键按下”时就调进来，此时物理按键还没松开，
/// 立刻弹原生菜单会被随后的 ButtonUp 取消（菜单一闪就没），所以要延后一点点再弹；
/// 菜单对象必须活到那时，所以打包进一个 shared_ptr。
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
                    const std::function<void(const QString &, const QStringList &)> &notify)
{
    switch (outcome.kind) {
    case OutcomeKind::Open:
        invokeShellVerb(menu, hwnd, "open");
        break;
    case OutcomeKind::Terminal:
        openTerminal(terminalDirectory);
        break;
    case OutcomeKind::CopyPath:
        notify(QStringLiteral("copy-path"), paths);
        break;
    case OutcomeKind::Reveal:
        notify(QStringLiteral("reveal"), paths);
        break;
    case OutcomeKind::Shell:
        invokeShellCommand(menu, hwnd, outcome.command);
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

    // QML 在「右键按下」时就调用这里，此时物理按键还没松开：立刻弹原生菜单会被紧接着的
    // ButtonUp 取消（菜单一闪就消失）。同步返回 true 阻止 QML 回退到它自己的菜单，
    // 真正的弹出推迟到按键松开之后（80ms 足够覆盖正常点击）。
    QTimer::singleShot(80, this, [this, request]() {
        const MenuOutcome outcome =
            runMenu(request->menu, request->hwnd, request->physical, request->folderBackground,
                    request->includeTerminal, false);
        executeOutcome(request->menu, request->hwnd, outcome, request->paths,
                       request->terminalDirectory,
                       [this](const QString &action, const QStringList &triggered) {
                           emit commandTriggered(action, triggered);
                       });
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

    // 同 show()：等这次右键松开之后再弹，否则会被 ButtonUp 立刻取消。
    QTimer::singleShot(80, this, [this, request]() {
        const MenuOutcome outcome =
            runMenu(request->menu, request->hwnd, request->physical, request->folderBackground,
                    request->includeTerminal, false);
        executeOutcome(request->menu, request->hwnd, outcome, request->paths,
                       request->terminalDirectory,
                       [this](const QString &action, const QStringList &triggered) {
                           emit commandTriggered(action, triggered);
                       });
    });
    return true;
}
