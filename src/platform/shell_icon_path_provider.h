#pragma once

#include <QHash>
#include <QImage>
#include <QList>
#include <QMutex>
#include <QQuickImageProvider>
#include <QString>

/// 按路径取"这个文件自己的"图标：QML 用
/// image://shell-icon-path/<percent-encoded 绝对路径>[?badge=1] 访问。
///
/// 与 shell-icon（按扩展名）分工：扩展名只说明"这一类文件长什么样"，而
/// .exe/.dll/.ico/.msi 自带图标资源、.lnk 要显示目标图标——只有按路径问 Shell
/// 才拿得到正确的图，猜扩展名只能猜到一个通用文档图标。
///
/// 查询参数 ?badge=1：路径是 .lnk / 符号链接 / junction 时，左下角叠加链接角标
/// （判定与绘制见 shell_icons.h）。默认不加：列表本来就知道哪些行是链接，
/// 让每一行都算一遍链接类型属于白付成本。
///
/// 缓存是内存 LRU，键含 mtime/size：图标资源被替换（重装、重新打包）后能换图，
/// 同一路径同一个尺寸只问一次 Shell。取不到图标时返回空 QImage，QML 的 Image 会
/// 进 Error 状态，调用方据此降级成文字/普通图标。
class ShellIconPathProvider : public QQuickImageProvider
{
public:
    /// defaultPixels：QML 没给 sourceSize 时的边长。256 是 Windows 图标资源的上限。
    explicit ShellIconPathProvider(int defaultPixels = 256);

    QImage requestImage(const QString &id, QSize *size, const QSize &requestedSize) override;

private:
    /// 解析 "<percent-encoded path>[?badge=1]" 形式的 id；返回缓存键。
    static QString parseId(const QString &id, QString *path, bool *badge);

    int m_defaultPixels;

    QMutex m_mutex;
    QHash<QString, QImage> m_cache;
    /// 访问顺序：命中后挪到队尾，淘汰从队头开始。
    QList<QString> m_order;
};
