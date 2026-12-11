//! `--self-test`：不建窗口的自检。
//!
//! 旧线约定（AGENTS.md §3）：最后一行打印 `SELF-TEST: ALL PASSED` 且退出码 0，否则
//! `SELF-TEST: FAILED` + 退出码 1。脚本按最后一行判定，所以每一条断言都必须真实执行，
//! 不能写"恒真"的占位。

use std::process::ExitCode;

use serde_json::json;

use bosun_core::{Location, LocationError, Session, Settings};

use crate::args::AppArgs;
use crate::bridge::{decode_request, decode_response, Request};
use crate::runtime::{RuntimeState, UI_BACKEND, VERSION};

/// 一条断言的结果。
struct Check {
    name: &'static str,
    ok: bool,
    detail: String,
}

fn check(name: &'static str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name,
        ok,
        detail: detail.into(),
    }
}

/// 跑完全部断言并打印结果。
pub fn run(_args: &AppArgs, data_dir: &str) -> ExitCode {
    let checks = collect(data_dir);
    let failed = checks.iter().filter(|check| !check.ok).count();

    for (index, check) in checks.iter().enumerate() {
        let mark = if check.ok { "ok  " } else { "FAIL" };
        println!(
            "[self-test] {mark} {index:>2}. {} — {}",
            check.name, check.detail
        );
    }
    println!(
        "[self-test] {}/{} checks passed (dataDir={data_dir})",
        checks.len() - failed,
        checks.len()
    );

    if failed == 0 {
        println!("SELF-TEST: ALL PASSED");
        ExitCode::SUCCESS
    } else {
        println!("SELF-TEST: FAILED ({failed} of {} failed)", checks.len());
        ExitCode::from(1)
    }
}

