#include "platform/backdrop_grabber.h"

#include <QColor>
#include <QDir>
#include <QPainter>
#include <QQuickItem>
#include <QQuickWindow>
#include <QStandardPaths>

#include <algorithm>
#include <vector>

namespace {

/// 分离式盒式模糊：先横后竖，每条扫描线用滑动窗口求和，O(像素数) 而不是 O(像素数 × 半径)。
void boxBlurPass(std::vector<QRgb> &src, std::vector<QRgb> &dst, int w, int h, int radius, bool horizontal)
{
    const int radius2 = radius * 2 + 1;
    for (int outer = 0; outer < (horizontal ? h : w); ++outer) {
        int sumR = 0;
        int sumG = 0;
        int sumB = 0;
        const auto at = [&](int i) {
            const int x = horizontal ? i : outer;
            const int y = horizontal ? outer : i;
            return src[size_t(y) * size_t(w) + size_t(x)];
        };
        const auto put = [&](int i, QRgb value) {
            const int x = horizontal ? i : outer;
            const int y = horizontal ? outer : i;
            dst[size_t(y) * size_t(w) + size_t(x)] = value;
        };
        const int length = horizontal ? w : h;
        for (int i = -radius; i <= radius; ++i) {
            const QRgb c = at(std::clamp(i, 0, length - 1));
            sumR += qRed(c);
            sumG += qGreen(c);
            sumB += qBlue(c);
        }
        for (int i = 0; i < length; ++i) {
            put(i, qRgb(sumR / radius2, sumG / radius2, sumB / radius2));
            const QRgb out = at(std::clamp(i - radius, 0, length - 1));
            const QRgb in = at(std::clamp(i + radius + 1, 0, length - 1));
            sumR += qRed(in) - qRed(out);
            sumG += qGreen(in) - qGreen(out);
            sumB += qBlue(in) - qBlue(out);
        }
    }
}

QImage blur(QImage image, int radius)
{
    if (radius <= 0) {
        return image;
    }
    const int w = image.width();
    const int h = image.height();
    if (w < 2 || h < 2) {
        return image;
    }

    image = image.convertToFormat(QImage::Format_RGB32);
    std::vector<QRgb> a(size_t(w) * size_t(h));
    std::vector<QRgb> b(a.size());
    for (int y = 0; y < h; ++y) {
        const auto *line = reinterpret_cast<const QRgb *>(image.constScanLine(y));
        std::copy(line, line + w, a.begin() + ptrdiff_t(y) * w);
    }

    boxBlurPass(a, b, w, h, radius, true);
    boxBlurPass(b, a, w, h, radius, false);

    QImage out(w, h, QImage::Format_RGB32);
    for (int y = 0; y < h; ++y) {
        std::copy(a.begin() + ptrdiff_t(y) * w, a.begin() + ptrdiff_t(y + 1) * w,
                  reinterpret_cast<QRgb *>(out.scanLine(y)));
    }
    return out;
}

} // namespace

BackdropGrabber::BackdropGrabber(QObject *parent)
    : QObject(parent)
{
}

QString BackdropGrabber::capture(QQuickItem *item, int radius)
{
    if (!item || !item->window()) {
        return {};
    }

    QImage frame = item->window()->grabWindow();
    if (frame.isNull()) {
        return {};
    }

    // 窗口是分层/半透明的：先压到面板底色上，模糊出来的"面板"才是实心的，
    // 否则模糊后 alpha 边缘会把桌面也糊进弹窗背景。
    QImage canvas(frame.size(), QImage::Format_RGB32);
    canvas.fill(QColor(0x1b, 0x1b, 0x1b));
    {
        QPainter painter(&canvas);
        painter.drawImage(0, 0, frame);
    }

    const QImage blurred = blur(canvas, radius);

    m_cacheDir = QStandardPaths::writableLocation(QStandardPaths::AppLocalDataLocation);
    QDir().mkpath(m_cacheDir);
    const QString path = m_cacheDir + QStringLiteral("/backdrop.png");
    if (!blurred.save(path, "PNG")) {
        return {};
    }
    return QUrl::fromLocalFile(path).toString();
}
