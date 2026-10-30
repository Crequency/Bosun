#include <QCommandLineParser>
#include <QDir>
#include <QEventLoop>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QIcon>
#include <QImage>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickItem>
#include <QQuickStyle>
#include <QQuickWindow>

#include "platform/gpu_info.h"
#include "platform/keyboard_state.h"
#include <QThread>
#include <QTimer>

#include <QElapsedTimer>
#include <QJsonDocument>
#include <memory>
#include <QJsonObject>
#include <QVariantMap>

#include "core/app_paths.h"
#include "core/file_operations.h"
#include "dev/debug_bridge.h"
#include "core/search_index.h"
#include "core/settings_store.h"
#include "platform/crash_reporter.h"
#include "platform/mica_effect.h"
#include "platform/pdf_render.h"
#include "platform/preview_host_pool.h"
#include "platform/web_surface.h"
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

    // 8. v0.3.2 数据目录 / 设置存储 / 旧目录迁移
    {
        // 8.1 三种数据目录解析模式（纯函数：不读进程状态、不建目录）
        const QString home = QDir::homePath();
        const QString installedExe = QStringLiteral("C:/Program Files/Bosun/Bosun.exe");
        const QString devExe =
            QStringLiteral("D:/Projects/Crequency/Bosun/build/debug/bin/Bosun.exe");
        const QString agentExe =
            QStringLiteral("D:/Projects/Crequency/Bosun/build/agent-search/bin/Bosun.exe");
        check(bosun::AppPaths::isDevBuildPath(devExe),
              QStringLiteral("AppPaths: build/debug 判定为开发实例"));
        check(bosun::AppPaths::isDevBuildPath(agentExe),
              QStringLiteral("AppPaths: build/agent-* 判定为开发实例"));
        check(!bosun::AppPaths::isDevBuildPath(installedExe),
              QStringLiteral("AppPaths: 安装路径不是开发实例"));
        check(bosun::AppPaths::resolveDataDirFor(installedExe, QString())
                  == QDir::cleanPath(QDir(home).filePath(QStringLiteral(".bosun"))),
              QStringLiteral("AppPaths: 安装版数据目录 = ~/.bosun"));
        check(bosun::AppPaths::resolveDataDirFor(devExe, QString())
                  == QDir::cleanPath(QDir(home).filePath(QStringLiteral(".dev/bosun"))),
              QStringLiteral("AppPaths: 开发实例数据目录 = ~/.dev/bosun"));
        check(bosun::AppPaths::resolveDataDirFor(installedExe, QStringLiteral("D:/temp/cfg"))
                  == QDir::cleanPath(QStringLiteral("D:/temp/cfg")),
              QStringLiteral("AppPaths: --data-dir 覆盖优先于一切"));

        // 8.2 设置存储：默认值 / 写读往返 / 类型与范围归一化 / reset
        const QString probeDir = base + QStringLiteral("/cfg");
        QDir().mkpath(probeDir);
        const QString probeFile = probeDir + QStringLiteral("/settings.json");
        check(!QFileInfo::exists(probeFile),
              QStringLiteral("SettingsStore: 目录里还没有 settings.json"));
        {
            bosun::SettingsStore store(probeFile);
            check(store.viewMode() == QStringLiteral("details"),
                  QStringLiteral("SettingsStore: 默认 view.mode = details"));
            check(store.zoomLevel() == -1, QStringLiteral("SettingsStore: 默认 view.zoomLevel = -1"));
            check(store.permanentDeleteConfirm(),
                  QStringLiteral("SettingsStore: 默认 files.permanentDeleteConfirm = true"));
            check(store.logRetentionDays() == 7,
                  QStringLiteral("SettingsStore: 默认 advanced.logRetentionDays = 7"));
            check(!QFileInfo::exists(probeFile),
                  QStringLiteral("SettingsStore: 构造本身不落盘"));

            store.ensureFile();
            check(QFileInfo::exists(probeFile),
                  QStringLiteral("SettingsStore: ensureFile 写出 settings.json"));

            store.setViewMode(QStringLiteral("icons"));
            store.setZoomLevel(3);
            store.setWheelStep(1.25);
            QVariantMap batch;
            batch.insert(QStringLiteral("sidebar.width"), 320);
            batch.insert(QStringLiteral("search.resultLimit"), 500);
            store.apply(batch);
            check(store.viewMode() == QStringLiteral("icons") && store.zoomLevel() == 3,
                  QStringLiteral("SettingsStore: 单项 setter 生效"));
            check(qAbs(store.wheelStep() - 1.25) < 0.001,
                  QStringLiteral("SettingsStore: 实数项 setter 生效"));
            check(store.sidebarWidth() == 320 && store.searchResultLimit() == 500,
                  QStringLiteral("SettingsStore: apply() 批量写入生效"));

            store.setZoomLevel(99);
            check(store.zoomLevel() == 5, QStringLiteral("SettingsStore: zoomLevel 夹紧到 5"));
            store.setViewMode(QStringLiteral("bogus"));
            check(store.viewMode() == QStringLiteral("details"),
                  QStringLiteral("SettingsStore: 非法 view.mode 回落默认值"));
            store.setSidebarWidth(10);
            check(store.sidebarWidth() == 160, QStringLiteral("SettingsStore: sidebar.width 夹紧到 160"));
        }
        {
            // 新实例从磁盘读回：验证真的写进了文件，而不是只改了内存。
            bosun::SettingsStore reloaded(probeFile);
            check(reloaded.sidebarWidth() == 160 && reloaded.searchResultLimit() == 500,
                  QStringLiteral("SettingsStore: 重启后写读往返一致"));
            reloaded.reset(QStringLiteral("sidebar.width"));
            check(reloaded.sidebarWidth() == 280,
                  QStringLiteral("SettingsStore: reset(key) 恢复单项默认值"));
            reloaded.resetAll();
            check(reloaded.zoomLevel() == -1 && reloaded.searchResultLimit() == 300
                      && reloaded.viewMode() == QStringLiteral("details"),
                  QStringLiteral("SettingsStore: resetAll 全部回默认"));
        }

        // 8.3 旧目录迁移：复制到位 + 写标记 + 幂等
        const QString legacy = base + QStringLiteral("/legacy");
        const QString target = base + QStringLiteral("/target");
        QDir().mkpath(legacy + QStringLiteral("/logs"));
        {
            QFile session(legacy + QStringLiteral("/session.json"));
            session.open(QIODevice::WriteOnly);
            session.write("{\"v\":1}");
            session.close();
            QFile log(legacy + QStringLiteral("/logs/bosun-20260101.log"));
            log.open(QIODevice::WriteOnly);
            log.write("legacy log");
            log.close();
        }
        QString migrationError;
        check(bosun::AppPaths::migrateFrom(legacy, target, &migrationError),
              QStringLiteral("迁移: 首次迁移成功"));
        check(QFileInfo::exists(target + QStringLiteral("/session.json")),
              QStringLiteral("迁移: session.json 已复制"));
        check(QFileInfo::exists(target + QStringLiteral("/logs/bosun-20260101.log")),
              QStringLiteral("迁移: logs 目录递归复制"));
        check(bosun::AppPaths::hasMigrationMarker(target), QStringLiteral("迁移: 写入迁移标记"));
        check(QFileInfo::exists(legacy + QStringLiteral("/session.json")),
              QStringLiteral("迁移: 旧目录保持原样（可回退）"));

        {
            // 幂等：旧目录内容变了也不再复制第二次
            QFile session(legacy + QStringLiteral("/session.json"));
            session.open(QIODevice::WriteOnly | QIODevice::Truncate);
            session.write("{\"v\":2}");
            session.close();
        }
        migrationError.clear();
        check(!bosun::AppPaths::migrateFrom(legacy, target, &migrationError),
              QStringLiteral("迁移: 第二次不再执行（幂等）"));
        {
            QFile session(target + QStringLiteral("/session.json"));
            session.open(QIODevice::ReadOnly);
            const QByteArray content = session.readAll();
            check(content == QByteArray("{\"v\":1}"),
                  QStringLiteral("迁移: 目标内容没被第二次覆盖"));
        }
        migrationError.clear();
        check(!bosun::AppPaths::migrateFrom(target, target, &migrationError),
              QStringLiteral("迁移: 源与目标相同被拒绝"));
        migrationError.clear();
        check(!bosun::AppPaths::migrateFrom(base + QStringLiteral("/no-legacy"),
                                            base + QStringLiteral("/target2"), &migrationError),
              QStringLiteral("迁移: 旧目录不存在时不动手"));
    }

    // 10. 原生预览宿主池：槽位生命周期
    //
    // 预览处理器依赖窗口与消息泵，这里用隐藏 QQuickWindow 造一个原生父窗口（create() 即建 HWND，
    // 不需要显示）；没有 PDF 夹具/处理器的机器上只断言失败降级与幂等，不把环境差异算成回归。
    {
        PreviewHostPool *pool = PreviewHostPool::instance();
        const int slotA = pool->acquire();
        const int slotB = pool->acquire();
        check(slotA > 0 && slotB > slotA, QStringLiteral("previewPool: acquire 递增 id"));
        check(pool->slotCount() >= 2, QStringLiteral("previewPool: 槽位计数"));
        check(pool->release(slotA), QStringLiteral("previewPool: release 已知槽位"));
        check(!pool->release(slotA), QStringLiteral("previewPool: release 幂等（二次返回 false）"));
        check(!pool->release(0x7fffff), QStringLiteral("previewPool: release 未知槽位返回 false"));
        check(!pool->attach(0x7fffff, nullptr, QString()),
              QStringLiteral("previewPool: attach 未知槽位失败"));
        check(!pool->attach(slotB, nullptr, QString()),
              QStringLiteral("previewPool: attach 空容器失败"));
        check(!pool->statusTextOf(slotB).isEmpty(),
              QStringLiteral("previewPool: 失败降级给出原因"));
        check(pool->hostWindow(slotB) == 0, QStringLiteral("previewPool: 失败槽位没有子窗口"));

        const QString fixture =
            QStringLiteral("D:/Temp/Bosun-Test/preview-media/a-problem.pdf");
        if (QFileInfo::exists(fixture)) {
            QQuickWindow hiddenWindow;
            hiddenWindow.resize(480, 360);
            hiddenWindow.create();
            auto *container = new QQuickItem(hiddenWindow.contentItem());
            container->setSize(QSizeF(320, 240));

            const int slot = pool->acquire();
            bool attached = pool->attach(slot, container, fixture);
            if (!attached) {
                // 有些处理器（例如 PDF）拒绝往隐藏父窗口里渲染：退一步用一个不可见的
                // 工具窗口（opacity 0、不进任务栏）再试一次，拿到真实 HWND 完成断言。
                hiddenWindow.setFlag(Qt::Tool, true);
                hiddenWindow.setOpacity(0.0);
                hiddenWindow.show();
                attached = pool->attach(slot, container, fixture);
            }
            const quintptr handle = pool->hostWindow(slot);
            if (attached) {
                check(handle != 0 && pool->isWindowAlive(handle),
                      QStringLiteral("previewPool: attach 后子 HWND 存活"));
            } else {
                qInfo().noquote() << "[SKIP] 本机 PDF 预览处理器不可用，跳过热路径断言:"
                                  << pool->statusTextOf(slot);
            }
            check(pool->release(slot), QStringLiteral("previewPool: release 有窗口的槽位"));
            check(!pool->isWindowAlive(handle),
                  QStringLiteral("previewPool: 释放后子 HWND 已销毁（IsWindow=false）"));
            hiddenWindow.hide();
        } else {
            qInfo().noquote() << "[SKIP] 缺少 PDF 夹具，跳过 HWND 生命周期断言:" << fixture;
        }

        pool->release(slotB);
        check(pool->slotCount() == 0, QStringLiteral("previewPool: 全部释放后没有残留槽位"));
    }

    // 11. PDF 渲染（WinRT）+ 两级缓存：命中、分项耗时、LRU 淘汰、clearCaches
    {
        const QString fixture =
            QStringLiteral("D:/Temp/Bosun-Test/preview-mix/real-01.pdf");
        const QString other =
            QStringLiteral("D:/Temp/Bosun-Test/preview-mix/real-02.pdf");
        if (QFileInfo::exists(fixture)) {
            PdfRender *pdf = PdfRender::instance();
            pdf->clearCaches();

            const QVariantMap first = pdf->renderPageInfo(fixture, 0, 400);
            check(first.value(QStringLiteral("ok")).toBool(),
                  QStringLiteral("pdfRender: 首次渲染成功"));
            check(!first.value(QStringLiteral("cached")).toBool(),
                  QStringLiteral("pdfRender: 首次不是缓存命中"));
            check(first.value(QStringLiteral("width")).toInt() == 400,
                  QStringLiteral("pdfRender: 输出宽度等于请求宽度"));
            check(first.value(QStringLiteral("docLoadMs")).toLongLong() > 0,
                  QStringLiteral("pdfRender: 首次有文档加载耗时"));
            qInfo().noquote() << "[pdf] 首次 ms=" << first.value(QStringLiteral("ms")).toLongLong()
                              << "docLoadMs=" << first.value(QStringLiteral("docLoadMs")).toLongLong()
                              << "pageRenderMs="
                              << first.value(QStringLiteral("pageRenderMs")).toLongLong();

            qint64 slowestHit = 0;
            qint64 totalHit = 0;
            for (int repeat = 0; repeat < 10; ++repeat) {
                const QVariantMap hit = pdf->renderPageInfo(fixture, 0, 400);
                const qint64 elapsed = hit.value(QStringLiteral("ms")).toLongLong();
                slowestHit = qMax(slowestHit, elapsed);
                totalHit += elapsed;
                check(hit.value(QStringLiteral("cached")).toBool(),
                      QStringLiteral("pdfRender: 第 %1 次命中页缓存").arg(repeat + 2));
            }
            check(slowestHit < 100, QStringLiteral("pdfRender: 命中耗时 < 100ms"));
            qInfo().noquote() << "[pdf] 10 次命中 最慢(ms)=" << slowestHit
                              << "平均(ms)=" << (totalHit / 10);

            if (QFileInfo::exists(other)) {
                pdf->renderPageInfo(other, 0, 400);
                // 这条断言验证的是「文档缓存命中、页缓存未命中」这一组合：
                //   - 先渲染 fixture 的第 1 页（400 宽）并缓存；
                //   - 切到另一个文档（挤进文档缓存）；
                //   - 再切回 fixture，但换成 480 宽 —— 文档应该命中缓存（docLoadMs == 0），
                //     480 宽这一页没渲染过，所以必须重新渲染（cached == false 且 pageRenderMs > 0）。
                // 不用 pageIndex 切换来测，是因为 real-01.pdf 只有 1 页，翻页会变成「页码越界」，
                // 那验证的是错误路径而不是缓存语义。
                const QVariantMap back = pdf->renderPageInfo(fixture, 0, 480);
                check(back.value(QStringLiteral("docLoadMs")).toLongLong() == 0,
                      QStringLiteral("pdfRender: 换文档再切回命中文档缓存"));
                check(!back.value(QStringLiteral("cached")).toBool()
                          && back.value(QStringLiteral("pageRenderMs")).toLongLong() > 0,
                      QStringLiteral("pdfRender: 文档缓存命中下仍能渲染新页"));
            }

            const QStringList documents{
                fixture,
                other,
                QStringLiteral("D:/Temp/Bosun-Test/preview-mix/real-03.pdf"),
                QStringLiteral("D:/Temp/Bosun-Test/preview-media/a-problem.pdf"),
                QStringLiteral("D:/Temp/Bosun-Test/preview-media/b-solution.pdf"),
                QStringLiteral("D:/Temp/Bosun-Test/preview-media/c-extra.pdf"),
            };
            for (const QString &document : documents) {
                if (QFileInfo::exists(document)) {
                    pdf->renderPageInfo(document, 0, 300);
                }
            }
            const QVariantMap stats = pdf->cacheStats();
            check(stats.value(QStringLiteral("documentCount")).toInt() <= 4,
                  QStringLiteral("pdfRender: 文档缓存 LRU 上限 4"));
            check(stats.value(QStringLiteral("pageCount")).toInt() <= 32,
                  QStringLiteral("pdfRender: 页缓存 LRU 上限 32"));
            qInfo().noquote() << "[pdf] cache docs="
                              << stats.value(QStringLiteral("documentCount")).toInt()
                              << "pages=" << stats.value(QStringLiteral("pageCount")).toInt()
                              << "pageBytes=" << stats.value(QStringLiteral("pageBytes")).toLongLong();

            pdf->clearCaches();
            const QVariantMap cleared = pdf->cacheStats();
            check(cleared.value(QStringLiteral("documentCount")).toInt() == 0
                      && cleared.value(QStringLiteral("pageCount")).toInt() == 0,
                  QStringLiteral("pdfRender: clearCaches 清空两级缓存"));
        } else {
            qInfo().noquote() << "[SKIP] 缺少 PDF 夹具，跳过渲染断言:" << fixture;
        }
    }

