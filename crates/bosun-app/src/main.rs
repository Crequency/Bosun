//! Bosun 可执行入口（Rust + GPUI 线，M0）。
//!
//! 启动顺序是硬性的：
//! 1. `SetProcessDpiAwarenessContext` —— 必须在任何窗口/DirectWrite 初始化之前，
//!    否则 150% 屏幕上 GPUI 会拿到 96 DPI 并被系统位图拉伸；
//! 2. 参数解析 + 数据目录（`--path`）；
//! 3. `--self-test` 分支不建窗口，直接退出；
//! 4. GPUI 应用：无边框窗口 + 自绘标题栏 + Mica；
//! 5. `--debug-pipe` 服务线程 + 主线程命令泵。

// 探针 state 的 `json!` 快照字段很多，默认 128 层展开不够（M3a 加了 layoutSummary）。
#![recursion_limit = "256"]
// Explorer and Setup must launch Release without creating a console.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod args;
mod bridge;
mod runtime;
mod selftest;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use futures::channel::mpsc::unbounded;
use gpui::{
    point, px, size, App, AppContext, AsyncApp, Bounds, QuitMode, TitlebarOptions,
    WindowBackgroundAppearance, WindowBounds, WindowOptions,
};
use gpui_platform::application;

use bosun_core::{Session, WindowState};
use bosun_ui::RootView;

/// debug 构建与安装版同时运行时，标题栏必须能一眼区分；发布版保持干净。
fn app_title() -> &'static str {
    if cfg!(debug_assertions) { "Bosun（开发版）" } else { "Bosun" }
}

