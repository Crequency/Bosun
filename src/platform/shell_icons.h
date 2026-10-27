#pragma once

#include <QHash>
#include <QImage>
#include <QMutex>
#include <QQuickImageProvider>
#include <QString>

namespace bosun::platform {

/// 链接类条目的类型判定结果。
///
/// .lnk 是普通文件（里面写着目标路径），symlink / junction 是重解析点（文件系统层面
/// 指过去）。三者在资源管理器里是"不能当本体处理"的三件事，图标上却都要让用户一眼
/// 看出差别，所以判定结果分开给，图标的角标再按类型挑字形。
enum class ShellLinkKind
{
    None,      ///< 普通文件/目录
    Shortcut,  ///< .lnk 快捷方式
    Symlink,   ///< 符号链接（IO_REPARSE_TAG_SYMLINK）
    Junction,  ///< 目录联接（IO_REPARSE_TAG_MOUNT_POINT）
};

/// 按路径判定链接类型。
///
/// 刻意不跟随链接：跟随之后剩下的只是一个普通目录/文件，判定就再也做不出来了。
/// QFileInfo 的 isShortcut()/isSymLink()/isJunction() 走的就是不跟随语义，所以宁可
/// 让它缓存一次 stat，也不要自己再拼一套 Win32 分支。唯一要小心的是 Qt 把 .lnk 也算
/// 成 symlink，因此 isShortcut() 必须先问（顺序在 .cpp 里解释）。
ShellLinkKind shellLinkKind(const QString &path);

/// 按路径取"这个文件本身的"图标，而不是按扩展名猜一个。
///
/// pixels 是期望边长：.exe/.dll/.ico/.msi 里通常嵌着 256 的多尺寸图标，而
/// SHGetFileInfo 最高只给 32px，所以主路径走 IShellItemImageFactory(SIIGBF_ICONONLY)，
/// 失败才退回 SHGetFileInfo 大图标（能出图就行，别留空白）。
///
/// withLinkBadge 为真且路径是链接时，在左下角叠加角标；返回空 QImage 表示取不到图标，
/// 调用方必须降级成文字/普通图标，绝不能画黑块。
QImage shellIconForPath(const QString &path, int pixels, bool withLinkBadge);

/// 把图标字体（FluentSystemIcons）加载进 Qt，供角标绘制使用。
///
/// 必须在主线程调用一次：QFontDatabase::addApplicationFont 会改动全局字体库，
/// 而取图标的请求发生在 Qt 的 QQuickPixmapReader 线程上。provider 的构造函数跑在
/// 主线程，由它先把字体准备好，读取线程只需要查表拿字形。
void prewarmIconFont();

} // namespace bosun::platform

/// 用 Windows Shell 的类型关联图标，按「目录 / 扩展名」缓存。
/// QML 通过 image://shell-icon/<key> 访问。
class ShellIconProvider : public QQuickImageProvider
{
public:
    ShellIconProvider();

    QImage requestImage(const QString &id, QSize *size, const QSize &requestedSize) override;

private:
    QImage cached(const QString &key, int pixels);

    QHash<QString, QImage> m_cache;
    QMutex m_mutex;
};
