//! 命令行参数。
//!
//! 不引入 clap：参数只有 6 个，且旧线的 `scripts/ui.ps1` / `scripts/run.ps1` 会原样传参，
//! 手写解析能保证"未知参数只警告不退出"，比 CLI 框架更宽容。

/// 解析后的参数。
#[derive(Debug, Clone, Default)]
pub struct AppArgs {
    /// `--self-test`：不建窗口，跑断言后退出。
    pub self_test: bool,
    /// `--path <dir>` / 兼容旧名 `--data-dir <dir>`。
    pub data_dir: Option<String>,
    /// `--debug-pipe <name>`：命名管道服务名（不含 `\\.\pipe\` 前缀）。
    pub debug_pipe: Option<String>,
    /// `--no-crash-helper`：M0 只接受，不实现（崩溃守护排在 M6）。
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
                "--self-test" => parsed.self_test = true,
                "--no-crash-helper" => parsed.no_crash_helper = true,
                "--help" | "-h" => parsed.help = true,
                "--path" | "--data-dir" => match iter.next() {
                    Some(value) => parsed.data_dir = Some(value),
                    None => parsed.unknown.push(arg),
                },
                "--debug-pipe" => match iter.next() {
                    Some(value) => parsed.debug_pipe = Some(value),
                    None => parsed.unknown.push(arg),
                },
                other => {
                    // 兼容 `--key=value` 形式：ui.ps1 之外的调用方可能这么写。
                    if let Some((key, value)) = other.split_once('=') {
                        match key {
                            "--path" | "--data-dir" => parsed.data_dir = Some(value.to_string()),
                            "--debug-pipe" => parsed.debug_pipe = Some(value.to_string()),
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
    /// 缺省时用 `%LOCALAPPDATA%\Bosun`；旧线还有"便携目录优先"的推导，M6 打包时补。
    pub fn resolve_data_dir(&self) -> String {
        if let Some(path) = &self.data_dir {
            return path.trim_end_matches(['\\', '/']).to_string();
        }
        let local = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| {
            std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_string())
        });
        format!("{local}\\Bosun")
    }

    pub fn usage() -> &'static str {
        "Bosun (Rust/GPUI M0 skeleton)\n\
         \n\
         --path <dir>            数据目录（默认 %LOCALAPPDATA%\\Bosun）\n\
         --debug-pipe <name>     启动命名管道调试接口（\\\\.\\pipe\\<name>）\n\
         --self-test             不建窗口，跑自检并退出\n\
         --no-crash-helper       接受但 M0 不实现\n\
         --help, -h             显示本帮助\n"
    }
}
