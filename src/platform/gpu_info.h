#pragma once

#include <QObject>
#include <QtQml/qqmlregistration.h>

class QQuickWindow;

namespace bosun::platform {

/// 渲染后端探测：关于面板要不要做实时背景模糊，取决于有没有真的 GPU 在渲染。
///
/// 软件后端下 ShaderEffect 一律不生效（效果模块会"加载成功但什么都不画"），
/// 与其让界面变成一块说不清颜色，不如直接退回不透明背景。
class GpuInfo : public QObject
{
    Q_OBJECT
    Q_PROPERTY(bool accelerated READ accelerated NOTIFY changed)

public:
    explicit GpuInfo(QObject *parent = nullptr);

    /// 窗口场景图初始化后再判定，此前一律按"有 GPU"处理，避免首帧闪一下不透明背景。
    void attach(QQuickWindow *window);

    bool accelerated() const { return m_accelerated; }

signals:
    void changed();

private:
    bool m_accelerated = true;
};

} // namespace bosun::platform
