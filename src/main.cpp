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

#include <QElapsedTimer>
#include <QVariantMap>

#include "core/file_operations.h"
#include "core/search_index.h"
#include "platform/mica_effect.h"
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

/// 索引 + 搜索的命令行验证入口：不依赖窗口，用于开发期和 CI 里确认索引后端可用。
int runSearch(const QStringList &roots, const QString &query, int limit)
{
    SearchIndex index;
    if (!roots.isEmpty()) {
        index.setRoots(roots);
    }

    QEventLoop loop;
    QObject::connect(&index, &SearchIndex::buildFinished, &loop, &QEventLoop::quit);

    QElapsedTimer timer;
    timer.start();
    index.build();
    if (index.state() == SearchIndex::Building) {
        loop.exec();
    }
    const qint64 buildMs = timer.elapsed();

    qInfo().noquote() << QStringLiteral("[search] entries=%1 buildMs=%2 source=%3")
                             .arg(index.entryCount())
                             .arg(buildMs)
                             .arg(index.statusText());

    timer.restart();
    const QVariantList hits = index.query(query, limit);
    const qint64 queryMs = timer.elapsed();

    for (const QVariant &hit : hits) {
        const QVariantMap map = hit.toMap();
        qInfo().noquote() << QStringLiteral("  %1  [%2]")
                                 .arg(map.value(QStringLiteral("path")).toString())
                                 .arg(map.value(QStringLiteral("isDir")).toBool()
                                          ? QStringLiteral("dir")
                                          : QStringLiteral("file"));
    }
    qInfo().noquote() << QStringLiteral("[search] hits=%1 queryMs=%2").arg(hits.size()).arg(queryMs);

    return (index.state() == SearchIndex::Ready && !hits.isEmpty()) ? 0 : 1;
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
    QCommandLineOption searchOption(
        QStringLiteral("search"),
        QStringLiteral("Build the file index, run this query, print hits and exit."),
        QStringLiteral("query"));
    QCommandLineOption searchRootOption(
        QStringLiteral("search-root"),
        QStringLiteral("Restrict indexing to this directory (repeatable)."),
        QStringLiteral("dir"));
    QCommandLineOption demoPreviewOption(
        QStringLiteral("demo-preview"),
        QStringLiteral("Attach the native preview host for this file at startup."),
        QStringLiteral("file"));
    QCommandLineOption demoSearchOption(
        QStringLiteral("demo-search"),
        QStringLiteral("Pre-fill the search box with this text at startup (verification aid)."),
        QStringLiteral("text"));
    QCommandLineOption debugPipeOption(
        QStringLiteral("debug-pipe"),
        QStringLiteral("Listen on this local named pipe for in-process UI automation commands."),
        QStringLiteral("name"));
    QCommandLineOption pathOption(
        QStringLiteral("path"),
        QStringLiteral("Startup directory; skips session restore and session saving "
                       "(automated UI tests must stay inside a scratch directory)."),
        QStringLiteral("dir"));
    QCommandLineOption noMicaOption(
        QStringLiteral("no-mica"),
        QStringLiteral("Disable the Windows 11 system backdrop (Mica); panels stay opaque."));
    parser.addOption(shotOption);
    parser.addOption(selfTestOption);
    parser.addOption(viewOption);
    parser.addOption(demoMenuOption);
    parser.addOption(searchOption);
    parser.addOption(searchRootOption);
    parser.addOption(demoPreviewOption);
    parser.addOption(pathOption);
    parser.addOption(demoSearchOption);
    parser.addOption(debugPipeOption);
    parser.addOption(noMicaOption);
    parser.process(app);

    if (parser.isSet(selfTestOption)) {
        return runSelfTest();
    }
    if (parser.isSet(searchOption)) {
        const int limit = 30;
        return runSearch(parser.values(searchRootOption), parser.value(searchOption), limit);
    }

    QQuickStyle::setStyle(QStringLiteral("FluentWinUI3"));
    qInfo().noquote() << "[Bosun] Qt Quick Controls style request: FluentWinUI3";

    // --screenshot 走 grabWindow，抓不到 DWM 合成出来的系统背景；截图模式固定关掉 backdrop，
    // 保证自动化产出的图与是否支持 Mica 无关。
    const bool micaRequested =
        !parser.isSet(noMicaOption) && !parser.isSet(shotOption)
        && bosun::platform::isBackdropSupported();

    // 透明窗口的 alpha buffer 只在创建第一个 QQuickWindow 时生效，必须赶在 QML 建窗之前打开；
    // 关闭 Mica 时保持不透明，外观与以前完全一致。
    QQuickWindow::setDefaultAlphaBuffer(micaRequested);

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
    engine.rootContext()->setContextProperty(QStringLiteral("demoPreviewPath"),
                                            parser.value(demoPreviewOption));
    QString bootPath = parser.value(pathOption);
    if (!bootPath.isEmpty()) {
        bootPath = QDir(bootPath).absolutePath();
    }
    engine.rootContext()->setContextProperty(QStringLiteral("bootPath"), bootPath);
    engine.rootContext()->setContextProperty(QStringLiteral("demoSearch"),
                                            parser.value(demoSearchOption));
    engine.rootContext()->setContextProperty(QStringLiteral("debugPipe"),
                                            parser.value(debugPipeOption));
    engine.rootContext()->setContextProperty(QStringLiteral("micaEnabled"), micaRequested);

    // 窗口创建后再下发 backdrop：先要原生 HWND，也要等 QML 把窗口色设置好。
    // 下发失败（DWM 拒绝）时把 micaEnabled 改回 false，QML 立刻退回不透明配色。
    QObject::connect(
        &engine, &QQmlApplicationEngine::objectCreated, &app,
        [micaRequested, &engine](QObject *object, const QUrl &) {
            auto *window = qobject_cast<QQuickWindow *>(object);
            if (window == nullptr || !micaRequested) {
                return;
            }
            const bool applied = bosun::platform::applySystemBackdrop(window);
            qInfo().noquote() << "[mica] backdrop applied:" << applied;
            if (!applied) {
                engine.rootContext()->setContextProperty(QStringLiteral("micaEnabled"), false);
                return;
            }
            window->setColor(Qt::transparent);
        },
        Qt::QueuedConnection);

    engine.loadFromModule("Bosun", "Main");

    return app.exec();
}
