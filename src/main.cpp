#include <QCommandLineParser>
#include <QDir>
#include <QEventLoop>
#include <QFile>
#include <QGuiApplication>
#include <QIcon>
#include <QImage>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>

#include "platform/gpu_info.h"
#include "platform/keyboard_state.h"
#include <QTimer>

#include <QElapsedTimer>
#include <QVariantMap>

#include "core/file_operations.h"
#include "core/search_index.h"
#include "platform/crash_reporter.h"
#include "platform/mica_effect.h"
#include "platform/wallpaper_tone.h"
#include "platform/shell_icon_path_provider.h"
#include "platform/shell_icons.h"
#include "platform/window_chrome.h"
#include "platform/thumbnail_provider.h"
#include "platform/video_frame_provider.h"

#include <windows.h>
#include <shellapi.h>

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

    // 7. 删除语义：永久删除必须"真的没了且不进回收站"，移到回收站必须进回收站。
    //    回收站用 Shell 自己的账本 SHQueryRecycleBinW 读——比翻 $Recycle.Bin 目录可靠，
    //    也不依赖具体用户的 SID 目录名。
    {
        const auto recycleItemCount = []() -> qint64 {
            SHQUERYRBINFO info{};
            info.cbSize = sizeof(info);
            if (SUCCEEDED(SHQueryRecycleBinW(nullptr, &info))) {
                return static_cast<qint64>(info.i64NumItems);
            }
            return -1;
        };

        QDir().mkpath(base + QStringLiteral("/del/tree/inner"));
        {
            QFile plain(base + QStringLiteral("/del/plain.txt"));
            plain.open(QIODevice::WriteOnly);
            plain.write("x");
            plain.close();
        }
        {
            QFile readOnly(base + QStringLiteral("/del/tree/inner/readonly.txt"));
            readOnly.open(QIODevice::WriteOnly);
            readOnly.write("x");
            readOnly.close();
            // 只读属性：永久删除要自己摘掉再删。用户已经在确认框里点过"永久删除"了，
            // 因为一个属性而失败等于把责任又推回给用户。
            readOnly.setPermissions(QFileDevice::ReadOwner);
        }

        const qint64 before = recycleItemCount();
        runAndWait([&]() {
            ops.removePermanently({base + QStringLiteral("/del/plain.txt"),
                                   base + QStringLiteral("/del/tree")});
        });
        check(!QFile::exists(base + QStringLiteral("/del/plain.txt")),
              QStringLiteral("removePermanently 删掉文件"));
        check(!QDir(base + QStringLiteral("/del/tree")).exists(),
              QStringLiteral("removePermanently 递归删掉含只读文件的目录"));

        const qint64 afterPermanent = recycleItemCount();
        if (before < 0 || afterPermanent < 0) {
            qInfo().noquote() << "[SKIP] SHQueryRecycleBin 不可用，跳过回收站计数断言";
        } else {
            check(afterPermanent == before, QStringLiteral("永久删除不进回收站"));
        }

        {
            QFile toTrash(base + QStringLiteral("/del/trash-me.txt"));
            toTrash.open(QIODevice::WriteOnly);
            toTrash.write("x");
            toTrash.close();
        }
        runAndWait([&]() { ops.trash({base + QStringLiteral("/del/trash-me.txt")}); });
        check(!QFile::exists(base + QStringLiteral("/del/trash-me.txt")),
              QStringLiteral("trash 移走文件"));
        if (before >= 0) {
            const qint64 afterTrash = recycleItemCount();
            check(afterTrash > afterPermanent,
                  QStringLiteral("trash 的文件进了回收站（该卷若禁用回收站此项会失败）"));
        }
    }

    // 8. 清理
    runAndWait([&]() { ops.removePermanently({base}); });
    check(!QDir(base).exists(), QStringLiteral("removePermanently 清理临时目录"));

    qInfo().noquote() << (g_failures == 0 ? "SELF-TEST: ALL PASSED"
                                          : QStringLiteral("SELF-TEST: %1 FAILED").arg(g_failures));
    return g_failures == 0 ? 0 : 1;
}

