#pragma once

#include <QDateTime>
#include <QString>
#include <QtGlobal>

namespace bosun {

/// 单个目录项的最小信息集。枚举层负责填充，模型层负责展示。
struct FileEntry
{
    QString name;
    QString path;
    qint64 size = 0;
    QDateTime modified;
    QDateTime created;
    quint32 attributes = 0;
    bool isDir = false;
    bool isHidden = false;
    bool isSymlink = false;
    bool isDrive = false;
    QString extension; ///< 小写、不含点；目录为空
};

} // namespace bosun
