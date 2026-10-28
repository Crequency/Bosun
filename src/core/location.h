#pragma once

#include <QString>

namespace bosun {

/// 一个窗格「在看什么」的抽象。
///
/// v0.3.0 之前 TabbedDirectory 只存一个 QString path，于是「此电脑」「回收站」「搜索结果」
/// 这类没有文件系统路径的页面无处安放：要么编一个伪路径（"::thispc"），要么在每一层判断
/// 「这是不是虚拟路径」。Location 把 scheme 独立出来，导航、历史、会话恢复、面包屑都只搬
/// 一个值，虚拟位置不再污染路径判断。
///
/// 硬约束：
///   - fs 的 path 是 **QDir::cleanPath 归一化后的正斜杠形式**（"C:/Windows"），与 v0.3.0 里
///     DirectoryModel::path / TabbedDirectory::currentPath 的形态一致——QML 的面包屑拆分、
///     侧栏前缀匹配、Shell 菜单都建立在那个形态上，这里不能顺手改成反斜杠。
///   - 只有 toUri()/fromUri() 负责「字符串协议」，其它地方一律用结构体比较。
enum class LocationScheme
{
    Fs,      ///< 文件系统目录
    ThisPc,  ///< 此电脑（系统文件夹 + 驱动器 + 网络位置）
    Recycle, ///< 回收站
    Search,  ///< 搜索结果（path 存查询词）
};

/// scheme 的小写名字（URI 前缀）："fs" / "thispc" / "recycle" / "search"。
QString locationSchemeName(LocationScheme scheme);

/// 反解 scheme 名字（不区分大小写）；不认识返回 false。
bool locationSchemeFromName(const QString &name, LocationScheme *scheme);

struct Location
{
    LocationScheme scheme = LocationScheme::Fs;
    /// fs：绝对目录；search：查询词；thispc / recycle：空。
    QString path;
    /// 面包屑与页签标题用的显示名："此电脑"、"回收站"、目录名、驱动器根 "C:/"。
    QString displayName;

    static Location fs(const QString &path);
    static Location thisPc();
    static Location recycle();
    static Location search(const QString &query);

    /// 字符串协议："fs:C:/Windows" / "thispc:" / "recycle:" / "search:pdf"。
    /// 会话持久化、history、调试接口的 state.location 都用它。
    QString toUri() const;

    /// 宽容解析：认识 scheme 就按 URI 解，不认识就把整串当文件系统路径
    /// （地址栏里直接敲 "D:\Temp" 与 "thispc:" 走同一个入口）。
    static Location fromUri(const QString &uri);

    /// fs 要求 path 非空；search 要求查询词非空；thispc / recycle 恒有效。
    bool isValid() const;
    bool isVirtual() const { return scheme != LocationScheme::Fs; }

    bool operator==(const Location &other) const;
    bool operator!=(const Location &other) const { return !(*this == other); }
};

} // namespace bosun
