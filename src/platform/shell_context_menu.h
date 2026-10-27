#pragma once

#include <QObject>
#include <QQuickItem>
#include <QStringList>
#include <QtQml/qqmlregistration.h>

/// 文件/文件夹右键菜单。
///
/// 路线：默认在 Qt 侧自绘一份 **Win11 风格菜单**（Win32 owner-draw 弹出菜单，深色/浅色跟随系统），
/// 只收常用命令（打开、打开方式、复制、剪切、粘贴、重命名、删除、属性、在终端中打开）；
/// 其余命令与第三方 Shell 扩展统一走「显示更多选项」——那里直接把系统 IContextMenu 的原始菜单
/// 弹出来，行为和系统一致。**Shift + 右键**也直接弹系统原始菜单，方便习惯旧菜单的用户。
///
/// 为什么不直接上 IExplorerCommandProvider：Win11 的"新版菜单"是 Shell 自己合成的 UI，
/// 没有公开接口能让第三方把 IExplorerCommand 列表渲染成交互菜单；自己解析命令集再自绘，
/// 等于重写 Shell 的菜单宿主，收益/风险都不划算，所以按任务允许的折中路线实现。
///
/// 线程/生命周期：Q_INVOKABLE 在 GUI 线程同步弹出菜单（TrackPopupMenu 阻塞），
/// 菜单关闭后才返回；QML 里的调用方不要在这之前移除自身。
class ShellContextMenu : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit ShellContextMenu(QObject *parent = nullptr);

    /// paths 必须在同一目录下；screenX/screenY 是 **Qt 逻辑坐标**（QML 的 mapToGlobal 结果），
    /// 内部会按鼠标所在屏幕的 devicePixelRatio 换算成物理像素再弹菜单。
    Q_INVOKABLE bool show(QQuickItem *source, const QStringList &paths, int screenX, int screenY);

    /// 文件夹背景菜单（新建 / 粘贴 / 查看 / 显示设置）。返回 false 时调用方应回退到自绘菜单。
    Q_INVOKABLE bool showForFolder(QQuickItem *source, const QString &folderPath, int screenX, int screenY);
    Q_INVOKABLE void setClipboardText(const QString &text);

signals:
    /// action 目前有 copy-path / reveal，其余交给 Shell 自己执行。
    void commandTriggered(const QString &action, const QStringList &paths);
};
