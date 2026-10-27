#pragma once

#include <QObject>
#include <QQuickItem>
#include <QStringList>
#include <QtQml/qqmlregistration.h>

/// 文件/文件夹右键菜单。
///
/// 路线：Qt 侧自绘一份 **Win11 风格菜单**，内容来自系统 IContextMenu 的**全量枚举**
/// （含第三方扩展、分隔线、disabled/checked、图标、子菜单），顶部再画一排
/// 剪切 / 复制 / 删除 / 重命名 动作条——这才是用户看到的"新版菜单"的样子。
/// 系统那份原始菜单仍然保留为兜底：「显示更多选项」和 **Shift + 右键** 直接弹它。
///
/// 为什么不能直接弹 Explorer 自己的新菜单：Win11 新菜单是 explorer.exe 内部的 XAML 宿主，
/// 公开接口（IContextMenu / IExplorerCommand / IExplorerCommandProvider）要么只给经典 HMENU，
/// 要么只有 IID 没有可用的 CLSID；实测 QI 全部 E_NOINTERFACE（探针 task-11 结论），
/// 所以只能枚举 + 自绘。
///
/// 线程/生命周期：Q_INVOKABLE 在 GUI 线程调用，菜单由 QTimer 延后弹出（QML 在"右键按下"时调用，
/// 立刻弹会被随后的 ButtonUp 取消），弹出期间跑自己的消息循环，关闭后才继续派发 Qt 事件；
/// QML 调用方不要在这之前移除自身。
class ShellContextMenu : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit ShellContextMenu(QObject *parent = nullptr);

    /// paths 必须在同一目录下；screenX/screenY 是 **Qt 逻辑坐标**（QML 的 mapToGlobal 结果），
    /// 内部会按鼠标所在屏幕的 devicePixelRatio 换算成物理像素再弹菜单。
    Q_INVOKABLE bool show(QQuickItem *source, const QStringList &paths, int screenX, int screenY);

    /// 文件夹背景菜单（新建 / 粘贴 / 查看 / 显示设置）。返回 false 时调用方应回退到自己的菜单。
    Q_INVOKABLE bool showForFolder(QQuickItem *source, const QString &folderPath, int screenX, int screenY);
    Q_INVOKABLE void setClipboardText(const QString &text);

signals:
    /// action：copy-path / reveal（menu-closed 仍会发，用于让 QML 刷新）。
    void commandTriggered(const QString &action, const QStringList &paths);

    /// 菜单里的「重命名」：IContextMenu 里没有这个命令（Explorer 的重命名由 DefView 提供），
    /// 所以抛给 QML 走应用自己的重命名流程（FilePane → PaneHost → Main.beginRename）。
    void renameRequested();
};