fn main() -> ExitCode {
    if std::env::args().nth(1).is_some_and(|arg| bosun_update::managed::is_worker_argument(&arg)) {
        return match bosun_update::managed::worker(runtime::VERSION) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("[update] {error}");
                ExitCode::FAILURE
            }
        };
    }
    let args = args::AppArgs::parse(std::env::args().skip(1));
    for unknown in &args.unknown {
        eprintln!("[args] ignoring unknown argument: {unknown}");
    }
    if args.help {
        print!("{}", args::AppArgs::usage());
        return ExitCode::SUCCESS;
    }

    // 必须在窗口创建前；失败常见于 manifest 已声明感知级别，可以继续。
    let dpi_aware = bosun_win::dpi::enable_per_monitor_dpi_awareness();
    let data_dir = args.resolve_data_dir();
    eprintln!(
        "[bosun] dataDir={data_dir} dpiAware={dpi_aware} debugPipe={:?}",
        args.debug_pipe
    );

    if args.self_test {
        return selftest::run(&args, &data_dir);
    }
    let admission = match bosun_update::managed::startup(runtime::VERSION) {
        Ok(bosun_update::managed::Startup::Unmanaged) => None,
        Ok(bosun_update::managed::Startup::Exit) => return ExitCode::SUCCESS,
        Ok(bosun_update::managed::Startup::Run(admission)) => Some(admission),
        Err(error) => {
            eprintln!("[update] {error}");
            return ExitCode::FAILURE;
        }
    };
    #[cfg(feature = "managed-lab")]
    if admission.as_ref().is_some_and(|admission| admission.health.is_some())
        && std::env::var("BOSUN_MANAGED_LAB_HEALTH_FAIL_VERSION").as_deref() == Ok(runtime::VERSION)
    {
        return ExitCode::FAILURE;
    }
    let managed = admission.as_ref().map(|state| (state.policy.clone(), state.health.clone()));

    // 会话：--session-dir 存在才读写；--path 隔离模式下默认不碰用户的真实布局。
    let session_file = args.session_file();
    let restored = session_file
        .as_ref()
        .map(|path| path.exists())
        .unwrap_or(false);
    let mut session = match &session_file {
        Some(path) => Session::load(path),
        None => Session::default(),
    };
    // 首次启动时用命令行默认目录；页签与顶层位置一起改，
    // 否则 normalize 会拿旧页签把顶层字段又覆盖回去。
    if let Some(pane) = session.panes.first_mut() {
        if !restored && (pane.location.trim().is_empty() || pane.location == "thispc:") {
            let default_location = args.default_location();
            pane.location = default_location.clone();
            if pane.tabs.is_empty() {
                pane.tabs.push(bosun_core::TabState::new(default_location));
            } else if let Some(tab) = pane.tabs.first_mut() {
                tab.location = default_location;
            }
        }
    }
    let session = session.normalized();
    let window_state = session.window.sanitized();

    // 设置：与旧线同一个位置（数据目录下的 settings.json）。--path 隔离时自然落在测试目录，
    // 不会碰用户的真实设置；读取时就地校正（缺项补默认、坏值夹紧），坏文件不会让程序起不来。
    let settings_file = PathBuf::from(&data_dir).join("settings.json");
    let settings = bosun_core::Settings::load(&settings_file);
    eprintln!(
        "[bosun] settings={} file={} mica={}",
        settings.len(),
        settings_file.display(),
        settings.mica()
    );
    eprintln!(
        "[bosun] session={:?} restored={restored}",
        session_file
    );

    // 日志：<dataDir>/logs/bosun.log，大小轮转 + 保留天数；自检已提前返回，不会在这里写盘。
    let log_retention_days = settings
        .int_value(bosun_core::settings::LOG_RETENTION_DAYS)
        .clamp(1, 30) as u32;
    bosun_watchdog::logging::init(
        &PathBuf::from(&data_dir).join("logs"),
        log_retention_days,
    );
    bosun_watchdog::logging::info(&format!("app start version={}", runtime::VERSION));

    // 看门狗：只在真正的常态化启动里拉起（AGENTS.md §1 的 --path 自动化隔离、
    // --debug-pipe 探针、--session-dir 会话测试、--self-test 与 --no-crash-helper 都不拉起）。
    // 更新 worker 已在文件顶部提前返回；managed::startup 的 Exit 也已提前返回。
    let watchdog_enabled = settings.bool_value(bosun_core::settings::CRASH_HELPER)
        && !args.no_crash_helper
        && !args.self_test
        && args.debug_pipe.is_none()
        && args.session_dir.is_none()
        && args.data_dir.is_none();
    if watchdog_enabled {
        match bosun_watchdog::client::start(&data_dir, runtime::VERSION, log_retention_days) {
            Ok(()) => bosun_watchdog::logging::info("watchdog launched"),
            Err(error) => bosun_watchdog::logging::warn(&format!("watchdog unavailable: {error}")),
        }
    } else {
        bosun_watchdog::logging::info("watchdog disabled for this launch");
    }

    let runtime = Arc::new(runtime::RuntimeState::new(&args, data_dir.clone()));
    let updates_allowed = !cfg!(debug_assertions)
        && cfg!(target_arch = "x86_64")
        && args.data_dir.is_none()
        && args.debug_pipe.is_none()
        && args.session_dir.is_none()
        && std::env::current_exe().is_ok_and(|exe| {
            !exe.ancestors().any(|path| {
                path.file_name().is_some_and(|name| name.eq_ignore_ascii_case("target"))
            })
        });
    let (command_tx, command_rx) = unbounded::<bridge::UiCommand>();
    let pipe_name = args.debug_pipe.clone();
    let browser_pipe_enabled = if cfg!(debug_assertions) {
        pipe_name.is_some()
    } else {
        args.data_dir.is_none() && args.session_dir.is_none() && pipe_name.is_none()
    };

    application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            let options = window_options(cx, &window_state, restored);
            // 闭包是 'static：必须 move 住自己那份 data_dir，不能用外层借用。
            let root_data_dir = data_dir.clone();
            let root_session_file = session_file.clone();
            let root_session = session.clone();
            let root_settings = settings.clone();
            let root_settings_file = settings_file.clone();
            let window_task = cx.open_window(options, move |_, cx| {
                cx.new(move |cx| {
                    let mut root = RootView::new(
                        app_title().into(),
                        root_data_dir.clone().into(),
                        root_session.clone(),
                        root_session_file.clone(),
                        root_settings.clone(),
                        Some(root_settings_file.clone()),
                        restored,
                        updates_allowed,
                        cx,
                    );
                    if let Some((policy, health)) = managed {
                        root.initialize_managed_update(policy, health);
                    }
                    root
                })
            });

            cx.spawn(async move |cx: &mut AsyncApp| {
                // 管道先起：`ui.ps1` 在进程刚启动时就会 Connect(5s)，等窗口就绪再起会白等一帧。
                if let Some(name) = pipe_name.clone() {
                    match bridge::start(&name, command_tx.clone()) {
                        Ok(_handle) => eprintln!("[bridge] listening on \\.\\pipe\\{name}"),
                        Err(err) => eprintln!("[bridge] failed to start on {name}: {err}"),
                    }
                }

                let window = match window_task.await {
                    Ok(window) => window,
                    Err(err) => {
                        eprintln!("[bosun] open_window failed: {err}");
                        return;
                    }
                };

                if browser_pipe_enabled {
                    let result = bosun_app::native_download::start(
                        pipe_name.as_deref(),
                        move |request, deadline, reply| {
                            command_tx.unbounded_send(bridge::UiCommand::BrowserDownload {
                                request, deadline, reply,
                            }).is_ok()
                        },
                    );
                    if let Err(error) = result {
                        bosun_watchdog::logging::warn(&format!("browser download bridge unavailable: {error}"));
                    }
                }
                bridge::pump(cx, window, runtime.clone(), command_rx).await;
            })
            .detach();

            cx.activate(true);
        });

    // GPUI 事件循环返回：正常关闭窗口、探针 quit、更新 cx.quit() 都会走到这里。
    // 给看门狗发 clean_exit（若之前 notify_expected_exit("update") 过则带 update 原因），
    // 它据此不弹崩溃框、不重启。即使这条没送达，退出码 0 也会被判为正常退出。
    bosun_watchdog::client::finish_clean_exit();
    bosun_watchdog::logging::info("app exit");
    ExitCode::SUCCESS
}

/// GPUI 建窗后先修正 Win32 样式，再按设置选择系统材质。
/// 会话里的几何是逻辑像素（与 QML 的 root.x/width 同单位）。没有会话文件时居中，
/// 避免首次启动落在屏幕左上角的 (0,0)——旧线第一次启动也是居中。
fn window_options(cx: &App, window_state: &WindowState, restored: bool) -> WindowOptions {
    let bounds = if restored {
        Bounds::new(
            point(px(window_state.x as f32), px(window_state.y as f32)),
            size(px(window_state.width as f32), px(window_state.height as f32)),
        )
    } else {
        Bounds::centered(None, size(px(1280.0), px(800.0)), cx)
    };
    let window_bounds = if restored && window_state.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    };
    WindowOptions {
        window_bounds: Some(window_bounds),
        titlebar: Some(TitlebarOptions {
            title: Some(app_title().into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        is_resizable: true,
        is_minimizable: true,
        is_movable: true,
        window_min_size: Some(size(px(720.0), px(480.0))),
        // 首帧不要预先打开亚克力，避免 Mica 与 ACCENT_POLICY 同时生效。
        window_background: WindowBackgroundAppearance::Opaque,
        ..Default::default()
    }
}
