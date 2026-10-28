# ADR 0011 — 位置抽象：Location / EntrySource / FsSource

- 状态：已接受（v0.4.0 M1 地基，W1.1 + W1.2）
- 日期：2026-10-28
- 关联：[plan-0.4.0](../plan-0.4.0.md) §3 W1、ADR 0006（工作区布局）

## 背景

v0.3.0 的导航只认「字符串路径」：TabbedDirectory 存一个 path，DirectoryModel 里直接调
FindFirstFileExW 枚举再排序过滤。这条路在 v0.4.0 立刻撞墙：

1. **「此电脑」没有文件系统路径**。它要展示 KnownFolder 的本地化名字、驱动器的卷标/文件系统/容量、
   以及没有盘符的网络位置——这些信息 FindFirstFile 一个都给不了。
2. **回收站、搜索结果同理**。它们不是目录，硬塞进目录枚举只能靠伪路径。
3. **历史、会话恢复、面包屑都需要一个可序列化的位置标识**；字符串路径无法表达「此电脑」这种位置，
   而伪路径会让每一层代码都要判断「这是不是真的路径」。

## 决策

### 1. Location：位置是一等值

```cpp
enum class LocationScheme { Fs, ThisPc, Recycle, Search };
struct Location { LocationScheme scheme; QString path; QString displayName; };
```

- toUri() / fromUri() 是唯一的字符串协议：fs:C:/Windows、thispc:、recycle:、search:pdf。
- **fs 的 path 保持 QDir::cleanPath 的正斜杠形态**（"C:/Windows"），与 v0.3.0 的
  DirectoryModel::path / TabbedDirectory::currentPath 完全一致——QML 的面包屑拆分、
  侧栏前缀匹配、Shell 菜单都建立在那个形态上，顺手改成反斜杠会静默打断一片绑定。
- fromUri() 是宽容的：不认识 scheme 就把整串当文件系统路径。于是地址栏、--path、
  会话恢复、navigate("thispc:") 共用一个入口。

### 2. EntrySource：只负责「产生条目」

```cpp
struct Entry { name; path; size; modified; typeText; isDir; isHidden;
               isNavigable; navigateTarget; totalSize = -1; freeSize = -1;
               extension; attributes; isSymlink; isDrive; };

class EntrySource : public QObject {
    void open(const Location &) / reload() / cancel();     // 主线程，必须立刻返回
signals:
    void reset(); void rowsInserted(int first, int last);
    void stateChanged(); void failed(const QString &);
protected:
    void resetEntries(); void appendEntries(std::vector<Entry> &&batch);
    void setLoading() / setReady() / setFailed(msg);
};
```

- Entry 是「文件系统条目」与「虚拟条目」的**最小公倍数**：文件系统只填左边一半，
  此电脑额外填 totalSize/freeSize 并用 navigateTarget 指向可进入的位置。
  path 是稳定标识（选择集、预览、拖放都用它当 key），能是真实路径就用真实路径。
- 线程契约写死在基类：open()/reload()/cancel() 都在主线程且立刻返回，慢活儿在后台，
  回来只发上面四个信号；信号一律在主线程发出。rowsInserted(first,last) 报的是
  entries() 的下标区间，消费者据此做分批 beginInsertRows，而不是每来一条发一次信号。
- **分组信息不进 Entry**。此电脑的分组（文件夹/设备/网络）与驱动器专属列（卷标/文件系统/盘符）
  是 ThisPcSource 的私有语义，放在子类上（folderCount()/deviceCount()/groupAt()/driveInfoAt()）；
  Entry 只保证「一行」的公共部分。为了配合分组渲染，DirectoryModel 支持
  sortKey = "none" 保持 Source 到达顺序——一旦按名称重排，Source 的分组边界就和行号对不上了。

### 3. FsSource：把枚举从模型里搬走

DirectoryModel 原来的「工作线程 + 30 ms 批 + 隐藏过滤 + 错误串」原样搬进 FsSource，
转换时补两个纯计算字段（typeText、目录的 navigateTarget），并对类型文案按扩展名做
一次枚举内的缓存（10 万项目录里同一个扩展名重复上万次，不缓存光格式化就要几十毫秒）。