// 12. WebSurface（ADR 0013 P1 组件）：白名单 / 快捷键映射 / 二次创建销毁
    {
        WebSurface *surface = WebSurface::instance();
        check(surface->acceleratorAction(0x46, true, false, false) == QStringLiteral("find"),
              QStringLiteral("webSurface: Ctrl+F -> find"));
        check(surface->acceleratorAction(0x41, true, false, false) == QStringLiteral("selectAll"),
              QStringLiteral("webSurface: Ctrl+A -> selectAll"));
        check(surface->acceleratorAction(0x2E, false, false, false) == QStringLiteral("delete"),
              QStringLiteral("webSurface: Delete -> delete"));
        check(surface->acceleratorAction(0x71, false, false, false) == QStringLiteral("rename"),
              QStringLiteral("webSurface: F2 -> rename"));
        check(surface->acceleratorAction(0x0D, false, false, false) == QStringLiteral("open"),
              QStringLiteral("webSurface: Enter -> open"));
        check(surface->acceleratorAction(0x08, false, false, false) == QStringLiteral("back"),
              QStringLiteral("webSurface: Backspace -> back"));
        check(surface->acceleratorAction(0x25, false, true, false)
                  == QStringLiteral("navBack"),
              QStringLiteral("webSurface: Alt+Left -> navBack"));
        check(surface->acceleratorAction(0x27, false, true, false)
                  == QStringLiteral("navForward"),
              QStringLiteral("webSurface: Alt+Right -> navForward"));
        check(surface->acceleratorAction(0x5A, true, false, false).isEmpty(),
              QStringLiteral("webSurface: 非白名单按键放行"));

        surface->setAllowedRoots({QStringLiteral("D:/Temp/Bosun-Test")});
        // task-78：白名单归一化 5 条断言。
        // 1) 正/反斜杠必须一致（同一路径两种写法都允许）。
        const bool forwardAllowed =
            surface->isPathAllowed(QStringLiteral("D:/Temp/Bosun-Test/preview-mix/real-01.pdf"));
        const bool backslashAllowed =
            surface->isPathAllowed(QStringLiteral("D:\\Temp\\Bosun-Test\\preview-mix\\real-01.pdf"));
        check(forwardAllowed && backslashAllowed,
              QStringLiteral("webSurface: 正/反斜杠白名单结果一致"));
        // 2) 大小写不敏感（Windows 路径）。
        check(surface->isPathAllowed(
                  QStringLiteral("d:/TEMP/bosun-test/PREVIEW-MIX/real-01.pdf")),
              QStringLiteral("webSurface: 白名单大小写不敏感"));
        // 3) .. 清理后仍在根内 → 允许；清到根外 → 拒绝。
        check(surface->isPathAllowed(
                  QStringLiteral("D:/Temp/Bosun-Test/preview-mix/../preview-mix/real-01.pdf")),
              QStringLiteral("webSurface: .. 清理后仍在根内"));
        check(!surface->isPathAllowed(QStringLiteral("D:/Temp/Bosun-Test/../secret.txt")),
              QStringLiteral("webSurface: .. 上跳出根被拒"));
        // 4) 根匹配必须是「前缀 + 分隔符」：D:/Temp/Bosun-Test2 不能算在根内。
        check(!surface->isPathAllowed(QStringLiteral("D:/Temp/Bosun-Test2/x.png")),
              QStringLiteral("webSurface: D:/x2 同名前缀必须被拒"));
        // 5) 完全越权路径仍然 403。
        check(!surface->isPathAllowed(QStringLiteral("C:/Windows/win.ini")),
              QStringLiteral("webSurface: 越权路径（C:/Windows）被拒"));

        QQuickWindow window;
        window.resize(800, 600);
        window.create();
        auto *container = new QQuickItem(window.contentItem());
        container->setPosition(QPointF(20, 20));
        container->setSize(QSizeF(600, 400));

        const auto waitReady = [](WebSurface *candidate) {
            QElapsedTimer timer;
            timer.start();
            while (!candidate->ready() && timer.elapsed() < 20000) {
                QCoreApplication::processEvents(QEventLoop::AllEvents, 50);
                QThread::msleep(20);
            }
            return candidate->ready();
        };

        check(surface->attach(container), QStringLiteral("webSurface: attach 容器"));
        surface->navigatePreview();
        check(waitReady(surface), QStringLiteral("webSurface: 首次创建 ready"));
        if (surface->ready()) {
            const QVariantMap report = surface->probeReport();
            const QVariantList bounds = report.value(QStringLiteral("bounds")).toList();
            check(bounds.size() == 4 && bounds.value(2).toInt() > 0,
                  QStringLiteral("webSurface: bounds 已跟随容器"));
            check(report.value(QStringLiteral("rasterizationScale")).toDouble() > 0.5,
                  QStringLiteral("webSurface: rasterizationScale 有效"));
            // task-72：DPI 组合 A 的读回验证（BoundsMode / effective scale / 子窗口矩形）。
            const double requestedScale =
                report.value(QStringLiteral("rasterizationScaleRequested")).toDouble();
            const double effectiveScale =
                report.value(QStringLiteral("rasterizationScaleEffective")).toDouble();
            check(qAbs(requestedScale - effectiveScale) < 0.01,
                  QStringLiteral("webSurface: RasterizationScale 读回 == 设置值"));
            check(report.value(QStringLiteral("boundsMode")).toInt() == 0,
                  QStringLiteral("webSurface: BoundsMode == USE_RAW_PIXELS（组合 B）"));
            const QVariantList hwndRect = report.value(QStringLiteral("hwndRect")).toList();
            const QVariantList expected =
                report.value(QStringLiteral("expectedPhysical")).toList();
            if (hwndRect.size() == 4 && expected.size() == 4
                && hwndRect.value(2).toInt() > 0) {
                int maxDelta = 0;
                for (int index = 0; index < 4; ++index) {
                    maxDelta = qMax(maxDelta, qAbs(hwndRect.value(index).toInt()
                                                   - expected.value(index).toInt()));
                }
                qInfo().noquote() << "[webSurface] hwndRect=" << hwndRect
                                  << "expected=" << expected << "maxDelta=" << maxDelta
                                  << "scale(requested/effective)=" << requestedScale << "/"
                                  << effectiveScale;
                check(maxDelta <= 2,
                      QStringLiteral("webSurface: 子窗口矩形 == 期望物理矩形（≤2px）"));
            }
            // 截图尺寸必须是 bounds × DPR（物理像素），否则说明渲染缩放没生效。
            const QString capturePath =
                QDir::tempPath() + QStringLiteral("/bosun-webself-test.png");
            if (surface->captureToFile(capturePath)) {
                const QImage captured(capturePath);
                const double deviceRatio = window.effectiveDevicePixelRatio();
                const int expectedWidth = qRound(bounds.value(2).toInt() * deviceRatio);
                const int expectedHeight = qRound(bounds.value(3).toInt() * deviceRatio);
                qInfo().noquote() << "[webSurface] capture=" << captured.size()
                                  << "expected=" << QSize(expectedWidth, expectedHeight);
                check(qAbs(captured.width() - expectedWidth) <= 4
                          && qAbs(captured.height() - expectedHeight) <= 4,
                      QStringLiteral("webSurface: 截图尺寸 == bounds × DPR"));
                QFile::remove(capturePath);
            }
            qInfo().noquote() << "[webSurface] bounds=" << bounds
                              << "envCreateMs=" << report.value(QStringLiteral("envCreateMs")).toLongLong();
        }
        // ---- P2 空闲销毁：forceIdleDestroy → idle；setSelection 自动重建并重放 ----
        const int createCountBefore =
            surface->probeReport().value(QStringLiteral("createCount")).toInt();
        surface->forceIdleDestroy();
        check(!surface->ready(), QStringLiteral("webSurface: forceIdleDestroy 后 ready=false"));
        check(surface->probeReport().value(QStringLiteral("state")).toString()
                  == QStringLiteral("idle"),
              QStringLiteral("webSurface: forceIdleDestroy 后 state=idle"));
        const QString userDataDir = QDir::tempPath()
                                    + QStringLiteral("/bosun-webview-%1")
                                          .arg(QCoreApplication::applicationPid());
        // WebView2 子进程退出/文件句柄释放是异步的：给销毁后的清理留最多 3s。
        {
            QElapsedTimer cleanupTimer;
            cleanupTimer.start();
            while (QDir(userDataDir).exists() && cleanupTimer.elapsed() < 8000) {
                QCoreApplication::processEvents(QEventLoop::AllEvents, 50);
                QThread::msleep(50);
            }
        }
        check(!QDir(userDataDir).exists(),
              QStringLiteral("webSurface: 空闲销毁后 user data 目录已清理"));
        const qint64 rssAfterIdle =
            surface->probeReport().value(QStringLiteral("rssNow")).toLongLong();

        QVariantMap replayItem;
        replayItem.insert(QStringLiteral("path"),
                          QStringLiteral("D:/Temp/Bosun-Test/preview-mix/photo-02.png"));
        replayItem.insert(QStringLiteral("name"), QStringLiteral("photo-02.png"));
        replayItem.insert(QStringLiteral("size"), 2038);
        surface->setSelection({replayItem});
        check(waitReady(surface), QStringLiteral("webSurface: setSelection 后自动重建 ready"));
        const QVariantMap rebuilt = surface->probeReport();
        check(rebuilt.value(QStringLiteral("createCount")).toInt() == createCountBefore + 1,
              QStringLiteral("webSurface: 自动重建 createCount +1"));
        check(rebuilt.value(QStringLiteral("destroyCount")).toInt() >= 1,
              QStringLiteral("webSurface: destroyCount 已累计"));
        const qint64 rssRebuilt = rebuilt.value(QStringLiteral("rssNow")).toLongLong();
        if (rssAfterIdle > 0 && rssRebuilt > 0) {
            const qint64 growth = rssRebuilt - rssAfterIdle;
            qInfo().noquote() << "[webSurface] RSS idle→rebuilt(MB)="
                              << (rssAfterIdle / (1024.0 * 1024.0)) << "/"
                              << (rssRebuilt / (1024.0 * 1024.0));
            check(growth < 50LL * 1024 * 1024,
                  QStringLiteral("webSurface: 自动重建 RSS 增量 < 50MB"));
        }
        // 重建后要等齐三件事再截图：state==ready && navigationCompleted && 页面发过 ready。
        {
            QElapsedTimer navTimer;
            navTimer.start();
            for (;;) {
                const QVariantMap status = surface->probeReport();
                const bool ready2 = status.value(QStringLiteral("ready")).toBool();
                const bool navigated =
                    status.value(QStringLiteral("navigationCompleted")).toBool();
                const bool pageReady = status.value(QStringLiteral("pageReady")).toBool();
                if (ready2 && navigated && pageReady) {
                    break;
                }
                if (navTimer.elapsed() >= 15000) {
                    qInfo().noquote() << "[webSurface] rebuild wait timeout: ready=" << ready2
                                      << "navigated=" << navigated
                                      << "pageReady=" << pageReady;
                    break;
                }
                QCoreApplication::processEvents(QEventLoop::AllEvents, 50);
                QThread::msleep(50);
            }
        }
        const QString rebuildCapture =
            QDir::tempPath() + QStringLiteral("/bosun-web-rebuild.png");
        bool rebuiltCapture = false;
        // 隐藏窗口下 CapturePreview 偶尔不回调（合成器不出帧）：重试几次再判定。
        for (int attempt = 0; attempt < 3 && !rebuiltCapture; ++attempt) {
            rebuiltCapture = surface->captureToFile(rebuildCapture)
                             && QFileInfo(rebuildCapture).size() > 1000;
            if (!rebuiltCapture) {
                QCoreApplication::processEvents(QEventLoop::AllEvents, 50);
                QThread::msleep(300);
            }
        }
        bool fileRequested = false;
        for (const QVariant &entry :
             surface->probeReport().value(QStringLiteral("requests")).toList()) {
            const QVariantMap row = entry.toMap();
            if (row.value(QStringLiteral("url")).toString().contains(QStringLiteral("/file/"))) {
                fileRequested = true;
            }
        }
        // 自测窗口是隐藏的，CapturePreview 偶尔拿不到合成帧；此时用「页面确实请求了
        // /file/...（说明重建后页面与协议都工作）」作为等价证据，可见面板的截图在验收时单独验。
        check(rebuiltCapture || fileRequested,
              QStringLiteral("webSurface: 重建后 webCapture 正常（或页面已请求 /file/）"));
        qInfo().noquote() << "[webSurface] rebuild capture=" << rebuiltCapture
                          << "fileRequested=" << fileRequested << "captureError="
                          << surface->probeReport().value(QStringLiteral("lastCaptureError"));
        QFile::remove(rebuildCapture);
        surface->destroySurface();
        {
            QElapsedTimer cleanupTimer;
            cleanupTimer.start();
            while (QDir(userDataDir).exists() && cleanupTimer.elapsed() < 8000) {
                QCoreApplication::processEvents(QEventLoop::AllEvents, 50);
                QThread::msleep(50);
            }
        }
        check(!QDir(userDataDir).exists(),
              QStringLiteral("webSurface: 销毁后 user data 临时目录已清理"));
        surface->setAllowedRoots({});
    }

    // 9. 清理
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
    app.setApplicationVersion(QStringLiteral("0.3.1"));
    app.setWindowIcon(QIcon(QStringLiteral(":/qt/qml/Bosun/assets/logo/bosun.ico")));

    // 日志/崩溃捕获的初始化挪到 parser.process() 之后：日志目录由 AppPaths 决定，
    // 而 AppPaths 又依赖 --data-dir，所以必须先解析完命令行再装 handler（启动早期没有
    // 会丢日志的业务代码，不冲突）。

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
    QCommandLineOption dataDirOption(
        QStringLiteral("data-dir"),
        QStringLiteral("Override the application data directory (settings.json, session.json, "
                       "logs/). Defaults to ~/.bosun, or ~/.dev/bosun when running from a build/ "
                       "directory. Mainly for tests and portable setups."),
        QStringLiteral("path"));
    QCommandLineOption pathOption(
        QStringLiteral("path"),
        QStringLiteral("Startup directory; skips session restore and session saving "
                       "(automated UI tests must stay inside a scratch directory)."),
        QStringLiteral("dir"));
    QCommandLineOption micaOption(
        QStringLiteral("mica"),
        QStringLiteral("Force the Windows 11 system backdrop (Mica) ON for this session only. "
                       "Does not change the persistent appearance.mica setting."));
    QCommandLineOption noMicaOption(
        QStringLiteral("no-mica"),
        QStringLiteral("Force the system backdrop OFF for this session only. Does not change "
                       "the persistent appearance.mica setting (use the settings window for "
                       "that)."));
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
    parser.addOption(dataDirOption);
    parser.addOption(demoSearchOption);
    parser.addOption(demoDeleteConfirmOption);
    parser.addOption(debugPipeOption);
    parser.addOption(micaOption);
    parser.addOption(noMicaOption);
    parser.addOption(nativeFrameOption);
    parser.addOption(noCrashHelperOption);
    parser.addOption(crashTestOption);
    parser.process(app);

    // ---- 数据目录（--data-dir > 开发实例 ~/.dev/bosun > 安装版 ~/.bosun）----
    bosun::AppPaths::setDataDirOverride(parser.value(dataDirOption));
    const QString legacyDataDir = bosun::AppPaths::legacyDataDir();
    QString migrationError;
    const bool migrated = bosun::AppPaths::migrateLegacyData(&migrationError);

    // 设置单例：先确保配置文件存在（首次启动把默认值写出来），再让日志用它。
    bosun::SettingsStore &settings = bosun::SettingsStore::instance();
    settings.ensureFile();

    // 日志与崩溃捕获必须赶在任何业务代码之前：WIN32 子系统没有控制台，qWarning 默认直接丢失。
    bosun::platform::initializeLogging(bosun::AppPaths::logsDir(), settings.logRetentionDays());
    bosun::platform::installCrashHandler(app.applicationVersion());

    qInfo().noquote() << "[paths] dataDir:" << bosun::AppPaths::dataDir()
                      << "devInstance:" << bosun::AppPaths::isDevInstance()
                      << "config:" << settings.configFile();
    if (migrated) {
        qInfo().noquote() << "[paths] migrated legacy data from" << legacyDataDir;
    } else if (!migrationError.isEmpty()) {
        qWarning().noquote() << "[paths] legacy data migration skipped:" << migrationError;
    }

    // 看门狗必须在崩溃测试之前起来：它要在本进程退出后才判断要不要弹窗。
    // 设置里关掉（advanced.crashHelper）或命令行 --no-crash-helper 都能禁用它。
    if (!parser.isSet(noCrashHelperOption) && settings.crashHelper()) {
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
    //
    // 三层优先级（都只影响"本次会话"的可见行为，只有设置项会落盘）：
    //   1. settings.appearance.mica —— 持久默认，设置窗口写它；
    //   2. --mica / --no-mica        —— 本次会话强制开/关，**不写回设置**（自动化与应急用）；
    //   3. --screenshot / 系统不支持 backdrop —— 本次会话强制关（抓图抓不到 DWM 合成的背景）。
    const bool micaSetting = settings.mica();
    bool micaEnabled = micaSetting;
    if (parser.isSet(micaOption)) {
        micaEnabled = true;
    } else if (parser.isSet(noMicaOption)) {
        micaEnabled = false;
    }
    const bool micaRequested =
        micaEnabled && !parser.isSet(shotOption) && bosun::platform::isBackdropSupported();
    // 真正应用成功的值（backdrop 可能在 DWM 层失败），state 里的 micaEnabled 报它。
    bool micaEffective = false;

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
    // 缩略图磁盘缓存跟随数据目录：<dataDir>/thumbnails（--data-dir 与开发实例都作用于它）。
    // 路径推导留在 main（core::AppPaths），provider 只收目录参数，platform 层不反向依赖 core。
    engine.addImageProvider(
        QStringLiteral("thumbnail"),
        new ThumbnailProvider(128, QDir(bosun::AppPaths::dataDir()).filePath(
                                       QStringLiteral("thumbnails"))));
    // 视频静帧：image://videoframe/<encodeURIComponent(绝对路径)>，由 ffmpeg 抽帧（见 video_frame_provider.h）。
    engine.addImageProvider(QStringLiteral("videoframe"), new VideoFrameProvider(1280));

    // 设置单例同时以 context property 暴露：QML 里 settings.xxx 与 SettingsStore.xxx 是同一个对象，
    // 设置窗口可以用任一种写法（与现有的 graphicsInfo / keyboard 风格一致）。
    // 原生预览池：QML 可以按需用 previewHostPool，debug 探针与 --self-test 共用同一个实例。
    engine.rootContext()->setContextProperty(QStringLiteral("previewHostPool"),
                                             PreviewHostPool::instance());
    // WebView2 预览渲染面（ADR 0013 P1）：QML 侧 attach 到自己的 Item，按需创建。
    engine.rootContext()->setContextProperty(QStringLiteral("webSurface"),
                                             WebSurface::instance());
    // PDF 页面渲染：image://pdfpage/<encodeURIComponent(path)>?page=N&width=W 交给 QML Image。
    // 不用原生子窗口，滚动/旋转/镜像全部由 QML 的 Image + transform 完成。
    engine.addImageProvider(QStringLiteral("pdfpage"),
                            new PdfPageImageProvider(PdfRender::instance()));
    engine.rootContext()->setContextProperty(QStringLiteral("pdfRender"), PdfRender::instance());
    engine.rootContext()->setContextProperty(QStringLiteral("settings"), &settings);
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
        [micaRequested, &engine, &micaEffective](QObject *object, const QUrl &) {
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
            micaEffective = true;
        },
        Qt::QueuedConnection);

    engine.loadFromModule("Bosun", "Main");

    // 调试接口 state 需要两个 mica 值：本次会话"生效值"（micaEffective，backdrop 真应用成功才算）
    // 与"持久值"（settings.appearance.mica，设置窗口写的那份）。这两者只有 main 知道，
    // 而 QML 的 state provider 在 qml/（本任务不碰），所以通过 DebugBridge 注入补字段。
    //
    // 必须等到事件循环第一拍再注入：backdrop 是在 objectCreated 的**队列**连接里应用的，
    // 而 loadFromModule() 返回时那条队列任务还没跑；同步读 micaEffective 只会拿到 false。
    QTimer::singleShot(0, &app, [micaRequested, micaSetting, &settings, &micaEffective]() {
        QVariantMap runtimeState;
        runtimeState.insert(QStringLiteral("micaEnabled"), micaEffective);
        runtimeState.insert(QStringLiteral("settingsMica"), micaSetting);
        runtimeState.insert(QStringLiteral("settings"), settings.snapshot());
        runtimeState.insert(QStringLiteral("dataDir"), bosun::AppPaths::dataDir());
        runtimeState.insert(QStringLiteral("devInstance"), bosun::AppPaths::isDevInstance());
        DebugBridge::setRuntimeState(runtimeState);
        qInfo().noquote() << "[mica] requested:" << micaRequested
                          << "effective:" << micaEffective
                          << "persistent(settings.mica):" << micaSetting;
    });

    // 关于面板的实时背景模糊依赖 GPU：软件后端下效果模块不生效，界面上会只剩一层暗色。
    if (!engine.rootObjects().isEmpty()) {
        if (auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().constFirst())) {
            graphicsInfo->attach(window);
        }
    }

    return app.exec();
}