/// 全盘搜索的命令行验证入口：不依赖窗口，把查询串原样交给 Everything 并打印命中，
/// 用于开发期和 CI 里确认 IPC 链路与查询语法都通。
int runSearch(const QStringList &roots, const QString &query, int limit)
{
    SearchIndex index;
    if (!roots.isEmpty()) {
        index.setRoots(roots);
    }

    QElapsedTimer timer;
    timer.start();
    index.build();
    const qint64 probeMs = timer.elapsed();
    if (index.state() != SearchIndex::Ready) {
        qWarning().noquote() << QStringLiteral("[search] %1").arg(index.statusText());
        return 1;
    }

    qInfo().noquote() << QStringLiteral("[search] total=%1 probeMs=%2 status=%3")
                             .arg(index.entryCount())
                             .arg(probeMs)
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
    qInfo().noquote() << QStringLiteral("[search] hits=%1 queryMs=%2")
                             .arg(hits.size())
                             .arg(queryMs);

    return (index.state() == SearchIndex::Ready && !hits.isEmpty()) ? 0 : 1;
}

} // namespace

int main(int argc, char *argv[])
{
    QGuiApplication app(argc, argv);
    app.setApplicationName(QStringLiteral("Bosun"));
    app.setApplicationDisplayName(QStringLiteral("Bosun"));
    app.setOrganizationName(QStringLiteral("Crequency"));
    app.setApplicationVersion(QStringLiteral("0.3.0"));
    app.setWindowIcon(QIcon(QStringLiteral(":/qt/qml/Bosun/assets/logo/bosun.ico")));

    // 日志与崩溃捕获要在任何业务代码之前装好：WIN32 子系统没有控制台，qWarning 默认直接丢失。
    bosun::platform::initializeLogging();
    bosun::platform::installCrashHandler(app.applicationVersion());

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
        QStringLiteral("Run this query through Everything, print hits and exit."),
        QStringLiteral("query"));
    QCommandLineOption searchRootOption(
        QStringLiteral("search-root"),
        QStringLiteral("Restrict the search to this directory (repeatable)."),
        QStringLiteral("dir"));
    QCommandLineOption demoPreviewOption(
        QStringLiteral("demo-preview"),
        QStringLiteral("Attach the native preview host for this file at startup."),
        QStringLiteral("file"));
    QCommandLineOption demoSearchOption(
        QStringLiteral("demo-search"),
        QStringLiteral("Pre-fill the search box with this text at startup (verification aid)."),
        QStringLiteral("text"));
    QCommandLineOption demoDeleteConfirmOption(
        QStringLiteral("demo-delete-confirm"),
        QStringLiteral("Open the permanent-delete confirmation dialog at startup with sample "
                       "entries (layout verification aid; never deletes anything)."));
    QCommandLineOption debugPipeOption(
        QStringLiteral("debug-pipe"),
        QStringLiteral("Listen on this local named pipe for in-process UI automation commands."),
        QStringLiteral("name"));
    QCommandLineOption pathOption(
        QStringLiteral("path"),
        QStringLiteral("Startup directory; skips session restore and session saving "
                       "(automated UI tests must stay inside a scratch directory)."),
        QStringLiteral("dir"));
    QCommandLineOption micaOption(
        QStringLiteral("mica"),
        QStringLiteral("Enable the Windows 11 system backdrop (Mica). This needs a layered "
                       "window, which costs the native minimize/maximize animations."));
    QCommandLineOption noMicaOption(
        QStringLiteral("no-mica"),
        QStringLiteral("Deprecated alias for the default: no system backdrop."));
    QCommandLineOption nativeFrameOption(
        QStringLiteral("native-frame"),
        QStringLiteral("Keep the native Windows title bar instead of the custom frameless one "
                       "(escape hatch for comparison and broken window managers)."));
    QCommandLineOption noCrashHelperOption(
        QStringLiteral("no-crash-helper"),
        QStringLiteral("Do not start CrashHelper.exe (the crash watchdog) for this session; "
                       "used by automated tests and CI."));
    QCommandLineOption crashTestOption(
        QStringLiteral("crash-test"),
        QStringLiteral("DEV ONLY: trigger a crash after ~1.5s to verify the crash reporter. "
                       "One of: access, terminate, fatal."),
        QStringLiteral("kind"));
    parser.addOption(shotOption);
    parser.addOption(selfTestOption);
    parser.addOption(viewOption);
    parser.addOption(demoMenuOption);
    parser.addOption(searchOption);
    parser.addOption(searchRootOption);
    parser.addOption(demoPreviewOption);
    parser.addOption(pathOption);
    parser.addOption(demoSearchOption);
    parser.addOption(demoDeleteConfirmOption);
    parser.addOption(debugPipeOption);
    parser.addOption(micaOption);
    parser.addOption(noMicaOption);
    parser.addOption(nativeFrameOption);
    parser.addOption(noCrashHelperOption);
    parser.addOption(crashTestOption);
    parser.process(app);

    // 看门狗必须在崩溃测试之前起来：它要在本进程退出后才判断要不要弹窗。
    if (!parser.isSet(noCrashHelperOption)) {
        bosun::platform::launchCrashHelper();
    }
    const QString crashTest = parser.value(crashTestOption);
    if (!crashTest.isEmpty()) {
        // 给日志/看门狗一点启动时间，再按参数触发对应崩溃；仅用于静默验证。
        QTimer::singleShot(1500, &app,
                           [crashTest]() { bosun::platform::runCrashTest(crashTest); });
    }

    if (parser.isSet(selfTestOption)) {
        return runSelfTest();
    }
    if (parser.isSet(searchOption)) {
        const int limit = 30;
        return runSearch(parser.values(searchRootOption), parser.value(searchOption), limit);
    }

    QQuickStyle::setStyle(QStringLiteral("FluentWinUI3"));
    qInfo().noquote() << "[Bosun] Qt Quick Controls style request: FluentWinUI3";

    // 默认自绘标题栏（frameless）：只有 frameless 窗口会被 Qt 建成分层窗口（逐像素 alpha），
    // 客户区才可能透明、Mica 才透得出来。--native-frame 保留系统标题栏，用于对照与异常回退。
    const bool framelessWindow = !parser.isSet(nativeFrameOption);

    // Mica 需要逐像素 alpha，Qt 只在开启 alpha buffer 时才把窗口建成分层窗口；
    // 系统窗口动画与分层窗口无关（见 docs/dev-notes.md 第 14 节），所以默认开启。
    // --screenshot 走 grabWindow，抓不到 DWM 合成出来的系统背景，固定关掉 backdrop。
    const bool micaRequested =
        !parser.isSet(noMicaOption) && !parser.isSet(shotOption)
        && bosun::platform::isBackdropSupported();

    // 透明窗口的 alpha buffer 只在创建第一个 QQuickWindow 时生效，必须赶在 QML 建窗之前打开。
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
    // 按路径取真实图标（.exe/.dll/.ico/.lnk 自带图标资源），见 shell_icon_path_provider.h。
    engine.addImageProvider(QStringLiteral("shell-icon-path"), new ShellIconPathProvider(256));
    engine.addImageProvider(QStringLiteral("thumbnail"), new ThumbnailProvider(128));
    // 视频静帧：image://videoframe/<encodeURIComponent(绝对路径)>，由 ffmpeg 抽帧（见 video_frame_provider.h）。
    engine.addImageProvider(QStringLiteral("videoframe"), new VideoFrameProvider(1280));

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
        // --path 也接受 Location URI（thispc: / recycle: / search:xxx / fs:C:/x），这样无鼠标验证
        // 与 CI 能直接把窗口开到虚拟位置；普通路径仍然正规化成绝对路径。
        const bool isLocationUri = bootPath.startsWith(QStringLiteral("fs:"))
                                   || bootPath.startsWith(QStringLiteral("thispc:"))
                                   || bootPath.startsWith(QStringLiteral("recycle:"))
                                   || bootPath.startsWith(QStringLiteral("search:"));
        if (!isLocationUri) {
            bootPath = QDir(bootPath).absolutePath();
        }
    }
    engine.rootContext()->setContextProperty(QStringLiteral("bootPath"), bootPath);
    engine.rootContext()->setContextProperty(QStringLiteral("demoSearch"),
                                            parser.value(demoSearchOption));
    engine.rootContext()->setContextProperty(QStringLiteral("demoDeleteConfirm"),
                                            parser.isSet(demoDeleteConfirmOption));
    engine.rootContext()->setContextProperty(QStringLiteral("debugPipe"),
                                            parser.value(debugPipeOption));
    engine.rootContext()->setContextProperty(QStringLiteral("framelessWindow"), framelessWindow);
    // 先按不透明建窗（避免半透明面板叠在还没上 backdrop 的窗口上），下发成功后再切半透明配色。
    engine.rootContext()->setContextProperty(QStringLiteral("micaEnabled"), false);

    // 面板不透明度按壁纸整体明暗自适应（见 wallpaper_tone.h）：亮壁纸更实、暗壁纸更透。
    // 只需要算一次：壁纸切换要重启才生效，换来的是渲染路径上零成本。
    const double wallpaperLuminance = bosun::platform::wallpaperLuminance();
    const double surfaceAlpha = bosun::platform::surfaceAlphaForLuminance(wallpaperLuminance);
    qInfo().noquote() << "[mica] wallpaper luminance:" << wallpaperLuminance
                      << "surface alpha:" << surfaceAlpha;
    engine.rootContext()->setContextProperty(QStringLiteral("surfaceAlpha"), surfaceAlpha);

    // 关于面板要不要做实时背景模糊，取决于渲染后端是不是真 GPU（见 gpu_info.h）。
    auto *graphicsInfo = new bosun::platform::GpuInfo(&app);
    engine.rootContext()->setContextProperty(QStringLiteral("graphicsInfo"), graphicsInfo);

    // 框选期间要能随时读到 Alt（拖动中手不动时 QML 拿不到修饰键）。
    auto *keyboard = new bosun::platform::KeyboardState(&app);
    engine.rootContext()->setContextProperty(QStringLiteral("keyboard"), keyboard);

    // 窗口创建后再下发 backdrop：先要原生 HWND，也要等 QML 把窗口色和 frameless flag 设好。
    QObject::connect(
        &engine, &QQmlApplicationEngine::objectCreated, &app,
        [micaRequested, &engine](QObject *object, const QUrl &) {
            auto *window = qobject_cast<QQuickWindow *>(object);
            if (window == nullptr) {
                return;
            }

            // 补系统窗口装饰（DWM 阴影 / 圆角 / Snap Layouts / 强调色边框）。
            // --native-frame 下函数会自己跳过装饰，但仍把 windowActive 接到 QML。
            const bool decorated = bosun::platform::enableSystemDecorations(window);
            qInfo().noquote() << "[chrome] system decorations:" << decorated;

            if (!micaRequested) {
                return;
            }
            const bool applied = bosun::platform::applySystemBackdrop(window);
            qInfo().noquote() << "[mica] backdrop applied:" << applied;
            if (!applied) {
                return;
            }
            window->setColor(Qt::transparent);
            engine.rootContext()->setContextProperty(QStringLiteral("micaEnabled"), true);
        },
        Qt::QueuedConnection);

    engine.loadFromModule("Bosun", "Main");

    // 关于面板的实时背景模糊依赖 GPU：软件后端下效果模块不生效，界面上会只剩一层暗色。
    if (!engine.rootObjects().isEmpty()) {
        if (auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().constFirst())) {
            graphicsInfo->attach(window);
        }
    }

    return app.exec();
}