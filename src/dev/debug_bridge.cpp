#include "dev/debug_bridge.h"

#include "core/tabbed_directory.h"

#include <QCoreApplication>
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

} // namespace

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
