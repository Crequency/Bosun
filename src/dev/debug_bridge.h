#pragma once

#include <QJSValue>
#include <QObject>
#include <QQuickWindow>
#include <QString>
#include <QVariantMap>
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
///   {"cmd":"moveWindow","x":200,"y":120}                        DEV ONLY：挪窗口位置（窗口几何持久化验收用）
///   {"cmd":"maximize"} / {"cmd":"restoreDown"}                   DEV ONLY：最大化/还原（会话里最大化状态验收用）
///   {"cmd":"shot","path":"D:/Temp/x.png"}                       窗口截图（不含原生子窗口）
///   {"cmd":"selectByExt","ext":"png,txt,mp4"}                DEV ONLY：按扩展名批量选中（混选预览验收）
///   {"cmd":"sectionStep","kind":"image","delta":1}           DEV ONLY：分组预览翻页（与左右键同一条函数）
///   {"cmd":"addTab","target":"fs:D:/Temp"}                   DEV ONLY：在当前窗格新开页签（会话布局恢复验收）
///   {"cmd":"viewMode","mode":"details|icons"}                DEV ONLY：切换当前窗格视图模式（同上）
///   {"cmd":"clearRegion","region":"top|bottom"}              DEV ONLY：清一个分栏的选中（转给 QML 同一条函数）
///   {"cmd":"band","region":"top|bottom"}                     DEV ONLY：在该分栏跑一次真实框选（同上）
///   {"cmd":"zoom","delta":1|-1}                              DEV ONLY：视图缩放，与 Ctrl+滚轮同一条函数
///   {"cmd":"split","direction":"horizontal|vertical","from":"active"}  DEV ONLY：分栏，与 UI 分栏按钮同一条函数
///   {"cmd":"navigate","target":"fs:D:/Temp"}                 DEV ONLY：导航，与地址栏提交同一条函数
///   {"cmd":"openSettings"}                                   DEV ONLY：打开设置窗口
///   {"cmd":"setSetting","key":"view.showHidden","value":true} DEV ONLY：写一项设置（与控件同一条路径）
///   {"cmd":"settingsPage","page":"scroll"}                   DEV ONLY：切换设置分类（出图用）
///   {"cmd":"videoProbe","waitMs":1000}                       DEV ONLY：让 QML 起播当前视频，等 waitMs 后
///                                                            采样 mediaStatus/playbackState/duration/position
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

    /// DEV ONLY：main.cpp 注入「只有 C++ 才知道的运行期状态」（生效的 micaEnabled、
    /// settings 快照、dataDir 等）。state 命令在 provider 没给这些字段时补齐。
    ///
    /// 为什么从这里注入而不是写进 QML 的 provider：像"mica 是否真的应用成功"取决于
    /// DWM/backdrop 支持，只有 main.cpp 知道；QML 的 provider 仍然是第一来源，
    /// 这里只补缺失字段，避免两处各维护一份真相。
    static void setRuntimeState(const QVariantMap &state);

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

    /// DEV ONLY：注册"删除确认探针处理器"，delete 命令调用它。
    /// 只走"是否需要确认 + 打开确认框"，不执行删除；确认后的执行仍由 UI 触发。
    Q_INVOKABLE void setDeleteHandler(const QJSValue &handler);

    /// DEV ONLY：滚轮探针处理器（scroll 命令）：注入一次滚轮到当前视图的滚动条。
    Q_INVOKABLE void setScrollHandler(const QJSValue &handler);

    /// DEV ONLY：搜索探针处理器（search 命令）：走与搜索框同一条查询。
    Q_INVOKABLE void setSearchHandler(const QJSValue &handler);

    /// DEV ONLY：选中探针处理器（select 命令）：走与单击同一套 selectOnly()。
    Q_INVOKABLE void setSelectHandler(const QJSValue &handler);

    /// DEV ONLY：框选探针处理器（bandSelect 命令）：按行号选中前 N 行并回报选中态。
    Q_INVOKABLE void setBandSelectHandler(const QJSValue &handler);


    /// 监听命名管道，返回实际使用的名字；失败返回空串。
    Q_INVOKABLE QString start(const QString &pipeName);
    Q_INVOKABLE void stop();

signals:
    void commandHandled(const QString &cmd);

private:
    class Impl;
    std::unique_ptr<Impl> m_impl;
};
