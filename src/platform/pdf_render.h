#pragma once

#include <QImage>
#include <QObject>
#include <QQuickImageProvider>
#include <QString>
#include <QVariantMap>

#include <memory>

/// PDF 页面渲染器（WinRT Windows.Data.Pdf，MinGW 走手写 ABI 调用）。
///
/// 为什么不再用 IPreviewHandler：原生子窗口不属于 Qt 场景，预览面板滚动时它不会跟着走
/// （用户实测），而且旋转/镜像只能靠重新渲染或 DWM 特效，做不到在 QML 里直接换 transform。
/// 用 WinRT 把页面渲染成位图交给 QML Image 之后：滚动、缩放、旋转、镜像全是 Qt 的事。
///
/// ## MinGW 下怎么调 WinRT（结论先写在这里，省得下个人再踩）
///  - MinGW 没有 C++/WinRT 头，SDK 的 winrt/*.h 也和 MinGW 的 rpcndr.h 冲突，所以这里
///    手写 ABI vtable（只写用到的方法，顺序来自 winmd 生成的 IDL）。
///  - 关键坑：IAsyncOperation 在 ABI 里不继承 IAsyncInfo（SDK 的 IAsyncOperation_impl
///    只继承 IInspectable，只有 put_Completed/get_Completed/GetResults），IAsyncInfo 是
///    requires 关系、必须单独 QueryInterface(IID_IAsyncInfo) 才能轮询状态；把 get_Status
///    摆在 IAsyncOperation 的 vtable 上会读到 get_Completed（永远是 0）。
///  - 轮询放在后台线程（RO_INIT_MULTITHREADED）里做：MTA 的完成回调不需要消息泵，
///    GUI 线程是 STA，直接同步等会卡住甚至等不到完成。
///  - 异步等待用 IAsyncInfo::get_Status 轮询（Started/Completed/Error），超时 15s。
///
/// ## 渲染链路
///  StorageFile.GetFileFromPathAsync → PdfDocument.LoadFromFileAsync → IPdfDocument
///  → GetPage → IPdfPage.RenderWithOptionsToStreamAsync(DestinationWidth)
///  → 内存 IStream 上的 IRandomAccessStream（shcore!CreateRandomAccessStreamOverStream）
///  → QImage::fromData(PNG)。
///
/// 失败降级：任何一步失败都返回空 QImage + 人话原因（QML 显示图标 + 原因），绝不抛异常。
///
/// ## 缓存（task-65）
///  - 文档缓存：键 = 归一化路径（小写 + 原生分隔符），LRU 4，值 = IPdfDocument* + pageCount；
///    命中时不再走 StorageFile/PdfDocument.LoadFromFileAsync（docLoadMs = 0）。
///  - 页位图缓存：键 = 路径 | 页号 | 目标宽度，LRU 32 张，且总字节上限 64 MB
///    （1600 宽的一页约 8-15 MB，只按张数限会吃几百 MB）；命中直接返回 QImage，
///    QImage 隐式共享，拷贝是 O(1)。
///  - 所有 WinRT 调用与缓存读写都在同一把 mutex 里（渲染本来就串行），文档对象在淘汰/
///    清空/析构时统一 Release，杜绝「缓存里 Release 掉、别处还在用」的竞争。
///  - 实测：命中 < 5 ms；首次整页 600-1000 ms（LoadFromFileAsync 占大头）。
class PdfRender : public QObject
{
    Q_OBJECT

public:
    explicit PdfRender(QObject *parent = nullptr);
    ~PdfRender() override;

    static PdfRender *instance();

    /// 同步渲染一页（内部在后台线程跑 WinRT，调用线程只等结果）。
    /// pageIndex 从 0 开始；targetWidth 是目标像素宽（0 = 页面原始宽度，上限 1600）。
    QImage renderPage(const QString &path, int pageIndex, int targetWidth, QString *error);

    /// 探针/状态栏用：渲染一页并返回 {ok, width, height, pageCount, ms, error}。
    Q_INVOKABLE QVariantMap renderPageInfo(const QString &path, int pageIndex, int targetWidth);

    Q_INVOKABLE QString lastError() const { return m_lastError; }
    Q_INVOKABLE int lastPageCount() const { return m_lastPageCount; }
    Q_INVOKABLE qint64 lastRenderMs() const { return m_lastRenderMs; }

    /// 缓存诊断：文档/页数量、累计字节、命中与未命中次数（自测与状态栏用）。
    Q_INVOKABLE QVariantMap cacheStats() const;
    /// 清空两级缓存（会 Release 所有缓存文档）。
    Q_INVOKABLE void clearCaches();

    /// 缓存状态实现（pdf_render.cpp）；公开声明只是因为 cpp 里的自由函数要拿它当参数。
    class Private;

signals:
    void statusChanged();

private:
    QString m_lastError;
    int m_lastPageCount = 0;
    qint64 m_lastRenderMs = 0;
    bool m_lastCached = false;
    qint64 m_lastDocLoadMs = 0;
    qint64 m_lastPageRenderMs = 0;
    std::unique_ptr<Private> d;
};

/// image://pdfpage/<percent-encoded path>?page=N&width=W
///
/// id 用 path 而不是页号索引：QML 里一个 Image 换文件只改 source，provider 无状态，
/// 缓存键天然是「文件 + 页 + 宽度」。宽度变化（窗口缩放）会触发重新渲染。
class PdfPageImageProvider : public QQuickImageProvider
{
public:
    explicit PdfPageImageProvider(PdfRender *render);

    QImage requestImage(const QString &id, QSize *size, const QSize &requestedSize) override;

private:
    PdfRender *m_render = nullptr;
};
