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

fn main() -> ExitCode {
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
    // 首次启动（或旧会话停在"此电脑"）时用命令行默认目录；页签与顶层位置一起改，
    // 否则 normalize 会拿旧页签把顶层字段又覆盖回去。
    if let Some(pane) = session.panes.first_mut() {
        if pane.location.trim().is_empty() || pane.location == "thispc:" {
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

    let runtime = Arc::new(runtime::RuntimeState::new(&args, data_dir.clone()));
    let (command_tx, command_rx) = unbounded::<bridge::UiCommand>();
    let pipe_name = args.debug_pipe.clone();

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
                    RootView::new(
                        "Bosun".into(),
                        root_data_dir.clone().into(),
                        root_session.clone(),
                        root_session_file.clone(),
                        root_settings.clone(),
                        Some(root_settings_file.clone()),
                        restored,
                        cx,
                    )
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

                bridge::pump(cx, window, runtime.clone(), command_rx).await;
            })
            .detach();

            cx.activate(true);
        });

    ExitCode::SUCCESS
}

/// 无边框 + Mica 的窗口配置。
///
/// appears_transparent: true 是"无边框"的开关（GPUI 在 Windows 上用 WS_POPUP 建窗）；
/// MicaBackdrop 让 GPUI 先设一次 DWMWA_SYSTEMBACKDROP_TYPE，
/// bosun-win::mica 在窗口就绪后再补暗色模式与 DwmExtendFrameIntoClientArea。
///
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
            title: Some("Bosun".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        is_resizable: true,
        is_minimizable: true,
        is_movable: true,
        window_min_size: Some(size(px(720.0), px(480.0))),
        // 背景材质的实际结论（M0 真实屏幕实测，见 notes §3.8）：
        // - `Opaque`：D3D11 清屏 [1,1,1,1]，把一切盖住；
        // - `MicaBackdrop`：只设 DWMWA_SYSTEMBACKDROP_TYPE，在 DComp 窗口上**不产生材质**，
        //   客户区退化成纯透明（露下层窗口，没有模糊）；
        // - `Blurred`：走 `SetWindowCompositionAttribute(ACCENT_ENABLE_ACRYLICBLURBEHIND)`，
        //   本机实测是唯一能真正拿到"壁纸模糊透出"的路径。
        // 三者都非 Opaque，清屏都是 [0,0,0,0]（directx_renderer.rs:424）。
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    }
}