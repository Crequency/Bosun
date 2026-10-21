#include "platform/shell_context_menu.h"

#include <QClipboard>
#include <QDir>
#include <QFileInfo>
#include <QGuiApplication>
#include <QQuickWindow>

#include <windows.h>
#include <shlobj.h>
#include <shobjidl.h>
#include <shellapi.h>

#include <vector>

namespace {

#ifndef TPM_SCREENCOORD
constexpr UINT TPM_SCREENCOORD = 0x0100;
#endif

constexpr UINT kCustomIdBase = 0x7000;
constexpr UINT kCustomCopyPath = kCustomIdBase + 1;
constexpr UINT kCustomReveal = kCustomIdBase + 2;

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

/// 让 Shell 填菜单 + 弹原生菜单 + 执行选中的命令。自定义条目通过回调交给调用方。
UINT trackShellMenu(IContextMenu *contextMenu, HWND hwnd, int screenX, int screenY)
{
    HMENU menu = CreatePopupMenu();
    if (!menu) {
        return 0;
    }

    contextMenu->QueryContextMenu(menu, 0, 1, 0x6FFF, CMF_NORMAL | CMF_EXPLORE);

    AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(menu, MF_STRING, kCustomCopyPath, L"复制路径");
    AppendMenuW(menu, MF_STRING, kCustomReveal, L"在资源管理器中显示");

    const UINT flags = TPM_RETURNCMD | TPM_LEFTBUTTON | TPM_RIGHTBUTTON | TPM_SCREENCOORD;
    const int command = TrackPopupMenu(menu, flags, screenX, screenY, 0, hwnd, nullptr);
    DestroyMenu(menu);
    return static_cast<UINT>(command);
}

void invokeShellCommand(IContextMenu *contextMenu, HWND hwnd, UINT command)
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
    contextMenu->InvokeCommand(reinterpret_cast<LPCMINVOKECOMMANDINFO>(&info));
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
    hr = parentFolder->GetUIObjectOf(hwnd,
                                     static_cast<UINT>(children.size()),
                                     children.data(),
                                     IID_IContextMenu,
                                     nullptr,
                                     reinterpret_cast<void **>(&contextMenu));
    parentFolder->Release();
    if (FAILED(hr) || !contextMenu) {
        qWarning().noquote() << "[menu] GetUIObjectOf failed, hr=" << Qt::hex << hr;
        return false;
    }

    const UINT command = trackShellMenu(contextMenu, hwnd, screenX, screenY);

    bool handled = false;
    if (command == kCustomCopyPath) {
        emit commandTriggered(QStringLiteral("copy-path"), paths);
        handled = true;
    } else if (command == kCustomReveal) {
        emit commandTriggered(QStringLiteral("reveal"), paths);
        handled = true;
    } else if (command > 0) {
        invokeShellCommand(contextMenu, hwnd, command);
        handled = true;
    }

    contextMenu->Release();
    emit commandTriggered(QStringLiteral("menu-closed"), paths);
    return handled;
}

bool ShellContextMenu::showForFolder(QQuickItem *source, const QString &folderPath, int screenX, int screenY)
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
        hr = folder->CreateViewObject(hwnd, IID_IContextMenu, reinterpret_cast<void **>(&contextMenu));
        folder->Release();
    }
    if (FAILED(hr) || !contextMenu) {
        qWarning().noquote() << "[menu] folder background menu unavailable, hr=" << Qt::hex << hr;
        return false;
    }

    const UINT command = trackShellMenu(contextMenu, hwnd, screenX, screenY);

    bool handled = false;
    if (command == kCustomCopyPath) {
        emit commandTriggered(QStringLiteral("copy-path"), {folderPath});
        handled = true;
    } else if (command == kCustomReveal) {
        emit commandTriggered(QStringLiteral("reveal"), {folderPath});
        handled = true;
    } else if (command > 0) {
        invokeShellCommand(contextMenu, hwnd, command);
        handled = true;
    }

    contextMenu->Release();
    emit commandTriggered(QStringLiteral("menu-closed"), {folderPath});
    return handled;
}
