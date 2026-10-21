#include <QCommandLineParser>
#include <QDir>
#include <QEventLoop>
#include <QFile>
#include <QGuiApplication>
#include <QImage>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>
#include <QTimer>

#include "core/file_operations.h"
#include "platform/shell_icons.h"
#include "platform/thumbnail_provider.h"

namespace {

int g_failures = 0;

void check(bool ok, const QString &what)
{
    if (ok) {
        qInfo().noquote() << "[PASS]" << what;
    } else {
        qWarning().noquote() << "[FAIL]" << what;
        ++g_failures;
    }
}

/// 文件操作自测：不依赖窗口与焦点，可在 CI 或命令行直接跑。
int runSelfTest()
{
    const QString base =
        QDir::tempPath() + QStringLiteral("/bosun-selftest-")
        + QString::number(QCoreApplication::applicationPid());
    QDir().mkpath(base + QStringLiteral("/src"));
    QDir().mkpath(base + QStringLiteral("/dst"));

    FileOperations ops;

    const auto runAndWait = [&ops](const std::function<void()> &action) {
        QEventLoop loop;
        QObject::connect(&ops, &FileOperations::operationFinished, &loop, &QEventLoop::quit);
        QObject::connect(&ops, &FileOperations::errorOccurred, &loop, &QEventLoop::quit);
        action();
        loop.exec();
    };

    // 1. 新建文件夹
    check(ops.createFolder(base, QStringLiteral("created")),
          QStringLiteral("createFolder"));
    check(QDir(base + QStringLiteral("/created")).exists(), QStringLiteral("created 目录存在"));

    // 2. 新建文件并写入内容
    check(ops.createTextFile(base + QStringLiteral("/src"), QStringLiteral("a.txt")),
          QStringLiteral("createTextFile"));
    {
        QFile file(base + QStringLiteral("/src/a.txt"));
        check(file.open(QIODevice::WriteOnly), QStringLiteral("打开 a.txt 写入"));
        file.write("hello bosun");
        file.close();
    }

    // 3. 复制
    runAndWait([&]() { ops.copyTo({base + QStringLiteral("/src/a.txt")}, base + QStringLiteral("/dst")); });
    check(QFile::exists(base + QStringLiteral("/dst/a.txt")), QStringLiteral("copyTo 产生 dst/a.txt"));

    // 4. 重命名
    check(ops.rename(base + QStringLiteral("/dst/a.txt"), QStringLiteral("b.txt")),
          QStringLiteral("rename a.txt -> b.txt"));
    check(QFile::exists(base + QStringLiteral("/dst/b.txt")), QStringLiteral("dst/b.txt 存在"));

    // 5. 移动
    runAndWait([&]() { ops.moveTo({base + QStringLiteral("/dst/b.txt")}, base + QStringLiteral("/src")); });
    check(QFile::exists(base + QStringLiteral("/src/b.txt")) && !QFile::exists(base + QStringLiteral("/dst/b.txt")),
          QStringLiteral("moveTo 移动 dst/b.txt -> src/b.txt"));

    // 6. 冲突时生成唯一名字
    const QString unique = ops.uniqueTargetPath(base + QStringLiteral("/src"), QStringLiteral("b.txt"));
    check(unique.endsWith(QStringLiteral("b (2).txt")), QStringLiteral("uniqueTargetPath 冲突处理"));

    // 7. 清理
    runAndWait([&]() { ops.removePermanently({base}); });
    check(!QDir(base).exists(), QStringLiteral("removePermanently 清理临时目录"));

    qInfo().noquote() << (g_failures == 0 ? "SELF-TEST: ALL PASSED"
                                          : QStringLiteral("SELF-TEST: %1 FAILED").arg(g_failures));
    return g_failures == 0 ? 0 : 1;
}

} // namespace

int main(int argc, char *argv[])
{
    QGuiApplication app(argc, argv);
    app.setApplicationName(QStringLiteral("Bosun"));
    app.setApplicationDisplayName(QStringLiteral("Bosun"));
    app.setOrganizationName(QStringLiteral("Crequency"));
    app.setApplicationVersion(QStringLiteral("0.1.0"));

    QCommandLineParser parser;
    parser.setApplicationDescription(QStringLiteral("Bosun - high performance file manager"));
    parser.addHelpOption();
    parser.addVersionOption();
    QCommandLineOption shotOption(
        QStringList{QStringLiteral("s"), QStringLiteral("screenshot")},
        QStringLiteral("Render the window once, save a PNG snapshot to <file>, then exit."),
        QStringLiteral("file"));
    QCommandLineOption selfTestOption(QStringLiteral("self-test"),
                                      QStringLiteral("Run file operation self test and exit."));
    QCommandLineOption viewOption(QStringLiteral("view"),
                                  QStringLiteral("Startup view mode: details or icons."),
                                  QStringLiteral("mode"), QStringLiteral("details"));
    QCommandLineOption demoMenuOption(
        QStringLiteral("demo-menu"),
        QStringLiteral("Pop up the native Shell context menu at (400,300) for verification."));
    parser.addOption(shotOption);
    parser.addOption(selfTestOption);
    parser.addOption(viewOption);
    parser.addOption(demoMenuOption);
    parser.process(app);

    if (parser.isSet(selfTestOption)) {
        return runSelfTest();
    }

    QQuickStyle::setStyle(QStringLiteral("FluentWinUI3"));
    qInfo().noquote() << "[Bosun] Qt Quick Controls style request: FluentWinUI3";

    QQmlApplicationEngine engine;

    QObject::connect(&engine, &QQmlApplicationEngine::objectCreationFailed, &app,
                     []() { QCoreApplication::exit(-1); }, Qt::QueuedConnection);

    if (parser.isSet(shotOption)) {
        const QString target = parser.value(shotOption);
        const QString absolute = QDir::current().absoluteFilePath(target);
        QObject::connect(
            &engine, &QQmlApplicationEngine::objectCreated, &app,
            [&app, absolute](QObject *object, const QUrl &) {
                auto *window = qobject_cast<QQuickWindow *>(object);
                if (!window) {
                    return;
                }
                QTimer::singleShot(1500, window, [window, absolute, &app]() {
                    const QImage snapshot = window->grabWindow();
                    if (snapshot.isNull() || !snapshot.save(absolute)) {
                        qWarning().noquote() << "[Bosun] snapshot failed:" << absolute;
                        QCoreApplication::exit(2);
                        return;
                    }
                    qInfo().noquote() << "[Bosun] snapshot saved:" << absolute
                                      << snapshot.width() << "x" << snapshot.height();
                    app.quit();
                });
            },
            Qt::QueuedConnection);
    }

    engine.addImageProvider(QStringLiteral("shell-icon"), new ShellIconProvider);
    engine.addImageProvider(QStringLiteral("thumbnail"), new ThumbnailProvider(128));

    engine.rootContext()->setContextProperty(QStringLiteral("qtVersion"),
                                            QString::fromLatin1(qVersion()));
    engine.rootContext()->setContextProperty(QStringLiteral("screenshotMode"),
                                            parser.isSet(shotOption));
    engine.rootContext()->setContextProperty(QStringLiteral("startupView"),
                                            parser.value(viewOption));
    const bool demoMenu = parser.isSet(demoMenuOption);
    qInfo().noquote() << "[Bosun] demoMenuMode:" << demoMenu;
    engine.rootContext()->setContextProperty(QStringLiteral("demoMenuMode"), demoMenu);

    engine.loadFromModule("Bosun", "Main");

    return app.exec();
}
