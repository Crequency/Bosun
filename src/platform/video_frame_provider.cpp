#include "platform/video_frame_provider.h"

#include <QElapsedTimer>
#include <QFileInfo>
#include <QProcess>
#include <QStringList>
#include <QUrl>

namespace {

/// 抽帧超时：正常视频几百毫秒出图；卡住说明 ffmpeg 陷在坏文件里，
/// 宁可返回空图退回图标，也不能把图片读取线程钉死。
constexpr int kExtractTimeoutMs = 15000;

/// 单帧上限（帧数）。1280 宽的帧解码成 QImage 约 3.5 MB（1280x720x4），
/// 用户会在预览里快速划过大量视频，无上限的缓存能把进程撑到几百 MB。
constexpr int kMaxCachedFrames = 24;

/// 从第 1 秒取帧：片头常是黑场或纯色 logo，那类帧当缩略图没有信息量。
constexpr int kSeekSeconds = 1;

} // namespace

VideoFrameProvider::VideoFrameProvider(int maxWidth)
    : QQuickImageProvider(QQuickImageProvider::Image)
    , m_maxWidth(maxWidth)
{
}

QImage VideoFrameProvider::requestImage(const QString &id, QSize *size, const QSize &requestedSize)
{
    Q_UNUSED(requestedSize) // 抽帧尺寸由 m_maxWidth 固定：允许按请求分档会让同一视频在缓存里存多份

    const QString path = QUrl::fromPercentEncoding(id.toUtf8());
    if (path.isEmpty() || !QFileInfo(path).isFile()) {
        return {};
    }

    const QString key = cacheKeyFor(path);
    {
        QMutexLocker locker(&m_mutex);
        const auto it = m_cache.constFind(key);
        if (it != m_cache.constEnd()) {
            const QImage cached = it.value();
            if (size != nullptr && !cached.isNull()) {
                *size = cached.size();
            }
            return cached;
        }
        if (m_ffmpegMissing) {
            return {};
        }
    }

    // 先按第 1 秒取；短于 1 秒的片段在那里一帧都没有，再从 0 秒兜一次。
    QImage frame = extractFrame(path, false);
    if (frame.isNull()) {
        frame = extractFrame(path, true);
    }

    remember(key, frame);

    if (size != nullptr && !frame.isNull()) {
        *size = frame.size();
    }
    return frame;
}

QString VideoFrameProvider::cacheKeyFor(const QString &path)
{
    const QFileInfo info(path);
    return path + QLatin1Char('#') + QString::number(info.lastModified().toMSecsSinceEpoch())
           + QLatin1Char('#') + QString::number(info.size());
}

QImage VideoFrameProvider::extractFrame(const QString &path, bool fromZeroSecond)
{
    {
        QMutexLocker locker(&m_mutex);
        if (m_ffmpegMissing) {
            return {};
        }
    }

    QStringList arguments{
        // 不读 stdin：进程句柄继承自父进程，ffmpeg 可能一直等输入而永不退出。
        QStringLiteral("-nostdin"),
        QStringLiteral("-v"), QStringLiteral("error"),
        // -ss 放在 -i 之前是快速定位：直接跳到目标关键帧解码，长视频不必从头解。
        QStringLiteral("-ss"), QString::number(fromZeroSecond ? 0 : kSeekSeconds),
        QStringLiteral("-i"), path,
        QStringLiteral("-frames:v"), QStringLiteral("1"),
        QStringLiteral("-an"),
        QStringLiteral("-sn"),
        QStringLiteral("-dn"),
    };

    // filtergraph 用逗号分隔滤镜，min(maxWidth,iw) 里的逗号必须转义，
    // 否则会被切成两个滤镜而解析失败。maxWidth 为 0 表示保持原始尺寸、不做缩放。
    if (m_maxWidth > 0) {
        arguments << QStringLiteral("-vf")
                  << QStringLiteral("scale=w=min(%1\\,iw):h=-1").arg(m_maxWidth);
    }

    arguments << QStringLiteral("-f") << QStringLiteral("image2pipe")
              << QStringLiteral("-c:v") << QStringLiteral("png")
              << QStringLiteral("-");

    QProcess process;
    process.setProcessChannelMode(QProcess::SeparateChannels);
    process.start(QStringLiteral("ffmpeg"), arguments);
    if (!process.waitForStarted(kExtractTimeoutMs)) {
        if (process.error() == QProcess::FailedToStart) {
            QMutexLocker locker(&m_mutex);
            m_ffmpegMissing = true;
        }
        return {};
    }
    process.closeWriteChannel();

    QByteArray png;
    QElapsedTimer timer;
    timer.start();
    while (process.state() != QProcess::NotRunning) {
        const int remaining = kExtractTimeoutMs - static_cast<int>(timer.elapsed());
        if (remaining <= 0) {
            process.kill();
            process.waitForFinished(1000);
            return {};
        }
        process.waitForReadyRead(qMin(remaining, 200));
        // stdout 是 PNG，stderr 必须同步排空：只读一路会让另一路管道写满，
        // ffmpeg 卡在 write() 上，超时也就形同虚设。
        png += process.readAllStandardOutput();
        process.readAllStandardError();
    }
    png += process.readAllStandardOutput();

    if (png.isEmpty()) {
        return {};
    }

    QImage frame;
    if (!frame.loadFromData(png, "PNG")) {
        return {};
    }
    return frame;
}

void VideoFrameProvider::remember(const QString &key, const QImage &frame)
{
    QMutexLocker locker(&m_mutex);
    if (m_cache.contains(key)) {
        return;
    }

    // 失败也入缓存（空图），否则同一个坏文件每被选中一次就重跑一遍 ffmpeg。
    m_cache.insert(key, frame);
    m_cacheOrder.append(key);

    while (m_cacheOrder.size() > kMaxCachedFrames) {
        m_cache.remove(m_cacheOrder.takeFirst());
    }
}
