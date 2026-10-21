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
    QQuickWindow *window = source ? source->window() : nullptr;
    qInfo().noquote() << "[menu] called, window=" << static_cast<const void *>(window)
                      << "paths=" << paths.size();

    if (!window) {
        qWarning().noquote() << "[menu] abort: no window";
        return false;
    }
    if (paths.isEmpty()) {
        qWarning().noquote() << "[menu] abort: empty paths";
        return false;
    }

    HWND hwnd = reinterpret_cast<HWND>(window->winId());
    if (!hwnd) {
        qWarning().noquote() << "[menu] abort: no hwnd";
        return false;
    }

    // 1. 把每个路径转成绝对 PIDL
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

    qInfo().noquote() << "[menu] paths:" << paths.size() << "hwnd:" << hwnd;

    // 2. 绑定父目录的 IShellFolder，并取相对子项 PIDL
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
    qInfo().noquote() << "[menu] context menu acquired";

    // 3. 让 Shell 往菜单里填条目（第三方扩展也在这里出现）
    HMENU menu = CreatePopupMenu();
    if (!menu) {
        contextMenu->Release();
        return false;
    }

    contextMenu->QueryContextMenu(menu, 0, 1, 0x6FFF, CMF_NORMAL | CMF_EXPLORE);

    // 4. 追加自己的条目
    AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(menu, MF_STRING, kCustomCopyPath, L"复制路径");
    AppendMenuW(menu, MF_STRING, kCustomReveal, L"在资源管理器中显示");

    // 5. 弹出原生菜单
    const UINT flags = TPM_RETURNCMD | TPM_LEFTBUTTON | TPM_RIGHTBUTTON | TPM_SCREENCOORD;
    qInfo().noquote() << "[menu] popping up at" << screenX << screenY;
    const int command = TrackPopupMenu(menu, flags, screenX, screenY, 0, hwnd, nullptr);
    qInfo().noquote() << "[menu] command:" << command;

    bool handled = false;
    if (command == static_cast<int>(kCustomCopyPath)) {
        emit commandTriggered(QStringLiteral("copy-path"), paths);
        handled = true;
    } else if (command == static_cast<int>(kCustomReveal)) {
        emit commandTriggered(QStringLiteral("reveal"), paths);
        handled = true;
    } else if (command > 0 && command < static_cast<int>(kCustomIdBase)) {
        // Shell 自己的命令：交给它执行（打开、复制、删除、属性、7-Zip 等）
        CMINVOKECOMMANDINFOEX info{};
        info.cbSize = sizeof(info);
        info.fMask = CMIC_MASK_UNICODE;
        info.hwnd = hwnd;
        info.lpVerb = MAKEINTRESOURCEA(static_cast<WORD>(command - 1));
        info.lpVerbW = MAKEINTRESOURCEW(static_cast<WORD>(command - 1));
        info.nShow = SW_SHOWNORMAL;
        contextMenu->InvokeCommand(reinterpret_cast<LPCMINVOKECOMMANDINFO>(&info));
        handled = true;
    }

    DestroyMenu(menu);
    contextMenu->Release();

    // 菜单关闭后，文件可能已被 Shell 改动，通知调用方刷新
    emit commandTriggered(QStringLiteral("menu-closed"), paths);
    return handled;
}
