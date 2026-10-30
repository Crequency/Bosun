#include "dev/debug_bridge.h"

#include "core/tabbed_directory.h"
#include "platform/preview_host_pool.h"
#include "platform/web_surface.h"

#include <QCoreApplication>
#include <QElapsedTimer>
#include <QEventLoop>
#include <QTimer>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QLocalServer>
#include <QLocalSocket>
#include <QMetaEnum>
#include <QMouseEvent>
#include <QQuickItem>
#include <QQuickWindow>
#include <QThread>
#include <QVariantMap>

#include <QtTest/QTest>

using namespace Qt::StringLiterals;

namespace {

Qt::MouseButton buttonFromString(const QString &name)
{
    if (name.compare(u"right"_s, Qt::CaseInsensitive) == 0) {
        return Qt::RightButton;
    }
    if (name.compare(u"middle"_s, Qt::CaseInsensitive) == 0) {
        return Qt::MiddleButton;
    }
    return Qt::LeftButton;
}

Qt::KeyboardModifiers modifiersFromString(const QString &name)
{
    Qt::KeyboardModifiers modifiers;
    for (const QString &token : name.split(u'+', Qt::SkipEmptyParts)) {
        const QString lower = token.trimmed().toLower();
        if (lower == u"ctrl"_s) {
            modifiers |= Qt::ControlModifier;
        } else if (lower == u"shift"_s) {
            modifiers |= Qt::ShiftModifier;
        } else if (lower == u"alt"_s) {
            modifiers |= Qt::AltModifier;
        }
    }
    return modifiers;
}

int keyFromString(const QString &name)
{
    const QMetaEnum meta = QMetaEnum::fromType<Qt::Key>();
    bool ok = false;
    const int value = meta.keyToValue(name.toUtf8().constData(), &ok);
    if (ok) {
        return value;
    }
    if (name.size() == 1) {
        const QChar ch = name.at(0).toUpper();
        if (ch.isLetter()) {
            return Qt::Key_A + (ch.unicode() - QChar('A').unicode());
        }
    }
    return Qt::Key_unknown;
}

/// 找「正在看这个 path」的 TabbedDirectory。
///
/// 状态由 QML 的 provider 提供，但 location 只有 C++ 侧知道（它挂在 TabbedDirectory 上，
/// 虚拟位置又根本没有文件系统路径可以反推）。所以 state 里的 location 在这里补：
/// 用 provider 报的 path 去匹配各窗格的 currentPath，找不到就退化成第一个窗格——
/// 调试接口是给自动化断言用的，宁可给一个可能不准的值，也不要让字段缺失。
///
/// 用 TabbedDirectory::instances() 而不是 window->findChildren：QML 里用 setParentItem
/// 挂上去的项不一定改变 QObject parent，实测 window 树下 639 个对象里一个都不是它。
TabbedDirectory *tabbedShowingPath(const QString &path)
{
    const QList<TabbedDirectory *> &candidates = TabbedDirectory::instances();
    if (candidates.isEmpty()) {
        return nullptr;
    }
    if (!path.isEmpty()) {
        for (TabbedDirectory *candidate : candidates) {
            if (candidate->currentPath() == path) {
                return candidate;
            }
        }
    }
    return candidates.first();
}

/// main.cpp 注入的运行期只读状态；只在 state 缺字段时补齐（QML 的 provider 优先）。
QVariantMap g_runtimeState;

/// 视频预览工具（qml/VideoPreviewTool.qml）在窗口树里的实例。
/// 它自包含（播放器、控制条、状态都在里面），所以调试接口按 objectName 找它，
/// 而不是让面板/主窗口层层转发——视频段归谁布局都不影响这条通路。
/// 沿可视化子树找 objectName：Loader 创建的项挂在 Loader 的 item 树上，
/// 但它的 QObject parent 未必是窗口的直接子对象，所以两条路都走一遍。
QQuickItem *findItemByName(QQuickItem *root, const QString &name)
{
    if (root == nullptr) {
        return nullptr;
    }
    if (root->objectName() == name) {
        return root;
    }
    const QList<QQuickItem *> children = root->childItems();
    for (QQuickItem *child : children) {
        if (QQuickItem *hit = findItemByName(child, name)) {
            return hit;
        }
    }
    return nullptr;
}

QObject *findVideoTool(QQuickWindow *window)
{
    if (window == nullptr) {
        return nullptr;
    }
    if (QObject *item = findItemByName(window->contentItem(), QStringLiteral("videoPreviewTool"))) {
        return item;
    }
    return window->findChild<QObject *>(QStringLiteral("videoPreviewTool"));
}

} // namespace

void DebugBridge::setRuntimeState(const QVariantMap &state)
{
    g_runtimeState = state;
}

