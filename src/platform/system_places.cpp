#include "platform/system_places.h"

#include "platform/drive_info.h"

#include <QDir>
#include <QStandardPaths>

namespace {

QVariantMap makeEntry(const QString &name, const QString &path, const QString &icon)
{
    QVariantMap entry;
    entry.insert(QStringLiteral("name"), name);
    entry.insert(QStringLiteral("path"), QDir::toNativeSeparators(path));
    entry.insert(QStringLiteral("icon"), icon);
    return entry;
}

/// DriveInfo → QML 直接可渲染的字段。
///
/// 人类可读文本在 C++ 里算好：QML 再拼一遍数字格式，会让"侧栏显示的数字和资源管理器
/// 对得上"这件事无处可测——C++ 探针打印的就是这里同一份文本，两边天然一致。
QVariantMap driveToMap(const bosun::platform::DriveInfo &drive)
{
    const double ratio = bosun::platform::usedRatio(drive);

    QVariantMap map;
    map.insert(QStringLiteral("name"), drive.displayName);
    map.insert(QStringLiteral("label"), drive.label);
    map.insert(QStringLiteral("letter"), drive.letter);
    map.insert(QStringLiteral("path"), QDir::toNativeSeparators(drive.rootPath));
    map.insert(QStringLiteral("icon"), drive.iconKey);
    map.insert(QStringLiteral("capacityKnown"), drive.capacityKnown);
    map.insert(QStringLiteral("totalBytes"), drive.totalBytes);
    map.insert(QStringLiteral("availableBytes"), drive.availableBytes);
    map.insert(QStringLiteral("usedBytes"), drive.usedBytes);
    // -1 表示容量未知：QML 据此隐藏进度条与百分比，而不是画一条 0% 的假条。
    map.insert(QStringLiteral("usedRatio"), ratio);
    // 0/1/2 = 正常/偏高/告急。阈值在 C++ 里有探针覆盖，QML 只负责映射成颜色。
    map.insert(QStringLiteral("usageLevel"),
               static_cast<int>(bosun::platform::usageLevel(ratio)));
    map.insert(QStringLiteral("usedText"),
               drive.capacityKnown ? bosun::platform::formatBytes(drive.usedBytes) : QString());
    map.insert(QStringLiteral("totalText"),
               drive.capacityKnown ? bosun::platform::formatBytes(drive.totalBytes) : QString());
    map.insert(QStringLiteral("percentText"),
               drive.capacityKnown
                   ? QStringLiteral("%1%").arg(qRound(ratio * 100.0))
                   : QString());
    return map;
}

/// 后台容量查询任务。
///
/// 生命周期自己管：关掉 QRunnable 的 autoDelete（线程池只会 delete QRunnable 基类
/// 指针，而这里是 QObject 多继承），结果发出去之后再排队让 GUI 线程 delete this。
/// 这样即使 SystemPlaces 先被销毁，发出去的排队信号会被 Qt 丢弃，不会踩野指针。
class DriveQueryTask : public QObject, public QRunnable
{
    Q_OBJECT

public:
    DriveQueryTask() { setAutoDelete(false); }

    void run() override
    {
        const QVector<bosun::platform::DriveInfo> list = bosun::platform::queryDrives();

        QVariantList drives;
        drives.reserve(list.size());
        for (const bosun::platform::DriveInfo &drive : list) {
            drives.append(driveToMap(drive));
        }

        emit finished(drives);
        QMetaObject::invokeMethod(this, [this]() { delete this; }, Qt::QueuedConnection);
    }

signals:
    void finished(const QVariantList &drives);
};

} // namespace

SystemPlaces::SystemPlaces(QObject *parent)
    : QObject(parent)
{
    // 单线程池：一次只查一遍，网络盘卡住时不会排出一串重复查询。
    m_pool.setMaxThreadCount(1);
    m_accentColor = bosun::platform::systemAccentColor();
    refreshDrives();
}

QVariantList SystemPlaces::places() const
{
    QVariantList result;

    struct Entry
    {
        const char *label;
        QStandardPaths::StandardLocation location;
    };

    const Entry entries[] = {
        {"桌面", QStandardPaths::DesktopLocation},
        {"文档", QStandardPaths::DocumentsLocation},
        {"下载", QStandardPaths::DownloadLocation},
        {"图片", QStandardPaths::PicturesLocation},
        {"音乐", QStandardPaths::MusicLocation},
        {"视频", QStandardPaths::MoviesLocation},
    };

    for (const Entry &entry : entries) {
        const QString path = QStandardPaths::writableLocation(entry.location);
        if (path.isEmpty() || !QDir(path).exists()) {
            continue;
        }
        result.append(makeEntry(QString::fromUtf8(entry.label), path, QStringLiteral("folder")));
    }

    const QString home = QDir::homePath();
    if (!home.isEmpty()) {
        result.prepend(makeEntry(QStringLiteral("主目录"), home, QStringLiteral("folder")));
    }

    return result;
}

QVariantList SystemPlaces::drives() const
{
    return m_drives;
}

QColor SystemPlaces::accentColor() const
{
    return m_accentColor;
}

void SystemPlaces::refreshDrives()
{
    // 强调色只有一次注册表读，跟着一起更新：用户改了系统主题不用重启 Bosun。
    const QColor accent = bosun::platform::systemAccentColor();
    if (accent != m_accentColor) {
        m_accentColor = accent;
        emit accentColorChanged();
    }

    if (m_queryInFlight) {
        return;
    }
    m_queryInFlight = true;

    auto *task = new DriveQueryTask;
    connect(task, &DriveQueryTask::finished, this, [this](const QVariantList &drives) {
        m_queryInFlight = false;
        applyDrives(drives);
    });
    m_pool.start(task);
}

void SystemPlaces::applyDrives(const QVariantList &drives)
{
    m_drives = drives;
    emit drivesChanged();
}

#include "system_places.moc"