#include "dev/debug_bridge.h"

#include <QCoreApplication>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QLocalServer>
#include <QLocalSocket>
#include <QMetaEnum>
#include <QMouseEvent>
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

} // namespace

class DebugBridge::Impl
{
public:
    QByteArray dispatch(const QByteArray &line, DebugBridge *self);

    QQuickWindow *window = nullptr;
    QJSValue stateProvider;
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
        const QVariant value = stateProvider.call().toVariant();
        reply.insert(u"ok"_s, true);
        reply.insert(u"state"_s, QJsonValue::fromVariant(value));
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
