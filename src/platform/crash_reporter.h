#pragma once

#include <QString>

namespace bosun::platform
{

/// 崩溃/日志系统（方案 A：常驻看门狗 + 崩溃标记 + 结构化日志）。
///
/// 职责边界：
///  - 这里只负责"写"：滚动日志、崩溃 JSON、把看门狗拉起来；
///  - 弹窗由独立的 CrashHelper.exe 负责（纯 Win32、不链接 Qt），它等本进程退出后
///    读 logs 目录里的 crash-*.json 决定是否打扰用户。
///
/// 日志目录由调用方给（core::AppPaths 决定，--data-dir / 开发实例都作用于它），
/// 保留天数来自设置（advanced.logRetentionDays，0 = 不清理）：
///  - bosun-YYYYMMDD.log：按天滚动，UTF-8；
///  - crash-YYYYMMDD-HHmmss.json：每次崩溃一份，字段见 writeCrashReport。
///
/// 为什么不在这里自己算 %LOCALAPPDATA%\Crequency\Bosun：v0.3.2 起数据目录可被 --data-dir
/// 覆盖、开发实例还要写到 ~/.dev/bosun，路径只有 AppPaths 一个真相源；而且保留天数是设置项，
/// platform 层不该反过来 include core 的设置存储——参数传进来最省事。
///
/// 为什么日志要自己装 qInstallMessageHandler：Windows 上 WIN32 子系统程序默认没有控制台，
/// qWarning 的 stderr 直接丢掉；装 handler 既能把内容落盘，又能保留 stderr（CI 靠它看日志）。
void initializeLogging(const QString &logDirectory, int retentionDays);

/// 安装崩溃捕获：SetUnhandledExceptionFilter（SEH）+ std::set_terminate + SIGABRT。
/// 崩溃时写 crash-*.json（含最近 40 行日志），然后 TerminateProcess；不在这里弹窗。
void installCrashHandler(const QString &version);

/// 拉起同目录的 CrashHelper.exe 看门狗；失败只记 warning，不影响主程序启动。
bool launchCrashHelper(bool verbose = false);

/// 开发用崩溃触发器（--crash-test=<access|terminate|fatal>），仅用于静默验证。
void runCrashTest(const QString &kind);

/// 当前生效的日志目录；initializeLogging() 之前为空串。
QString logDirectory();

} // namespace bosun::platform
