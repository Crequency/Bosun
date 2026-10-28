#pragma once

#include <QString>

namespace bosun {

/// 应用数据目录的唯一解析点。
///
/// 为什么单独一层：v0.3.1 里 session（QStandardPaths::AppConfigLocation）、崩溃日志
///（AppLocalDataLocation）、缩略图缓存各拼各的路径，于是「设置 / 会话 / 日志」分散在系统
/// 目录里，既没法整体备份或迁移，也没法让开发实例和安装版互不干扰（开发时会把用户会话写坏）。
///
/// 解析优先级（进程内只算一次，第一次求值后固定）：
///   1. --data-dir <path>（绝对化后原样使用）；
///   2. 开发实例：可执行文件路径里含 /build/debug/、/build/release/ 或 /build/agent-
///      → %USERPROFILE%/.dev/bosun；
///   3. 安装版 → %USERPROFILE%/.bosun。
///
/// 目录布局：
///   <dataDir>/settings.json   设置（见 SettingsStore）
///   <dataDir>/session.json    窗口与页签布局
///   <dataDir>/logs/           滚动日志与崩溃报告
class AppPaths
{
public:
    /// 设置 --data-dir 的覆盖值；传空串清除。**必须在 dataDir() 第一次求值之前**调用，
    /// 否则拿到的还是按可执行文件路径推导出来的目录。
    static void setDataDirOverride(const QString &path);

    /// 生效的数据目录（必要时创建）。
    static QString dataDir();
    /// 日志目录 <dataDir>/logs（必要时创建）。
    static QString logsDir();
    static QString settingsFile();
    static QString sessionFile();

    /// 当前进程是否跑在 build 目录里（开发实例）。
    static bool isDevInstance();
    /// 判定逻辑的可测版本：给定任意 exe 路径，判断它是不是 build 下的开发构建。
    /// 只看路径、不看文件是否存在——自测要用假路径验证三种模式。
    static bool isDevBuildPath(const QString &executablePath);

    /// 解析逻辑的可测版本：不读进程状态、不创建目录，纯函数。
    /// overridePath 非空时优先；否则按 executablePath 判断是否为开发实例。
    /// 自测用它验证「--data-dir / 开发实例 / 安装版」三种模式。
    static QString resolveDataDirFor(const QString &executablePath, const QString &overridePath);

    /// v0.3.1 及更早版本使用的目录：%LOCALAPPDATA%/Crequency/Bosun。
    static QString legacyDataDir();

    /// 把旧目录一次性迁移到当前数据目录，返回是否「本次已迁移或无需迁移」。
    ///
    /// 只**复制**、不移动也不删除旧目录：旧目录天然就是回退点（用户回滚到 v0.3.1 时会话还在），
    /// 迁移成功后在新目录写 <dataDir>/.migrated-from-localappdata 标记，之后不会再复制第二次，
    /// 所以复制的代价只有一次。失败时把原因写进 error，旧数据保持原样、不写标记（下次启动重试）。
    static bool migrateLegacyData(QString *error = nullptr);

    /// 迁移的可测版本：把 sourceDir 里的 session/settings/logs 复制到 targetDir。
    /// 返回 true = 已写迁移标记（含「旧目录没有可搬内容」）；false = 无需迁移或失败。
    static bool migrateFrom(const QString &sourceDir, const QString &targetDir,
                            QString *error = nullptr);

    static bool hasMigrationMarker(const QString &targetDir);
    static QString migrationMarkerFile(const QString &targetDir);
};

} // namespace bosun
