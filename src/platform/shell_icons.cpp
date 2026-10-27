#include "platform/shell_icons.h"

#include <QByteArray>
#include <QDir>
#include <QFileInfo>
#include <QFont>
#include <QFontDatabase>
#include <QPainter>
#include <QPen>
#include <QPointF>
#include <QString>

#include <cstring>

#include <windows.h>
#include <shellapi.h>
#include <shobjidl.h>

namespace {

// 每个线程只初始化一次 COM：图标请求可能来自 Qt 的 QQuickPixmapReader 线程。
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

/// HBITMAP（IShellItemImageFactory 的产物）→ QImage。
///
/// 与 thumbnail_provider.cpp 里那段同构，但没有抽公共头：两个调用点的像素格式约定
/// 不同（缩略图接受不透明位图，图标必须是带 alpha 的），共享一个"看似通用"的函数
/// 反而会让两边都不敢改。这里额外修一次 alpha——某些 shell 扩展返回的 DIB 是全零
/// alpha，直接用会得到一张全透明的图标。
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

    BITMAPINFO bmi{};
    bmi.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    bmi.bmiHeader.biWidth = width;
    bmi.bmiHeader.biHeight = -height;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    QByteArray pixels(static_cast<int>(stride) * height, 0);
    HDC dc = CreateCompatibleDC(nullptr);
    const int copied = GetDIBits(dc, bitmap, 0, static_cast<UINT>(height),
                                 pixels.data(), &bmi, DIB_RGB_COLORS);
    DeleteDC(dc);
    if (copied == 0) {
        return {};
    }

    QImage image(reinterpret_cast<const uchar *>(pixels.constData()), width, height, stride,
                 QImage::Format_ARGB32_Premultiplied);
    image = image.copy();

    bool anyOpaque = false;
    for (int y = 0; y < height && !anyOpaque; ++y) {
        const uchar *line = image.constScanLine(y);
        for (int x = 0; x < width; ++x) {
            if (line[x * 4 + 3] != 0) {
                anyOpaque = true;
                break;
            }
        }
    }
    if (!anyOpaque) {
        image = image.convertToFormat(QImage::Format_RGB32);
    }
    return image;
}

QImage iconFromShellItem(const QString &path, int pixels)
{
    const std::wstring wide = QDir::toNativeSeparators(path).toStdWString();

    IShellItem *item = nullptr;
    if (FAILED(SHCreateItemFromParsingName(wide.c_str(), nullptr, IID_PPV_ARGS(&item))) || item == nullptr) {
        return {};
    }
    IShellItemImageFactory *factory = nullptr;
    const HRESULT hr = item->QueryInterface(IID_PPV_ARGS(&factory));
    item->Release();
    if (FAILED(hr) || factory == nullptr) {
        return {};
    }

    SIZE requested{};
    requested.cx = pixels;
    requested.cy = pixels;

    // SIIGBF_ICONONLY：只要图标本体，别让 shell 拿预览处理器渲染出的图顶替；
    // SIIGBF_BIGGERSIZEOK：允许直接返回大尺寸，否则 shell 会把 32px 放大后交上来。
    HBITMAP bitmap = nullptr;
    const HRESULT imageHr = factory->GetImage(requested, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK, &bitmap);
    factory->Release();
    if (FAILED(imageHr) || bitmap == nullptr) {
        return {};
    }

    const QImage image = hbitmapToImage(bitmap);
    DeleteObject(bitmap);
    return image;
}

QImage iconFromFileInfo(const QString &path)
{
    const std::wstring wide = QDir::toNativeSeparators(path).toStdWString();

    SHFILEINFOW info{};
    if (!SHGetFileInfoW(reinterpret_cast<LPCWSTR>(wide.c_str()), 0, &info, sizeof(info),
                        SHGFI_ICON | SHGFI_LARGEICON)) {
        return {};
    }

    QImage image = iconToImage(info.hIcon);
    if (info.hIcon) {
        DestroyIcon(info.hIcon);
    }
    return image;
}

/// Fluent 字形码位，取自 assets/fonts/FluentSystemIcons-Resizable.json。
/// 与 components/Icons.qml 的 map 同一来源，只是那边不需要这两个名字，所以没登记进去。
constexpr ushort kGlyphArrowUpRight = 0xE1AD; ///< ic_fluent_arrow_up_right_20_regular
constexpr ushort kGlyphLink = 0xEB68;         ///< ic_fluent_link_20_regular

/// 字体族名；空串表示图标字体没装上。
///
/// 必须返回族名字符串而不是 QFont：默认构造的 QFont 带着应用的默认字族（非空），
/// 拿它去判断"字体是否可用"永远为真，字形缺失时就会画出一块豆腐。
QString iconFontFamily()
{
    static const QString family = [] {
        const int id = QFontDatabase::addApplicationFont(
            QStringLiteral(":/qt/qml/Bosun/assets/fonts/FluentSystemIcons-Resizable.ttf"));
        if (id < 0) {
            return QString();
        }
        const QStringList families = QFontDatabase::applicationFontFamilies(id);
        return families.isEmpty() ? QString() : families.constFirst();
    }();
    return family;
}

