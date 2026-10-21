#include "core/search_storage.h"

#include <QDir>

#include <algorithm>

namespace bosun {

CharPool::~CharPool()
{
    for (char16_t *block : m_blocks) {
        delete[] block;
    }
}

char16_t *CharPool::reserveTail(int length)
{
    // 注意不能只判断「尾块剩余空间」：当上一块正好填满时，m_size 已经对齐到块边界，
    // 「尾块剩余」看起来是满的，其实那个块已经写完了，必须按块号判断要不要开新块。
    const quint32 blockIndex = m_size >> kBlockShift;
    if (blockIndex < quint32(m_blocks.size())) {
        const quint32 usedInBlock = m_size & kBlockMask;
        if (usedInBlock + quint32(length) <= kBlockUnits) {
            return m_blocks[blockIndex] + usedInBlock;
        }
        // 尾块放不下：补齐到块边界再开新块，保证 offset >> kBlockShift 永远能定位块。
        m_size += kBlockUnits - usedInBlock;
    }

    auto *block = new char16_t[kBlockUnits];
    m_blocks.push_back(block);
    return block;
}

quint32 CharPool::append(const char16_t *data, int length)
{
    if (data == nullptr || length <= 0) {
        return m_size;
    }
    char16_t *target = reserveTail(length);
    const quint32 offset = m_size;
    std::copy(data, data + length, target);
    m_size += quint32(length);
    return offset;
}

quint32 CharPool::appendLowered(const char16_t *data, int length)
{
    if (data == nullptr || length <= 0) {
        return m_size;
    }
    char16_t *target = reserveTail(length);
    const quint32 offset = m_size;
    for (int index = 0; index < length; ++index) {
        const char16_t unit = data[index];
        if (unit < 0x80) {
            // 绝大多数文件名是 ASCII，先走快路径；其余交给 Qt 的 Unicode 简单小写表。
            target[index] = (unit >= u'A' && unit <= u'Z') ? char16_t(unit + 32) : unit;
            continue;
        }
        const char32_t lowered = QChar::toLower(char32_t(unit));
        target[index] = lowered <= 0xFFFF ? char16_t(lowered) : unit;
    }
    m_size += quint32(length);
    return offset;
}

quint32 SearchStorage::addRootDirectory(const QString &nativePath)
{
    QString path = QDir::toNativeSeparators(nativePath);
    if (path.size() == 2 && path.at(1) == QLatin1Char(':')) {
        path += QLatin1Char('\\');
    }

    std::lock_guard<std::mutex> guard(m_mutex);
    Dir dir;
    dir.pathOff = m_dirPathPool.append(reinterpret_cast<const char16_t *>(path.utf16()),
                                       int(path.size()));
    dir.pathLen = quint32(path.size());
    m_dirs.push_back(dir);
    return quint32(m_dirs.size() - 1);
}

quint32 SearchStorage::addDirectory(quint32 parentDirId, const char16_t *name, int nameLen)
{
    std::lock_guard<std::mutex> guard(m_mutex);

    const Dir &parent = m_dirs[parentDirId];
    const char16_t *parentPath = m_dirPathPool.at(parent.pathOff);
    const bool needSeparator = parent.pathLen == 0 || parentPath[parent.pathLen - 1] != u'\\';

    m_scratch.clear();
    m_scratch.reserve(size_t(parent.pathLen) + size_t(nameLen) + 1);
    m_scratch.insert(m_scratch.end(), parentPath, parentPath + parent.pathLen);
    if (needSeparator) {
        m_scratch.push_back(u'\\');
    }
    m_scratch.insert(m_scratch.end(), name, name + nameLen);

    Dir dir;
    dir.pathOff = m_dirPathPool.append(m_scratch.data(), int(m_scratch.size()));
    dir.pathLen = quint32(m_scratch.size());
    m_dirs.push_back(dir);

    const quint32 dirId = quint32(m_dirs.size() - 1);
    Item item;
    item.nameOff = m_namePool.append(name, nameLen);
    item.nameLen = quint32(nameLen);
    item.dirId = dirId;
    item.flags = ItemIsDir;
    // 两个池必须保持同步：同一次追加在两边拿到同一个偏移。
    m_nameLowerPool.appendLowered(name, nameLen);
    m_items.push_back(item);
    return dirId;
}

void SearchStorage::addFile(quint32 parentDirId, const char16_t *name, int nameLen, quint64 size,
                            bool sizeKnown)
{
    std::lock_guard<std::mutex> guard(m_mutex);

    Item item;
    item.size = size;
    item.nameOff = m_namePool.append(name, nameLen);
    item.nameLen = quint32(nameLen);
    item.dirId = parentDirId;
    item.flags = sizeKnown ? quint8(0) : quint8(ItemSizeUnknown);
    m_nameLowerPool.appendLowered(name, nameLen);
    m_items.push_back(item);
}

QString SearchStorage::directoryPath(quint32 dirId) const
{
    const Dir &dir = m_dirs[dirId];
    return QString::fromUtf16(m_dirPathPool.at(dir.pathOff), dir.pathLen);
}

QString SearchStorage::itemName(quint32 index) const
{
    const Item &item = m_items[index];
    return QString::fromUtf16(m_namePool.at(item.nameOff), item.nameLen);
}

QString SearchStorage::itemPath(quint32 index) const
{
    const Item &item = m_items[index];
    QString path = directoryPath(item.dirId);
    if ((item.flags & ItemIsDir) != 0) {
        return path;
    }
    if (!path.endsWith(QLatin1Char('\\'))) {
        path += QLatin1Char('\\');
    }
    path += itemName(index);
    return path;
}

quint32 SearchStorage::itemPathLength(quint32 index) const
{
    const Item &item = m_items[index];
    const Dir &dir = m_dirs[item.dirId];
    if ((item.flags & ItemIsDir) != 0) {
        return dir.pathLen;
    }
    const bool hasSeparator
        = dir.pathLen > 0 && m_dirPathPool.at(dir.pathOff + dir.pathLen - 1)[0] == u'\\';
    return dir.pathLen + (hasSeparator ? 0u : 1u) + item.nameLen;
}

quint64 SearchStorage::payloadBytes() const
{
    return quint64(m_items.capacity()) * sizeof(Item) + quint64(m_dirs.capacity()) * sizeof(Dir)
           + m_namePool.bytes() + m_nameLowerPool.bytes() + m_dirPathPool.bytes();
}

} // namespace bosun
