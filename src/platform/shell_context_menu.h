#pragma once

#include <QObject>
#include <QQuickItem>
#include <QStringList>
#include <QtQml/qqmlregistration.h>

/// 调用 Windows Shell 的原生上下文菜单（IContextMenu）。
/// 这样 7-Zip / Git / 杀毒软件等第三方 Shell 扩展项会出现在菜单里。
class ShellContextMenu : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit ShellContextMenu(QObject *parent = nullptr);

    /// paths 必须在同一目录下；screenX/screenY 是屏幕坐标。
    Q_INVOKABLE bool show(QQuickItem *source, const QStringList &paths, int screenX, int screenY);

    /// 文件夹背景菜单（新建 / 粘贴 / 查看 / 显示设置）。返回 false 时调用方应回退到自绘菜单。
    Q_INVOKABLE bool showForFolder(QQuickItem *source, const QString &folderPath, int screenX, int screenY);
    Q_INVOKABLE void setClipboardText(const QString &text);

signals:
    /// action 目前有 copy-path / reveal，其余交给 Shell 自己执行。
    void commandTriggered(const QString &action, const QStringList &paths);
};
