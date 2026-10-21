#pragma once

#include "core/file_entry.h"

#include <QString>
#include <QStringList>

#include <atomic>
#include <functional>

namespace bosun::platform {

// 同步枚举目录。每发现一项就回调一次，便于上层流式插入模型。
// 参数 cancel 置位时尽快返回，并返回 false。
// 参数 errorMessage 失败时写入错误描述。
// 注意：该函数会阻塞，必须在工作线程中调用。
bool enumerateDirectory(const QString &path,
                        const std::function<void(FileEntry &&)> &onEntry,
                        const std::atomic_bool *cancel = nullptr,
                        QString *errorMessage = nullptr);

// 列出所有可用的驱动器根路径（形如 C:\）。
QStringList listDrives();

} // namespace bosun::platform
