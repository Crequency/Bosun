#include "platform/gpu_info.h"

#include <QQuickWindow>
#include <QSGRendererInterface>

#include <QDebug>

namespace bosun::platform {

GpuInfo::GpuInfo(QObject *parent)
    : QObject(parent)
{
}

void GpuInfo::attach(QQuickWindow *window)
{
    if (!window) {
        return;
    }
    connect(window, &QQuickWindow::sceneGraphInitialized, this, [this, window]() {
        const auto api = window->rendererInterface()->graphicsApi();
        const bool accelerated = api != QSGRendererInterface::Software
                                 && api != QSGRendererInterface::Null
                                 && api != QSGRendererInterface::Unknown;
        qInfo().noquote() << "[gpu] scene graph api:" << int(api)
                          << "accelerated:" << accelerated;
        if (m_accelerated != accelerated) {
            m_accelerated = accelerated;
            emit changed();
        }
    });
}

} // namespace bosun::platform
