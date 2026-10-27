#pragma once

#include <QHash>
#include <QImage>
#include <QList>
#include <QMutex>
#include <QQuickImageProvider>
#include <QString>

/// 视频静帧预览：QML 用 image://videoframe/<percent-encoded 绝对路径> 取视频首帧。
///
/// 为什么不用 QtMultimedia：预览面板只要"一张静帧"，QMediaPlayer + VideoOutput 要在 QML
/// 场景里养一条播放管道，还要和原生预览宿主抢窗口层级；ffmpeg 抽一帧只是一次进程往返，
/// 失败时也不过是没有图，面板可以干净地退回普通图标。
///
/// 为什么在 requestImage 里同步跑 QProcess 不算阻塞界面：QQuickImageProvider 的
/// requestImage 由 Qt 的 QQuickPixmapReader 线程调用，GUI 线程只负责把它返回的 QImage
/// 上传纹理，抽帧期间界面照常重绘。代价是那条读取线程被独占几百毫秒，所以这里必须给
/// ffmpeg 设超时——坏文件不能让读取线程无限等。
///
/// URL 约定（预览面板按此拼接）：encodeURIComponent 编码绝对路径，
/// 即 image://videoframe/D%3A%5CTemp%5Cclip.mp4。
class VideoFrameProvider : public QQuickImageProvider
{
public:
    /// maxWidth 是抽帧后的宽度上限：面板最宽只有几百像素，1280 已够在 2x 屏上放大，
    /// 同时把单帧 PNG 压在几百 KB 量级。
    explicit VideoFrameProvider(int maxWidth = 1280);

    QImage requestImage(const QString &id, QSize *size, const QSize &requestedSize) override;

private:
    /// 抽一帧。fromZeroSecond 为 true 表示从 0 秒取：短于 1 秒的片段在第 1 秒处一帧都没有。
    QImage extractFrame(const QString &path, bool fromZeroSecond);

    /// 缓存键带修改时间与大小：视频被覆盖或重新编码后必须换图，否则面板会一直显示旧帧。
    static QString cacheKeyFor(const QString &path);

    void remember(const QString &key, const QImage &frame);

    int m_maxWidth;

    QMutex m_mutex;
    /// 值为空图表示"这个键已经抽过且失败"，避免浏览器划过坏文件时反复起进程。
    QHash<QString, QImage> m_cache;
    /// 插入顺序，配合 kMaxCachedFrames 淘汰最老的一帧。
    QList<QString> m_cacheOrder;
    /// ffmpeg 根本没装上时置位：之后所有请求直接返回空图，不再为每个视频各起一次进程。
    bool m_ffmpegMissing = false;
};