/// 左下角角标。
///
/// 选型：用应用自己的 FluentSystemIcons 字形（快捷方式用右上箭头、符号链接/junction 用
/// 链环），不用系统 overlay 图标。原因有二：系统 overlay 由注册表里的
/// IShellIconOverlayIdentifier 提供，精简系统/第三方工具（如网盘、版本控制）会把它改掉
/// 甚至关掉，图标角标不该随别人的安装状况变化；而 Fluent 字形与窗口里其他图标同一套
/// 视觉语言，还能跟着像素尺寸走（16px 行图标与 256px 预览用同一套绘制代码）。
QImage badgedIcon(const QImage &icon, bosun::platform::ShellLinkKind kind)
{
    QImage result = icon.convertToFormat(QImage::Format_ARGB32_Premultiplied);
    const int side = qMin(result.width(), result.height());
    const int badge = qBound(8, side * 34 / 100, side);

    QPainter painter(&result);
    painter.setRenderHint(QPainter::Antialiasing, true);
    painter.setRenderHint(QPainter::TextAntialiasing, true);

    // 贴左下角：图标本体多居中都无所谓，角标位置固定才能在一列图标里连成一条直线。
    const QRectF plate(1.0, result.height() - badge - 1.0, badge, badge);
    painter.setPen(QPen(QColor(0, 0, 0, 90), qMax(1.0, badge / 14.0)));
    painter.setBrush(QColor(247, 247, 247, 240));
    painter.drawRoundedRect(plate, badge * 0.3, badge * 0.3);

    const QChar glyph(kind == bosun::platform::ShellLinkKind::Shortcut ? kGlyphArrowUpRight : kGlyphLink);
    const QString text(glyph);

    const QString family = iconFontFamily();
    painter.setPen(QColor(24, 24, 24));
    if (!family.isEmpty()) {
        QFont font(family);
        font.setPixelSize(qMax(6, static_cast<int>(badge * 0.8)));
        painter.setFont(font);
        painter.drawText(plate, Qt::AlignCenter, text);
    } else {
        // 字体没加载上时不能只剩一块空底板：退回手绘箭头，宁可糙也要能看出是链接。
        const qreal inset = badge * 0.3;
        const QRectF arrow(plate.left() + inset, plate.top() + inset,
                           plate.width() - inset * 2, plate.height() - inset * 2);
        painter.setPen(QPen(QColor(24, 24, 24), qMax(1.0, badge / 10.0)));
        painter.drawLine(arrow.bottomLeft(), arrow.topRight());
        painter.drawLine(arrow.topRight(), QPointF(arrow.right(), arrow.top() + arrow.height() * 0.45));
        painter.drawLine(arrow.topRight(), QPointF(arrow.right() - arrow.width() * 0.45, arrow.top()));
    }
    return result;
}

} // namespace

namespace bosun::platform {

ShellLinkKind shellLinkKind(const QString &path)
{
    if (path.isEmpty()) {
        return ShellLinkKind::None;
    }

    const QFileInfo info(path);
    // 顺序有意义：
    // 1. .lnk 在 Qt 眼里也算 symlink（isSymLink() 对快捷方式返回 true，见 Qt 文档的
    //    "or to a shortcut on Windows"），所以必须先问 isShortcut()，否则快捷方式会被
    //    当成符号链接、戴上错的角标；
    // 2. junction 与 symlink 都是重解析点，靠 isSymLink()/isJunction() 的重解析标签区分。
    if (info.isShortcut()) {
        return ShellLinkKind::Shortcut;
    }
    if (info.isSymLink()) {
        return ShellLinkKind::Symlink;
    }
    if (info.isJunction()) {
        return ShellLinkKind::Junction;
    }
    return ShellLinkKind::None;
}

QImage shellIconForPath(const QString &path, int pixels, bool withLinkBadge)
{
    if (path.isEmpty()) {
        return {};
    }

    ensureCom();
    const int clamped = qBound(16, pixels, 256);

    QImage icon = iconFromShellItem(path, clamped);
    if (icon.isNull()) {
        icon = iconFromFileInfo(path);
    }
    if (icon.isNull()) {
        return {};
    }

    if (!withLinkBadge) {
        return icon;
    }
    const ShellLinkKind kind = shellLinkKind(path);
    if (kind == ShellLinkKind::None) {
        return icon;
    }
    return badgedIcon(icon, kind);
}

void prewarmIconFont()
{
    iconFontFamily();
}

} // namespace bosun::platform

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
