#include "platform/shell_icons.h"

#include <QFileInfo>
#include <QString>

#include <windows.h>
#include <shellapi.h>

namespace {

QImage iconToImage(HICON icon)
{
    if (!icon) {
        return {};
    }

    ICONINFO info{};
    if (!GetIconInfo(icon, &info)) {
        return {};
    }

    BITMAP bitmap{};
    if (!GetObjectW(info.hbmColor, sizeof(bitmap), &bitmap) || bitmap.bmWidth <= 0) {
        DeleteObject(info.hbmColor);
        DeleteObject(info.hbmMask);
        return {};
    }

    const int width = bitmap.bmWidth;
    const int height = bitmap.bmHeight;

    BITMAPINFO bmi{};
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = width;
    bmi.bmiHeader.biHeight = -height;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    void *bits = nullptr;
    HDC dc = CreateCompatibleDC(nullptr);
    HBITMAP dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &bits, nullptr, 0);

    QImage result;
    if (dib && bits) {
        HGDIOBJ previous = SelectObject(dc, dib);
        memset(bits, 0, static_cast<size_t>(width) * height * 4);
        DrawIconEx(dc, 0, 0, icon, width, height, 0, nullptr, DI_NORMAL);
        SelectObject(dc, previous);
        result = QImage(static_cast<const uchar *>(bits), width, height, QImage::Format_ARGB32_Premultiplied)
                     .copy();
    }

    if (dib) {
        DeleteObject(dib);
    }
    DeleteDC(dc);
    DeleteObject(info.hbmColor);
    DeleteObject(info.hbmMask);
    return result;
}

} // namespace

ShellIconProvider::ShellIconProvider()
    : QQuickImageProvider(QQuickImageProvider::Image)
{
}

QImage ShellIconProvider::requestImage(const QString &id, QSize *size, const QSize &requestedSize)
{
    int pixels = 16;
    if (requestedSize.isValid() && requestedSize.width() > 16) {
        pixels = requestedSize.width() > 32 ? 32 : 16;
    }

    const QImage image = cached(id, pixels);
    if (size) {
        *size = image.size();
    }
    return image;
}

QImage ShellIconProvider::cached(const QString &key, int pixels)
{
    const QString cacheKey = key + QLatin1Char('#') + QString::number(pixels);

    {
        QMutexLocker locker(&m_mutex);
        const auto it = m_cache.constFind(cacheKey);
        if (it != m_cache.constEnd()) {
            return it.value();
        }
    }

    SHFILEINFOW info{};
    DWORD flags = SHGFI_ICON;
    flags |= (pixels <= 16) ? SHGFI_SMALLICON : SHGFI_LARGEICON;

    QString probe;
    DWORD attributes = FILE_ATTRIBUTE_NORMAL;
    bool useFileAttributes = true;

    if (key == QLatin1String("folder")) {
        // 普通文件夹：必须用「非根目录 + SHGFI_USEFILEATTRIBUTES」，
        // 否则 C:\ 会被 Shell 识别成驱动器，导致文件夹顶着磁盘图标。
        probe = QStringLiteral("C:\\__bosun_folder_probe__");
        attributes = FILE_ATTRIBUTE_DIRECTORY;
    } else if (key.startsWith(QLatin1String("drive-"))) {
        // drive-C 这类 key：查询真实驱动器根，才能拿到磁盘 / 可移动磁盘 / 光驱的正确图标
        probe = key.mid(6) + QStringLiteral(":\\");
        attributes = 0;
        useFileAttributes = false;
    } else if (key == QLatin1String("drive")) {
        probe = QStringLiteral("C:\\");
        attributes = 0;
        useFileAttributes = false;
    } else if (key.isEmpty() || key == QLatin1String("file")) {
        probe = QStringLiteral("file");
    } else {
        probe = QStringLiteral("file.") + key;
    }

    if (useFileAttributes) {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }

    QImage image;
    if (SHGetFileInfoW(reinterpret_cast<LPCWSTR>(probe.utf16()),
                       attributes,
                       &info,
                       sizeof(info),
                       flags)) {
        image = iconToImage(info.hIcon);
        if (info.hIcon) {
            DestroyIcon(info.hIcon);
        }
    }

    QMutexLocker locker(&m_mutex);
    m_cache.insert(cacheKey, image);
    return image;
}
