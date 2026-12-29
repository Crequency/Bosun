//! `--self-test`：不建窗口的自检。
//!
//! 旧线约定（AGENTS.md §3）：最后一行打印 `SELF-TEST: ALL PASSED` 且退出码 0，否则
//! `SELF-TEST: FAILED` + 退出码 1。脚本按最后一行判定，所以每一条断言都必须真实执行，
//! 不能写"恒真"的占位。

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde_json::json;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::{
    GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_FLAGS_AND_ATTRIBUTES,
};

use bosun_core::{
    extended_path, sort, DirModel, Entry, EntryError, EntryKind, EntrySource, FileAttrs, FsSource,
    LayoutNode, Location, LocationError, PaneState, Session, Settings, SortKey, SortSpec,
    SplitDirection, TabState,
};
use bosun_preview::route;
use bosun_ui::shell::SidebarSide;
use bosun_win::shell_icons::{key_for, IconKey, IconVariant, LruCache};

use crate::args::AppArgs;
use crate::bridge::{decode_request, decode_response, Request};
use crate::runtime::{RuntimeState, UI_BACKEND, VERSION};

/// 一条断言的结果。
struct Check {
    name: &'static str,
    ok: bool,
    /// **环境不满足**导致的跳过：不算失败、不改变退出码，但必须显式打印原因。
    /// 与"跳过"的区别：只有我们能证明外部条件不成立时才允许 skip，写坏了内容仍然是 FAIL。
    skipped: bool,
    detail: String,
}

fn check(name: &'static str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name,
        ok,
        skipped: false,
        detail: detail.into(),
    }
}

/// 环境不满足（例如系统剪贴板被远控/剪贴板管理器长期占用）：计入 skipped，不计失败。
fn skip(name: &'static str, detail: impl Into<String>) -> Check {
    Check {
        name,
        ok: true,
        skipped: true,
        detail: detail.into(),
    }
}

/// 跑完全部断言并打印结果。
pub fn run(args: &AppArgs, data_dir: &str) -> ExitCode {
    let checks = collect(data_dir, args.skip_clipboard_test);
    let skipped = checks.iter().filter(|check| check.skipped).count();
    let failed = checks
        .iter()
        .filter(|check| !check.ok && !check.skipped)
        .count();
    let passed = checks.len() - skipped - failed;

    for (index, check) in checks.iter().enumerate() {
        let mark = if check.skipped {
            "SKIP"
        } else if check.ok {
            "ok  "
        } else {
            "FAIL"
        };
        println!(
            "[self-test] {mark} {index:>2}. {} — {}",
            check.name, check.detail
        );
    }
    println!(
        "[self-test] {passed} passed / {skipped} skipped / {failed} failed of {} (dataDir={data_dir})",
        checks.len()
    );

    if failed == 0 {
        if skipped == 0 {
            println!("SELF-TEST: ALL PASSED");
        } else {
            println!("SELF-TEST: ALL PASSED ({skipped} skipped)");
        }
        ExitCode::SUCCESS
    } else {
        println!(
            "SELF-TEST: FAILED ({failed} failed / {skipped} skipped of {} checks)",
            checks.len()
        );
        ExitCode::from(1)
    }
}

