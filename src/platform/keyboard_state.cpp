#include "platform/keyboard_state.h"

#include <QGuiApplication>

namespace bosun::platform {

KeyboardState::KeyboardState(QObject *parent)
    : QObject(parent)
{
}

bool KeyboardState::altPressed() const
{
    return QGuiApplication::queryKeyboardModifiers().testFlag(Qt::AltModifier);
}

bool KeyboardState::ctrlPressed() const
{
    return QGuiApplication::queryKeyboardModifiers().testFlag(Qt::ControlModifier);
}

bool KeyboardState::shiftPressed() const
{
    return QGuiApplication::queryKeyboardModifiers().testFlag(Qt::ShiftModifier);
}

} // namespace bosun::platform
