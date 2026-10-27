#pragma once

#include <QColor>
#include <QObject>
#include <QThreadPool>
#include <QVariantList>
#include <QtQml/qqmlregistration.h>

/// 左侧导航区需要的「常用位置」和「驱动器」列表，附带驱动器容量。
///
/// 为什么 drives 不再是 CONSTANT：容量要能在侧栏展开时刷新（展开期间还有 30 s 兜底），
/// 所以换成带 NOTIFY 的属性 + refreshDrives()。
///
/// 为什么刷新要开后台线程：GetDiskFreeSpaceExW 打在离线的映射网络盘上会阻塞到 SMB
/// 超时（数十秒）。这个类被 QML 直接实例化在 GUI 线程，同步查询会把整个窗口冻住。
/// 代价是退出时如果查询正卡在离线网络盘上，进程要等线程池收尾——宁可退出慢，也不要
/// 展开侧栏就假死。
class SystemPlaces : public QObject
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(QVariantList places READ places CONSTANT)
    Q_PROPERTY(QVariantList drives READ drives NOTIFY drivesChanged)
    /// 进度条用的系统强调色，已按深色面板提亮（见 platform/drive_info.h）。
    Q_PROPERTY(QColor accentColor READ accentColor NOTIFY accentColorChanged)

public:
    explicit SystemPlaces(QObject *parent = nullptr);

    QVariantList places() const;
    QVariantList drives() const;
    QColor accentColor() const;

    /// 触发一次驱动器容量刷新。
    ///
    /// 容量不是每帧数据：侧栏展开时调一次、展开期间 30 s 兜底一次就够。查询在后台
    /// 线程跑，进行中的请求会被合并，避免反复展开/收起把线程池排满。
    Q_INVOKABLE void refreshDrives();

signals:
    void drivesChanged();
    void accentColorChanged();

private:
    void applyDrives(const QVariantList &drives);

    QVariantList m_drives;
    bool m_queryInFlight = false;
    QColor m_accentColor;
    QThreadPool m_pool;
};
