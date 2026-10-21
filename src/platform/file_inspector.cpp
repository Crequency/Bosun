#include "platform/file_inspector.h"

#include <QDesktopServices>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QImageReader>
#include <QMimeDatabase>
#include <QProcess>
#include <QUrl>

namespace {

QStringList textExtensions()
{
    static const QStringList list = {
        QStringLiteral("txt"), QStringLiteral("md"), QStringLiteral("json"), QStringLiteral("xml"),
        QStringLiteral("yml"), QStringLiteral("yaml"), QStringLiteral("toml"), QStringLiteral("ini"),
        QStringLiteral("log"), QStringLiteral("csv"), QStringLiteral("cpp"), QStringLiteral("h"),
        QStringLiteral("hpp"), QStringLiteral("c"), QStringLiteral("cc"), QStringLiteral("cs"),
        QStringLiteral("qml"), QStringLiteral("py"), QStringLiteral("js"), QStringLiteral("ts"),
        QStringLiteral("java"), QStringLiteral("rs"), QStringLiteral("go"), QStringLiteral("sh"),
        QStringLiteral("ps1"), QStringLiteral("bat"), QStringLiteral("cmake"), QStringLiteral("gitignore"),
        QStringLiteral("sql"), QStringLiteral("html"), QStringLiteral("css"), QStringLiteral("vue"),
    };
    return list;
}

QString extensionOf(const QFileInfo &info)
{
    const QString suffix = info.suffix().toLower();
    if (suffix.isEmpty() && info.fileName().startsWith(QLatin1Char('.'))) {
        return info.fileName().mid(1).toLower();
    }
    return suffix;
}

} // namespace

FileInspector::FileInspector(QObject *parent)
    : QObject(parent)
{
}

QVariantMap FileInspector::info(const QString &path) const
{
    const QFileInfo info(path);
    QVariantMap result;
    if (!info.exists()) {
        return result;
    }

    result.insert(QStringLiteral("name"), info.fileName());
    result.insert(QStringLiteral("path"), QDir::toNativeSeparators(info.absoluteFilePath()));
    result.insert(QStringLiteral("size"), info.size());
    result.insert(QStringLiteral("modified"), info.lastModified());
    result.insert(QStringLiteral("created"), info.birthTime());
    result.insert(QStringLiteral("isDir"), info.isDir());
    result.insert(QStringLiteral("readable"), info.isReadable());
    result.insert(QStringLiteral("writable"), info.isWritable());
    result.insert(QStringLiteral("hidden"), info.isHidden());
    result.insert(QStringLiteral("extension"), extensionOf(info));
    result.insert(QStringLiteral("typeText"), info.isDir()
                                                   ? QStringLiteral("文件夹")
                                                   : (info.suffix().isEmpty()
                                                          ? QStringLiteral("文件")
                                                          : info.suffix().toUpper() + QStringLiteral(" 文件")));
    return result;
}

QString FileInspector::readTextPreview(const QString &path, int maxBytes) const
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return {};
    }

    QByteArray data = file.read(maxBytes);
    if (data.isEmpty()) {
        return {};
    }

    // 粗略的二进制检测：出现 NUL 字节就当作非文本。
    if (data.contains('\0')) {
        return {};
    }

    return QString::fromUtf8(data);
}

bool FileInspector::isImage(const QString &path) const
{
    static const QStringList extensions = {
        QStringLiteral("png"), QStringLiteral("jpg"), QStringLiteral("jpeg"), QStringLiteral("gif"),
        QStringLiteral("bmp"), QStringLiteral("webp"), QStringLiteral("ico"), QStringLiteral("svg"),
    };
    const QString extension = extensionOf(QFileInfo(path));
    return extensions.contains(extension);
}

bool FileInspector::isText(const QString &path) const
{
    const QFileInfo info(path);
    if (info.isDir() || !info.exists()) {
        return false;
    }

    const QString name = info.fileName();
    const QString suffix = info.suffix().toLower();
    // .gitignore / .clang-format 这类以点开头的无扩展名文件
    const bool dotFile = name.startsWith(QLatin1Char('.')) && !name.mid(1).contains(QLatin1Char('.'));

    if (dotFile || suffix.isEmpty()) {
        return info.size() > 0 && info.size() < 1024 * 1024;
    }
    return textExtensions().contains(suffix);
}

bool FileInspector::revealInExplorer(const QString &path) const
{
    const QString native = QDir::toNativeSeparators(path);
    return QProcess::startDetached(QStringLiteral("explorer.exe"),
                                   QStringList{QStringLiteral("/select,"), native});
}

void FileInspector::openWithDefault(const QString &path) const
{
    QDesktopServices::openUrl(QUrl::fromLocalFile(path));
}

QString FileInspector::iconKey(const QString &path) const
{
    const QFileInfo info(path);
    if (info.isDir()) {
        return QStringLiteral("folder");
    }
    const QString extension = extensionOf(info);
    return extension.isEmpty() ? QStringLiteral("file") : extension;
}