class DebugBridge::Impl
{
public:
    QByteArray dispatch(const QByteArray &line, DebugBridge *self);

    QQuickWindow *window = nullptr;
    QJSValue stateProvider;
    QJSValue probeHandler;
    QJSValue zoomHandler;
    QJSValue splitHandler;
    QJSValue navigateHandler;
    QJSValue deleteHandler;
    QJSValue scrollHandler;
    QJSValue searchHandler;
    QJSValue selectHandler;
    QJSValue bandSelectHandler;
    QLocalServer *server = nullptr;
    QString pipeName;
    Qt::MouseButtons heldButtons = Qt::NoButton;
};

QByteArray DebugBridge::Impl::dispatch(const QByteArray &line, DebugBridge *self)
{
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(line, &parseError);
    QJsonObject reply;
    auto fail = [&reply](const QString &message) {
        reply.insert(u"ok"_s, false);
        reply.insert(u"error"_s, message);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    };

    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        return fail(u"invalid json"_s);
    }
    const QJsonObject request = document.object();
    const QString cmd = request.value(u"cmd"_s).toString();

    if (cmd == u"ping"_s) {
        reply.insert(u"ok"_s, true);
        reply.insert(u"pipe"_s, pipeName);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (!window) {
        return fail(u"no window attached"_s);
    }

    const auto syntheticMouse = [this](QEvent::Type type, const QPointF &pos,
                                      Qt::MouseButton button, Qt::MouseButtons buttons,
                                      Qt::KeyboardModifiers modifiers) {
        QMouseEvent event(type, pos, window->mapToGlobal(pos), button, buttons, modifiers);
        QCoreApplication::sendEvent(window, &event);
    };

    if (cmd == u"state"_s) {
        if (!stateProvider.isCallable()) {
            return fail(u"no state provider"_s);
        }
        QVariantMap state = stateProvider.call().toVariant().toMap();
        if (!state.contains(u"location"_s)) {
            if (TabbedDirectory *tabs = tabbedShowingPath(state.value(u"path"_s).toString())) {
                state.insert(u"location"_s, tabs->currentLocationUri());
            }
        }
        // C++ 侧的运行期状态（micaEnabled 生效值 / settings 快照 / dataDir 等）：
        // 只在 provider 没给同名键时补齐，QML 以后自己给了就以 QML 为准。
        for (auto it = g_runtimeState.constBegin(); it != g_runtimeState.constEnd(); ++it) {
            if (!state.contains(it.key())) {
                state.insert(it.key(), it.value());
            }
        }
        // 视频播放状态只有 VideoPreviewTool 自己知道（它是自包含组件，面板不转发）。
        // 按 objectName 从窗口树里取，省得让 Main.qml 去穿透面板的私有子对象。
        if (QObject *videoTool = findVideoTool(window)) {
            state.insert(u"videoStatus"_s, videoTool->property("statusText"));
            state.insert(u"videoPlaybackState"_s, videoTool->property("playbackStateText"));
            state.insert(u"videoDurationMs"_s, videoTool->property("durationMs"));
            state.insert(u"videoPositionMs"_s, videoTool->property("positionMs"));
            state.insert(u"videoPlaying"_s, videoTool->property("playing"));
            state.insert(u"videoPath"_s, videoTool->property("currentPath"));
            state.insert(u"videoError"_s, videoTool->property("playbackError"));
        } else {
            state.insert(u"videoStatus"_s, QStringLiteral("noTool"));
        }
        reply.insert(u"ok"_s, true);
        reply.insert(u"state"_s, QJsonValue::fromVariant(state));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"click"_s || cmd == u"press"_s || cmd == u"release"_s) {
        const QPointF pos(request.value(u"x"_s).toDouble(), request.value(u"y"_s).toDouble());
        const Qt::MouseButton button = buttonFromString(request.value(u"button"_s).toString());
        const Qt::KeyboardModifiers modifiers =
            modifiersFromString(request.value(u"modifier"_s).toString());
        if (cmd != u"release"_s) {
            syntheticMouse(QEvent::MouseButtonPress, pos, button, button, modifiers);
            heldButtons = button;
        }
        if (cmd != u"press"_s) {
            syntheticMouse(QEvent::MouseButtonRelease, pos, button, Qt::NoButton, modifiers);
            heldButtons = Qt::NoButton;
        }
        reply.insert(u"ok"_s, true);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"move"_s) {
        const QPointF pos(request.value(u"x"_s).toDouble(), request.value(u"y"_s).toDouble());
        syntheticMouse(QEvent::MouseMove,
                       pos,
                       Qt::NoButton,
                       heldButtons,
                       modifiersFromString(request.value(u"modifier"_s).toString()));
        reply.insert(u"ok"_s, true);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"drag"_s) {
        const QJsonArray from = request.value(u"from"_s).toArray();
        const QJsonArray to = request.value(u"to"_s).toArray();
        const int steps = qMax(1, request.value(u"steps"_s).toInt(8));
        if (from.size() != 2 || to.size() != 2) {
            return fail(u"drag needs from/to arrays"_s);
        }
        const QPointF start(from.at(0).toDouble(), from.at(1).toDouble());
        const QPointF end(to.at(0).toDouble(), to.at(1).toDouble());
        const Qt::MouseButton button = buttonFromString(request.value(u"button"_s).toString());
        const Qt::KeyboardModifiers modifiers =
            modifiersFromString(request.value(u"modifier"_s).toString());
        syntheticMouse(QEvent::MouseButtonPress, start, button, button, modifiers);
        for (int i = 1; i <= steps; ++i) {
            const qreal t = qreal(i) / qreal(steps);
            const QPointF pos = start + (end - start) * t;
            syntheticMouse(QEvent::MouseMove, pos, Qt::NoButton, button, modifiers);
        }
        syntheticMouse(QEvent::MouseButtonRelease, end, button, Qt::NoButton, modifiers);
        reply.insert(u"ok"_s, true);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"key"_s) {
        const int key = keyFromString(request.value(u"key"_s).toString());
        if (key == Qt::Key_unknown) {
            return fail(u"unknown key"_s);
        }
        QTest::keyClick(window, Qt::Key(key),
                        modifiersFromString(request.value(u"modifier"_s).toString()));
        reply.insert(u"ok"_s, true);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"type"_s) {
        const QString text = request.value(u"text"_s).toString();
        for (const QChar ch : text) {
            QTest::keyClick(window, ch.toLatin1());
        }
        reply.insert(u"ok"_s, true);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"maximize"_s || cmd == u"restoreDown"_s) {
        // DEV ONLY：最大化/还原。窗口按钮走的是原生 NC 命中区，测试里没法点，
        // 但"最大化状态要进会话"必须能验，所以给一条等价探针。
        if (cmd == u"maximize"_s) {
            window->showMaximized();
        } else {
            window->showNormal();
        }
        reply.insert(u"ok"_s, true);
        reply.insert(u"maximized"_s, window->visibility() == QWindow::Maximized);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"moveWindow"_s) {
        // 窗口位置探针：会话持久化验收要能"真的把窗口挪走"，再看 session.json 有没有记住。
        // 用 QWindow::setPosition（逻辑像素、虚拟桌面坐标），和用户拖动标题栏改的是同一个值。
        const int x = request.value(u"x"_s).toInt(window->x());
        const int y = request.value(u"y"_s).toInt(window->y());
        window->setPosition(x, y);
        reply.insert(u"ok"_s, true);
        reply.insert(u"x"_s, window->x());
        reply.insert(u"y"_s, window->y());
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"resize"_s) {
        window->resize(request.value(u"width"_s).toInt(window->width()),
                       request.value(u"height"_s).toInt(window->height()));
        reply.insert(u"ok"_s, true);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"shot"_s) {
        const QString path = request.value(u"path"_s).toString();
        const QImage image = window->grabWindow();
        const bool saved = !image.isNull() && image.save(path);
        if (!saved) {
            return fail(u"grab/save failed"_s);
        }
        reply.insert(u"ok"_s, true);
        reply.insert(u"path"_s, path);
        reply.insert(u"width"_s, image.width());
        reply.insert(u"height"_s, image.height());
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"openSettings"_s || cmd == u"setSetting"_s || cmd == u"settingsPage"_s) {
        // DEV ONLY：设置窗口探针。openSettings 打开窗口；setSetting 走与控件同一条 setValue()
        // （所以"探针写进去"和"用户点控件"落盘路径完全一致）；settingsPage 只切分类，用于出图。
        if (!probeHandler.isCallable()) {
            return fail(u"no probe handler"_s);
        }
        QJSValueList args;
        args << QJSValue(cmd);
        if (cmd == u"setSetting"_s) {
            const QString key = request.value(u"key"_s).toString();
            if (key.isEmpty()) {
                return fail(u"setSetting needs key"_s);
            }
            // 直接传 QVariant：bool/数字/字符串到了 QML 就是原生 JS 值，
            // 不用再拼一层 JSON 文本（拼过一次，结果 true 变成 {"v":true}，设置写不进去）。
            const QJsonValue value = request.value(u"value"_s);
            // 值统一序列化成 JSON 文本再传：QJSValue 没有从 QVariant 直接构造的重载，
            // 拼 {"v":...} 又会让 true 变成对象（上一版就栽在这）。用数组包一层再削掉方括号，
            // 得到的就是这个值本身的 JSON（true / 2.5 / "details" / {...}），QML 侧 JSON.parse 还原。
            const QJsonArray wrapper{value};
            const QByteArray serialized = QJsonDocument(wrapper).toJson(QJsonDocument::Compact);
            const QString valueText = QString::fromUtf8(serialized.mid(1, serialized.size() - 2));
            args << QJSValue(key) << QJSValue(valueText);
        } else if (cmd == u"settingsPage"_s) {
            args << QJSValue(request.value(u"page"_s).toString());
        }
        const QVariantMap result = probeHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"sectionStep"_s) {
        // DEV ONLY：分组模式翻页，与 pager 按钮 / 左右键同一条 QML stepSection()。
        if (!probeHandler.isCallable()) {
            return fail(u"no probe handler"_s);
        }
        QJSValueList args;
        args << QJSValue(cmd) << QJSValue(request.value(u"kind"_s).toString())
             << QJSValue(request.value(u"delta"_s).toInt(1));
        const QVariantMap result = probeHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"selectByExt"_s) {
        // DEV ONLY：按扩展名批量选中，用于多类型混选预览的静默验收（不模拟鼠标框选）。
        if (!probeHandler.isCallable()) {
            return fail(u"no probe handler"_s);
        }
        QJSValueList args;
        args << QJSValue(cmd) << QJSValue(request.value(u"ext"_s).toString());
        const QVariantMap result = probeHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"addTab"_s || cmd == u"viewMode"_s) {
        // DEV ONLY：页签与视图模式探针。布局恢复验收（两页签 + icons 视图）需要能造出这个状态，
        // 而禁止模拟鼠标，所以给两条转给 QML 的等价命令（QML 里调的就是按钮调的函数）。
        if (!probeHandler.isCallable()) {
            return fail(u"no probe handler"_s);
        }
        QJSValueList args;
        args << QJSValue(cmd);
        args << QJSValue(request.value(cmd == u"addTab"_s ? u"target"_s : u"mode"_s).toString());
        const QVariantMap result = probeHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"toolResize"_s || cmd == u"toolExpand"_s || cmd == u"imageTransform"_s) {
        // DEV ONLY：工具栈探针。toolResize {kind,delta}、toolExpand {kind}、
        // imageTransform {rotate|flipH|flipV|reset} —— 都转给 QML 里按钮同一条函数。
        if (!probeHandler.isCallable()) {
            return fail(u"no probe handler"_s);
        }
        QJSValueList args;
        args << QJSValue(cmd);
        if (cmd == u"toolResize"_s) {
            args << QJSValue(request.value(u"kind"_s).toString())
                 << QJSValue(request.value(u"delta"_s).toInt());
        } else if (cmd == u"toolExpand"_s) {
            args << QJSValue(request.value(u"kind"_s).toString());
        } else {
            QString op = u"reset"_s;
            int value = 0;
            if (request.contains(u"rotate"_s)) {
                op = u"rotate"_s;
                value = request.value(u"rotate"_s).toInt();
            } else if (request.contains(u"flipH"_s)) {
                op = u"flipH"_s;
            } else if (request.contains(u"flipV"_s)) {
                op = u"flipV"_s;
            }
            args << QJSValue(op) << QJSValue(value);
        }
        const QVariantMap result = probeHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"webCapture"_s) {
        // DEV ONLY：把 WebView 当前内容截成 PNG（WebView2 是子窗口，grabWindow 抓不到）。
        const QString path = request.value(u"path"_s).toString();
        if (path.isEmpty()) {
            return fail(u"webCapture needs a path"_s);
        }
        WebSurface *surface = WebSurface::instance();
        const bool ok = surface != nullptr && surface->captureToFile(path);
        reply.insert(u"ok"_s, ok);
        reply.insert(u"path"_s, path);
        if (!ok) {
            reply.insert(u"error"_s, QStringLiteral("capture failed (backend not ready?)"));
        }
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"webSelection"_s) {
        // DEV ONLY：把选择集直接推给 WebSurface（验证 /file/... 渲染与 150% 清晰度）。
        WebSurface *surface = WebSurface::instance();
        if (surface == nullptr) {
            return fail(u"no web surface"_s);
        }
        QVariantList items;
        const QJsonArray array = request.value(u"items"_s).toArray();
        for (const QJsonValue &value : array) {
            // 页面侧 app.js 期望 {path,name,size}（itemKey 用 path/name/size 去重），
            // 这里把纯路径补成对象，方便验证 /file/... 渲染。
            const QString path = value.toString();
            const QFileInfo info(path);
            QVariantMap item;
            item.insert(QStringLiteral("path"), QDir::fromNativeSeparators(path));
            item.insert(QStringLiteral("name"), info.fileName());
            item.insert(QStringLiteral("size"), static_cast<qlonglong>(info.size()));
            items.append(item);
        }
        surface->setSelection(items);
        reply.insert(u"ok"_s, true);
        reply.insert(u"count"_s, items.size());
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"webIdle"_s) {
        // DEV ONLY：空闲销毁控制。action=force 立刻销毁（等效 5 分钟无活动）；
        // action=status 只回状态（state/createCount/destroyCount/idleSinceMs/rssNow）。
        WebSurface *surface = WebSurface::instance();
        if (surface == nullptr) {
            return fail(u"no web surface"_s);
        }
        const QString action = request.value(u"action"_s).toString();
        if (action == u"force"_s) {
            surface->forceIdleDestroy();
        }
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s,
                     QJsonValue::fromVariant(surface->probeReport()));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"pdfThumbProbe"_s) {
        // DEV ONLY：PDF 封面渲染探针（首次/缓存命中两次耗时、PNG 字节数、页数）。
        WebSurface *surface = WebSurface::instance();
        if (surface == nullptr) {
            return fail(u"no web surface"_s);
        }
        const QString path = request.value(u"path"_s).toString();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(surface->pdfThumbProbe(path)));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"webProbe"_s) {
        // DEV ONLY：WebSurface 的自检报告（state/bounds/requests/commandCount/acceleratorCount）。
        // requests 里能看到页面实际请求的 /file/... 路径，用它断言"内容确实渲染了"。
        if (WebSurface *surface = WebSurface::instance()) {
            reply.insert(u"ok"_s, true);
            reply.insert(u"result"_s, QJsonValue::fromVariant(surface->probeReport()));
        } else {
            reply.insert(u"ok"_s, false);
            reply.insert(u"error"_s, QStringLiteral("no web surface"));
        }
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"webCommand"_s || cmd == u"webAccelerator"_s) {
        // DEV ONLY：模拟页面 → 宿主回传。command 带 name+payload，accelerator 只有 name；
        // 与真实 WebMessageReceived/AcceleratorKeyPressed 进同一条 QML 函数。
        if (!probeHandler.isCallable()) {
            return fail(u"no probe handler"_s);
        }
        const QString name = request.value(u"name"_s).toString();
        QVariantMap payload;
        if (cmd == u"webCommand"_s && request.contains(u"payload"_s)) {
            payload = request.value(u"payload"_s).toObject().toVariantMap();
        }
        QJSValueList args;
        args << QJSValue(cmd) << QJSValue(name)
             << QJSValue(QString::fromUtf8(QJsonDocument::fromVariant(payload)
                                           .toJson(QJsonDocument::Compact)));
        const QVariantMap result = probeHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"bandSynthetic"_s) {
        // DEV ONLY：绕过 Qt 事件，直接调 QML 里 MouseArea 会调的那三个函数
        // （bandPress → bandMove × N → bandRelease），用来把"事件层坏了"和
        // "bandPress 内部守卫坏了"分开。from/to 是视口像素坐标。
        if (!probeHandler.isCallable()) {
            return fail(u"no probe handler"_s);
        }
        QVariantMap spec;
        spec.insert(u"from"_s, request.value(u"from"_s).toVariant());
        spec.insert(u"to"_s, request.value(u"to"_s).toVariant());
        QJSValueList args;
        args << QJSValue(cmd)
             << QJSValue(QString::fromUtf8(QJsonDocument::fromVariant(spec)
                                           .toJson(QJsonDocument::Compact)));
        const QVariantMap result = probeHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"clearRegion"_s || cmd == u"band"_s) {
        // DEV ONLY：转给 QML 注入的处理器，保证测到的是"空白单击 / 框选"那条真实路径。
        if (!probeHandler.isCallable()) {
            return fail(u"no probe handler"_s);
        }
        const QString region = request.value(u"region"_s).toString();
        if (region != u"top"_s && region != u"bottom"_s) {
            return fail(u"region must be top|bottom"_s);
        }
        QJSValueList args;
        args << QJSValue(cmd == u"band"_s ? u"band"_s : u"clear"_s) << QJSValue(region);
        const QVariantMap result = probeHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"zoom"_s) {
        // DEV ONLY：视图缩放探针。delta = -1（缩小）/ +1（放大），
        // 交给 QML 注入的处理器——与 Ctrl+滚轮、Ctrl+= / Ctrl+- 是同一条函数。
        if (!zoomHandler.isCallable()) {
            return fail(u"no zoom handler"_s);
        }
        const int delta = request.value(u"delta"_s).toInt();
        if (delta != 1 && delta != -1) {
            return fail(u"delta must be 1 or -1"_s);
        }
        QJSValueList args;
        args << QJSValue(delta);
        const QVariantMap result = zoomHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"split"_s) {
        // DEV ONLY：分栏探针。direction = horizontal|vertical，from 缺省为 active。
        // 交给 QML 注入的 splitHandler —— 与 UI 分栏按钮是同一条 splitPane()。
        if (!splitHandler.isCallable()) {
            return fail(u"no split handler"_s);
        }
        const QString direction = request.value(u"direction"_s).toString();
        if (direction != u"horizontal"_s && direction != u"vertical"_s) {
            return fail(u"direction must be horizontal|vertical"_s);
        }
        const QString from = request.value(u"from"_s).toString();
        QJSValueList args;
        args << QJSValue(direction) << QJSValue(from.isEmpty() ? QStringLiteral("active") : from);
        const QVariantMap result = splitHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"navigate"_s) {
        // DEV ONLY：导航探针。与地址栏提交同一条 activePane.navigate()。
        if (!navigateHandler.isCallable()) {
            return fail(u"no navigate handler"_s);
        }
        const QString target = request.value(u"target"_s).toString();
        if (target.isEmpty()) {
            return fail(u"target is required"_s);
        }
        QJSValueList args;
        args << QJSValue(target);
        const QVariantMap result = navigateHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"delete"_s) {
        // DEV ONLY：删除确认探针。mode = trash|permanent；只走到确认框，不执行删除。
        if (!deleteHandler.isCallable()) {
            return fail(u"no delete handler"_s);
        }
        const QString mode = request.value(u"mode"_s).toString();
        if (mode != u"trash"_s && mode != u"permanent"_s) {
            return fail(u"mode must be trash|permanent"_s);
        }
        QJSValueList args;
        args << QJSValue(mode);
        const QVariantMap result = deleteHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"scroll"_s) {
        // DEV ONLY：滚轮探针。angle 为滚轮刻度（向上正、向下负，一格 120）。
        if (!scrollHandler.isCallable()) {
            return fail(u"no scroll handler"_s);
        }
        const int angle = request.value(u"angle"_s).toInt();
        QJSValueList args;
        args << QJSValue(angle);
        const QVariantMap result = scrollHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"search"_s) {
        // DEV ONLY：搜索探针。text 为空等于清空搜索；返回结果数与本轮生效的上限。
        if (!searchHandler.isCallable()) {
            return fail(u"no search handler"_s);
        }
        QJSValueList args;
        args << QJSValue(request.value(u"text"_s).toString());
        const QVariantMap result = searchHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"select"_s) {
        // DEV ONLY：选中探针。index 为行号；用于给删除确认探针准备确定的选中项。
        if (!selectHandler.isCallable()) {
            return fail(u"no select handler"_s);
        }
        QJSValueList args;
        args << QJSValue(request.value(u"index"_s).toInt());
        const QVariantMap result = selectHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"bandSelect"_s) {
        // DEV ONLY：框选探针。count 为要选中的行数；返回 selectedRows/accentBarRows/currentIndex。
        if (!bandSelectHandler.isCallable()) {
            return fail(u"no bandSelect handler"_s);
        }
        QJSValueList args;
        args << QJSValue(request.value(u"count"_s).toInt());
        const QVariantMap result = bandSelectHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"bandDragProbe"_s) {
        // DEV ONLY：框选拖拽探针。steps 步、每步 dy 像素；只调 QML 里的框选函数，不注入鼠标。
        if (!bandSelectHandler.isCallable()) {
            return fail(u"no bandSelect handler"_s);
        }
        QJSValueList args;
        args << QJSValue(request.value(u"steps"_s).toInt())
             << QJSValue(request.value(u"dy"_s).toInt());
        const QVariantMap result = bandSelectHandler.call(args).toVariant().toMap();
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s, QJsonValue::fromVariant(result));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"previewHostProbe"_s) {
        // DEV ONLY：多实例原生预览探针。count 个槽位同时挂 PDF，验证三件事：
        //   1) 每个槽位有独立的 IPreviewHandler / 子 HWND，且都 IsWindow；
        //   2) 容器移动后子窗口几何跟随（SetWindowPos 走同一条 applyGeometry 路径）；
        //   3) 释放一个槽位只销毁它自己的 HWND，其它槽位仍然存活。
        PreviewHostPool *pool = PreviewHostPool::instance();
        const int count = qBound(1, request.value(u"count"_s).toInt(2), 4);

        QStringList paths;
        const QJsonArray requestedPaths = request.value(u"paths"_s).toArray();
        for (const QJsonValue &value : requestedPaths) {
            paths.append(value.toString());
        }
        if (paths.isEmpty()) {
            paths << QStringLiteral("D:/Temp/Bosun-Test/preview-media/a-problem.pdf")
                  << QStringLiteral("D:/Temp/Bosun-Test/preview-media/b-solution.pdf")
                  << QStringLiteral("D:/Temp/Bosun-Test/preview-media/c-extra.pdf");
        }

        QQuickItem *content = window->contentItem();
        const qreal slotWidth = qMax(160.0, window->width() * 0.44);
        const qreal slotHeight = qMax(160.0, window->height() - 160.0);

        QList<QQuickItem *> containers;
        QList<int> ids;
        for (int index = 0; index < count; ++index) {
            auto *item = new QQuickItem(content);
            item->setPosition(QPointF(20.0 + index * (slotWidth + 12.0), 80.0));
            item->setSize(QSizeF(slotWidth, slotHeight));
            item->setClip(true);
            containers.append(item);
            const int id = pool->acquire();
            ids.append(id);
            pool->attach(id, item, paths.at(index % paths.size()));
        }

        const auto pump = [](int milliseconds) {
            QElapsedTimer timer;
            timer.start();
            while (timer.elapsed() < milliseconds) {
                QCoreApplication::processEvents(QEventLoop::AllEvents, 10);
                QThread::msleep(5);
            }
        };
        pump(700); // 给 IPreviewHandler 初始化的时间（跨进程处理器要消息泵）

        QJsonArray initial;
        for (int id : ids) {
            initial.append(QJsonValue::fromVariant(pool->slotInfo(id)));
        }

        // 几何跟随：把最后一个容器往下挪 24 逻辑像素，对应子窗口应跟着移动。
        QJsonObject moved;
        int movedId = 0;
        if (!containers.isEmpty()) {
            movedId = ids.last();
            containers.last()->setY(containers.last()->y() + 24.0);
            pump(250);
            moved = QJsonObject::fromVariantMap(pool->slotInfo(movedId));
        }

        // 释放第一个槽位：它的 HWND 必须销毁，其余槽位必须还活着。
        const int releasedId = ids.isEmpty() ? 0 : ids.first();
        const quintptr releasedHandle = pool->hostWindow(releasedId);
        const bool releaseReturned = pool->release(releasedId);
        const bool releasedStillAlive = pool->isWindowAlive(releasedHandle);

        QJsonArray remaining;
        for (int index = 1; index < ids.size(); ++index) {
            remaining.append(QJsonValue::fromVariant(pool->slotInfo(ids.at(index))));
        }
        const int slotCountAfterFirstRelease = pool->slotCount();

        for (int index = 1; index < ids.size(); ++index) {
            pool->release(ids.at(index));
        }
        for (QQuickItem *item : containers) {
            delete item;
        }

        reply.insert(u"ok"_s, true);
        reply.insert(u"count"_s, count);
        reply.insert(u"initial"_s, initial);
        reply.insert(u"movedId"_s, movedId);
        reply.insert(u"moved"_s, moved);
        reply.insert(u"releasedId"_s, releasedId);
        reply.insert(u"releasedHandle"_s, static_cast<double>(releasedHandle));
        reply.insert(u"releaseReturned"_s, releaseReturned);
        reply.insert(u"releasedStillAlive"_s, releasedStillAlive);
        reply.insert(u"remaining"_s, remaining);
        reply.insert(u"slotCountAfterFirstRelease"_s, slotCountAfterFirstRelease);
        reply.insert(u"slotCountAfterAll"_s, pool->slotCount());
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"videoProbe"_s) {
        // DEV ONLY：视频探针。先让组件起播，再用嵌套事件循环真的等 1 秒——播放位置靠
        // 解码线程 + 主线程回调推进，不转事件循环就永远是 0；最后采样一次返回。
        QObject *videoTool = findVideoTool(window);
        if (videoTool == nullptr) {
            return fail(u"no VideoPreviewTool in window tree"_s);
        }
        const QString source = videoTool->property("sourceUrl").toString();
        if (source.isEmpty()) {
            reply.insert(u"ok"_s, false);
            reply.insert(u"error"_s, u"no video selected"_s);
            return QJsonDocument(reply).toJson(QJsonDocument::Compact);
        }
        // 属性变化驱动组件里的 play()：QML 声明的方法没有可靠的 QMetaObject 入口。
        videoTool->setProperty("probePlayTick",
                               videoTool->property("probePlayTick").toInt() + 1);

        QEventLoop loop;
        const int waitMs = qBound(200, request.value(u"waitMs"_s).toInt(1000), 5000);
        QTimer::singleShot(waitMs, &loop, &QEventLoop::quit);
        loop.exec();

        const QString playbackError = videoTool->property("playbackError").toString();
        reply.insert(u"ok"_s, playbackError.isEmpty());
        reply.insert(u"source"_s, source);
        reply.insert(u"path"_s, videoTool->property("currentPath").toString());
        reply.insert(u"mediaStatus"_s, videoTool->property("statusText").toString());
        reply.insert(u"playbackState"_s, videoTool->property("playbackStateText").toString());
        reply.insert(u"duration"_s, videoTool->property("durationMs").toInt());
        reply.insert(u"position"_s, videoTool->property("positionMs").toInt());
        reply.insert(u"muted"_s, videoTool->property("muted").toBool());
        reply.insert(u"error"_s, playbackError);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"webSurfaceProbe"_s) {
        // DEV ONLY：WebView2 预览渲染面状态（白名单/请求日志/命令与快捷键计数）。
        reply.insert(u"ok"_s, true);
        reply.insert(u"result"_s,
                     QJsonValue::fromVariant(WebSurface::instance()->probeReport()));
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    if (cmd == u"quit"_s) {
        reply.insert(u"ok"_s, true);
        QMetaObject::invokeMethod(self, []() { QCoreApplication::quit(); }, Qt::QueuedConnection);
        return QJsonDocument(reply).toJson(QJsonDocument::Compact);
    }

    return fail(u"unknown cmd"_s);
}

