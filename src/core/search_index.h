#pragma once

#include <QObject>
#include <QString>
#include <QStringList>
#include <QVariantList>
#include <QtQml/qqmlregistration.h>

#include <memory>

namespace bosun::platform {
class EverythingIndex;
}

/// 全盘文件搜索：Everything 的薄客户端。
///
/// 产品决策：不再自建索引。Everything 已经在后台维护整盘索引，而且它的查询语法
/// （通配符 *.pdf、ext:pdf、path:、content:、! 排除、空格 AND、正则……）远比自己实现的
/// 子串匹配强。于是这里的职责只剩三件事：
///   1. build() 探测一次 Everything：可用即 Ready（界面显示版本与索引规模），
///      不可用即 Failed（界面显示「请确认 Everything 已安装并运行」这类能行动的话）；
///   2. query() 把用户输入**原样**交给 Everything —— 不转义、不加引号、不做本地二次过滤，
///      输入语义完全由 Everything 决定；只有 roots 非空时才拼 path:"..." 收窄范围；
///   3. 结果按 Everything 返回的顺序原样映射成 {path, name, isDir, size, sizeText}，
///      不重排，只做 limit 截断。
///
/// 代价是强依赖：没有 Everything 就没有全盘搜索。这是明确的产品取舍——比「两套后端两套排序、
/// 结果还不一致」诚实得多。build()/query() 都是同步的：探测 30 ms 量级，查询 25~35 ms
/// （Everything 自身就有约 15~30 ms 的延迟），失败有硬超时，不会把界面拖死。
class SearchIndex : public QObject
{
    Q_OBJECT
    QML_ELEMENT

    Q_PROPERTY(State state READ state NOTIFY stateChanged)
    Q_PROPERTY(QString statusText READ statusText NOTIFY statusChanged)
    Q_PROPERTY(int entryCount READ entryCount NOTIFY progressChanged)
    Q_PROPERTY(QStringList roots READ roots NOTIFY rootsChanged)
    Q_PROPERTY(QString routeText READ routeText NOTIFY statusChanged)

public:
    enum State { Idle, Ready, Failed };
    Q_ENUM(State)

    explicit SearchIndex(QObject *parent = nullptr);
    ~SearchIndex() override;

    State state() const { return m_state; }
    /// 可直接显示在搜索框下方的一句话：能连上时是「Everything 版本 · N 项」，
    /// 连不上时是「未检测到 Everything 服务：全盘搜索不可用（请确认…）」。
    QString statusText() const { return m_statusText; }
    /// 后端标识（"Everything 1.4.1.1032 IPC"）；不可用时为空。
    QString routeText() const { return m_routeText; }
    /// Everything 索引里的条目总数；未连上时为 0。
    int entryCount() const;
    QStringList roots() const { return m_roots; }

    /// 只保留这些目录下的结果（拼成 Everything 的 path:"..."）。传空列表等于全盘搜索。
    Q_INVOKABLE void setRoots(const QStringList &roots);
    /// 探测 Everything：可用 → Ready，否则 → Failed。同步完成，可反复调用
    /// （Everything 后来启动了就能恢复，内部有 5 s 冷却避免打断键入）。
    Q_INVOKABLE void build();

    /// 把查询串原样转交 Everything，最多 limit 条。
    /// 每个元素是 {path, name, isDir, size, sizeText} 的 QVariantMap，供 QML 直接绑定。
    Q_INVOKABLE QVariantList query(const QString &text, int limit = 200);

signals:
    void stateChanged();
    void statusChanged();      ///< statusText / routeText 变了
    void progressChanged();    ///< entryCount 变了（保留给状态栏绑定）
    void rootsChanged();
    void buildFinished(bool ok);

private:
    void setState(State state, const QString &status);

    State m_state = Idle;
    QString m_statusText;
    QString m_routeText;
    QStringList m_roots;
    std::unique_ptr<bosun::platform::EverythingIndex> m_everything;
};
