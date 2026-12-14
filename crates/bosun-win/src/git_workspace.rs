use bosun_core::location::GitDiff;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use windows::Win32::System::Threading::CREATE_NO_WINDOW;

#[derive(Debug, PartialEq, Eq)]
pub struct GitStatus {
    pub root: PathBuf,
    pub branch: String,
    pub oid: String,
    pub upstream: Option<String>,
    pub divergence: Option<(u32, u32)>,
    pub changes: Vec<Change>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub previous_path: Option<String>,
    pub index: char,
    pub worktree: char,
    pub conflict: bool,
}

fn git(directory: &Path, args: &[&str]) -> io::Result<Output> {
    git_command(directory).args(args).output()
}

fn git_command(directory: &Path) -> Command {
    let mut command = Command::new("git.exe");
    command
        .creation_flags(CREATE_NO_WINDOW.0)
        .arg("-C")
        .arg(directory)
        .args([
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
        ])
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE");
    command
}

/// Returns None when the selected directory has no Git worktree.
pub fn repository(path: &Path, preview: bool) -> Result<Option<PathBuf>, String> {
    let directory = if preview && !path.is_dir() {
        let Some(parent) = path.parent() else {
            return Ok(None);
        };
        parent
    } else {
        path
    };
    let root = git(directory, &["rev-parse", "--show-toplevel"]).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            "找不到 Git，请安装 Git for Windows 并将其加入 PATH。".to_owned()
        } else {
            format!("无法运行 Git：{error}")
        }
    })?;
    if !root.status.success() {
        let error = String::from_utf8_lossy(&root.stderr);
        if error.contains("not a git repository") || error.contains("must be run in a work tree") {
            return Ok(None);
        }
        return Err(error.trim().to_owned());
    }
    let root = String::from_utf8_lossy(&root.stdout);
    Ok(Some(PathBuf::from(root.trim_end_matches(['\r', '\n']))))
}

pub fn status(root: &Path) -> Result<GitStatus, String> {
    let output = git(
        root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ],
    )
    .map_err(|error| format!("无法读取 Git 状态：{error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(parse(root.to_path_buf(), &output.stdout))
}

fn valid_path(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| {
            !part.is_empty() && part != "." && part != ".." && !part.eq_ignore_ascii_case(".git")
        })
}

fn verify_paths(diff: &GitDiff) -> Result<(), String> {
    if !valid_path(&diff.path)
        || diff
            .previous_path
            .as_deref()
            .is_some_and(|p| !valid_path(p))
    {
        return Err("Git 文件路径无效".to_owned());
    }
    if repository(&diff.root, false)?.as_deref() != Some(diff.root.as_path()) {
        return Err("Git 仓库已移动或不可用".to_owned());
    }
    Ok(())
}

pub fn toggle_stage(diff: &GitDiff) -> Result<(), String> {
    verify_paths(diff)?;
    let mut args = if !diff.staged {
        vec!["add", "-A", "--"]
    } else {
        let head = git(&diff.root, &["rev-parse", "--verify", "--quiet", "HEAD"])
            .map_err(|error| error.to_string())?;
        if head.status.success() {
            vec!["reset", "-q", "HEAD", "--"]
        } else if head.status.code() == Some(1) {
            vec!["rm", "--cached", "-q", "--ignore-unmatch", "-f", "--"]
        } else {
            return Err(String::from_utf8_lossy(&head.stderr).trim().to_owned());
        }
    };
    args.push(&diff.path);
    if let Some(previous) = diff.previous_path.as_deref() {
        args.push(previous);
    }
    let output = git(&diff.root, &args).map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

pub fn commit(root: &Path, message: &str) -> Result<(), String> {
    if message.trim().is_empty() {
        return Err("请输入提交说明".to_owned());
    }
    if repository(root, false)?.as_deref() != Some(root) {
        return Err("Git 仓库已移动或不可用".to_owned());
    }
    let output = git(root, &["commit", "--message", message]).map_err(|error| error.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    let detail = if error.trim().is_empty() {
        String::from_utf8_lossy(&output.stdout)
    } else {
        error
    };
    Err(format!("提交失败：{}", detail.trim()))
}

#[derive(Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub references: String,
    pub subject: String,
    pub author: String,
}

pub fn history(root: &Path, head: &str) -> Result<Vec<Commit>, String> {
    let mut args = vec![
        "log",
        "--topo-order",
        "--max-count=120",
        "--branches",
        "--remotes",
        "--tags",
        "--encoding=UTF-8",
        "-z",
        "--format=%H%x00%P%x00%D%x00%s%x00%an",
    ];
    if head != "(initial)" && !head.is_empty() {
        args.push("HEAD");
    }
    let output = git(root, &args).map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    let output = String::from_utf8_lossy(&output.stdout);
    let mut fields = output.split_terminator('\0');
    let mut commits = Vec::new();
    while let (Some(id), Some(parents), Some(references), Some(subject), Some(author)) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) {
        commits.push(Commit {
            id: id.to_owned(),
            parents: parents.split_whitespace().map(str::to_owned).collect(),
            references: references.to_owned(),
            subject: subject.to_owned(),
            author: author.to_owned(),
        });
    }
    Ok(commits)
}