DebugBridge::DebugBridge(QObject *parent)
    : QObject(parent)
    , m_impl(std::make_unique<Impl>())
{
}

DebugBridge::~DebugBridge()
{
    stop();
}

void DebugBridge::attach(QQuickWindow *window)
{
    m_impl->window = window;
}

void DebugBridge::setStateProvider(const QJSValue &provider)
{
    m_impl->stateProvider = provider;
}

void DebugBridge::setProbeHandler(const QJSValue &handler)
{
    m_impl->probeHandler = handler;
}

void DebugBridge::setZoomHandler(const QJSValue &handler)
{
    m_impl->zoomHandler = handler;
}

void DebugBridge::setSplitHandler(const QJSValue &handler)
{
    m_impl->splitHandler = handler;
}

void DebugBridge::setNavigateHandler(const QJSValue &handler)
{
    m_impl->navigateHandler = handler;
}

void DebugBridge::setDeleteHandler(const QJSValue &handler)
{
    m_impl->deleteHandler = handler;
}

void DebugBridge::setScrollHandler(const QJSValue &handler)
{
    m_impl->scrollHandler = handler;
}

void DebugBridge::setSearchHandler(const QJSValue &handler)
{
    m_impl->searchHandler = handler;
}

void DebugBridge::setSelectHandler(const QJSValue &handler)
{
    m_impl->selectHandler = handler;
}

