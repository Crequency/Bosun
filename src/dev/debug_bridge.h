#pragma once

#include <QJSValue>
#include <QObject>
#include <QQuickWindow>
#include <QString>
#include <QtQml/qqmlregistration.h>

#include <memory>

/// 应用内调试接口：本地命名管道 + 一行一个 JSON 的请求/响应协议。
///
/// 鼠标与键盘事件直接注入 QQuickWindow 的事件链（QMouseEvent + QTest::keyClick），
/// 因此**不需要窗口在前台、也不占用系统鼠标**——自动化验证不再和用户抢设备。
///
/// 支持的命令（每行一个 JSON 对象）：
///   {"cmd":"ping"}                                              -> {"ok":true}
///   {"cmd":"state"}                                             -> 由 QML 注册的实现返回应用状态
///   {"cmd":"click","x":..,"y":..,"button":"left|right","modifier":"ctrl|shift|alt"}
///   {"cmd":"press"|"release","x":..,"y":..,"button":"left"}
///   {"cmd":"move","x":..,"y":..}                                拖动时按按住状态发 Move
///   {"cmd":"drag","from":[x,y],"to":[x,y],"steps":8}             按下 -> 中间 Move -> 抬起
///   {"cmd":"key","key":"Key_Return|Key_Escape|Key_F5","modifier":"ctrl"}  名字按 Qt::Key 枚举（QMetaEnum）
///   {"cmd":"type","text":"note-05"}                             逐字符输入
///   {"cmd":"resize","width":1200,"height":800}
///   {"cmd":"shot","path":"D:/Temp/x.png"}                       窗口截图（不含原生子窗口）
///   {"cmd":"clearRegion","region":"top|bottom"}              DEV ONLY：清一个分栏的选中（转给 QML 同一条函数）
///   {"cmd":"band","region":"top|bottom"}                     DEV ONLY：在该分栏跑一次真实框选（同上）
///   {"cmd":"zoom","delta":1|-1}                              DEV ONLY：视图缩放，与 Ctrl+滚轮同一条函数
///   {"cmd":"split","direction":"horizontal|vertical","from":"active"}  DEV ONLY：分栏，与 UI 分栏按钮同一条函数
///   {"cmd":"navigate","target":"fs:D:/Temp"}                 DEV ONLY：导航，与地址栏提交同一条函数
///   {"cmd":"quit"}
///
/// 坐标是窗口内逻辑像素；返回 {"ok":true,...} 或 {"ok":false,"error":"..."}。
class DebugBridge : public QObject
{
    Q_OBJECT
    QML_ELEMENT

public:
    explicit DebugBridge(QObject *parent = nullptr);
    ~DebugBridge() override;

    /// QML 侧传入 ApplicationWindow，事件注入的目标窗口。
    Q_INVOKABLE void attach(QQuickWindow *window);

    /// QML 侧注册一个返回 QVariantMap 的函数，state 命令会调用它。
    Q_INVOKABLE void setStateProvider(const QJSValue &provider);

    /// DEV ONLY：注册"探测命令处理器"，clearRegion 命令调用它。
    /// 无鼠标验证需要真实交互路径的行为（例如此电脑页"空白单击只清一区"）时用；
    /// 处理器由 QML 注入，C++ 只做转发，业务逻辑仍只有一份。
    Q_INVOKABLE void setProbeHandler(const QJSValue &handler);

    /// DEV ONLY：注册"缩放探针处理器"，zoom 命令调用它。
    /// 与 Ctrl+滚轮/快捷键走同一条 QML 处理函数（activePane.zoomStep），
    /// C++ 只转发 delta，避免在探针里再实现一份缩放逻辑。
    Q_INVOKABLE void setZoomHandler(const QJSValue &handler);

    /// DEV ONLY：注册"分栏探针处理器"，split 命令调用它。
    /// 走与 UI 分栏按钮同一条 QML 函数（splitPane），C++ 只转发 direction/from。
    Q_INVOKABLE void setSplitHandler(const QJSValue &handler);

    /// DEV ONLY：注册"导航探针处理器"，navigate 命令调用它。
    /// 走与地址栏提交同一条 QML 入口（activePane.navigate），用于断言虚拟位置切换。
    Q_INVOKABLE void setNavigateHandler(const QJSValue &handler);

    /// 监听命名管道，返回实际使用的名字；失败返回空串。
    Q_INVOKABLE QString start(const QString &pipeName);
    Q_INVOKABLE void stop();

signals:
    void commandHandled(const QString &cmd);

private:
    class Impl;
    std::unique_ptr<Impl> m_impl;
};