DirectoryModel 退化成纯内存的三件事：**过滤 → 排序 → 分批信号**，
并且**行只存源 entries() 的下标**（std::vector<int> m_visible）而不是拷贝 Entry：
10 万项时复制一遍 Entry（5 个 QString）要多花几十 MB，还让每次排序比较都变成 cache miss。

### 4. 唯一接入点

DirectoryModel::createSource(scheme) 是换 Source 的唯一地方：Fs → FsSource、
ThisPc → ThisPcSource、Recycle/Search → UnimplementedSource（立刻 Failed + 一句人话，
保证会话恢复到 recycle: 也不崩）。W3.7 接回收站时只改这里的一个 case。

### 5. TabbedDirectory 持有 Location

- Tab { DirectoryModel *model; Location location; QStringList history; int historyIndex; }，
  history 与 serialize() 存 URI；restore() 同时认 v0.3.0 会话里的裸 path（不丢布局）。
- 对外仍保留 path 形状的接口：currentPath（fs 给路径、虚拟给 displayName）、
  navigate(pathOrUri)、addTab(pathOrUri)；新增 currentLocationUri、locationAt(i)、
  model.locationUri、model.source。
- goUp() 对虚拟位置是无操作（此电脑就是根）。

### 6. 为什么不把虚拟条目塞进文件系统枚举

1. **枚举层是同步全量的**：FindFirstFileExW 没有「已知文件夹」「卷标」这种概念，
   要伪造它们就得在枚举结果里掺假条目，然后每个消费方（排序、过滤、框选、拖放、Shell 菜单）
   都要判断「这一行是假的」。
2. **字段不够用**：容量、文件系统、卷标、本地化显示名、没有盘符的网络位置，硬塞进 FileEntry
   等于让文件系统条目永远带着一堆空字段。
3. **伪路径会污染所有 path 判断**：「::thispc」这种字符串一旦进入历史/会话/面包屑，
   每个拿 path 去调 Shell API 的地方都会炸，而且很难查。有了 scheme，
   「这不是文件系统位置」是一个**显式的类型检查**，而不是字符串约定。

## 后果

- **零回归**：QML 的 role 名与含义一个没改（name/path/size/sizeText/modified/modifiedText/
  isDir/extension/hidden/typeText/isImage/isLink），新增 4 个不冲突的 role
  （navigable/navigateTarget/totalSize/freeSize）。
- **性能不退化**：10 万项目录打开实测 725–852 ms（v0.3.0 基线 730–757 ms），
  排序 104 ms，过滤后 1 万行即时完成；要求 ≤ 900 ms。
- **调试接口**：state 增加 location（toUri() 形式），实测 fs:D:/Temp/Bosun-Test。
  它由 debug_bridge.cpp 在 C++ 侧补：QML 的 provider 只报 path，而虚拟位置根本没有路径可倒推。
  取值走 TabbedDirectory::instances() 注册表——**实测 window->findChildren 找不到这些对象**
  （QML 用 setParentItem 挂上去的项不保证同步 QObject parent，639 个对象里一个都不是），
  所以实例在构造/析构时自己登记。
- **QML 还要适配的地方（W1.4 / preview-multi）**：
  1. pane.currentPath 在虚拟位置返回 displayName（"此电脑"），所有把它当文件系统路径用的地方
     都要先判 locationUri 前缀（地址栏文本可以照用；showForFolder、copyTo、newFolder、
     --path 默认值不行）；
  2. 面包屑对虚拟位置只给一段 {label:"此电脑", path:"thispc:"}，点它走 navigate(uri) 可用；
  3. 会话恢复已经认 URI 与旧 path，QML 的 paneStateFor() 可以继续存 path，也可以改存 location；
  4. FilePane.qml 里那个没人用的 DirectoryModel { id: dirModel } 可以删掉（fileModel 早就是
     tabbed.current）；
  5. 「此电脑」页面需要 tabbed.current.source（新属性）拿 ThisPcSource 的
     folderCount()/deviceCount()/volumeLabelAt()/fileSystemAt()/driveLetterAt()，
     并把 sortKey 设成 "none" 保持分组顺序。
- **未做**：回收站/搜索源（占位源只给 Failed）、位置记忆（W3.3）、
  位置级别的 Shell 操作（虚拟位置没有可执行的文件操作）、Entry 的异步列更新
  （ThisPcSource 已预留 entryChanged 信号，模型侧还没接）。
