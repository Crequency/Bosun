#include "platform/preview_host_pool.h"

#include "platform/preview_host.h"

#include <QCoreApplication>
#include <QQuickItem>
#include <QQuickWindow>
#include <QTimer>

#include <windows.h>

#include <algorithm>
#include <utility>
#include <vector>

namespace
{

/// 容器在场景里的左上角 y（QML y 顺序 = z 顺序的依据）。
qreal containerSceneY(const QQuickItem *container)
{
    if (container == nullptr) {
        return 0;
    }
    return container->mapToScene(QPointF(0, 0)).y();
}

} // namespace

PreviewHostPool::PreviewHostPool(QObject *parent)
    : QObject(parent)
{
    m_zTimer = new QTimer(this);
    m_zTimer->setSingleShot(true);
    m_zTimer->setInterval(0);
    connect(m_zTimer, &QTimer::timeout, this, &PreviewHostPool::applyZOrder);
}

PreviewHostPool::~PreviewHostPool()
{
    // 先销毁所有槽位：每个 PreviewHost 的析构会 Unload + Release 处理器、DestroyWindow 宿主窗口。
    m_slots.clear();
}

PreviewHostPool *PreviewHostPool::instance()
{
    static PreviewHostPool *pool = new PreviewHostPool(QCoreApplication::instance());
    return pool;
}

int PreviewHostPool::acquire()
{
    const int id = m_nextId++;
    auto slot = std::make_unique<Slot>();
    slot->id = id;
    slot->host = std::make_unique<PreviewHost>();

    connect(slot->host.get(), &PreviewHost::geometryChanged, this,
            &PreviewHostPool::scheduleZOrder);
    connect(slot->host.get(), &PreviewHost::stateChanged, this, &PreviewHostPool::slotsChanged);

    m_slots[id] = std::move(slot);
    emit slotsChanged();
    return id;
}

bool PreviewHostPool::release(int id)
{
    const auto it = m_slots.find(id);
    if (it == m_slots.end()) {
        return false; // 幂等：释放不存在的槽位不是错误，只是没做事
    }
    m_slots.erase(it); // PreviewHost 析构 → detach → Unload/Release + DestroyWindow
    emit slotsChanged();
    return true;
}

bool PreviewHostPool::attach(int id, QQuickItem *container, const QString &path)
{
    Slot *slot = find(id);
    if (slot == nullptr) {
        return false;
    }
    slot->container = container;
    slot->path = path;
    const bool attached = slot->host->attach(container, path);
    scheduleZOrder();
    emit slotsChanged();
    return attached;
}

void PreviewHostPool::detach(int id)
{
    Slot *slot = find(id);
    if (slot == nullptr) {
        return;
    }
    slot->host->detach();
    slot->path.clear();
    emit slotsChanged();
}

bool PreviewHostPool::isAttached(int id) const
{
    const Slot *slot = find(id);
    return slot != nullptr && slot->host->state() == PreviewHost::Previewing;
}

int PreviewHostPool::stateOf(int id) const
{
    const Slot *slot = find(id);
    return slot != nullptr ? static_cast<int>(slot->host->state())
                           : static_cast<int>(PreviewHost::Idle);
}

QString PreviewHostPool::statusTextOf(int id) const
{
    const Slot *slot = find(id);
    return slot != nullptr ? slot->host->statusText() : QString();
}

quintptr PreviewHostPool::hostWindow(int id) const
{
    const Slot *slot = find(id);
    return slot != nullptr ? slot->host->hostWindowHandle() : 0;
}

QVariantMap PreviewHostPool::slotInfo(int id) const
{
    QVariantMap info;
    info.insert(QStringLiteral("id"), id);
    const Slot *slot = find(id);
    if (slot == nullptr) {
        info.insert(QStringLiteral("exists"), false);
        return info;
    }

    const quintptr hwnd = slot->host->hostWindowHandle();
    info.insert(QStringLiteral("exists"), true);
    info.insert(QStringLiteral("attached"), slot->host->state() == PreviewHost::Previewing);
    info.insert(QStringLiteral("state"), static_cast<int>(slot->host->state()));
    info.insert(QStringLiteral("status"), slot->host->statusText());
    info.insert(QStringLiteral("path"), slot->path);
    info.insert(QStringLiteral("hwnd"), static_cast<qulonglong>(hwnd));
    info.insert(QStringLiteral("isWindow"), hwnd != 0 && IsWindow(reinterpret_cast<HWND>(hwnd)));
    info.insert(QStringLiteral("containerY"), containerSceneY(slot->container));

    if (hwnd != 0 && IsWindow(reinterpret_cast<HWND>(hwnd))) {
        RECT rect{};
        if (GetWindowRect(reinterpret_cast<HWND>(hwnd), &rect)) {
            info.insert(QStringLiteral("x"), static_cast<qint64>(rect.left));
            info.insert(QStringLiteral("y"), static_cast<qint64>(rect.top));
            info.insert(QStringLiteral("width"), static_cast<qint64>(rect.right - rect.left));
            info.insert(QStringLiteral("height"), static_cast<qint64>(rect.bottom - rect.top));
        }
    }
    return info;
}

QVariantList PreviewHostPool::slotList() const
{
    QVariantList list;
    for (const auto &entry : m_slots) {
        list.append(slotInfo(entry.first));
    }
    return list;
}

int PreviewHostPool::slotCount() const
{
    return static_cast<int>(m_slots.size());
}

bool PreviewHostPool::isWindowAlive(quintptr handle) const
{
    return handle != 0 && IsWindow(reinterpret_cast<HWND>(handle)) != FALSE;
}

PreviewHostPool::Slot *PreviewHostPool::find(int id) const
{
    const auto it = m_slots.find(id);
    return it != m_slots.end() ? it->second.get() : nullptr;
}

void PreviewHostPool::scheduleZOrder()
{
    if (m_zTimer != nullptr) {
        m_zTimer->start();
    }
}

void PreviewHostPool::applyZOrder()
{
    // 子窗口不认 Qt 的绘制顺序：按容器在场景里的 y 从上到下依次提到 HWND_TOP，
    // 后处理的（y 更大、视觉上更靠下）留在最上层——与 QML 里的堆叠顺序一致。
    std::vector<Slot *> ordered;
    for (const auto &entry : m_slots) {
        Slot *slot = entry.second.get();
        if (slot->host->hostWindowHandle() != 0) {
            ordered.push_back(slot);
        }
    }
    std::stable_sort(ordered.begin(), ordered.end(), [](const Slot *left, const Slot *right) {
        return containerSceneY(left->container) < containerSceneY(right->container);
    });
    for (Slot *slot : ordered) {
        const HWND hwnd = reinterpret_cast<HWND>(slot->host->hostWindowHandle());
        if (IsWindow(hwnd)) {
            SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0,
                         SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}
