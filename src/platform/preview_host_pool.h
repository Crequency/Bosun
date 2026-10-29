#pragma once

#include <QObject>
#include <QPointer>
#include <QString>
#include <QVariantList>
#include <QVariantMap>
#include <QtQml/qqmlregistration.h>

#include <map>
#include <memory>

class QQuickItem;
class PreviewHost;
class QTimer;

/// 原生预览宿主池：同时挂多个 IPreviewHandler（每种格式一个），互不干扰。
///
/// 为什么不是「给 PreviewHost 加个 path 参数」：一个 IPreviewHandler 实例只服务一个文件，
/// 而且处理器会把状态（滚动位置、当前页、焦点）留在自己的窗口里。复用同一个宿主窗口换文件
/// 意味着 Unload/Initialize/DoPreview 全走一遍，用户看到的是白屏闪一下、焦点丢失；
/// 多类型预览要求「PDF 工具里左右切 PDF、图片工具里左右切图片」同时存在，只能是多实例。
///
/// 槽位模型：
///  - acquire() 拿一个 id（从 1 递增，0 表示无效）；release(id) 幂等，未知 id 返回 false；
///  - 每个槽位内部就是一个独立的 PreviewHost（= 独立 IPreviewHandler + 独立 WS_CHILD 窗口），
///    几何/可见性跟踪、比例缩放、卸载顺序全部复用 PreviewHost 的成熟实现；
///  - 池只多做两件事：按 QML 里 y 顺序重排 z-order（后出现的不会永远盖住先出现的）、
///    以及把槽位生命周期做成可查询的（探针/自测靠它断言 IsWindow）。
///
/// 键盘约束：从不 SetFocus 到原生子窗口；PreviewHost 在 DoPreview 后会检查一次，
/// 焦点若被处理器抢走就还给 Qt 主窗口，保证左右键仍然进 QML。
class PreviewHostPool : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit PreviewHostPool(QObject *parent = nullptr);
    ~PreviewHostPool() override;

    /// 应用级单例：debug 探针与 --self-test 用它；QML 侧也可以直接用类型。
    static PreviewHostPool *instance();

    Q_INVOKABLE int acquire();
    Q_INVOKABLE bool release(int id);
    Q_INVOKABLE bool attach(int id, QQuickItem *container, const QString &path);
    Q_INVOKABLE void detach(int id);

    Q_INVOKABLE bool isAttached(int id) const;
    Q_INVOKABLE int stateOf(int id) const;
    Q_INVOKABLE QString statusTextOf(int id) const;
    Q_INVOKABLE quintptr hostWindow(int id) const;
    Q_INVOKABLE QVariantMap slotInfo(int id) const;
    Q_INVOKABLE QVariantList slotList() const;
    Q_INVOKABLE int slotCount() const;

    /// 句柄还活着吗（IsWindow）。释放后拿来断言子窗口确实销毁了。
    Q_INVOKABLE bool isWindowAlive(quintptr handle) const;

signals:
    void slotsChanged();

private:
    struct Slot
    {
        int id = 0;
        std::unique_ptr<PreviewHost> host;
        QPointer<QQuickItem> container;
        QString path;
    };

    Slot *find(int id) const;
    void scheduleZOrder();
    void applyZOrder();

    int m_nextId = 1;
    QTimer *m_zTimer = nullptr;
    std::map<int, std::unique_ptr<Slot>> m_slots;
};