const DIFF_LIMIT: usize = 4 * 1024 * 1024;

fn blobs(root: &Path, specs: &[String]) -> Result<Vec<Option<Vec<u8>>>, String> {
    let mut child = git_command(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    let result = (|| {
        let mut input = child.stdin.take().ok_or("无法打开 Git 输入管道")?;
        let mut output = BufReader::new(child.stdout.take().ok_or("无法打开 Git 输出管道")?);
        let mut results = Vec::with_capacity(specs.len());
        for spec in specs {
            writeln!(input, "{spec}").map_err(|error| error.to_string())?;
            let mut header = String::new();
            output
                .read_line(&mut header)
                .map_err(|error| error.to_string())?;
            if header.ends_with(" missing\n") {
                results.push(None);
                continue;
            }
            let mut fields = header.split_ascii_whitespace();
            if fields.nth(1) != Some("blob") {
                return Err("此 Git 对象不支持文本比较".to_owned());
            }
            let size = fields
                .next()
                .and_then(|size| size.parse::<usize>().ok())
                .ok_or("Git 对象大小无效")?;
            if size > DIFF_LIMIT {
                return Err("单侧文件超过 4 MiB，无法显示文本差异".to_owned());
            }
            let mut bytes = vec![0; size];
            output
                .read_exact(&mut bytes)
                .map_err(|error| error.to_string())?;
            let mut separator = [0];
            output
                .read_exact(&mut separator)
                .map_err(|error| error.to_string())?;
            if separator != [b'\n'] {
                return Err("Git 对象响应格式无效".to_owned());
            }
            results.push(Some(bytes));
        }
        Ok(results)
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let exit = child.wait().map_err(|error| error.to_string())?;
    if !exit.success() && result.is_ok() {
        return Err("Git 对象读取失败".to_owned());
    }
    result
}

pub fn diff_contents(diff: &GitDiff) -> Result<(Vec<u8>, Vec<u8>), String> {
    verify_paths(diff)?;
    let previous = diff.previous_path.as_deref().unwrap_or(&diff.path);
    let root = &diff.root;
    if diff.staged {
        let mut versions = blobs(
            root,
            &[format!("HEAD:{previous}"), format!(":{}", diff.path)],
        )?;
        let after = versions.pop().flatten().unwrap_or_default();
        let before = versions.pop().flatten().unwrap_or_default();
        return Ok((before, after));
    }
    let before = blobs(root, &[format!(":{previous}"), format!(":2:{previous}")])?
        .into_iter()
        .flatten()
        .next()
        .unwrap_or_default();
    let path = root.join(&diff.path);
    let after = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => fs::read_link(&path)
            .map_err(|err| err.to_string())?
            .to_string_lossy()
            .as_bytes()
            .to_vec(),
        Ok(metadata) if metadata.is_file() => {
            let resolved = fs::canonicalize(&path).map_err(|err| err.to_string())?;
            let resolved_root = fs::canonicalize(root).map_err(|err| err.to_string())?;
            if !resolved.starts_with(&resolved_root) {
                return Err("此文件指向仓库外部，无法读取文本差异".to_owned());
            }
            let mut bytes = Vec::new();
            File::open(&resolved)
                .and_then(|file| file.take(DIFF_LIMIT as u64 + 1).read_to_end(&mut bytes))
                .map_err(|err| err.to_string())?;
            if bytes.len() > DIFF_LIMIT {
                return Err("单侧文件超过 4 MiB，无法显示文本差异".to_owned());
            }
            bytes
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.to_string()),
        Ok(_) => return Err("此项目不支持文本比较".to_owned()),
    };
    Ok((before, after))
}

fn parse(root: PathBuf, bytes: &[u8]) -> GitStatus {
    let mut status = GitStatus {
        root,
        branch: String::new(),
        oid: String::new(),
        upstream: None,
        divergence: None,
        changes: Vec::new(),
    };
    let output = String::from_utf8_lossy(bytes);
    let mut records = output.split('\0');
    while let Some(record) = records.next() {
        if let Some(value) = record.strip_prefix("# branch.head ") {
            status.branch = value.to_owned();
        } else if let Some(value) = record.strip_prefix("# branch.oid ") {
            status.oid = value.to_owned();
        } else if let Some(value) = record.strip_prefix("# branch.upstream ") {
            status.upstream = Some(value.to_owned());
        } else if let Some(value) = record.strip_prefix("# branch.ab ") {
            status.divergence = value.split_once(' ').and_then(|(ahead, behind)| {
                Some((
                    ahead.strip_prefix('+')?.parse().ok()?,
                    behind.strip_prefix('-')?.parse().ok()?,
                ))
            });
        } else if let Some(path) = record.strip_prefix("? ") {
            status.changes.push(Change {
                path: path.to_owned(),
                previous_path: None,
                index: '.',
                worktree: '?',
                conflict: false,
            });
        } else {
            let (fields, conflict, renamed) = match record.as_bytes().first() {
                Some(b'1') => (9, false, false),
                Some(b'2') => (10, false, true),
                Some(b'u') => (11, true, false),
                _ => continue,
            };
            let previous_path = if renamed {
                records.next().map(str::to_owned)
            } else {
                None
            };
            let mut parts = record.splitn(fields, ' ');
            let Some(xy) = parts.nth(1) else { continue };
            let [index, worktree] = xy.as_bytes() else {
                continue;
            };
            let Some(path) = parts.nth(fields - 3) else {
                continue;
            };
            status.changes.push(Change {
                path: path.to_owned(),
                previous_path,
                index: char::from(*index),
                worktree: char::from(*worktree),
                conflict,
            });
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_repo_relative_item_paths() {
        assert!(valid_path("目录/-option.txt"));
        for path in [
            "",
            "../file",
            "other/.git/config",
            "/absolute",
            "C:/file",
            "file:stream",
            "a//b",
            "a/./b",
        ] {
            assert!(!valid_path(path), "{path}");
        }
    }

    #[test]
    fn reads_branch_and_null_delimited_change_paths() {
        let status = parse(
            PathBuf::new(),
            concat!(
                "# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0",
                "1 MM N... 100644 100644 100644 a b file with spaces.md\0",
                "2 R. N... 100644 100644 100644 a b R100 新文件.txt\0# original name.txt\0",
                "u UU N... 100644 100644 100644 100644 a b c conflict.txt\0",
                "? # untracked.txt\0"
            )
            .as_bytes(),
        );
        assert_eq!(status.branch, "main");
        assert_eq!(status.divergence, Some((2, 1)));
        assert_eq!(status.changes[0].path, "file with spaces.md");
        assert_eq!(status.changes[1].path, "新文件.txt");
        assert_eq!(
            status.changes[1].previous_path.as_deref(),
            Some("# original name.txt")
        );
        assert!(status.changes[2].conflict);
        assert_eq!(status.changes[3].worktree, '?');
    }
}
