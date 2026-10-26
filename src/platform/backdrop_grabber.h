#pragma once

#include <QImage>
#include <QObject>
#include <QQuickItem>
#include <QString>
#include <QtQml/qqmlregistration.h>

/// 关于面板的背景虚化素材。
///
/// 为什么不交给 QtQuick.Effects 的 MultiEffect：实测在本项目里（多层半透明窗口 +
/// Popup overlay 层）它不产生任何可见变化，ShaderEffectSource 采到的纹理也是空的，
/// 而 grabToImage 的结果 URL 交给 Image 又加载不出来。与其继续和效果模块较劲，
/// 不如自己抓一帧、自己糊，行为完全可预期，也不依赖 QML 效果模块的部署。
class BackdropGrabber : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit BackdropGrabber(QObject *parent = nullptr);

    /// 抓 item 所在窗口一帧，压到面板底色上做盒式模糊，写进缓存目录并返回其 file:// URL。
    /// radius 是模糊半径（像素）；失败返回空字符串。
    Q_INVOKABLE QString capture(QQuickItem *item, int radius = 16);

private:
    QString m_cacheDir;
};