fn collect(data_dir: &str, skip_clipboard_test: bool) -> Vec<Check> {
    let mut checks = Vec::new();
    let update_config = bosun_update::validate_configuration();
    checks.push(check(
        "update: 内嵌更新源与信任根",
        update_config.is_ok(),
        match update_config {
            Err(error) => error,
            Ok(()) if bosun_update::configured() => "HTTPS 地址与根签名验证通过".into(),
            Ok(()) => "未配置线上更新源".into(),
        },
    ));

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

    // 7. Settings：默认值与定义表一致。
    let settings = Settings::default();
    checks.push(check(
        "settings: 默认值与定义表一致",
        settings.len() == bosun_core::settings::SETTING_DEFS.len()
            && settings.mica()
            && settings.text_value("appearance.theme") == "system"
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

    // 10. 探针协议：合法请求解析（M0 五条 + M1 新增命令名与 Qt 版一致）。
    let ping = decode_request(r#"{"cmd":"ping"}"#);
    let resize = decode_request(r#"{"cmd":"resize","width":1400,"height":900}"#);
    let shot = decode_request(r#"{"cmd":"shot","path":"D:/Temp/Bosun-Test/x.png"}"#);
    let shot_alpha = decode_request(
        r#"{"cmd":"shot","path":"D:/Temp/Bosun-Test/x.png","alpha":true,"settingsWindow":true}"#,
    );
    let navigate = decode_request(r#"{"cmd":"navigate","target":"fs:D:/Temp/Bosun-Test/big10w"}"#);
    let select = decode_request(r#"{"cmd":"select","index":0}"#);
    let ext = decode_request(r#"{"cmd":"selectByExt","ext":"png,txt"}"#);
    let view = decode_request(r#"{"cmd":"viewMode","mode":"icons"}"#);
    let band = decode_request(r#"{"cmd":"band","region":"top"}"#);
    let scroll = decode_request(r#"{"cmd":"scroll","angle":-120}"#);
    let key = decode_request(r#"{"cmd":"key","key":"Key_Return"}"#);
    let icon_probe = decode_request(r#"{"cmd":"iconProbe","path":"D:/Temp/Bosun-Test/preview-media/a.pdf","size":96}"#);
    checks.push(check(
        "protocol: M0/M1 命令解析",
        matches!(ping, Ok(Request::Ping))
            && matches!(&resize, Ok(Request::Resize { width, height }) if *width == 1400.0 && *height == 900.0)
            && matches!(&shot, Ok(Request::Shot { path, alpha: false, settings_window: false, dropdown: false, file_menu: false, menu_material: false, env_confirm: false, hash_panel: false, stash_panel: false }) if path.ends_with("Bosun-Test/x.png"))
            && matches!(&shot_alpha, Ok(Request::Shot { path, alpha: true, settings_window: true, dropdown: false, file_menu: false, menu_material: false, env_confirm: false, hash_panel: false, stash_panel: false }) if path.ends_with("Bosun-Test/x.png"))
            && matches!(decode_request(r#"{"cmd":"shot","path":"D:/Temp/Bosun-Test/mica.png","menuMaterial":true}"#), Ok(Request::Shot { menu_material: true, .. }))
            && matches!(&navigate, Ok(Request::Navigate { target }) if target == "fs:D:/Temp/Bosun-Test/big10w")
            && matches!(&select, Ok(Request::Select { index }) if *index == 0)
            && matches!(&ext, Ok(Request::SelectByExt { ext }) if ext == "png,txt")
            && matches!(&view, Ok(Request::ViewMode { mode }) if mode == "icons")
            && matches!(&band, Ok(Request::Band { region }) if region == "top")
            && matches!(&scroll, Ok(Request::Scroll { angle, rows }) if *angle == -120 && rows.is_none())
            && matches!(&key, Ok(Request::Key { key, modifier, settings_window: false }) if key == "Key_Return" && modifier.is_empty())
            && matches!(&icon_probe, Ok(Request::IconProbe { path, size }) if path.ends_with("a.pdf") && *size == Some(96)),
        format!(
            "navigate={} select={} ext={} view={} band={} scroll={} key={}",
            navigate.is_ok(),
            select.is_ok(),
            ext.is_ok(),
            view.is_ok(),
            band.is_ok(),
            scroll.is_ok(),
            key.is_ok()
        ),
    ));

    // 11. 探针协议：非法命令与缺字段都必须得到错误，而不是 panic。
    let unknown_cmd = decode_request(r#"{"cmd":"nope"}"#);
    let missing_field = decode_request(r#"{"cmd":"resize","width":1400}"#);
    let missing_index = decode_request(r#"{"cmd":"select"}"#);
    checks.push(check(
        "protocol: 非法命令被拒",
        unknown_cmd.is_err() && missing_field.is_err() && missing_index.is_err(),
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
    use crate::runtime::Backdrop;
    runtime.set_backdrop(Backdrop::Mica, Backdrop::Mica);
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
            && state["backdrop"] == json!("mica")
            && state["paneCount"] == json!(1)
            && state["windowRect"]["width"] == json!(1920)
            && state["windowGeometry"]["width"] == json!(1280.0)
            && state["windowSize"] == json!([1280.0, 800.0])
            // M1 文件列表面板字段必须在没有面板时也能给出默认值，脚本才不会拿到 null。
            && state["location"] == json!("")
            && state["entryCount"] == json!(0)
            && state["modelCount"] == json!(0)
            && state["selectedCount"] == json!(0)
            && state["viewMode"] == json!("details")
            && state["scrollOffset"] == json!(0.0)
            && state["loadMs"] == json!(0)
            && state["firstBatchMs"] == json!(0),
        format!("{state}"),
    ));

    // 14. 真实 Win32 调用：DPI 查询必须在无窗口时也能给出正数。
    let scale = bosun_win::dpi::system_scale();
    checks.push(check(
        "win32: GetDpiForSystem 可用",
        UI_BACKEND == "gpui" && !VERSION.is_empty() && scale > 0.0 && scale.is_finite(),
        format!("systemScale={scale}"),
    ));

    // 15. 数据层：真实目录枚举（属性/大小/扩展名/隐藏位）。用 %TEMP% 下的临时目录，
    //     不碰用户的数据目录与会话目录。
    let temp = TempDir::new("enum");
    let created = std::fs::write(temp.path.join("file2.txt"), b"hi")
        .and_then(|_| std::fs::write(temp.path.join("file10.txt"), b"hello"))
        .and_then(|_| std::fs::write(temp.path.join("hidden.dat"), b"secret"))
        .and_then(|_| std::fs::create_dir(temp.path.join("folder")));
    if created.is_ok() {
        hide_file(&temp.path.join("hidden.dat"));
    }
    let cancel = AtomicBool::new(false);
    let mut entries: Vec<Entry> = Vec::new();
    let enumerated = if created.is_ok() {
        FsSource.enumerate(&temp.path, &mut |entry| entries.push(entry), &cancel)
    } else {
        Err(EntryError::Win32(0))
    };
    let find = |name: &str| entries.iter().find(|entry| entry.name.as_ref() == name);
    checks.push(check(
        "entry: 真实目录枚举与展示字段",
        created.is_ok()
            && matches!(&enumerated, Ok(outcome) if outcome.entries == 4)
            && find("folder").map(|entry| entry.is_dir()).unwrap_or(false)
            && find("file2.txt")
                .map(|entry| entry.extension.as_ref() == "txt" && entry.size == 2)
                .unwrap_or(false)
            && find("hidden.dat").map(|entry| entry.attrs.hidden).unwrap_or(false)
            && find("folder")
                .map(|entry| entry.type_text() == "文件夹" && entry.size_text().is_empty())
                .unwrap_or(false),
        format!(
            "created={created:?} enumerated={enumerated:?} names={:?}",
            entries.iter().map(|entry| entry.name.as_ref()).collect::<Vec<_>>()
        ),
    ));

    // 16. 排序：自然序 + 目录优先 + 降序时目录仍在最前。
    let sample = vec![
        fake_entry("file10.txt", false, 10),
        fake_entry("file2.txt", false, 2),
        fake_entry("a.txt", false, 1),
        fake_entry("folder", true, 0),
    ];
    let ascending = sort::compute_order(&sample, "", true, &SortSpec::default());
    let ascending_names: Vec<&str> = ascending
        .iter()
        .map(|index| sample[*index as usize].name.as_ref())
        .collect();
    let descending = sort::compute_order(
        &sample,
        "",
        true,
        &SortSpec {
            key: SortKey::Name,
            descending: true,
            folders_first: true,
        },
    );
    let descending_names: Vec<&str> = descending
        .iter()
        .map(|index| sample[*index as usize].name.as_ref())
        .collect();
    checks.push(check(
        "sort: file2 < file10、目录优先、降序",
        ascending_names == vec!["folder", "a.txt", "file2.txt", "file10.txt"]
            && descending_names == vec!["folder", "file10.txt", "file2.txt", "a.txt"],
        format!("asc={ascending_names:?} desc={descending_names:?}"),
    ));

    // 17. 长路径（>260）：扩展前缀创建 + 用显示路径枚举回来。
    let long_base = TempDir::new("long");
    let mut long_dir = long_base.path.to_string_lossy().into_owned();
    while long_dir.len() < 280 {
        long_dir.push_str("\\abcdefghij");
    }
    let extended = extended_path(&long_dir);
    let long_created = std::fs::create_dir_all(&extended).is_ok()
        && std::fs::write(format!("{extended}\\long.txt"), b"x").is_ok();
    let mut long_count = 0usize;
    let long_result = if long_created {
        FsSource.enumerate(Path::new(&long_dir), &mut |_| long_count += 1, &cancel)
    } else {
        Err(EntryError::Win32(0))
    };
    let _ = std::fs::remove_dir_all(&extended);
    checks.push(check(
        "path: >260 长路径可枚举",
        long_created
            && long_count == 1
            && matches!(&long_result, Ok(outcome) if outcome.entries == 1)
            && extended.starts_with("\\\\?\\"),
        format!(
            "len={} extended={extended} count={long_count} result={long_result:?}",
            long_dir.len()
        ),
    ));

    // 18. 模型：过滤/排序作用在已加载条目上，选中按条目（不是行号）保持。
    let mut model = DirModel::new(false, SortSpec::default());
    model.append(vec![
        fake_entry("b.txt", false, 2),
        fake_entry("a.png", false, 5),
        fake_entry("c.txt", false, 1),
    ]);
    model.finish_load();
    let total = model.row_count();
    model.select_only(1);
    model.set_filter("txt");
    let filtered = model.row_count();
    let selected_after_filter = model.is_selected_row(0);
    model.set_sort(SortKey::Size, true);
    let size_order: Vec<String> = (0..model.row_count())
        .filter_map(|row| model.entry_at(row).map(|entry| entry.name.to_string()))
        .collect();
    model.set_filter("");
    checks.push(check(
        "model: 过滤/排序不重枚举，选中按条目保持",
        total == 3
            && filtered == 2
            && selected_after_filter
            && size_order == vec!["b.txt", "c.txt"],
        format!("total={total} filtered={filtered} sizeOrder={size_order:?}"),
    ));

    // 19. 会话兼容：Qt 旧 schema、坏字段回落、新字段往返。
    let legacy = Session::from_json(
        r#"{
            "layout": {
                "panes": {
                    "p1": {
                        "tabs": [{"location": "fs:D:/Temp/Bosun-Test/big10w", "path": "D:/Temp/Bosun-Test/big10w"}],
                        "locationUri": "fs:D:/Temp/Bosun-Test/big10w",
                        "path": "D:/Temp/Bosun-Test/big10w",
                        "viewMode": "details",
                        "zoomLevel": -1
                    }
                },
                "activePaneId": "p1",
                "nextSerial": 2
            },
            "window": {"x": 100, "y": 50, "width": 1200, "height": 760, "maximized": true},
            "sidebars": {"nav": 280, "tool": 0}
        }"#,
    );
    let broken = Session::from_json(
        r#"{"window":{"width":"oops"},"panes":[{"location":"fs:C:/Windows","viewMode":7,"selected":"nope"}]}"#,
    );
    let mut roundtrip = Session::default();
    roundtrip.window.width = 1440.0;
    roundtrip.panes[0].location = "fs:D:/Temp/Bosun-Test/big10w".to_string();
    roundtrip.panes[0].set_view_mode("icons");
    roundtrip.panes[0].scroll_offset = 777.0;
    roundtrip.panes[0].selected = vec!["D:\\Temp\\a.txt".to_string()];
    // M3a 起每个窗格有 tabs：活动页签必须与顶层字段一致才是合法会话。
    // 这里同时改两边，覆盖的是"新 schema 往返"，不是"只改顶层"的兼容写法。
    let pane_location = roundtrip.panes[0].location.clone();
    let pane_selected = roundtrip.panes[0].selected.clone();
    if let Some(tab) = roundtrip.panes[0].tabs.first_mut() {
        tab.location = pane_location;
        tab.set_view_mode("icons");
        tab.scroll_offset = 777.0;
        tab.selected = pane_selected;
    }
    let back = Session::from_json(&roundtrip.to_json());
    checks.push(check(
        "session: Qt 旧 schema + 坏字段默认 + 新字段往返",
        legacy.panes.len() == 1
            && legacy.panes[0].location == "fs:D:/Temp/Bosun-Test/big10w"
            && legacy.window.width == 1200.0
            && legacy.window.maximized
            && legacy.active_pane == "p1"
            && broken.window.width == 1280.0
            && broken.panes[0].location == "fs:C:/Windows"
            && broken.panes[0].view_mode() == "details"
            && broken.panes[0].selected.is_empty()
            && back == roundtrip,
        format!(
            "legacy={:?} brokenWidth={} roundtrip={}",
            legacy.panes.first().map(|pane| pane.location.clone()),
            broken.window.width,
            back == roundtrip
        ),
    ));

    // 20. 错误分类：不存在 vs 不是目录（两者在 UI 上提示不同）。
    // 不能写死盘符：D: 可能是未就绪的可移动盘，那会得到 ERROR_NOT_READY (21) 而不是 NotFound。
    // 用测试自己的临时目录下的不存在路径——父目录确定存在，错误码也确定是 NotFound。
    let missing = FsSource.enumerate(
        &temp.path.join("__bosun_selftest_missing__"),
        &mut |_| {},
        &cancel,
    );
    let not_dir = FsSource.enumerate(&temp.path.join("file2.txt"), &mut |_| {}, &cancel);
    checks.push(check(
        "entry: 错误区分（不存在/不是目录）",
        matches!(missing, Err(EntryError::NotFound))
            && matches!(not_dir, Err(EntryError::NotDirectory)),
        format!("missing={missing:?} notDir={not_dir:?}"),
    ));


    // 21. 图标缓存键：普通文件按扩展名共享，缩略图/可执行文件按 路径+mtime+size。
    let class_a = key_for(IconVariant::Small, "C:\\a\\x.txt", false, "txt", 1, 2, 24);
    let class_b = key_for(IconVariant::Small, "C:\\b\\y.txt", false, "txt", 9, 8, 24);
    let touched = key_for(IconVariant::Thumb, "C:\\a\\x.png", false, "png", 10, 20, 96);
    let retouched = key_for(IconVariant::Thumb, "C:\\a\\x.png", false, "png", 11, 20, 96);
    let exe = key_for(IconVariant::Small, "C:\\a\\x.exe", false, "exe", 1, 2, 24);
    checks.push(check(
        "icon: 缓存键（扩展名类 / 逐文件 + mtime）",
        class_a == class_b
            && matches!(class_a, IconKey::Class { .. })
            && touched != retouched
            && matches!(touched, IconKey::File { .. })
            && matches!(exe, IconKey::File { .. }),
        format!("classShared={} thumbInvalidated={}", class_a == class_b, touched != retouched),
    ));

    // 22. 图标缓存 LRU：容量 2 放 3 个，最久未用的被淘汰；命中会把条目挪到最近使用。
    let mut lru: LruCache<&str, u32> = LruCache::new(2);
    lru.insert("a", 1);
    lru.insert("b", 2);
    let refreshed = lru.get(&"a").copied() == Some(1);
    lru.insert("c", 3);
    checks.push(check(
        "icon: LRU 淘汰（容量 2，命中保活）",
        refreshed && lru.len() == 2 && lru.get(&"b").is_none() && lru.get(&"c") == Some(&3),
        format!("len={} refreshed={refreshed}", lru.len()),
    ));

    // 23. 缩略图回退：没有缩略图处理器的文件（.txt）必须回落到普通图标而不是 None。
    let icon_dir = TempDir::new("icon");
    let icon_file = icon_dir.path.join("bosun-icon-probe.txt");
    let _ = std::fs::write(&icon_file, b"icon probe");
    let fallback = bosun_win::shell_icons::probe_path(&icon_file.to_string_lossy(), 96);
    checks.push(check(
        "icon: 无缩略图时回退普通图标",
        matches!(&fallback, Ok(bitmap) if bitmap.kind.as_str() == "icon" && bitmap.width > 0 && bitmap.height > 0),
        format!(
            "{:?}",
            fallback.as_ref().map(|bitmap| (bitmap.kind.as_str(), bitmap.width, bitmap.height))
        ),
    ));

    // 24. 真缩略图：验收夹具里的视频必须能拿到缩略图（没有夹具时如实标注跳过）。
    let media = Path::new("D:\\Temp\\Bosun-Test\\preview-media\\e-clip.mp4");
    let (thumb_ok, thumb_detail) = if media.exists() {
        match bosun_win::shell_icons::probe_path(&media.to_string_lossy(), 96) {
            Ok(bitmap) => (
                bitmap.kind.as_str() == "thumb" && bitmap.width > 0 && bitmap.height > 0,
                format!("kind={} {}x{}", bitmap.kind.as_str(), bitmap.width, bitmap.height),
            ),
            Err(err) => (false, err),
        }
    } else {
        (true, "夹具缺失（D:/Temp/Bosun-Test/preview-media）——跳过".to_string())
    };
    checks.push(check("icon: 视频缩略图（GetImage）", thumb_ok, thumb_detail));

    // 25. 原生右键菜单：真的向 Shell 要一次文件菜单（只 QueryContextMenu，不弹出）。
    //     系统弹出菜单是独立窗口，窗口截屏抓不到；这条断言证明"能拿到非空菜单"。
    let menu_fixture = Path::new("D:\\Temp\\Bosun-Test\\preview-media\\a-problem.pdf");
    let (menu_ok, menu_detail) = if menu_fixture.exists() {
        let paths = vec![menu_fixture.to_string_lossy().into_owned()];
        match bosun_win::context_menu::query_selection(&paths, false) {
            Ok(summary) => (
                // 至少要有"打开"这一档的数量；同时确认 Shell 对象跑在 STA 上。
                summary.items.len() >= 3
                    && summary.items.iter().any(|item| !item.text.is_empty())
                    && summary.apartment == bosun_win::context_menu::Apartment::Sta,
                format!(
                    "items={} apartment={} handler={} first={:?}",
                    summary.items.len(),
                    summary.apartment.as_str(),
                    summary.level.as_str(),
                    summary
                        .items
                        .iter()
                        .take(3)
                        .map(|item| item.text.as_str())
                        .collect::<Vec<_>>()
                ),
            ),
            Err(err) => (false, err),
        }
    } else {
        (true, "夹具缺失（D:/Temp/Bosun-Test/preview-media）——跳过".to_string())
    };
    checks.push(check("contextMenu: 原生菜单项查询非空（STA）", menu_ok, menu_detail));

    // 26. Shift 走 CMF_EXTENDEDVERBS：目录背景菜单实测多出"在此处打开 PowerShell 窗口"
    //     与"在此处打开 Linux shell"两项。文件菜单在本机 Win11 上两档相同（经典菜单
    //     本来就含"打开方式/发送到"），所以拿目录背景做断言。
    let bg_dir = Path::new("D:\\Temp\\Bosun-Test");
    let (shift_ok, shift_detail) = if bg_dir.is_dir() {
        let dir = bg_dir.to_string_lossy().into_owned();
        // 进程内第一次 QueryContextMenu 会漏掉一部分延迟注册的扩展（实测 24 项 → 之后 36 项），
        // 先热身一次再把两档放在同一条起跑线上比较。
        let _ = bosun_win::context_menu::query_background(&dir, false);
        let normal = bosun_win::context_menu::query_background(&dir, false);
        let extended = bosun_win::context_menu::query_background(&dir, true);
        match (normal, extended) {
            (Ok(normal), Ok(extended)) => {
                let normal_texts: Vec<String> =
                    normal.items.iter().map(|item| item.text.clone()).collect();
                let extended_texts: Vec<String> =
                    extended.items.iter().map(|item| item.text.clone()).collect();
                let extra: Vec<&String> = extended_texts
                    .iter()
                    .filter(|text| !normal_texts.contains(text))
                    .collect();
                (
                    extended_texts != normal_texts && extended.items.len() > normal.items.len(),
                    format!(
                        "normal={} shift={} extra={:?}",
                        normal.items.len(),
                        extended.items.len(),
                        extra
                    ),
                )
            }
            (normal, extended) => (
                false,
                format!("normal={:?} shift={:?}", normal.err(), extended.err()),
            ),
        }
    } else {
        (true, "夹具缺失（D:/Temp/Bosun-Test）——跳过".to_string())
    };
    checks.push(check("contextMenu: Shift 菜单项多于普通菜单", shift_ok, shift_detail));

    // 27. 拖放数据对象：CF_HDROP 编解码往返，以及 "Preferred DropEffect" 是 copy|move。
    //     不调用 DoDragDrop —— 自检不能真的开始一次系统拖拽。
    let hdrop_dir = TempDir::new("drag-hdrop");
    let alpha = hdrop_dir.path.join("alpha.txt");
    let beta = hdrop_dir.path.join("beta.txt");
    let _ = std::fs::write(&alpha, b"a");
    let _ = std::fs::write(&beta, b"b");
    let drag_paths = vec![
        alpha.to_string_lossy().into_owned(),
        beta.to_string_lossy().into_owned(),
    ];
    let hdrop = bosun_win::drag_drop::make_file_data_object(&drag_paths)
        .and_then(|data| bosun_win::drag_drop::read_file_data_object(&data));
    checks.push(check(
        "drag: CF_HDROP 编解码 + Preferred DropEffect",
        matches!(&hdrop, Ok(probe) if probe.paths == drag_paths && probe.preferred == 3),
        match &hdrop {
            Ok(probe) => format!(
                "paths={:?} preferred={}",
                probe.paths,
                bosun_win::drag_drop::dropeffect_text(probe.preferred)
            ),
            Err(err) => err.clone(),
        },
    ));

    // 28. 拖入落盘：与真实 drop 共用 apply_drop，复制后文件真的出现、内容一致。
    let drop_root = TempDir::new("drag-drop");
    let drop_source = drop_root.path.join("src");
    let drop_target = drop_root.path.join("dst");
    let _ = std::fs::create_dir_all(&drop_source);
    let _ = std::fs::write(drop_source.join("one.txt"), b"one");
    let _ = std::fs::write(drop_source.join("two.txt"), b"two");
    let drop_sources = vec![
        drop_source.join("one.txt").to_string_lossy().into_owned(),
        drop_source.join("two.txt").to_string_lossy().into_owned(),
    ];
    let drop_target_text = drop_target.to_string_lossy().into_owned();
    let first_drop = bosun_win::drag_drop::apply_drop(
        &drop_sources,
        &drop_target_text,
        bosun_win::drag_drop::DropEffect::Copy,
    );
    let first_ok = matches!(&first_drop, Ok(report)
            if report.completed() == 2
                && report.renamed.is_empty()
                && report.failed.is_empty())
        && std::fs::read(drop_target.join("one.txt"))
            .map(|bytes| bytes == b"one")
            .unwrap_or(false)
        && drop_target.join("two.txt").exists();
    checks.push(check(
        "drag: drop 内部函数复制（真实文件）",
        first_ok,
        match &first_drop {
            Ok(report) => format!(
                "copied={:?} renamed={} failed={:?}",
                report.copied,
                report.renamed.len(),
                report.failed
            ),
            Err(err) => err.clone(),
        },
    ));

    // 29. 同名第二次进入：自动加 " - 副本"，不覆盖原文件、不询问对话框。
    let second_drop = bosun_win::drag_drop::apply_drop(
        &drop_sources,
        &drop_target_text,
        bosun_win::drag_drop::DropEffect::Copy,
    );
    let second_ok = matches!(&second_drop, Ok(report)
            if report.completed() == 2
                && report.renamed.len() == 2
                && report.failed.is_empty())
        && drop_target.join("one - 副本.txt").exists()
        && drop_target.join("two - 副本.txt").exists()
        && std::fs::read(drop_target.join("one.txt"))
            .map(|bytes| bytes == b"one")
            .unwrap_or(false);
    checks.push(check(
        "drag: 同名自动加 \" - 副本\"",
        second_ok,
        match &second_drop {
            Ok(report) => format!(
                "renamed={:?}",
                report
                    .renamed
                    .iter()
                    .map(|item| item.to.as_str())
                    .collect::<Vec<_>>()
            ),
            Err(err) => err.clone(),
        },
    ));

    // 30. IFileOperation 队列：连续提交 3 个复制，串行执行、按提交顺序出结果、文件真的到齐。
    //     队列是单 STA 线程 + 自有消息泵，"串行"在这里是结构保证，但必须用观测证明。
    let ops_root = TempDir::new("file-ops");
    let ops_src = ops_root.path.join("src");
    let ops_dst = ops_root.path.join("dst");
    let _ = std::fs::create_dir_all(&ops_src);
    let ops_target = ops_dst.to_string_lossy().into_owned();
    let mut submitted: Vec<u64> = Vec::new();
    let mut submit_error = String::new();
    for index in 0..3 {
        let path = ops_src.join(format!("serial-{index}.txt"));
        let _ = std::fs::write(&path, format!("payload-{index}"));
        match bosun_win::file_ops::submit(bosun_win::file_ops::Op::copy(
            vec![path.to_string_lossy().into_owned()],
            &ops_target,
        )) {
            Ok(op_id) => submitted.push(op_id),
            Err(err) => submit_error = err,
        }
    }
    let queue_idle = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let serial_files = (0..3)
        .all(|index| ops_dst.join(format!("serial-{index}.txt")).is_file());
    // 顺序：队列里只可能有一条 STA 线程，所以结果的 opId 必须严格递增且包含这 3 条。
    let queue_ordered = queue_idle
        .recent
        .windows(2)
        .all(|pair| pair[0].op_id < pair[1].op_id);
    let queue_matched: Vec<u64> = queue_idle
        .recent
        .iter()
        .map(|result| result.op_id)
        .filter(|op_id| submitted.contains(op_id))
        .collect();
    let serial_ok = submit_error.is_empty()
        && submitted.len() == 3
        && queue_idle.idle()
        && serial_files
        && queue_ordered
        && queue_matched == submitted
        && queue_idle.recent.iter().all(|result| result.ok);
    checks.push(check(
        "fileOp: 队列串行执行 3 个复制",
        serial_ok,
        format!(
            "submitted={submitted:?} matched={queue_matched:?} ordered={queue_ordered}              files={serial_files} idle={} submitError={submit_error:?}",
            queue_idle.idle()
        ),
    ));

    // 31. 冲突策略：rename 生成 " - 副本" 且原文件不动；overwrite 真的替换内容。
    let conflict_src = ops_src.join("conflict.txt");
    let _ = std::fs::write(&conflict_src, b"v1");
    let conflict_dst = ops_dst.join("conflict.txt");
    let _ = std::fs::write(&conflict_dst, b"old");
    let conflict_item = vec![conflict_src.to_string_lossy().into_owned()];
    let rename_request = bosun_win::file_ops::Op::copy(conflict_item.clone(), &ops_target)
        .with_collision(bosun_win::file_ops::Collision::Rename);
    let _ = bosun_win::file_ops::submit(rename_request);
    let _ = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    // 冲突改名后的名字由 Shell 按系统语言给（中文 " - 副本.txt"、英文 " - Copy.txt"），
    // 不能硬编码——CI 的 windows-latest 是英文系统。找"除了 conflict.txt 之外的那个新文件"。
    let copy_name = std::fs::read_dir(&ops_dst)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| {
            path != &conflict_dst
                && path
                    .file_name()
                    .map(|name| {
                        let name = name.to_string_lossy();
                        name.starts_with("conflict") && name.ends_with(".txt")
                    })
                    .unwrap_or(false)
        });
    let rename_kept = std::fs::read(&conflict_dst)
        .map(|bytes| bytes == b"old")
        .unwrap_or(false)
        && copy_name.as_ref().is_some_and(|path| path.is_file());
    let overwrite_request = bosun_win::file_ops::Op::copy(conflict_item, &ops_target)
        .with_collision(bosun_win::file_ops::Collision::Overwrite);
    let _ = bosun_win::file_ops::submit(overwrite_request);
    let overwrite_idle = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let overwritten = std::fs::read(&conflict_dst)
        .map(|bytes| bytes == b"v1")
        .unwrap_or(false)
        && overwrite_idle.recent.last().map(|result| result.ok).unwrap_or(false);
    checks.push(check(
        "fileOp: 冲突策略 rename/overwrite",
        rename_kept && overwritten,
        format!(
            "rename 未覆盖={rename_kept}（副本 {:?}）overwrite 覆盖={overwritten}",
            copy_name
        ),
    ));

    // 32. 取消：预置取消请求后提交，操作必须在起点中止，且不留半个文件。
    //     真实的"复制中途取消"只能人手点（或 200MB 探针），自检要的是**确定性**。
    let cancel_src = ops_src.join("cancel.bin");
    let _ = std::fs::write(&cancel_src, vec![7u8; 8192]);
    let cancel_dst = ops_root.path.join("cancel-dst");
    let _ = std::fs::create_dir_all(&cancel_dst);
    bosun_win::file_ops::request_abort();
    let cancel_id = bosun_win::file_ops::submit(bosun_win::file_ops::Op::copy(
        vec![cancel_src.to_string_lossy().into_owned()],
        cancel_dst.to_string_lossy().into_owned(),
    ));
    let cancel_idle = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let expected_cancel_id = *cancel_id.as_ref().unwrap_or(&0);
    let cancelled = cancel_idle
        .recent
        .iter()
        .rev()
        .find(|result| result.op_id == expected_cancel_id);
    let cancel_ok = matches!(&cancelled, Some(result) if result.cancelled && !result.ok)
        && !cancel_dst.join("cancel.bin").exists()
        && cancel_idle.idle();
    checks.push(check(
        "fileOp: 取消（预置请求 → 起点中止）",
        cancel_ok,
        match (&cancelled, &cancel_id) {
            (Some(result), Ok(op_id)) => format!(
                "opId={op_id} cancelled={} ok={} 残留={}",
                result.cancelled,
                result.ok,
                cancel_dst.join("cancel.bin").exists()
            ),
            (_, Err(err)) => format!("提交失败: {err}"),
            (None, Ok(op_id)) => format!("opId={op_id} 结果缺失"),
        },
    ));

    // 33. 撤销栈：复制成功后记一条"删掉副本"的逆操作，撤销真的把副本删掉。
    //     栈的清洁度很重要：先清空，避免前面 30~32 条留下的记录干扰断言。
    bosun_core::undo::clear();
    let undo_root = TempDir::new("undo");
    let undo_src_dir = undo_root.path.join("src");
    let undo_dst_dir = undo_root.path.join("dst");
    let _ = std::fs::create_dir_all(&undo_src_dir);
    let _ = std::fs::create_dir_all(&undo_dst_dir);
    let undo_source = undo_src_dir.join("copy-me.txt");
    let _ = std::fs::write(&undo_source, b"undo-copy");
    let _ = bosun_win::file_ops::submit(bosun_win::file_ops::Op::copy(
        vec![undo_source.to_string_lossy().into_owned()],
        undo_dst_dir.to_string_lossy().into_owned(),
    ));
    let _ = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let copy_recorded = bosun_core::undo::state();
    let copied_path = undo_dst_dir.join("copy-me.txt");
    let copy_undo = bosun_win::undo_ops::undo_now(Duration::from_secs(30));
    let copy_undo_ok = copy_recorded.depth == 1
        && copy_recorded.last_kind.as_deref() == Some("removeCopies")
        && copy_recorded.last.as_deref() == Some("复制 1 项")
        && copy_undo.ok
        && !copied_path.exists()
        && undo_source.exists()
        && bosun_core::undo::depth() == 0;
    checks.push(check(
        "undo: 复制的逆操作（删掉副本）",
        copy_undo_ok,
        format!(
            "recorded={:?}/{:?} depth={} undo={:?} 副本还在={} 源还在={}",
            copy_recorded.last,
            copy_recorded.last_kind,
            copy_recorded.depth,
            copy_undo.error,
            copied_path.exists(),
            undo_source.exists()
        ),
    ));

    let redo_ready = bosun_core::undo::state();
    let copy_redo = bosun_win::undo_ops::redo_now(Duration::from_secs(30));
    let copy_redo_ok = redo_ready.redo_depth == 1
        && copy_redo.is_redo
        && copy_redo.ok
        && copied_path.is_file()
        && std::fs::read(&copied_path).is_ok_and(|data| data == b"undo-copy")
        && undo_source.exists()
        && bosun_core::undo::depth() == 1
        && bosun_core::undo::redo_depth() == 0;
    checks.push(check(
        "redo: 撤销复制后可重做（重新记录 Undo）",
        copy_redo_ok,
        format!(
            "redoReady={} isRedo={} ok={} error={:?} depth={} redoDepth={}",
            redo_ready.redo_depth, copy_redo.is_redo, copy_redo.ok, copy_redo.error,
            bosun_core::undo::depth(), bosun_core::undo::redo_depth()
        ),
    ));

    let redo_undo = bosun_win::undo_ops::undo_now(Duration::from_secs(30));
    let redo_undo_ok = redo_undo.ok
        && !copied_path.exists()
        && bosun_core::undo::depth() == 0
        && bosun_core::undo::redo_depth() == 1;
    checks.push(check(
        "redo: 重做后的新 Undo 可再撤销",
        redo_undo_ok,
        format!("ok={} error={:?} copied={} depth={} redoDepth={}",
            redo_undo.ok, redo_undo.error, copied_path.exists(),
            bosun_core::undo::depth(), bosun_core::undo::redo_depth()),
    ));

    // 同名冲突必须以 Shell 实际创建的文件为准，原文件即使同名也不能进入逆操作。
    let existing = std::fs::write(&copied_path, b"existing");
    let conflict = bosun_win::file_ops::submit(bosun_win::file_ops::Op::copy(
        vec![undo_source.to_string_lossy().into_owned()],
        undo_dst_dir.to_string_lossy().into_owned(),
    ));
    let _ = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let conflict_cleared_redo = bosun_core::undo::state().redo_depth == 0;
    checks.push(check(
        "redo: 新操作清空 Redo",
        conflict.is_ok() && conflict_cleared_redo,
        format!("submitted={} redoDepth={}", conflict.is_ok(), bosun_core::undo::state().redo_depth),
    ));
    let files_in_dest = || std::fs::read_dir(&undo_dst_dir).map(|dir| dir.count()).ok();
    let count_before = files_in_dest();
    let undone = bosun_win::undo_ops::undo_now(Duration::from_secs(30));
    checks.push(check(
        "undo: 同名冲突只回收新建的副本",
        existing.is_ok() && conflict.is_ok() && count_before == Some(2)
            && undone.ok && files_in_dest() == Some(1)
            && std::fs::read(&copied_path).is_ok_and(|data| data == b"existing")
            && std::fs::read(&undo_source).is_ok_and(|data| data == b"undo-copy"),
        format!("before={count_before:?} undo={undone:?}"),
    ));

    // 相同长度的原地编辑、同路径替换和目录追加都不能被 Ctrl+Z 清除。
    for scenario in ["edit", "replace", "folder"] {
        bosun_core::undo::clear();
        let source = undo_src_dir.join(scenario);
        let target = undo_dst_dir.join(scenario);
        let setup = if scenario == "folder" {
            std::fs::create_dir(&source)
        } else {
            std::fs::write(&source, b"original")
        };
        let submitted = bosun_win::file_ops::submit(bosun_win::file_ops::Op::copy(
            vec![source.to_string_lossy().into_owned()],
            undo_dst_dir.to_string_lossy().into_owned(),
        ));
        let _ = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
        let protected = if scenario == "folder" { target.join("new.txt") } else { target.clone() };
        let replaced = scenario != "replace" || std::fs::rename(&target, undo_dst_dir.join("old")).is_ok();
        let before = bosun_core::undo::state();
        let edited = std::fs::write(&protected, b"modified");
        let outcome = bosun_win::undo_ops::undo_now(Duration::from_secs(30));
        checks.push(check(
            match scenario {
                "edit" => "undo: 保留已编辑副本",
                "replace" => "undo: 保留同路径替换的新文件",
                _ => "undo: 保留新增内容的目录",
            },
            setup.is_ok() && submitted.is_ok() && replaced && edited.is_ok()
                && before.depth == 1 && !outcome.ok && !outcome.empty
                && (scenario == "folder" || before.last_reversible)
                && std::fs::read(&protected).is_ok_and(|data| data == b"modified"),
            format!("record={before:?} outcome={outcome:?}"),
        ));
    }

    // 34. 撤销栈：删除到回收站后**从回收站还原**（M2c 最难的一条）。
    //     走的是 PostDeleteItem 给的回收站条目解析名 + IFileOperation::MoveItem。
    bosun_core::undo::clear();
    let trash_source = undo_src_dir.join("trash-me.txt");
    let _ = std::fs::write(&trash_source, b"undo-restore");
    let _ = bosun_win::file_ops::submit(bosun_win::file_ops::Op::delete(
        vec![trash_source.to_string_lossy().into_owned()],
        false,
    ));
    let _ = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let trash_recorded = bosun_core::undo::state();
    let trash_deleted = !trash_source.exists();
    let trash_undo = bosun_win::undo_ops::undo_now(Duration::from_secs(30));
    let trash_restored = std::fs::read(&trash_source)
        .map(|bytes| bytes == b"undo-restore")
        .unwrap_or(false);
    checks.push(check(
        "undo: 删除到回收站 → 从回收站还原",
        trash_deleted
            && trash_recorded.last_kind.as_deref() == Some("restoreRecycled")
            && trash_undo.ok
            && trash_restored
            && bosun_core::undo::depth() == 0,
        format!(
            "已删除={trash_deleted} recorded={:?} undoOk={} error={:?} 已还原={trash_restored}",
            trash_recorded.last_kind, trash_undo.ok, trash_undo.error
        ),
    ));

    // 35. 不可撤销标记：永久删除进栈但标为不可撤销，撤销时跳过并给出原因。
    bosun_core::undo::clear();
    let perm_source = undo_src_dir.join("perm.txt");
    let _ = std::fs::write(&perm_source, b"permanent");
    let _ = bosun_win::file_ops::submit(bosun_win::file_ops::Op::delete(
        vec![perm_source.to_string_lossy().into_owned()],
        true,
    ));
    let _ = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let perm_recorded = bosun_core::undo::state();
    let perm_undo = bosun_win::undo_ops::undo_now(Duration::from_secs(10));
    checks.push(check(
        "undo: 永久删除标为不可撤销",
        perm_recorded.depth == 1
            && !perm_recorded.last_reversible
            && perm_recorded.last_kind.as_deref() == Some("irreversible")
            && perm_undo.skipped
            && perm_undo.reason.is_some()
            && !perm_source.exists()
            && bosun_core::undo::depth() == 0,
        format!(
            "recorded={:?} reversible={} skipped={} reason={:?}",
            perm_recorded.last_kind,
            perm_recorded.last_reversible,
            perm_undo.skipped,
            perm_undo.reason
        ),
    ));

    // 35b. Redo 的真实动作覆盖：rename / move / delete / createFolder。
    //     统一用 undo_now -> redo_now 的两步，确认不是只对 Copy 拼了特例。
    let redo_root = TempDir::new("redo-actions");
    let redo_src = redo_root.path.join("src");
    let redo_dst = redo_root.path.join("dst");
    let _ = std::fs::create_dir_all(&redo_src);
    let _ = std::fs::create_dir_all(&redo_dst);

    bosun_core::undo::clear();
    let old_name = redo_src.join("old-name.txt");
    let new_name = redo_src.join("new-name.txt");
    let _ = std::fs::write(&old_name, b"rename-redo");
    let rename_submit = bosun_win::file_ops::submit(bosun_win::file_ops::Op::rename(
        old_name.to_string_lossy().into_owned(), "new-name.txt"));
    let rename_idle = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let renamed_undo = bosun_win::undo_ops::undo_now(Duration::from_secs(30));
    let renamed_undo_ok = renamed_undo.ok && old_name.is_file() && !new_name.exists();
    let renamed_redo = bosun_win::undo_ops::redo_now(Duration::from_secs(30));
    checks.push(check(
        "redo: 重命名",
        renamed_undo_ok && renamed_redo.ok
            && new_name.is_file() && !old_name.exists()
            && std::fs::read(&new_name).is_ok_and(|data| data == b"rename-redo"),
        format!("submit={rename_submit:?} last={:?} undo(ok={} empty={} error={:?}) redo(ok={} empty={} error={:?}) old={} new={} depth={} redoDepth={}",
            rename_idle.recent.last().map(|r| (r.ok, r.completed, r.error.clone())),
            renamed_undo.ok, renamed_undo.empty, renamed_undo.error,
            renamed_redo.ok, renamed_redo.empty, renamed_redo.error,
            old_name.exists(), new_name.exists(),
            bosun_core::undo::depth(), bosun_core::undo::redo_depth()),
    ));

    bosun_core::undo::clear();
    let move_src = redo_src.join("move.txt");
    let move_dst = redo_dst.join("move.txt");
    let _ = std::fs::write(&move_src, b"move-redo");
    let move_submit = bosun_win::file_ops::submit(bosun_win::file_ops::Op::move_to(
        vec![move_src.to_string_lossy().into_owned()],
        redo_dst.to_string_lossy().into_owned()));
    let move_idle = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let moved_undo = bosun_win::undo_ops::undo_now(Duration::from_secs(30));
    let moved_undo_ok = moved_undo.ok && move_src.is_file() && !move_dst.exists();
    let moved_redo = bosun_win::undo_ops::redo_now(Duration::from_secs(30));
    checks.push(check(
        "redo: 移动",
        moved_undo_ok && moved_redo.ok && move_dst.is_file() && !move_src.exists(),
        format!("submit={move_submit:?} last={:?} undo(ok={} empty={} error={:?}) redo(ok={} empty={} error={:?}) src={} dst={} depth={} redoDepth={}",
            move_idle.recent.last().map(|r| (r.ok, r.completed, r.error.clone())),
            moved_undo.ok, moved_undo.empty, moved_undo.error,
            moved_redo.ok, moved_redo.empty, moved_redo.error,
            move_src.exists(), move_dst.exists(),
            bosun_core::undo::depth(), bosun_core::undo::redo_depth()),
    ));

    bosun_core::undo::clear();
    let delete_redo = redo_src.join("delete-redo.txt");
    let _ = std::fs::write(&delete_redo, b"delete-redo");
    let delete_submit = bosun_win::file_ops::submit(bosun_win::file_ops::Op::delete(
        vec![delete_redo.to_string_lossy().into_owned()], false));
    let delete_idle = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let deleted_undo = bosun_win::undo_ops::undo_now(Duration::from_secs(30));
    let deleted_undo_ok = deleted_undo.ok && delete_redo.is_file();
    let deleted_redo = bosun_win::undo_ops::redo_now(Duration::from_secs(30));
    checks.push(check(
        "redo: 删除到回收站",
        deleted_undo_ok && deleted_redo.ok && !delete_redo.exists(),
        format!("submit={delete_submit:?} last={:?} undo(ok={} empty={} error={:?}) redo(ok={} empty={} error={:?}) exists={} depth={} redoDepth={}",
            delete_idle.recent.last().map(|r| (r.ok, r.completed, r.error.clone())),
            deleted_undo.ok, deleted_undo.empty, deleted_undo.error,
            deleted_redo.ok, deleted_redo.empty, deleted_redo.error, delete_redo.exists(),
            bosun_core::undo::depth(), bosun_core::undo::redo_depth()),
    ));

    bosun_core::undo::clear();
    let created_path = redo_root.path.join("created-redo");
    let created_submit = bosun_win::file_ops::submit(bosun_win::file_ops::Op::create_folder(
        redo_root.path.to_string_lossy().into_owned(), "created-redo".to_string()));
    let created_idle = bosun_win::file_ops::wait_idle(Duration::from_secs(30));
    let created_undo = bosun_win::undo_ops::undo_now(Duration::from_secs(30));
    let created_undo_ok = created_undo.ok && !created_path.exists();
    let created_redo = bosun_win::undo_ops::redo_now(Duration::from_secs(30));
    checks.push(check(
        "redo: 新建文件夹",
        created_undo_ok && created_redo.ok && created_path.is_dir(),
        format!("submit={created_submit:?} last={:?} undo(ok={} empty={} error={:?}) redo(ok={} empty={} error={:?}) exists={} depth={} redoDepth={}",
            created_idle.recent.last().map(|r| (r.ok, r.completed, r.error.clone())),
            created_undo.ok, created_undo.empty, created_undo.error,
            created_redo.ok, created_redo.empty, created_redo.error, created_path.exists(),
            bosun_core::undo::depth(), bosun_core::undo::redo_depth()),
    ));
    bosun_core::undo::clear();

    // 36. 剪贴板：CF_HDROP + Preferred DropEffect 写进去再读回来。
    //     注意副作用：自检会覆盖当前剪贴板（与 Explorer 互通必须用真剪贴板，没有替代品）。
    //
    //     分层语义（不要用"跳过"掩盖真正的 bug）：
    //     - 剪贴板**打不开**（远控软件 / 剪贴板管理器长期 OpenClipboard，本机 RustDesk + ToDesk
    //       就是这种）→ SKIP，带 Win32 错误码，不计失败、不改退出码；
    //     - 打得开但往返内容不对 → FAIL，这是我们的 bug；
    //     - 往返中途被别的程序抢走（第二次探测也打不开）→ SKIP，理由写"中途被抢占"。
    let clip_name = "clipboard: CF_HDROP + Preferred DropEffect 往返";
    match (!skip_clipboard_test).then(bosun_win::clipboard::can_open) {
        None => checks.push(skip(clip_name, "按参数跳过系统剪贴板写入")),
        Some(Err(code)) => checks.push(skip(
            clip_name,
            format!("环境占用: Win32 0x{code:08X}，可能被远控/剪贴板管理器持有"),
        )),
        Some(Ok(())) => {
            let clip_a = undo_src_dir.join("clip-a.txt");
            let clip_b = undo_src_dir.join("clip-b.txt");
            let _ = std::fs::write(&clip_a, b"a");
            let _ = std::fs::write(&clip_b, b"b");
            let clip_paths = vec![
                clip_a.to_string_lossy().into_owned(),
                clip_b.to_string_lossy().into_owned(),
            ];
            let clip_wrote = bosun_win::clipboard::set_files(
                &clip_paths,
                bosun_win::clipboard::ClipEffect::Move,
            );
            let clip_read = bosun_win::clipboard::read_files();
            let clip_ok = matches!(&clip_wrote, Ok(count) if *count == 2)
                && matches!(&clip_read, Ok(payload)
                    if payload.paths == clip_paths
                        && payload.effect == bosun_win::clipboard::ClipEffect::Move
                        && payload.effect_reported);
            if clip_ok {
                checks.push(check(
                    clip_name,
                    true,
                    match (&clip_wrote, &clip_read) {
                        (Ok(count), Ok(payload)) => format!(
                            "wrote={count} read={} effect={} reported={}",
                            payload.paths.len(),
                            payload.effect.as_str(),
                            payload.effect_reported
                        ),
                        _ => String::new(),
                    },
                ));
            } else {
                let detail = match (&clip_wrote, &clip_read) {
                    (Ok(count), Ok(payload)) => format!(
                        "wrote={count} read={} effect={} reported={} paths={:?}",
                        payload.paths.len(),
                        payload.effect.as_str(),
                        payload.effect_reported,
                        payload.paths
                    ),
                    (Err(err), _) => format!("写剪贴板失败: {err}"),
                    (_, Err(err)) => format!("读剪贴板失败: {err}"),
                };
                // 往返失败之后再探一次：如果是环境被抢走，明说是环境，不算我们的失败。
                match bosun_win::clipboard::can_open() {
                    Err(code) => checks.push(skip(
                        clip_name,
                        format!(
                            "环境占用: Win32 0x{code:08X}（往返中途被抢占），可能被远控/剪贴板管理器持有；{detail}"
                        ),
                    )),
                    Ok(()) => checks.push(check(clip_name, false, detail)),
                }
            }
        }
    }

    // 37. M3a：分栏树 + 外壳布局的会话往返（新字段读写、旧 schema 回落）。
    let mut layout = LayoutNode::single("p1");
    layout
        .split("p1", SplitDirection::Horizontal, "p2")
        .expect("split p1");
    layout
        .split("p2", SplitDirection::Vertical, "p3")
        .expect("split p2");
    layout.set_ratio(1, 0.4);
    let mut shell_session = Session::default();
    shell_session.layout = layout.clone();
    shell_session.panes = vec![
        PaneState::new("p1", TabState::new("fs:D:\\Temp\\Bosun-Test")),
        PaneState::new("p2", TabState::new("fs:D:\\Temp")),
        PaneState::new("p3", TabState::new("fs:D:\\")),
    ];
    shell_session.active_pane = "p2".to_string();
    shell_session.shell.left.width = 320.0;
    shell_session.shell.left.visible = true;
    shell_session.shell.right.width = 400.0;
    shell_session.shell.right.visible = true;
    shell_session.shell.panel.height = 260.0;
    shell_session.shell.panel.visible = true;
    shell_session.shell.panel.active_tab = 1;
    let shell_json = shell_session.to_json();
    let shell_back = Session::from_json(&shell_json);
    let old_session = Session::from_json(r#"{"panes":[{"location":"fs:D:\\Temp"}]}"#);
    let layout_ok = shell_back.layout == layout
        && shell_back.layout.leaves() == vec!["p1", "p2", "p3"]
        && shell_back.panes.len() == 3
        && shell_back.active_pane == "p2"
        && shell_back.shell.left.width == 320.0
        && shell_back.shell.right.width == 400.0
        && shell_back.shell.panel.height == 260.0
        && shell_back.shell.panel.visible
        && shell_back.shell.panel.active_tab == 1
        && shell_back.panes[1].tabs.len() == 1
        // 旧 schema（只有 panes、没有 layout/shell）：缺的字段回落默认，不能整份会话作废。
        && old_session.layout == LayoutNode::single("p1")
        && old_session.shell.left.visible
        && !old_session.shell.panel.visible
        && old_session.panes[0].location == "fs:D:/Temp";
    checks.push(check(
        "layout: 分栏树 + 外壳布局会话往返（旧 schema 回落）",
        layout_ok,
        format!(
            "leaves={:?} active={} left={} right={} panel={}x{} oldLocation={}",
            shell_back.layout.leaves(),
            shell_back.active_pane,
            shell_back.shell.left.width,
            shell_back.shell.right.width,
            shell_back.shell.panel.height,
            shell_back.shell.panel.active_tab,
            old_session.panes[0].location
        ),
    ));

    // 38. M3a：命令面板的模糊匹配（中文、子序列、无匹配）。
    let view_entries = bosun_ui::palette::command_entries("视图");
    let ids: Vec<&str> = view_entries.iter().map(|entry| entry.id.as_str()).collect();
    let palette_ok = view_entries.len() == 4
        && ["view.details", "view.icons","view.columns","view.combined"].iter().all(|id|ids.contains(id))
        && bosun_ui::palette::command_entries("").len() == bosun_ui::palette::COMMANDS.len()
        && bosun_ui::palette::command_entries("zzzz").is_empty()
        && bosun_ui::palette::fuzzy_score("", "任意").is_some()
        && bosun_ui::palette::fuzzy_score("视图", "下栏：操作队列").is_none();
    checks.push(check(
        "palette: 中文模糊匹配（视图 → 4 条命令）",
        palette_ok,
        format!(
            "视图 -> {:?}；空查询 {} 条；无匹配 {} 条",
            ids,
            bosun_ui::palette::COMMANDS.len(),
            bosun_ui::palette::command_entries("zzzz").len()
        ),
    ));

    // 39. M3b：驱动器查询（快速层 < 50 ms、卷信息与盘符一一对应）。
    let drive_started = std::time::Instant::now();
    let drive_snapshot = bosun_win::drives::refresh();
    let drive_total_ms = drive_started.elapsed().as_millis() as u64;
    let ready = drive_snapshot
        .drives
        .iter()
        .filter(|drive| drive.state == bosun_win::drives::DriveState::Ready)
        .count();
    let sized = drive_snapshot
        .drives
        .iter()
        .filter(|drive| drive.state == bosun_win::drives::DriveState::Ready && drive.total > 0)
        .count();
    // 判据：至少一个盘符、快速层 < 50 ms（验收的硬指标）、每个 Ready 卷都能给出总量，
    // 且占用比在 0–1 之间（不出现"用过 > 总量"这种算术错误）。
    let ratios_ok = drive_snapshot.drives.iter().all(|drive| match drive.used_ratio() {
        Some(ratio) => (0.0..=1.0).contains(&ratio),
        None => drive.total == 0,
    });
    // 占用条的两个阈值（≥85% 琥珀、≥95% 红）是纯函数，直接断言。
    let levels_ok = bosun_ui::this_pc_view::usage_level(0.10) == "normal"
        && bosun_ui::this_pc_view::usage_level(0.85) == "warn"
        && bosun_ui::this_pc_view::usage_level(0.949) == "warn"
        && bosun_ui::this_pc_view::usage_level(0.95) == "danger"
        && bosun_ui::this_pc_view::usage_level(1.0) == "danger";
    let drive_ok = !drive_snapshot.drives.is_empty()
        && drive_snapshot.list_ms < 50
        && sized > 0
        && ratios_ok
        && levels_ok;
    checks.push(check(
        "drives: 卷枚举（快速层 < 50 ms、Ready 卷给得出总量）",
        drive_ok,
        format!(
            "drives={} ready={} sized={} listMs={} volumeMs={} totalMs={} first={:?}",
            drive_snapshot.drives.len(),
            ready,
            sized,
            drive_snapshot.list_ms,
            drive_snapshot.volume_ms,
            drive_total_ms,
            drive_snapshot
                .drives
                .first()
                .map(|drive| (drive.letter, drive.kind.as_str(), drive.state.as_str()))
        ),
    ));

    // 40. M3b：回收站（$I 元数据解析 + 命名空间枚举可调用）。
    //
    // $I 的 V2 布局是"8 字节版本 + 8 字节大小 + 8 字节 FILETIME + 4 字节字符数 + UTF-16 路径"；
    // 这里造一份合成元数据，断言原路径/大小/时间三项都解析对了。再真枚举一次回收站：
    // 空回收站也必须是 Ok（不能因为"没东西"就报错，界面靠它区分"空"与"读失败"）。
    let mut info = Vec::new();
    info.extend_from_slice(&2u64.to_le_bytes());
    info.extend_from_slice(&4096u64.to_le_bytes());
    let deleted_filetime: u64 = 133_000_000_000_000_000;
    info.extend_from_slice(&deleted_filetime.to_le_bytes());
    let original = "D:\\Temp\\Bosun-Test\\recycled.txt";
    let mut wide: Vec<u16> = original.encode_utf16().collect();
    wide.push(0);
    info.extend_from_slice(&(wide.len() as u32).to_le_bytes());
    for unit in &wide {
        info.extend_from_slice(&unit.to_le_bytes());
    }
    let parsed = bosun_win::recycle::parse_info(&info);
    let recycle_list = bosun_win::recycle::list();
    let meta_ok = matches!(&parsed, Some(meta)
        if meta.original_path == original
            && meta.size == 4096
            && meta.deleted_ms > 0);
    checks.push(check(
        "recycle: $I 元数据解析 + 命名空间枚举",
        meta_ok && recycle_list.is_ok(),
        match (&parsed, &recycle_list) {
            (Some(meta), Ok(items)) => format!(
                "path={:?} size={} deletedText={} items={}",
                meta.original_path,
                meta.size,
                bosun_win::recycle::format_unix_ms(meta.deleted_ms),
                items.len()
            ),
            (None, _) => "parse_info 返回 None".to_string(),
            (_, Err(err)) => format!("recycle::list 失败: {err}"),
        },
    ));

    // 41. M3b：导航树（父链归一化 + 懒加载只枚举一层）。
    //
    // 父链是"自动展开到当前目录"的唯一依据：大小写与斜杠都归一化后才能与 expanded 对上。
    // 懒加载用真目录验证：建一个带子目录与文件的临时目录，只应看到子目录。
    let nav_dir = TempDir::new("nav-tree");
    let _ = std::fs::create_dir_all(nav_dir.path.join("child-a"));
    let _ = std::fs::create_dir_all(nav_dir.path.join("child-b"));
    let _ = std::fs::write(nav_dir.path.join("file.txt"), b"x");
    let chain = bosun_ui::nav_tree::ancestor_keys("d:/temp/bosun-test/x");
    let children = bosun_ui::nav_tree::children_for(&nav_dir.path.to_string_lossy());
    let child_names: Vec<String> = children
        .as_ref()
        .map(|list| list.iter().map(|child| child.name.clone()).collect())
        .unwrap_or_default();
    let chain_ok = chain
        == vec![
            "d:\\".to_string(),
            "d:\\temp".to_string(),
            "d:\\temp\\bosun-test".to_string(),
            "d:\\temp\\bosun-test\\x".to_string(),
        ];
    let lazy_ok = child_names == vec!["child-a".to_string(), "child-b".to_string()];
    checks.push(check(
        "navTree: 父链归一化 + 懒加载只枚举一层",
        chain_ok && lazy_ok,
        format!("chain={chain:?} children={child_names:?}"),
    ));

    // 42. P1 框选：4 DIP 阈值（逐轴，不是欧氏距离）+ 自动滚动的速度/单帧上限。
    //
    // Qt 的判定是 |dx|<4 && |dy|<4：3.9×3.9 的斜向手抖欧氏距离是 5.5 DIP，
    // 按距离判会把"点一下"变成框选——那是「轻点空白变框选」这条坑的第二形态。
    // 自动滚动：速度 = 移出量×12 夹到 ±1200 DIP/s，16ms 一帧，单帧 ≤19.2 DIP。
    let threshold_ok = !bosun_ui::file_panel::band_threshold_reached(3.9, 0.0)
        && !bosun_ui::file_panel::band_threshold_reached(0.0, -3.99)
        && !bosun_ui::file_panel::band_threshold_reached(3.9, 3.9)
        && bosun_ui::file_panel::band_threshold_reached(4.0, 0.0)
        && bosun_ui::file_panel::band_threshold_reached(-4.2, 0.5);
    let speed_ok = (bosun_ui::file_panel::auto_scroll_speed(100.0) - 1200.0).abs() < 0.01
        && (bosun_ui::file_panel::auto_scroll_speed(-100.0) + 1200.0).abs() < 0.01
        && (bosun_ui::file_panel::auto_scroll_speed(3.0) - 36.0).abs() < 0.01
        && bosun_ui::file_panel::auto_scroll_speed(0.0) == 0.0;
    let step_ok = (bosun_ui::file_panel::auto_scroll_step(100.0) - 19.2).abs() < 0.001
        && (bosun_ui::file_panel::auto_scroll_step(-100.0) + 19.2).abs() < 0.001
        && (bosun_ui::file_panel::auto_scroll_step(1.0) - 0.192).abs() < 0.001;
    checks.push(check(
        "band: 4 DIP 逐轴阈值 + 自动滚动档位",
        bosun_ui::file_panel::BAND_THRESHOLD_DIP == 4.0
            && bosun_ui::file_panel::AUTO_SCROLL_FRAME_MS == 16
            && threshold_ok
            && speed_ok
            && step_ok,
        format!(
            "threshold={threshold_ok} speed={speed_ok} step={step_ok} (maxSpeed={} gain={})",
            bosun_ui::file_panel::AUTO_SCROLL_MAX_SPEED,
            bosun_ui::file_panel::AUTO_SCROLL_GAIN
        ),
    ));

    // 43. P1 空白单击：只清本窗格且延迟 250ms；双击清所有窗格（≥2 拍）。
    //
    // 延迟存在的唯一理由是双击：第一下也是单击，直接清会先闪一次再被双击的清空覆盖。
    let armed = std::time::Instant::now();
    let early = bosun_ui::file_panel::blank_clear_due(armed, armed + Duration::from_millis(249));
    let exact = bosun_ui::file_panel::blank_clear_due(armed, armed + Duration::from_millis(250));
    let single_keeps = !bosun_ui::file_panel::blank_click_clears_all(1);
    let double_clears_all = bosun_ui::file_panel::blank_click_clears_all(2);
    checks.push(check(
        "selection: 空白单击延迟 250ms / 双击清所有窗格",
        bosun_ui::file_panel::BLANK_CLEAR_DELAY_MS == 250
            && !early
            && exact
            && single_keeps
            && double_clears_all,
        format!("early={early} exact={exact} singleKeeps={single_keeps} doubleClearsAll={double_clears_all}"),
    ));

    // 44. P1 视觉 token：竖条行 == 选中行，颜色/宽度/gutter 与 Qt 基线一致。
    //
    // 竖条由 row_chrome 反推，所以"条亮着但行没选中"在结构上不可能出现。
    let mut token_model = DirModel::new(false, SortSpec::default());
    token_model.append(vec![
        fake_entry("alpha.txt", false, 1),
        fake_entry("beta.txt", false, 2),
        fake_entry("gamma", true, 0),
    ]);
    token_model.finish_load();
    token_model.select_only(0);
    token_model.select_range_to(2, true);
    let bars = bosun_ui::file_panel::accent_bar_rows(&token_model);
    let selected_rows = token_model.selected_rows(usize::MAX);
    let active_row = bosun_ui::file_panel::row_chrome(true, false, true);
    let inactive_row = bosun_ui::file_panel::row_chrome(true, false, false);
    let hover_row = bosun_ui::file_panel::row_chrome(false, true, true);
    let plain_row = bosun_ui::file_panel::row_chrome(false, false, true);
    checks.push(check(
        "visual: 竖条 == 选中集 + hover/选中/accent 色值",
        bars == selected_rows
            && bars == vec![0, 1, 2]
            && active_row.background == gpui::rgb(0x303b43)
            && inactive_row.background == gpui::rgb(0x363636)
            && hover_row.background == gpui::rgb(0x2d2d2d)
            && plain_row.background.a == 0.0
            && active_row.accent_bar == gpui::rgb(0x60cdff)
            && inactive_row.accent_bar.a == 0.0
            && bosun_ui::theme::ACCENT_BAR_WIDTH == 3.0
            && bosun_ui::theme::GUTTER_WIDTH == 28.0
            && (bosun_ui::theme::icon_cell_height(104.0, 64.0) - 102.0).abs() < 0.001
            && (bosun_ui::theme::icon_cell_height(200.0, 88.0) - 188.0).abs() < 0.001
            // 六档缩放的表格值（P2 才接 Ctrl+滚轮，这里先钉住 Qt 的取值）
            && bosun_ui::theme::ZOOM_CELL_WIDTHS == [72.0, 96.0, 116.0, 140.0, 168.0, 200.0]
            && bosun_ui::theme::ZOOM_ICON_SIZES == [32.0, 40.0, 48.0, 60.0, 72.0, 88.0],
        format!(
            "bars={bars:?} selected={selected_rows:?} active={:?} inactive={:?} hover={:?}",
            active_row.background, inactive_row.background, hover_row.background
        ),
    ));

    // 45. P2 滚轮：一格 = 84px，且 Lines→angle 的换算能把系统行数还原成刻度。
    let tuning = bosun_ui::file_panel::ScrollTuning::default();
    let notch = bosun_ui::file_panel::wheel_base_px(-120.0, &tuning);
    let notch_up = bosun_ui::file_panel::wheel_base_px(120.0, &tuning);
    checks.push(check(
        "scroll: 一格滚轮 = 84px（120 × 0.7）",
        (notch - 84.0).abs() < 0.001
            && (notch_up + 84.0).abs() < 0.001
            && (bosun_ui::theme::WHEEL_NOTCH_PX - 84.0).abs() < 0.001
            && (bosun_ui::file_panel::lines_to_angle(3.0) - 120.0).abs() < 0.001,
        format!("notch={notch} up={notch_up} px={}", bosun_ui::theme::WHEEL_NOTCH_PX),
    ));

    // 46. P2 滚轮速度自适应：慢节奏 1.0×，快速连滚逼近 3.0×，间隔 >200ms 或反向归零。
    let mut slow = bosun_ui::file_panel::WheelSpeed::new();
    for step in 0..4 {
        slow.feed(84.0, step as f32 * 200.0);
    }
    let mut fast = bosun_ui::file_panel::WheelSpeed::new();
    for step in 0..5 {
        fast.feed(84.0, step as f32 * 16.0);
    }
    let mut gap = bosun_ui::file_panel::WheelSpeed::new();
    gap.feed(84.0, 0.0);
    let gap_reset = gap.feed(84.0, 500.0);
    let mut reverse = bosun_ui::file_panel::WheelSpeed::new();
    reverse.feed(84.0, 0.0);
    let reverse_reset = reverse.feed(-84.0, 20.0);
    let slow_gain = bosun_ui::file_panel::wheel_gain_for_speed(slow.speed(), &tuning);
    let fast_gain = bosun_ui::file_panel::wheel_gain_for_speed(fast.speed(), &tuning);
    let slow_ms = bosun_ui::file_panel::wheel_duration_for_speed(slow.speed(), &tuning);
    let fast_ms = bosun_ui::file_panel::wheel_duration_for_speed(fast.speed(), &tuning);
    checks.push(check(
        "scroll: EMA 速度倍率边界（慢 1.0× / 快 3.0× / 归零）",
        (slow_gain - 1.0).abs() < 0.01
            && fast_gain > 2.95
            && (slow_ms - 200.0).abs() < 0.01
            && (fast_ms - 90.0).abs() < 0.01
            && gap_reset
            && reverse_reset
            && reverse.speed() == 0.0,
        format!(
            "slow={slow_gain:.2}/{slow_ms:.0}ms fast={fast_gain:.2}/{fast_ms:.0}ms gap={gap_reset} rev={reverse_reset}"
        ),
    ));

    // 47. P2 缩放：六档取值 + 负数档（列表/双栏）夹紧 + Ctrl+0 复位到档 3。
    let mut zoom_ok = true;
    let mut zoom_detail = String::new();
    for (index, level) in (0..=5).enumerate() {
        let (width, icon, height) = bosun_ui::theme::zoom_geometry(level);
        let expected_height = bosun_ui::theme::icon_cell_height(width, icon);
        if (width - bosun_ui::theme::ZOOM_CELL_WIDTHS[index]).abs() > 0.001
            || (height - expected_height).abs() > 0.001
        {
            zoom_ok = false;
            zoom_detail = format!("level={level} w={width} icon={icon} h={height}");
        }
    }
    checks.push(check(
        "zoom: 六档几何 / 档位夹紧 / Ctrl+0 复位档 3",
        zoom_ok
            && bosun_ui::theme::clamp_zoom(9) == 5
            && bosun_ui::theme::clamp_zoom(-9) == -2
            && bosun_ui::theme::clamp_zoom(-1) == -1
            && bosun_core::session::clamp_zoom(-7) == -2
            && bosun_ui::theme::ZOOM_RESET == 3
            // 档 3 = 第 4 档（140 宽 / 60 图标 / 高 max(128, 98) = 128）
            && (bosun_ui::theme::zoom_geometry(3).0 - 140.0).abs() < 0.001
            && (bosun_ui::theme::zoom_geometry(3).2 - 128.0).abs() < 0.001,
        if zoom_ok {
            "geometry ok".to_string()
        } else {
            zoom_detail
        },
    ));

    // 48. P2 缩放锚定：换档后"当前行"仍在视口内（Qt positionViewAtIndex(anchor, Center)）。
    let grid_offset = bosun_ui::file_panel::zoom_anchor_offset(100, 4, 104.0, 600.0);
    let grid_row_y = 25.0 * 104.0 - grid_offset;
    let list_offset = bosun_ui::file_panel::zoom_anchor_offset(7, 1, 28.0, 400.0);
    let list_row_y = 7.0 * 28.0 - list_offset;
    let first_row_offset = bosun_ui::file_panel::zoom_anchor_offset(0, 4, 104.0, 600.0);
    checks.push(check(
        "zoom: 锚定行换档后不飞出视口",
        grid_offset >= 0.0
            && grid_row_y >= 0.0
            && grid_row_y + 104.0 <= 600.0
            && list_offset >= 0.0
            && list_row_y >= 0.0
            && list_row_y + 28.0 <= 400.0
            && first_row_offset == 0.0,
        format!(
            "grid offset={grid_offset} y={grid_row_y} list offset={list_offset} y={list_row_y}"
        ),
    ));

    // 45. P1 footer toast：2800ms 超时、绿/红配色、最大宽 60% 的中间省略。
    let shown_at = std::time::Instant::now();
    let toast = bosun_ui::status_bar::Toast::new(
        "已删除 3 项",
        bosun_ui::status_bar::ToastKind::Success,
        shown_at,
    );
    let alive = !toast.expired(shown_at + Duration::from_millis(2799));
    let gone = toast.expired(shown_at + Duration::from_millis(2800));
    let kind_ok = bosun_ui::status_bar::ToastKind::classify("删除失败：拒绝访问")
        == bosun_ui::status_bar::ToastKind::Error
        && bosun_ui::status_bar::ToastKind::classify("已删除 3 项")
            == bosun_ui::status_bar::ToastKind::Success;
    let long = "D:\\Temp\\Bosun-Test\\一个很长的文件名.txt";
    let elided = bosun_ui::status_bar::elide_middle(long, 20);
    let elide_ok = elided.chars().count() == 20
        && elided.contains('…')
        && elided.starts_with("D:\\Temp")
        && elided.ends_with(".txt");
    let width_ok = (bosun_ui::status_bar::Toast::max_chars(1200.0) as f32
        - (1200.0f32 * 0.6 / 7.0).floor())
        .abs()
        < 0.5;
    checks.push(check(
        "toast: 2800ms 超时 + 绿/红语气 + 中间省略",
        bosun_ui::status_bar::TOAST_DURATION_MS == 2800
            && bosun_ui::status_bar::TOAST_HEIGHT == 36.0
            && bosun_ui::status_bar::TOAST_MAX_WIDTH_RATIO == 0.6
            && alive
            && gone
            && kind_ok
            && elide_ok
            && width_ok,
        format!("alive={alive} gone={gone} kind={kind_ok} elided={elided:?}"),
    ));

    let grace = bosun_ui::status_bar::ToastKind::Success.color();
    let warn = bosun_ui::status_bar::ToastKind::Error.color();
    checks.push(check(
        "toast: 绿 #6fcf97 / 红 #e06c75",
        grace == gpui::rgb(0x6fcf97) && warn == gpui::rgb(0xe06c75),
        format!("ok={grace:?} err={warn:?}"),
    ));

    // 51. P3 侧栏折叠：三宽度（preferred/min/max）必须一起归零。
    //
    // Qt 的坑是「只把 visible 设 false，SplitView 还留着一条空条」。GPUI 里没有 SplitView，
    // 但渲染读的就是这三个数，所以这条断言等价于「收起后界面上没有空条」。
    let left_open = bosun_ui::shell::sidebar_widths(SidebarSide::Left, true, 260.0, 1280.0);
    let left_closed = bosun_ui::shell::sidebar_widths(SidebarSide::Left, false, 260.0, 1280.0);
    let right_open = bosun_ui::shell::sidebar_widths(SidebarSide::Right, true, 300.0, 1280.0);
    let right_closed = bosun_ui::shell::sidebar_widths(SidebarSide::Right, false, 300.0, 1280.0);
    let collapse_ok = left_closed.is_collapsed()
        && right_closed.is_collapsed()
        && left_closed.preferred == 0.0
        && left_closed.min == 0.0
        && left_closed.max == 0.0
        // 展开态仍要有真实宽度：否则钳制那条断言会因为「全是 0」而假过。
        && (left_open.preferred - 260.0).abs() < 0.001
        && (right_open.preferred - 300.0).abs() < 0.001;
    checks.push(check(
        "shell: 收起时三宽度一起归零（无空条）",
        collapse_ok,
        format!(
            "left {:?}/{:?} right {:?}/{:?}",
            left_open, left_closed, right_open, right_closed
        ),
    ));

    // 52. P3 右栏宽度语义：内容 150..min(720, 窗宽×60%)，总宽再加 36 DIP 的图标栏。
    let narrow_ok = bosun_ui::shell::clamp_right_content(10.0, 1280.0) == 150.0;
    let wide_ok = bosun_ui::shell::clamp_right_content(900.0, 1280.0) == 720.0;
    let ratio_ok = bosun_ui::shell::clamp_right_content(900.0, 1000.0) == 600.0;
    let pass_ok = (bosun_ui::shell::clamp_right_content(400.0, 1280.0) - 400.0).abs() < 0.001;
    // 窄窗（720 宽）时 60% = 432 > 150，上限就跟着窗宽走；连窗宽都不给 150 时才落到下限。
    let tiny_ok = bosun_ui::shell::clamp_right_content(900.0, 200.0) == 150.0;
    let total_ok = (bosun_ui::shell::sidebar_total_width(SidebarSide::Right, true, 300.0, 1280.0)
        - (300.0 + bosun_ui::theme::SHELL_RAIL_WIDTH))
        .abs()
        < 0.001
        && (bosun_ui::shell::sidebar_total_width(SidebarSide::Right, false, 300.0, 1280.0)
            - bosun_ui::theme::SHELL_RAIL_WIDTH)
            .abs()
            < 0.001;
    checks.push(check(
        "shell: 右栏内容 150..min(720,60%) + 常驻 36 DIP rail",
        narrow_ok && wide_ok && ratio_ok && pass_ok && tiny_ok && total_ok,
        format!(
            "narrow={narrow_ok} wide={wide_ok} ratio={ratio_ok} passthrough={pass_ok} tiny={tiny_ok} total={total_ok}"
        ),
    ));

    // 53. P3 surfaceAlpha：0.35 + 0.30 × 亮度（未知 0.50），亮度来自 16×16 灰度采样。
    //
    // 没有换壁纸的能力（那会改用户的桌面），所以用位图直接验证公式与采样：
    // 纯黑/纯白/中灰三张图分别应得到 0.35 / 0.65 / 约 0.50。
    let black = vec![0u8, 0, 0, 255].repeat(16 * 16);
    let white = vec![255u8, 255, 255, 255].repeat(16 * 16);
    let mid = vec![128u8, 128, 128, 255].repeat(16 * 16);
    let luma_black = bosun_win::wallpaper::luminance_of_rgba(16, 16, &black);
    let luma_white = bosun_win::wallpaper::luminance_of_rgba(16, 16, &white);
    let luma_mid = bosun_win::wallpaper::luminance_of_rgba(16, 16, &mid);
    let alpha_black = bosun_win::wallpaper::alpha_for_luminance(luma_black);
    let alpha_white = bosun_win::wallpaper::alpha_for_luminance(luma_white);
    let alpha_mid = bosun_win::wallpaper::alpha_for_luminance(luma_mid);
    let formula_ok = (bosun_win::wallpaper::alpha_for_luminance(-1.0)
        - bosun_win::wallpaper::ALPHA_UNKNOWN)
        .abs()
        < 0.0001
        && (bosun_win::wallpaper::alpha_for_luminance(0.5) - 0.5).abs() < 0.0001
        && (alpha_black - 0.35).abs() < 0.01
        && (alpha_white - 0.65).abs() < 0.01
        // 128/255 = 0.502 → 0.35 + 0.30×0.502 ≈ 0.5006（量化误差容许 0.01）
        && (alpha_mid - 0.50).abs() < 0.01
        && alpha_black < alpha_mid
        && alpha_mid < alpha_white;
    checks.push(check(
        "surfaceAlpha: 0.35 + 0.30×壁纸亮度（未知 0.50）",
        formula_ok,
        format!(
            "luma {luma_black:.3}/{luma_mid:.3}/{luma_white:.3} → alpha {alpha_black:.3}/{alpha_mid:.3}/{alpha_white:.3}"
        ),
    ));
    let mut materials = Settings::defaults();
    let material_ok = Backdrop::requested(&materials) == Backdrop::Acrylic
        && materials.set_clamped("appearance.backdrop", json!("mica")).is_ok()
        && Backdrop::requested(&materials) == Backdrop::Mica
        && materials.set_clamped("appearance.mica", json!(false)).is_ok()
        && Backdrop::requested(&materials) == Backdrop::Solid;
    runtime.set_backdrop(Backdrop::Mica, Backdrop::Solid);
    let fallback = runtime.snapshot();
    checks.push(check(
        "settings: 亚克力、云母、纯色切换及不可用时的状态",
        material_ok && fallback["backdropRequested"] == "mica"
            && fallback["backdrop"] == "solid" && fallback["backdropFallback"] == true
            && fallback["micaEnabled"] == false,
        format!("request={:?} actual={}", Backdrop::requested(&materials), fallback["backdrop"]),
    ));

    // 54. M5a 设置：定义表与默认表逐项对齐，且 全部设置都能往返落盘。
    //
    // 设置窗口是**按定义表画的**：表里少一项就画不出来，多一项就是死键；
    // 所以这里不只看 defaults().len()，而是把 SETTING_DEFS 的键逐个拿去查默认值。
    let defaults = Settings::defaults();
    let defs_complete = bosun_core::settings::SETTING_DEFS.iter().all(|def| {
        defaults.get(def.key).is_some()
            && bosun_core::settings::definition(def.key).map(|found| found.key) == Some(def.key)
    });
    let mut roundtrip = Settings::defaults();
    let mut roundtrip_ok = roundtrip.set_clamped("appearance.backdrop", json!("mica")).is_ok()
        && roundtrip.set_clamped(bosun_core::settings::MICA_MENU_FOCUS, json!("menu")).is_ok()
        && roundtrip.set_clamped("files.itemMenuPins", json!(["properties", "paste", "paste"])).is_ok()
        && roundtrip.set_clamped("files.backgroundMenuPins", json!(["unknown"])).is_err()
        && roundtrip.set_clamped("appearance.micaStrength", json!(64)).is_ok()
        && roundtrip.set_clamped("appearance.acrylicStrength", json!(45)).is_ok()
        && roundtrip.set_clamped("appearance.micaPanelOpacityOffset", json!(-27)).is_ok()
        && roundtrip.set_clamped("appearance.acrylicPanelOpacityOffset", json!(59)).is_ok()
        && roundtrip.set_clamped("appearance.micaWallpaperTint", json!(false)).is_ok()
        && roundtrip.set_clamped("appearance.micaLightStrength", json!(81)).is_ok()
        && roundtrip.set_clamped("appearance.micaLightPanelOpacityOffset", json!(24)).is_ok()
        && roundtrip
            .set_clamped("scroll.wheelStep", json!(1.35))
            .is_ok()
        && roundtrip
            .set_clamped("view.showHidden", json!(true))
            .is_ok()
        && roundtrip
            .set_clamped("preview.backend", json!("native"))
            .is_ok();
    let temp = TempDir::new("settings");
    let settings_path = temp.path.join("settings.json");
    roundtrip_ok = roundtrip_ok && roundtrip.save(&settings_path).is_ok();
    let reloaded = Settings::load(&settings_path);
    roundtrip_ok = roundtrip_ok
        && reloaded.get("scroll.wheelStep").and_then(|v| v.as_f64()) == Some(1.35)
        && reloaded.bool_value("view.showHidden")
        && reloaded.text_value("preview.backend") == "native"
        && reloaded.text_value("appearance.backdrop") == "mica"
        && reloaded.text_value(bosun_core::settings::MICA_MENU_FOCUS) == "menu"
        && reloaded.int_value("appearance.micaStrength") == 64
        && reloaded.int_value("appearance.acrylicStrength") == 45
        && reloaded.int_value("appearance.micaPanelOpacityOffset") == -27
        && reloaded.int_value("appearance.acrylicPanelOpacityOffset") == 50
        && reloaded.int_value(reloaded.backdrop_profile(false).strength) == 81
        && reloaded.int_value(reloaded.backdrop_profile(true).strength) == 64
        && reloaded.int_value("appearance.micaLightPanelOpacityOffset") == 24
        && reloaded.choices_value("files.itemMenuPins") == ["paste", "properties"]
        && reloaded.choices_value("files.backgroundMenuPins") == ["paste", "newFolder", "refresh"]
        && !reloaded.bool_value("appearance.micaWallpaperTint")
        && reloaded.bool_value("appearance.acrylicWallpaperTint")
        && reloaded.get("appearance.mica") == Some(&json!(true));
    let migrated = serde_json::from_value::<Settings>(json!({
        "appearance.wallpaperTint": false,
        "appearance.panelOpacityOffset": -12,
        "appearance.micaPanelOpacityOffset": 23,
    })).unwrap().normalized();
    roundtrip_ok &= !migrated.bool_value("appearance.micaWallpaperTint")
        && !migrated.bool_value("appearance.acrylicWallpaperTint")
        && migrated.int_value("appearance.micaPanelOpacityOffset") == 23
        && migrated.int_value("appearance.micaLightPanelOpacityOffset") == 23
        && migrated.int_value("appearance.acrylicLightPanelOpacityOffset") == -12
        && migrated.int_value("appearance.acrylicPanelOpacityOffset") == -12;
    checks.push(check(
        "settings: 定义表与默认表对齐 + JSON 往返",
        defs_complete && roundtrip_ok,
        format!(
            "defs={} saved={} wheelStep={} showHidden={} backend={}",
            bosun_core::settings::SETTING_DEFS.len(),
            settings_path.is_file(),
            reloaded.number_value("scroll.wheelStep"),
            reloaded.bool_value("view.showHidden"),
            reloaded.text_value("preview.backend")
        ),
    ));

    // 55. M5a 设置：恢复默认把各项设置全部改回来（含写错过的类型也被纠正）。
    let mut reset = reloaded.clone();
    reset.reset_to_defaults();
    let reset_ok = reset == Settings::defaults()
        && !reset.bool_value("view.showHidden")
        && (reset.number_value("scroll.wheelStep") - 0.7).abs() < 0.0001
        && reset.text_value("preview.backend") == "web";
    checks.push(check(
        "settings: 恢复默认回到默认值",
        reset_ok,
        format!(
            "showHidden={} wheelStep={} backend={} mica={}",
            reset.bool_value("view.showHidden"),
            reset.number_value("scroll.wheelStep"),
            reset.text_value("preview.backend"),
            reset.bool_value("appearance.mica")
        ),
    ));

    // 56. M5a 设置：数值钳制到定义表的区间，越界不 panic、不写坏值。
    let mut clamped = Settings::defaults();
    let wheel_high = clamped.set_clamped("scroll.wheelStep", json!(9.0)).unwrap_or_default();
    let wheel_low = clamped.set_clamped("scroll.wheelStep", json!(-1.0)).unwrap_or_default();
    let zoom_high = clamped.set_clamped("view.zoomLevel", json!(99)).unwrap_or_default();
    let zoom_low = clamped.set_clamped("view.zoomLevel", json!(-9)).unwrap_or_default();
    let fade_low = clamped.set_clamped("scroll.fadeDelay", json!(1)).unwrap_or_default();
    let idle_high = clamped.set_clamped("scroll.idleOpacity", json!(4.0)).unwrap_or_default();
    let bad_choice = clamped.set_clamped("view.mode", json!("grid")).is_err();
    let bad_type = clamped.set_clamped("view.showHidden", json!(3)).is_err();
    let bad_key = clamped.set_clamped("no.such.key", json!(true)).is_err();
    checks.push(check(
        "settings: 数值钳制到区间 + 非法值报错",
        wheel_high == json!(2.0)
            && wheel_low == json!(0.3)
            && zoom_high == json!(5)
            && zoom_low == json!(-2)
            && fade_low == json!(300)
            && idle_high == json!(1.0)
            && bad_choice
            && bad_type
            && bad_key,
        format!(
            "wheel {wheel_high}/{wheel_low} zoom {zoom_high}/{zoom_low} fade {fade_low} idle {idle_high} errors={bad_choice}/{bad_type}/{bad_key}"
        ),
    ));

    // 57. M4 虚拟主机：路径白名单（根内 / 越权 / `..` 穿越）。
    //
    // 这条是安全边界：预览页只能读"当前活动窗格 + 左侧固定项"之下的文件。
    // 判定必须是纯词法（不依赖文件是否存在），否则 `D:\Temp\a\..\..\Windows` 这类
    // "先穿越再存在"的路径会绕过前缀比较。
    let roots = vec!["D:\\Temp\\Bosun-Test\\preview-media".to_string()];
    let inside = "D:\\Temp\\Bosun-Test\\preview-media\\a-problem.pdf".to_string();
    let deeper = "D:\\Temp\\Bosun-Test\\preview-media\\sub\\x.png".to_string();
    let sibling = "D:\\Temp\\Bosun-Test\\preview-media2\\x.png".to_string();
    let outside = "C:\\Windows\\System32\\drivers\\etc\\hosts".to_string();
    let traversal = "D:\\Temp\\Bosun-Test\\preview-media\\..\\..\\Windows\\win.ini".to_string();
    let drive_root = vec!["D:\\".to_string()];
    let whitelist_ok = route::path_allowed(&inside, &roots)
        && route::path_allowed(&deeper, &roots)
        && route::path_allowed("D:\\Temp\\Bosun-Test\\preview-media", &roots)
        && !route::path_allowed(&sibling, &roots)
        && !route::path_allowed(&outside, &roots)
        && !route::path_allowed(&traversal, &roots)
        && !route::path_allowed("relative\\path.png", &roots)
        && route::path_allowed("D:\\anything\\x.png", &drive_root);
    checks.push(check(
        "web: 路径白名单（根内 / 兄弟目录 / 越权 / .. 穿越）",
        whitelist_ok,
        format!(
            "inside={} deeper={} sibling={} outside={} traversal={} driveRoot={}",
            route::path_allowed(&inside, &roots),
            route::path_allowed(&deeper, &roots),
            route::path_allowed(&sibling, &roots),
            route::path_allowed(&outside, &roots),
            route::path_allowed(&traversal, &roots),
            route::path_allowed("D:\\anything\\x.png", &drive_root)
        ),
    ));

    // 58. M4 虚拟主机：Range 解析（视频 seek 依赖 206 + Content-Range）。
    let range_full = route::parse_range(None, 100);
    let range_closed = route::parse_range(Some("bytes=10-19"), 100);
    let range_open = route::parse_range(Some("bytes=90-"), 100);
    let range_suffix = route::parse_range(Some("bytes=-10"), 100);
    let range_clamped = route::parse_range(Some("bytes=90-500"), 100);
    let range_multi = route::parse_range(Some("bytes=0-1,5-6"), 100);
    let range_beyond = route::parse_range(Some("bytes=100-"), 100);
    let range_empty = route::parse_range(Some("bytes=-"), 100);
    let range_ok = range_full == route::RangeOutcome::Full
        && range_closed == route::RangeOutcome::Partial { start: 10, end: 19 }
        && range_open == route::RangeOutcome::Partial { start: 90, end: 99 }
        && range_suffix == route::RangeOutcome::Partial { start: 90, end: 99 }
        && range_clamped == route::RangeOutcome::Partial { start: 90, end: 99 }
        && range_multi == route::RangeOutcome::Full
        && range_beyond == route::RangeOutcome::Unsatisfiable
        && range_empty == route::RangeOutcome::Full;
    checks.push(check(
        "web: Range 解析（闭区间 / 开放结尾 / 后缀 / 越界 416）",
        range_ok,
        format!(
            "closed={range_closed:?} open={range_open:?} suffix={range_suffix:?} beyond={range_beyond:?}"
        ),
    ));

    // 59. M4 虚拟主机：/pdfthumb 与 /file 的请求解析（percent-encoded 绝对路径 + query）。
    let thumb_uri = "https://bosun.local/pdfthumb/D%3A%5CTemp%5CBosun-Test%5Cpreview-media%5Ca-problem.pdf?page=2&w=360";
    let target = route::parse_target(thumb_uri);
    let decoded = target
        .path
        .strip_prefix("/pdfthumb/")
        .and_then(route::percent_decode);
    let file_uri = "https://bosun.local/file/D%3A%5CTemp%5CBosun-Test%5Cpreview-media%5Cg-image.png";
    let file_target = route::parse_target(file_uri);
    let file_decoded = file_target
        .path
        .strip_prefix("/file/")
        .and_then(route::percent_decode);
    let parse_ok = decoded.as_deref()
        == Some("D:\\Temp\\Bosun-Test\\preview-media\\a-problem.pdf")
        && target.number("page") == Some(2)
        && target.number("w") == Some(360)
        && file_decoded.as_deref() == Some("D:\\Temp\\Bosun-Test\\preview-media\\g-image.png")
        && route::percent_decode("%zz").is_none()
        && route::percent_decode("%00").is_none()
        && route::mime_for("a-problem.pdf") == "application/pdf"
        && route::kind_for("e-clip.mp4") == "video";
    checks.push(check(
        "web: /pdfthumb 与 /file 的 URL 解码 + query 解析",
        parse_ok,
        format!(
            "thumb={decoded:?} page={:?} w={:?} file={file_decoded:?}",
            target.number("page"),
            target.number("w")
        ),
    ));

    // 60. M4 探针路径规范化：pdfThumbProbe 吃正斜杠与反斜杠两种写法都要出封面。
    //
    // 根因：WinRT StorageFile 只接受反斜杠（正斜杠与 \\?\ 前缀都会 E_INVALIDARG，
    // 报错长得像"路径过长"），而探针入口是"人写的路径"，脚本/编辑器经常给正斜杠。
    // 这里用自建的最小 PDF 断言两条路都通，不依赖本机任何夹具。
    let pdf_dir = TempDir::new("web-pdf");
    let pdf_path = pdf_dir.path.join("minimal.pdf");
    let wrote = write_minimal_pdf(&pdf_path).is_ok();
    let native = pdf_path.display().to_string();
    let slashed = native.replace('\\', "/");
    let back = bosun_preview::pdf::render_thumb(&native, 0, 120);
    let forward = bosun_preview::pdf::render_thumb(&slashed, 0, 120);
    let normalize_ok = bosun_preview::pdf::winrt_path(&slashed) == native
        && bosun_preview::pdf::winrt_path(&format!("\\\\?\\{native}")) == native;
    let both_ok = wrote
        && normalize_ok
        && back
            .as_ref()
            .map(|thumb| thumb.width > 0 && thumb.info.pages == 1)
            .unwrap_or(false)
        && forward
            .as_ref()
            .map(|thumb| thumb.width > 0 && thumb.info.pages == 1)
            .unwrap_or(false)
        && back.as_ref().map(|thumb| (thumb.width, thumb.height)).ok()
            == forward.as_ref().map(|thumb| (thumb.width, thumb.height)).ok();
    checks.push(check(
        "web: pdfThumbProbe 正斜杠/反斜杠路径都能出封面",
        both_ok,
        format!(
            "wrote={wrote} normalize={normalize_ok} back={:?} forward={:?}",
            back.as_ref().map(|thumb| (thumb.width, thumb.height, thumb.info.pages)),
            forward.as_ref().map(|thumb| (thumb.width, thumb.height, thumb.info.pages))
        ),
    ));

    // 63. 图标主题：Material 映射的优先级（完整文件名 > 扩展名 > 默认）+ Shell 白名单。
    //     这一条同时钉住"渲染与探针同一份表"：主题加载失败时 theme.mapped=false，界面会全落默认图标。
    {
        use bosun_ui::file_icons::{probe_name, theme_json, MatchSource};
        let pdf = probe_name("x.pdf");
        let package = probe_name("package.json");
        let unknown = probe_name("x.bosun-unknown");
        let exe = probe_name("setup.exe");
        let dir = probe_name("src/");
        let theme = theme_json();
        let mapped = theme.get("mapped").and_then(serde_json::Value::as_bool) == Some(true);
        let ok = pdf.source == MatchSource::Extension
            && pdf.icon == "pdf"
            && package.source == MatchSource::FileName
            && package.icon == "nodejs"
            && unknown.source == MatchSource::Default
            && unknown.icon == "file"
            && exe.source == MatchSource::Shell
            && dir.source == MatchSource::Folder
            && dir.icon == "folder"
            && mapped;
        checks.push(check(
            "iconTheme: Material 映射命中（文件名 > 扩展名 > 默认 + Shell 白名单）",
            ok,
            format!(
                "pdf={}/{} package={}/{} unknown={}/{} exe={} dir={}/{} mapped={} icons={} v={}",
                pdf.svg_name(),
                pdf.source.as_str(),
                package.svg_name(),
                package.source.as_str(),
                unknown.svg_name(),
                unknown.source.as_str(),
                exe.source.as_str(),
                dir.svg_name(),
                dir.source.as_str(),
                mapped,
                bosun_ui::file_icons::icon_count(),
                bosun_ui::file_icons::theme_version(),
            ),
        ));
    }

    // 64. 框选行区间：行内 / 行边界 / 最后一行下方三种底边位置。
    //     行边界那一条是用户截图里"框压在 g-image 上却没选中"的根因：
    //     旧口径 ceil(bottom/行高)-1 是半开区间，底边正好落在行边界时会把那一行漏掉。
    {
        use bosun_ui::file_panel::band_rows;
        let rh = bosun_ui::theme::ROW_HEIGHT;
        let count = 7usize;
        let inside = band_rows(2.0 * rh + 6.0, 60.0, 0.0, rh, count);
        let boundary = band_rows(2.0 * rh + 6.0, 5.0 * rh - (2.0 * rh + 6.0), 0.0, rh, count);
        let below_last = band_rows(6.0 * rh + 2.0, 90.0, 0.0, rh, count);
        let scroll_shift = band_rows(2.0 * rh + 6.0, 60.0, 3.0 * rh, rh, count);
        let ok = inside == (2, 4)
            && boundary == (2, 5)
            && below_last == (6, 6)
            && scroll_shift == (5, 6)
            && band_rows(10.0, 20.0, 0.0, rh, 0) == (0, 0);
        checks.push(check(
            "band: 框选行区间（行内 / 行边界 / 最后一行下方 + 滚动换算）",
            ok,
            format!(
                "inside={inside:?} boundary={boundary:?} belowLast={below_last:?} scroll+3行={scroll_shift:?} 空表={:?}",
                band_rows(10.0, 20.0, 0.0, rh, 0)
            ),
        ));
    }

    // 65. 不经过系统字体，在小尺寸下检查每组控件图标的两种状态。
    {
        use bosun_ui::icon_font;
        let invalid = icon_font::invalid_shapes();
        let required = ["close", "max", "min", "restore", "search", "settings", "panel-left",
            "panel-bottom", "panel-right", "document", "check", "warning", "chevron-up"];
        let names = icon_font::names();
        checks.push(check(
            "iconFont: 内嵌 SVG 控件在 12px 下可见，普通与激活态均可栅格化",
            invalid.is_empty() && required.iter().all(|name| icon_font::has(name))
                && !icon_font::has("no-such-icon"),
            format!("backend=gpui-svg icons={} invalid={invalid:?}", names.len()),
        ));
    }

    // 66. 最大化状态 → caption 字形切换（"最大化时显示 restore、还原时显示 max"）。
    //     字形由 `caption_glyph` 单点决定，标题栏与 state.captionGlyph 都读它；
    //     状态本身由窗口过程的原子量承载，这里连带的读写往返也一并钉住——
    //     它一旦读不回来，标题栏就会永远画 max。
    {
        use bosun_ui::icon_font;
        use bosun_win::window_chrome;
        window_chrome::set_maximized(false);
        let normal = icon_font::caption_glyph("max", window_chrome::is_maximized());
        let normal_state_read = !window_chrome::is_maximized();
        window_chrome::set_maximized(true);
        let zoomed = icon_font::caption_glyph("max", window_chrome::is_maximized());
        let zoomed_state_read = window_chrome::is_maximized();
        window_chrome::set_maximized(false);
        let stable = icon_font::caption_glyph("min", true) == "min"
            && icon_font::caption_glyph("close", true) == "close"
            && icon_font::caption_glyph("max", true) != icon_font::caption_glyph("max", false);
        let registered = icon_font::has(normal) && icon_font::has(zoomed);
        checks.push(check(
            "caption: 最大化/还原切换字形（max ⇄ restore，min/close 恒定）",
            normal == "max"
                && zoomed == "restore"
                && normal_state_read
                && zoomed_state_read
                && stable
                && registered,
            format!(
                "normal={normal} maximized={zoomed} stateRead=(false:{normal_state_read},true:{zoomed_state_read}) stable={stable} registered={registered}"
            ),
        ));
    }

    // 菜单对象与宿主窗口必须在退出前收掉：第三方 IContextMenu 在进程退出路径上

    // Release 会阻塞（自检实测 45s 仍未退出），显式释放后退出是即时的。
    bosun_win::context_menu::close();

    checks
}

/// 自检用的临时目录：Drop 时递归删除，避免在 %TEMP% 里留垃圾。
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("bosun-selftest-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// 自检用的最小 PDF（1 页 200×200pt，含一段文本）。
///
/// 为什么自己造而不读仓库夹具：PDF 路径规范化的断言要能在任何机器/CI 上跑，
/// 不能依赖 D:\Temp\Bosun-Test 这种本机目录。xref 的偏移量是现算的，
/// 不是抄一段"看起来像 PDF"的字符串——WinRT 的解析器会认真读 xref。
fn write_minimal_pdf(path: &Path) -> std::io::Result<()> {
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>",
        "stream\nBT /F1 12 Tf 20 100 Td (Bosun) Tj ET\nendstream",
    ];
    for (index, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{}\nendobj\n", index + 1, body));
    }
    let xref_at = out.len();
    out.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for offset in &offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n",
        objects.len() + 1
    ));
    std::fs::write(path, out)
}

/// 构造一个不落盘的条目，供排序/模型断言用。
fn fake_entry(name: &str, is_dir: bool, size: u64) -> Entry {
    Entry {
        name: name.into(),
        path: format!("C:\\selftest\\{name}").into(),
        kind: if is_dir {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
        size,
        modified: 133_000_000_000_000_000,
        created: 0, accessed: 0,
        attrs: FileAttrs::default(),
        is_reparse: false,
        extension: if is_dir {
            String::new()
        } else {
            name.rsplit_once('.')
                .map(|(_, ext)| ext)
                .unwrap_or("")
                .to_string()
        }
        .into_boxed_str(),
    }
}

/// 给文件加隐藏属性：隐藏项的灰显是 M1 的验收点之一，必须真的走文件属性而不是造字段。
fn hide_file(path: &Path) {
    use std::iter::once;
    use std::os::windows::ffi::OsStrExt;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(once(0)).collect();
    let attributes = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    unsafe {
        let _ = SetFileAttributesW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(attributes | FILE_ATTRIBUTE_HIDDEN.0),
        );
    }
}
