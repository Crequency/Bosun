#pragma once

#include <QChar>
#include <QString>

#include <mutex>
#include <vector>

namespace bosun {

/// 分块 char16 池：追加永远不产生「扩容拷贝」，所以内存占用≈实际数据量。
///
/// 为什么不用 std::vector<char16_t>：vector 的翻倍扩容在百万级下既留下最多 50% 的 capacity
/// 余量（实测 650 万条目时池占用 1.8 GB，而实际码元只有约 1.1 GB），扩容那一瞬间还要再翻倍
/// 做一次拷贝，把建索引的内存峰值也顶上去。分块池只多花最后一块的零头（每块 1 M 码元 = 2 MB）。
///
/// 约束：单个名字必须远小于块大小（NTFS 名字上限 255 码元，块 1 M 码元），所以名字不会被
/// 拆到两个块里，offset → 块号只需要一次右移。偏移是全局单调的 32 位序号。
class CharPool
{
public:
    CharPool() = default;
    ~CharPool();
    CharPool(const CharPool &) = delete;
    CharPool &operator=(const CharPool &) = delete;

    /// 追加一段码元，返回首码元的全局偏移。
    quint32 append(const char16_t *data, int length);

    /// 追加小写化后的码元（ASCII 走快路径，其余交给 QChar::toLower），返回全局偏移。
    quint32 appendLowered(const char16_t *data, int length);

    /// 把全局偏移映射回块内指针。
    const char16_t *at(quint32 offset) const
    {
        return m_blocks[offset >> kBlockShift] + (offset & kBlockMask);
    }

    /// 已经分配出去的码元数（不是分配到的块容量）。
    quint32 used() const { return m_size; }

    /// 已分配块的字节数，用于把内存数字写进 notes。
    quint64 bytes() const { return quint64(m_blocks.size()) * kBlockUnits * sizeof(char16_t); }

private:
    static constexpr quint32 kBlockShift = 20;
    static constexpr quint32 kBlockUnits = 1u << kBlockShift;
    static constexpr quint32 kBlockMask = kBlockUnits - 1;

    /// 保证当前尾块还能放下 length 个码元（放不下就开新块并把偏移对齐到块边界）。
    char16_t *reserveTail(int length);

    std::vector<char16_t *> m_blocks;
    quint32 m_size = 0;
};

/// 全盘索引的紧凑存储。
///
/// 百万级条目下最贵的字段是完整路径：一条 100 字符的路径占 200 字节，乘上一百万就是 200MB。
/// 所以这里只池化两类数据，条目本身只记偏移：
///   1. 目录全路径池 —— 目录路径只存一份，同一目录下的成千上万个文件共享它；
///   2. 名字池 —— 原始大小写一份给 UI 展示，小写一份给匹配（两池同偏移同长度）。
/// 条目的完整路径在 query() 命中时才拼接，而且只拼 limit 条，所以热点路径上没有字符串分配。
/// 小写池还有一个作用：匹配循环里不再逐条 QString::toLower（那会额外产生 32 字节/条的
/// QString 头和一次 malloc），可以直接在 char16 数组上线性扫描。
///
/// 建索引期的 add* 会被多个目录遍历线程并发调用，内部用单锁保护（临界区只做池追加）；
/// 查询期（items() / lowerNameAt() / itemPath()）是只读的，不加锁。
/// 条目与目录都用 32 位 id 索引，单次索引到 40 亿条之前不会溢出。
class SearchStorage
{
public:
    enum ItemFlag : quint8
    {
        ItemIsDir = 1u << 0,
        ItemSizeUnknown = 1u << 1, ///< USN 路线拿不到文件大小，展示层用占位符
    };

    struct Item
    {
        quint64 size = 0;     ///< 文件字节数；目录恒为 0
        quint32 nameOff = 0;  ///< 名字在名字池 / 小写名字池中的偏移（两池同步增长）
        quint32 nameLen = 0;  ///< 名字的 UTF-16 码元数
        quint32 dirId = 0;    ///< 目录项：自身 id；文件项：所在目录 id
        quint8 flags = 0;
    };

    struct Dir
    {
        quint32 pathOff = 0;
        quint32 pathLen = 0;
    };

    SearchStorage() = default;
    SearchStorage(const SearchStorage &) = delete;
    SearchStorage &operator=(const SearchStorage &) = delete;

    /// 登记一个根源目录（"C:\\"、"D:\\Projects"），返回目录 id。根源目录本身不占条目。
    quint32 addRootDirectory(const QString &nativePath);

    /// 在 parentDirId 下登记子目录（同时登记成可检索的目录条目），返回新目录 id。
    /// name 只在调用期间有效，内容会被拷进池。
    quint32 addDirectory(quint32 parentDirId, const char16_t *name, int nameLen);

    /// 把文件挂到 parentDirId 下。sizeKnown=false 表示大小拿不到（USN 路线）。
    void addFile(quint32 parentDirId, const char16_t *name, int nameLen, quint64 size, bool sizeKnown);

    quint32 itemCount() const { return quint32(m_items.size()); }
    quint32 directoryCount() const { return quint32(m_dirs.size()); }

    const std::vector<Item> &items() const { return m_items; }

    /// 第 index 条名字的小写形式（池内指针，不构造 QString），给 query 直接做码元扫描。
    const char16_t *lowerNameAt(quint32 index) const
    {
        return m_nameLowerPool.at(m_items[index].nameOff);
    }

    QString directoryPath(quint32 dirId) const;
    QString itemName(quint32 index) const;
    QString itemPath(quint32 index) const;

    /// 完整路径的码元数，纯算术不拼串——排序用的「路径短者优先」靠它。
    quint32 itemPathLength(quint32 index) const;

    bool itemIsDir(quint32 index) const { return (m_items[index].flags & ItemIsDir) != 0; }
    bool itemSizeKnown(quint32 index) const { return (m_items[index].flags & ItemSizeUnknown) == 0; }

    /// 池化存储本身占的字节数（含分块池的块余量与条目数组的扩容余量）。
    quint64 payloadBytes() const;

private:
    mutable std::mutex m_mutex;
    std::vector<Item> m_items;
    std::vector<Dir> m_dirs;
    CharPool m_namePool;      ///< 原始大小写，展示用
    CharPool m_nameLowerPool; ///< 小写，匹配用（与名字池同偏移同长度）
    CharPool m_dirPathPool;   ///< 目录全路径
    std::vector<char16_t> m_scratch; ///< addDirectory 拼接缓冲，跨调用复用
};

} // namespace bosun
