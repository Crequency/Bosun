#include "platform/thumbnail_provider.h"

#include <QCryptographicHash>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QImage>
#include <QUrl>

#include <windows.h>
#include <shlobj.h>
#include <shobjidl.h>

#include <cstring>

namespace {

// 每个线程只初始化一次 COM（QQuickImageProvider 可能在加载线程被调用）
struct ComInitializer
{
    ComInitializer() { CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED); }
    ~ComInitializer() { CoUninitialize(); }
};

void ensureCom()
{
    thread_local ComInitializer initializer;
    Q_UNUSED(initializer);
}

QImage hbitmapToImage(HBITMAP bitmap)
{
    if (!bitmap) {
        return {};
    }

    BITMAP info{};
    if (!GetObjectW(bitmap, sizeof(info), &info) || info.bmWidth <= 0 || info.bmHeight <= 0) {
        return {};
    }

    const int width = info.bmWidth;
    const int height = info.bmHeight;
    const int stride = width * 4;
    const size_t byteCount = static_cast<size_t>(stride) * height;

    BITMAPINFO bmi{};
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = width;
    bmi.bmiHeader.biHeight = -height;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    QByteArray pixels(static_cast<int>(byteCount), 0);
    HDC dc = CreateCompatibleDC(nullptr);
    const int copied = GetDIBits(dc, bitmap, 0, static_cast<UINT>(height),
                                 pixels.data(), &bmi, DIB_RGB_COLORS);
    DeleteDC(dc);

    if (copied == 0) {
        return {};
    }

    QImage image(reinterpret_cast<const uchar *>(pixels.constData()), width, height, stride,
                 QImage::Format_ARGB32_Premultiplied);
    return image.copy();
}

} // namespace

ThumbnailProvider::ThumbnailProvider(int size, const QString &cacheDirectory)
    : QQuickImageProvider(QQuickImageProvider::Image)
    , m_size(size)
    , m_cacheDirectory(QDir::cleanPath(cacheDirectory))
{
    if (!m_cacheDirectory.isEmpty()) {
        QDir().mkpath(m_cacheDirectory);
    }
}

QImage ThumbnailProvider::requestImage(const QString &id, QSize *size, const QSize &requestedSize)
{
    const QString path = QUrl::fromPercentEncoding(id.toUtf8());
    if (path.isEmpty() || !QFileInfo::exists(path)) {
        return {};
    }

    int pixels = m_size;
    if (requestedSize.isValid() && requestedSize.width() > 0) {
        pixels = requestedSize.width();
    }
    pixels = qBound(32, pixels, 256);

    const QString cacheKey = path + QLatin1Char('#') + QString::number(pixels);
    {
        QMutexLocker locker(&m_mutex);
        const auto it = m_memoryCache.constFind(cacheKey);
        if (it != m_memoryCache.constEnd()) {
            if (size) {
                *size = it.value().size();
            }
            return it.value();
        }
    }

    QImage image = loadFromShell(path, pixels);
    if (image.isNull()) {
        return {};
    }

    QMutexLocker locker(&m_mutex);
    m_memoryCache.insert(cacheKey, image);
    if (size) {
        *size = image.size();
    }
    return image;
}

QImage ThumbnailProvider::loadFromShell(const QString &path, int pixels)
{
    ensureCom();

    // 磁盘缓存：同一文件（按修改时间）只提取一次
    const QString cachePath = cachePathForKey(path, pixels);
    const QFileInfo source(path);
    const QFileInfo cached(cachePath);
    if (cached.exists() && cached.lastModified() >= source.lastModified()) {
        const QImage cachedImage(cachePath);
        if (!cachedImage.isNull()) {
            return cachedImage;
        }
    }

    const std::wstring wide = QDir::toNativeSeparators(path).toStdWString();

    IShellItem *item = nullptr;
    HRESULT hr = SHCreateItemFromParsingName(wide.c_str(), nullptr, IID_PPV_ARGS(&item));
    if (FAILED(hr) || !item) {
        return {};
    }

    IShellItemImageFactory *factory = nullptr;
    hr = item->QueryInterface(IID_PPV_ARGS(&factory));
    item->Release();
    if (FAILED(hr) || !factory) {
        return {};
    }

    SIZE requested{};
    requested.cx = pixels;
    requested.cy = pixels;

    HBITMAP bitmap = nullptr;
    hr = factory->GetImage(requested, SIIGBF_RESIZETOFIT, &bitmap);
    factory->Release();

    if (FAILED(hr) || !bitmap) {
        return {};
    }

    QImage image = hbitmapToImage(bitmap);
    DeleteObject(bitmap);

    if (!image.isNull() && !cachePath.isEmpty()) {
        QDir().mkpath(QFileInfo(cachePath).absolutePath());
        image.save(cachePath, "PNG");
    }
    return image;
}

QString ThumbnailProvider::cachePathForKey(const QString &path, int pixels) const
{
    if (m_cacheDirectory.isEmpty()) {
        // 没注入缓存目录 = 只用内存缓存（缩略图仍能显示，只是不跨进程复用）。
        return {};
    }

    const QByteArray hash = QCryptographicHash::hash(
                                (path + QLatin1Char('#') + QString::number(pixels)).toUtf8(),
                                QCryptographicHash::Md5)
                                .toHex();

    return QDir(m_cacheDirectory).filePath(QString::fromLatin1(hash) + QStringLiteral(".png"));
}
