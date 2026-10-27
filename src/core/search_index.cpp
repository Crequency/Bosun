#include "core/search_index.h"

#include "core/file_utils.h"
#include "platform/everything_index.h"

#include <QDir>
#include <QLocale>
#include <QVariantMap>

#include <algorithm>
#include <limits>

namespace {

QString normalizedRoot(const QString &raw)
{
    QString path = raw.trimmed();
    if (path.isEmpty()) {
        return QString();
    }
    path = QDir::toNativeSeparators(path);
    if (path.size() == 2 && path.at(1) == QLatin1Char(':')) {
        path += QLatin1Char('\\');
    }
    return path;
}

QString formatCount(quint64 value)
{
    return QLocale().toString(qint64(value));
}

/// 把 roots 拼成 Everything 的 path:"..." 过滤子句。
///
/// 只在 roots 非空时拼，而且用户输入原样保留、不加引号：加引号会把 "a b" 从「两个词 AND」
/// 变成「一个短语」，语义就变了。多个根用 | 连（实测 Everything 1.4.1 支持）。
/// 路径里不可能出现双引号（NTFS 文件名禁止），所以这里的引号不会被内容破坏。
QString composeQuery(const QString &text, const QStringList &roots)
{
    if (roots.isEmpty()) {
        return text;
    }
    QStringList filters;
    filters.reserve(roots.size());
    for (const QString &root : roots) {
        filters.append(QStringLiteral("path:\"%1\"").arg(root));
    }
    return text + QLatin1Char(' ') + filters.join(QLatin1Char('|'));
}

} // namespace

SearchIndex::SearchIndex(QObject *parent)
    : QObject(parent)
    , m_everything(std::make_unique<bosun::platform::EverythingIndex>())
{
}

SearchIndex::~SearchIndex() = default;

void SearchIndex::setRoots(const QStringList &roots)
{
    QStringList normalized;
    for (const QString &root : roots) {
        const QString path = normalizedRoot(root);
        if (!path.isEmpty() && !normalized.contains(path)) {
            normalized.append(path);
        }
    }
    if (normalized == m_roots) {
        return;
    }
    m_roots = normalized;
    emit rootsChanged();
}

int SearchIndex::entryCount() const
{
    // Everything 的条目数是百万级，int 装不下就先夹住——它只用于状态栏展示。
    return int(std::min<quint64>(m_everything->totalItems(), quint64(std::numeric_limits<int>::max())));
}

void SearchIndex::build()
{
    if (m_everything->probe()) {
        m_routeText = m_everything->backendText();
        setState(Ready, QStringLiteral("Everything %1 · %2 项")
                            .arg(m_everything->version(), formatCount(m_everything->totalItems())));
        emit progressChanged();
        emit buildFinished(true);
        return;
    }

    m_routeText.clear();
    setState(Failed, QStringLiteral("未检测到 Everything 服务：全盘搜索不可用"
                                    "（请确认 Everything 已安装并正在运行）"));
    emit progressChanged();
    emit buildFinished(false);
}

QVariantList SearchIndex::query(const QString &text, int limit)
{
    QVariantList hits;
    const QString needle = text.trimmed();
    if (needle.isEmpty() || m_state != Ready) {
        return hits;
    }
    if (limit <= 0) {
        limit = 200;
    }
    limit = std::min(limit, 1000);

    QVector<bosun::platform::EverythingIndex::Hit> raw;
    QString error;
    if (!m_everything->query(composeQuery(needle, m_roots), limit, &raw, &error)) {
        // 运行期掉线：没有本地索引可退，只能把状态说清楚，等下一次 build() 重新探测
        // （Everything 重启后搜索就能自己恢复）。
        m_everything->invalidate();
        m_routeText.clear();
        setState(Failed, QStringLiteral("Everything 查询失败（%1）：全盘搜索暂时不可用").arg(error));
        return hits;
    }

    // Everything 给的顺序就是最终顺序：它已经按名字排好，再在本地重排只会让两边的观感不一致。
    hits.reserve(raw.size());
    for (const bosun::platform::EverythingIndex::Hit &hit : raw) {
        const qint64 size = hit.isDir ? 0 : qint64(hit.size);

        QVariantMap entry;
        entry.insert(QStringLiteral("path"), hit.path);
        entry.insert(QStringLiteral("name"), hit.name);
        entry.insert(QStringLiteral("isDir"), hit.isDir);
        entry.insert(QStringLiteral("size"), size);
        entry.insert(QStringLiteral("sizeText"),
                     hit.isDir ? QString()
                               : (hit.sizeKnown ? bosun::formatSize(size) : QStringLiteral("—")));
        hits.append(entry);
    }
    return hits;
}

void SearchIndex::setState(State state, const QString &status)
{
    const bool stateMoved = m_state != state;
    m_state = state;
    m_statusText = status;
    if (stateMoved) {
        emit stateChanged();
    }
    emit statusChanged();
}