void DebugBridge::setBandSelectHandler(const QJSValue &handler)
{
    m_impl->bandSelectHandler = handler;
}


QString DebugBridge::start(const QString &pipeName)
{
    stop();
    if (pipeName.isEmpty()) {
        return {};
    }

    m_impl->server = new QLocalServer(this);
    QLocalServer::removeServer(pipeName);
    if (!m_impl->server->listen(pipeName)) {
        qWarning().noquote() << "[debug] listen failed:" << m_impl->server->errorString();
        return {};
    }
    m_impl->pipeName = pipeName;

    connect(m_impl->server, &QLocalServer::newConnection, this, [this]() {
        while (QLocalSocket *socket = m_impl->server->nextPendingConnection()) {
            auto *buffer = new QByteArray;
            connect(socket, &QLocalSocket::disconnected, this, [buffer]() { delete buffer; });
            connect(socket, &QLocalSocket::readyRead, this, [this, socket, buffer]() {
                buffer->append(socket->readAll());
                for (;;) {
                    const int newline = buffer->indexOf(char(10));
                    if (newline < 0) {
                        break;
                    }
                    const QByteArray line = buffer->left(newline).trimmed();
                    buffer->remove(0, newline + 1);
                    if (line.isEmpty()) {
                        continue;
                    }
                    QByteArray reply = m_impl->dispatch(line, this);
                    reply.append(char(10));
                    socket->write(reply);
                    socket->flush();
                }
            });
            connect(socket, &QLocalSocket::disconnected, socket, &QLocalSocket::deleteLater);
        }
    });

    qInfo().noquote() << "[debug] listening on pipe:" << pipeName;
    return pipeName;
}

void DebugBridge::stop()
{
    if (m_impl->server) {
        m_impl->server->close();
        m_impl->server->deleteLater();
        m_impl->server = nullptr;
    }
}
