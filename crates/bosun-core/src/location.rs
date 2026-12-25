//! Location URI（ADR 0011）。
//!
//! 旧线把"去哪"抽象成 URI 而不是纯路径，虚拟位置（此电脑 / 回收站 / 搜索）才不用伪造
//! 磁盘路径。C++ 版的解析散落在 `navigation` 与 QML 里，这里收回成唯一入口：
//! 后续所有"值得持久化 / 可以传给探针"的位置都必须经过 `Location`。

use std::fmt;
use std::path::PathBuf;

use crate::path::normalize;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GitDiff {
    pub root: PathBuf,
    pub path: String,
    pub previous_path: Option<String>,
    pub staged: bool,
}

impl GitDiff {
    pub fn file_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// 一个位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// 文件系统目录，路径已经是规范化形式。
    Fs(PathBuf),
    /// 此电脑（卷枚举）。
    ThisPc,
    /// 回收站。
    RecycleBin,
    /// 搜索结果的虚拟位置。
    Search(String),
    /// 内容区内置文件查看器。
    Preview(PathBuf),
    GitDiff(GitDiff),
    BatchRename(u64),
    Compare(u64),
    Archive(u64),
    Environment,
    Downloads,
    ContextMenuManager,
}

/// 解析失败的原因。
///
/// 注意：无效 URI 必须是可返回的错误而不是 panic —— 它来自 session.json 与探针输入，
/// 两者都可能是用户手改出来的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocationError {
    /// 空串。
    Empty,
    /// 冒号前不是已知 scheme。
    UnsupportedScheme(String),
    /// scheme 对了但没有必要参数（`fs:` / `search:`）。
    MissingPath(String),
}

impl fmt::Display for LocationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LocationError::Empty => write!(f, "location is empty"),
            LocationError::UnsupportedScheme(s) => write!(f, "unsupported location scheme: {s}"),
            LocationError::MissingPath(s) => write!(f, "location has no path/keyword: {s}"),
        }
    }
}

impl Location {
    /// 解析 `fs:<path>` / `thispc:` / `recycle:` / `search:<keyword>`。
    ///
    /// scheme 大小写不敏感；关键字允许中文与空格（只做首尾裁剪，不做分词）。
    pub fn parse(raw: &str) -> Result<Self, LocationError> {
        let text = raw.trim();
        if text.is_empty() {
            return Err(LocationError::Empty);
        }

        let Some((scheme, rest)) = text.split_once(':') else {
            return Err(LocationError::UnsupportedScheme(text.to_string()));
        };

        match scheme.to_ascii_lowercase().as_str() {
            "fs" => {
                if rest.trim().is_empty() {
                    return Err(LocationError::MissingPath(text.to_string()));
                }
                Ok(Location::Fs(PathBuf::from(normalize(rest))))
            }
            "preview" => {
                let path = PathBuf::from(normalize(rest));
                if !path.is_absolute() {
                    return Err(LocationError::MissingPath(text.to_string()));
                }
                Ok(Location::Preview(path))
            }
            "git-diff" => {
                let diff: GitDiff = serde_json::from_str(rest)
                    .map_err(|_| LocationError::MissingPath(text.to_string()))?;
                if !diff.root.is_absolute() || diff.path.is_empty() {
                    return Err(LocationError::MissingPath(text.to_string()));
                }
                Ok(Location::GitDiff(diff))
            }
            "batch-rename" => rest.parse().map(Location::BatchRename)
                .map_err(|_| LocationError::MissingPath(text.to_string())),
            "compare" => rest.parse().map(Location::Compare)
                .map_err(|_| LocationError::MissingPath(text.to_string())),
            "archive" => rest.parse().map(Location::Archive)
                .map_err(|_| LocationError::MissingPath(text.to_string())),
            "env" => Ok(Location::Environment),
            "downloads" => Ok(Location::Downloads),
            "context-menu-manager" => Ok(Location::ContextMenuManager),
            "thispc" => Ok(Location::ThisPc),
            "recycle" => Ok(Location::RecycleBin),
            "search" => {
                let keyword = rest.trim();
                if keyword.is_empty() {
                    return Err(LocationError::MissingPath(text.to_string()));
                }
                Ok(Location::Search(keyword.to_string()))
            }
            other => Err(LocationError::UnsupportedScheme(other.to_string())),
        }
    }

    /// 与兼容旧线的 `fs:...` 形式互转；`parse`/`to_uri` 往返稳定是 session 恢复的前提。
    ///
    /// 文件系统路径按 URI 习惯输出正斜杠：旧线（Qt）的 `locationUri` 就是
    /// `fs:D:/Temp/...`，会话互读与探针对照都依赖同一个字形。`parse` 会把
    /// 正/反斜杠都归一回 Windows 形式，所以往返仍然稳定。
    pub fn to_uri(&self) -> String {
        match self {
            Location::Fs(path) => format!("fs:{}", path.to_string_lossy().replace('\\', "/")),
            Location::Preview(path) => {
                format!("preview:{}", path.to_string_lossy().replace('\\', "/"))
            }
            Location::GitDiff(diff) => format!(
                "git-diff:{}",
                serde_json::to_string(diff).expect("Git diff location can be serialized")
            ),
            Location::BatchRename(id) => format!("batch-rename:{id}"),
            Location::Compare(id) => format!("compare:{id}"),
            Location::Archive(id) => format!("archive:{id}"),
            Location::Environment => "env:".to_string(),
            Location::Downloads => "downloads:".to_string(),
            Location::ContextMenuManager => "context-menu-manager:".to_string(),
            Location::ThisPc => "thispc:".to_string(),
            Location::RecycleBin => "recycle:".to_string(),
            Location::Search(keyword) => format!("search:{keyword}"),
        }
    }

    /// scheme 名字，供状态输出与断言使用。
    pub fn scheme(&self) -> &'static str {
        match self {
            Location::Fs(_) => "fs",
            Location::ThisPc => "thispc",
            Location::RecycleBin => "recycle",
            Location::Search(_) => "search",
            Location::Preview(_) => "preview",
            Location::GitDiff(_) => "git-diff",
            Location::BatchRename(_) => "batch-rename",
            Location::Compare(_) => "compare",
            Location::Archive(_) => "archive",
            Location::Environment => "env",
            Location::Downloads => "downloads",
            Location::ContextMenuManager => "context-menu-manager",
        }
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_uri())
    }
}
