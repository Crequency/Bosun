//! 命令行参数。
//!
//! 不引入 clap：参数只有 7 个，且旧线的 `scripts/ui.ps1` / `scripts/run.ps1` 会原样传参，
//! 手写解析能保证"未知参数只警告不退出"，比 CLI 框架更宽容。

use std::path::PathBuf;

/// 解析后的参数。
#[derive(Debug, Clone, Default)]
pub struct AppArgs {
    /// `--self-test`：不建窗口，跑断言后退出。
    pub self_test: bool,
    pub skip_clipboard_test: bool,
    /// `--path <dir>` / 兼容旧名 `--data-dir <dir>`。
    pub data_dir: Option<String>,
    pub location: Option<String>,
    /// `--debug-pipe <name>`：命名管道服务名（不含 `\\.\pipe\` 前缀）。
    pub debug_pipe: Option<String>,
    /// `--session-dir <dir>`：会话落盘目录。配合 `--path` 时用它把会话写进测试目录，
    /// 而不是用户的 `%LOCALAPPDATA%\Bosun`。
    pub session_dir: Option<String>,
    /// `--no-crash-helper`：本次启动不拉起 bosun-watchdog（自检/隔离模式同样不拉起）。
    pub no_crash_helper: bool,
    /// `--help` / `-h`。
    pub help: bool,
    /// 无法识别的参数原文，启动时打印一条警告。
    pub unknown: Vec<String>,
}

impl AppArgs {
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Self {
        let mut parsed = Self::default();
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--skip-clipboard-test" => parsed.skip_clipboard_test = true,
                "--self-test" => parsed.self_test = true,
                "--no-crash-helper" => parsed.no_crash_helper = true,
                "--help" | "-h" => parsed.help = true,
                "--path" | "--data-dir" => match iter.next() {
                    Some(value) => parsed.data_dir = Some(value),
                    None => parsed.unknown.push(arg),
                },
                "--open" => match iter.next() {
                    Some(value) => parsed.location = Some(value),
                    None => parsed.unknown.push(arg),
                },
                "--debug-pipe" => match iter.next() {
                    Some(value) => parsed.debug_pipe = Some(value),
                    None => parsed.unknown.push(arg),
                },
                "--session-dir" => match iter.next() {
                    Some(value) => parsed.session_dir = Some(value),
                    None => parsed.unknown.push(arg),
                },
                other => {
                    // 兼容 `--key=value` 形式：ui.ps1 之外的调用方可能这么写。
                    if let Some((key, value)) = other.split_once('=') {
                        match key {
                            "--path" | "--data-dir" => parsed.data_dir = Some(value.to_string()),
                            "--open" => parsed.location = Some(value.to_string()),
                            "--debug-pipe" => parsed.debug_pipe = Some(value.to_string()),
                            "--session-dir" => parsed.session_dir = Some(value.to_string()),
                            _ => parsed.unknown.push(other.to_string()),
                        }
                    } else {
                        parsed.unknown.push(other.to_string());
                    }
                }
            }
        }
        parsed
    }

    /// 生效的数据目录。
    ///
    /// `--path` 是测试隔离的入口（AGENTS.md §1）：自动化只允许写到 `D:\Temp\Bosun-Test`。
    /// 缺省值对齐旧线 `AppPaths::resolveDataDirFor`：开发构建（可执行文件在
    /// target/debug|release 下）用 `~/.dev/bosun`，发布构建用 `~/.bosun`。
    ///
    /// 为什么不是 `%LOCALAPPDATA%\Bosun`：本机那个目录是旧 Qt 版的**安装目录**
    /// （Bosun.exe + Qt DLL），把 session.json 写进去既会被卸载器清掉，也会和
    /// 安装文件混在一起；旧线只在迁移时读 `%LOCALAPPDATA%\Crequency\Bosun`。
    pub fn resolve_data_dir(&self) -> String {
        if let Some(path) = &self.data_dir {
            return path.trim_end_matches(['\\', '/']).to_string();
        }
        let home = std::env::var("USERPROFILE")
            .or_else(|_| {
                let drive = std::env::var("HOMEDRIVE").unwrap_or_default();
                let path = std::env::var("HOMEPATH").unwrap_or_default();
                Ok::<String, std::env::VarError>(format!("{drive}{path}"))
            })
            .unwrap_or_else(|_| ".".to_string());
        let exe = std::env::current_exe()
            .map(|path| path.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let relative = if exe.contains("\\target\\debug\\") || exe.contains("\\target\\release\\")
        {
            ".dev\\bosun"
        } else {
            ".bosun"
        };
        format!("{home}\\{relative}")
    }

    /// 会话文件路径。
    ///
    /// 隔离规则（AGENTS.md §1）：`--path` 是自动化测试的入口，**不带 `--session-dir` 时
    /// 不读写会话**，避免测试实例污染用户的真实布局；带 `--session-dir` 时写到
    /// 指定目录下，测试可以验证"退出后重启恢复"而完全不碰 `%LOCALAPPDATA%`。
    pub fn session_file(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.session_dir {
            let trimmed = dir.trim().trim_end_matches(['\\', '/']);
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed).join("session.json"));
            }
        }
        if self.data_dir.is_some() {
            return None;
        }
        // 缺省与旧线一致：session.json 就在数据目录里。
        Some(PathBuf::from(self.resolve_data_dir()).join("session.json"))
    }

    /// 默认浏览位置：测试实例打开数据目录本身，真实启动打开用户主目录。
    pub fn default_location(&self) -> String {
        if let Some(location) = &self.location {
            return location.clone();
        }
        if let Some(dir) = &self.data_dir {
            return format!("fs:{dir}");
        }
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".to_string());
        format!("fs:{home}")
    }

    pub fn usage() -> &'static str {
        "Bosun (Rust/GPUI M1 file list)\n\
         \n\
         --path <dir>            数据目录（默认 ~/.dev/bosun 或 ~/.bosun；同时关闭会话读写）\n\
         --open <location>      在新窗口打开指定位置 URI\n\
         --session-dir <dir>     会话目录（配合 --path 做隔离的会话恢复验证）\n\
         --debug-pipe <name>     启动命名管道调试接口（\\\\.\\pipe\\<name>）\n\
         --skip-clipboard-test   自检时跳过系统剪贴板往返\n\
         --self-test             不建窗口，跑自检并退出\n\
         --no-crash-helper       不启动崩溃看门狗（自检/隔离模式本来就不启动）\n\
         --help, -h             显示本帮助\n"
    }
}
