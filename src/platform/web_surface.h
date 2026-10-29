#pragma once

#include <QImage>
#include <QRect>
#include <QString>
#include <QStringList>
#include <QVariantMap>

#include <functional>
#include <memory>

/// 单一可移动的 WebView2 渲染面（ADR 0013 / P0 spike）。
///
/// 这个类只做「把一块 WebView2 嵌进我们窗口的指定矩形」这件事，不掺预览业务：
///  - 运行时 LoadLibraryW 加载 WebView2Loader.dll（MinGW 没有 SDK 的 import lib）；
///  - 手写 ABI 见 webview2_abi.h —— 槽位顺序来自 WebView2 SDK 的 IDL，不可删改；
///  - 自定义协议 bosun:// 由 add_WebResourceRequestedFilter + WebResourceRequested 拦截，
///    文件内容由宿主从 --web-root 读取，**支持 Range（206 + Content-Range）**；
///  - 快捷键挂在 ICoreWebView2Controller::add_AcceleratorKeyPressed（CoreWebView2 上没有这个事件）；
///  - put_Bounds 用物理像素；put_RasterizationScale 需要 ICoreWebView2Controller3。
///
/// 所有 WebView2 回调都在创建它的线程（GUI 线程）上派发，Qt 事件循环负责泵消息。
class WebSurface
{
public:
    WebSurface();
    ~WebSurface();

    WebSurface(const WebSurface &) = delete;
    WebSurface &operator=(const WebSurface &) = delete;

    /// 允许读取的目录（只允许该目录下的相对路径）。
    void setWebRoot(const QString &root);

    /// 在 parentHwnd 里创建 WebView2；boundsPx 是父窗口客户区物理像素。
    /// onReady 在首次导航完成（成功或失败）时回调。
    void start(HWND parentHwnd, const QRect &boundsPx, double rasterizationScale,
               std::function<void(bool ok, const QString &error)> onReady);

    void setBounds(const QRect &boundsPx);
    /// 返回 false 表示当前 Runtime 不支持 Controller3（DPI 会退化成由系统缩放）。
    bool setRasterizationScale(double scale);

    void navigate(const QString &uri);

    bool isReady() const;
    bool navigationFinished() const;
    bool navigationSucceeded() const;
    int webErrorStatus() const;

    /// 抓父窗口里 WebView 所在矩形（物理像素，屏幕坐标）；返回 nonBackgroundPercent 供探针判断。
    QImage capture(int *nonBackgroundPercent) const;

    QVariantMap probeReport() const;

    /// 关掉控制器并释放所有 COM/WinRT 引用（探针退出前调用，避免 WebView2 子进程滞留）。
    void shutdown();

    /// cpp 里的 COM 回调需要拿到实现；公开声明只是因为这点（同 pdf_render 的写法）。
    struct Private;

private:
    std::unique_ptr<Private> d;
};