fn collect(data_dir: &str) -> Vec<Check> {
    let mut checks = Vec::new();

    // 1. Location：fs 解析会规范化路径，并保留 scheme。
    match Location::parse("fs:D:/Temp//x/./y/../z/") {
        Ok(Location::Fs(path)) => checks.push(check(
            "location: fs 解析与规范化",
            path.to_string_lossy() == "D:\\Temp\\x\\z",
            format!("parsed={path:?}"),
        )),
        other => checks.push(check("location: fs 解析与规范化", false, format!("{other:?}"))),
    }

    // 2. Location：虚拟位置 + to_uri 往返。
    let thispc = Location::parse("thispc:");
    let recycle = Location::parse("recycle:");
    let roundtrip = Location::parse(&Location::ThisPc.to_uri());
    checks.push(check(
        "location: 虚拟位置（thispc/recycle）与 to_uri 往返",
        thispc == Ok(Location::ThisPc) && recycle == Ok(Location::RecycleBin) && roundtrip == Ok(Location::ThisPc),
        format!("thispc={thispc:?} recycle={recycle:?} roundtrip={roundtrip:?}"),
    ));

    // 3. Location：搜索关键字允许中文与空格。
    checks.push(check(
        "location: search:<中文> 关键字",
        Location::parse("search:季度 报告") == Ok(Location::Search("季度 报告".to_string())),
        format!("{:?}", Location::parse("search:季度 报告")),
    ));

    // 4. Location：非法输入返回错误而不是 panic。
    let unknown = Location::parse("smb://host/share");
    let empty_fs = Location::parse("fs:");
    checks.push(check(
        "location: 非法输入返回错误",
        matches!(unknown, Err(LocationError::UnsupportedScheme(_)))
            && matches!(empty_fs, Err(LocationError::MissingPath(_))),
        format!("unknown={unknown:?} empty_fs={empty_fs:?}"),
    ));

    // 5. 路径规范化：混用分隔符 + "."/".." + 尾部斜杠。
    let normalized = bosun_core::normalize_path("D:/Temp//a/./b/../c/");
    checks.push(check(
        "path: 混合分隔符与 . / .. 收敛",
        normalized == "D:\\Temp\\a\\c",
        format!("{normalized:?}"),
    ));

    // 6. 路径规范化：UNC 前缀不能被 ".." 吃掉。
    let unc = bosun_core::normalize_path("//server/share/dir/../other/");
    checks.push(check(
        "path: UNC 前缀保留",
        unc == "\\\\server\\share\\other",
        format!("{unc:?}"),
    ));

    // 7. Settings：默认值与旧线 definitions() 逐项一致（24 项）。
    let settings = Settings::default();
    checks.push(check(
        "settings: 24 项默认值",
        settings.len() == 24
            && settings.mica()
            && settings.view_mode() == "details"
            && !settings.show_hidden()
            && settings.get("scroll.wheelStep").and_then(|v| v.as_f64()) == Some(0.7),
        format!(
            "len={} mica={} mode={} showHidden={}",
            settings.len(),
            settings.mica(),
            settings.view_mode(),
            settings.show_hidden()
        ),
    ));

    // 8. Settings：JSON 往返（旧文件是扁平点号键，序列化后必须是同一张表）。
    let serialized = serde_json::to_string(&settings).unwrap_or_default();
    let reparsed: Result<Settings, _> = serde_json::from_str(&serialized);
    checks.push(check(
        "settings: JSON 编解码往返（点号键）",
        reparsed.as_ref().map(|value| value == &settings).unwrap_or(false)
            && serialized.contains("\"appearance.mica\""),
        format!("{} bytes", serialized.len()),
    ));

    // 9. Session：默认值与 JSON 往返。
    let session = Session::default();
    let session_json = serde_json::to_string(&session).unwrap_or_default();
    let session_back: Result<Session, _> = serde_json::from_str(&session_json);
    checks.push(check(
        "session: 默认窗口几何与往返",
        session_back.as_ref().map(|value| value == &session).unwrap_or(false)
            && session.window.width == 1280.0
            && session.active_pane == "p1",
        format!("{session_json}"),
    ));

    // 10. 探针协议：合法请求解析。
    let ping = decode_request(r#"{"cmd":"ping"}"#);
    let resize = decode_request(r#"{"cmd":"resize","width":1400,"height":900}"#);
    let shot = decode_request(r#"{"cmd":"shot","path":"D:/Temp/Bosun-Test/x.png"}"#);
    let shot_alpha = decode_request(
        r#"{"cmd":"shot","path":"D:/Temp/Bosun-Test/x.png","alpha":true}"#,
    );
    checks.push(check(
        "protocol: ping/resize/shot 解析",
        matches!(ping, Ok(Request::Ping))
            && matches!(&resize, Ok(Request::Resize { width, height }) if *width == 1400.0 && *height == 900.0)
            && matches!(&shot, Ok(Request::Shot { path, alpha }) if path.ends_with("Bosun-Test/x.png") && !alpha)
            && matches!(&shot_alpha, Ok(Request::Shot { path, alpha }) if path.ends_with("Bosun-Test/x.png") && *alpha),
        format!(
            "ping={} resize={} shot={} shotAlpha={}",
            ping.is_ok(),
            resize.is_ok(),
            shot.is_ok(),
            shot_alpha.is_ok()
        ),
    ));

    // 11. 探针协议：非法命令与缺字段都必须得到错误，而不是 panic。
    let unknown_cmd = decode_request(r#"{"cmd":"nope"}"#);
    let missing_field = decode_request(r#"{"cmd":"resize","width":1400}"#);
    checks.push(check(
        "protocol: 非法命令被拒",
        unknown_cmd.is_err() && missing_field.is_err(),
        format!(
            "unknown={:?} missing={:?}",
            unknown_cmd.err(),
            missing_field.err()
        ),
    ));

    // 12. 探针响应：错误响应结构固定为 {"ok":false,"error":...}。
    let error_reply = decode_response(r#"{"ok":false,"error":"boom"}"#).unwrap_or(json!(null));
    let ok_reply = decode_response(r#"{"ok":true,"state":{"paneCount":1}}"#).unwrap_or(json!(null));
    checks.push(check(
        "protocol: 响应编码结构",
        error_reply["ok"] == json!(false)
            && error_reply["error"] == json!("boom")
            && ok_reply["ok"] == json!(true)
            && ok_reply["state"]["paneCount"] == json!(1),
        format!("error={error_reply} ok={ok_reply}"),
    ));

    // 13. 运行期 state 快照：uiBackend/version 新字段 + 旧字段名都在。
    let runtime = RuntimeState::new(
        &AppArgs {
            debug_pipe: Some("bosun-selftest".to_string()),
            ..Default::default()
        },
        data_dir.to_string(),
    );
    runtime.set_dpi_scale(1.5);
    runtime.set_mica_enabled(true);
    runtime.set_window_rect(Some(crate::runtime::RectPx {
        x: 100,
        y: 100,
        width: 1920,
        height: 1200,
    }));
    runtime.set_logical_rect(Some(crate::runtime::RectLogical {
        x: 100.0,
        y: 100.0,
        width: 1280.0,
        height: 800.0,
        maximized: false,
    }));
    let state = runtime.snapshot();
    checks.push(check(
        "runtime: state 快照字段",
        state["uiBackend"] == json!("gpui")
            && state["version"] == json!(VERSION)
            && state["dataDir"] == json!(data_dir)
            && state["dpiScale"] == json!(1.5)
            && state["micaEnabled"] == json!(true)
            && state["paneCount"] == json!(1)
            && state["windowRect"]["width"] == json!(1920)
            && state["windowGeometry"]["width"] == json!(1280.0)
            && state["windowSize"] == json!([1280.0, 800.0]),
        format!("{state}"),
    ));

    // 14. 真实 Win32 调用：DPI 查询必须在无窗口时也能给出正数。
    let scale = bosun_win::dpi::system_scale();
    checks.push(check(
        "win32: GetDpiForSystem 可用",
        UI_BACKEND == "gpui" && !VERSION.is_empty() && scale > 0.0 && scale.is_finite(),
        format!("systemScale={scale}"),
    ));

    checks
}
