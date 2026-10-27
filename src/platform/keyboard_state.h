#pragma once

#include <QObject>
#include <QtQml/qqmlregistration.h>

namespace bosun::platform {

/// 键盘修饰键状态查询。
///
/// 跨 split 框选要求"随时松开 Alt 就取消扩展"，而 QML 只有在鼠标事件里才拿得到修饰键；
/// 拖动中手不动、只松 Alt 的情况就得靠轮询。QGuiApplication::queryKeyboardModifiers()
/// 读的是全局状态，正好够用。
class KeyboardState : public QObject
{
    Q_OBJECT

public:
    explicit KeyboardState(QObject *parent = nullptr);

    Q_INVOKABLE bool altPressed() const;
    Q_INVOKABLE bool ctrlPressed() const;
    Q_INVOKABLE bool shiftPressed() const;
};

} // namespace bosun::platform
