//! 看门狗二进制的图标、版本资源与 Common Controls v6 manifest。
//!
//! 为什么必须有 manifest：TaskDialogIndirect 只在 comctl32 v6 导出；没有 v6
//! 依赖声明时进程加载到的是 5.82，只能退化成 MessageBox。版本号仍以 workspace
//! Cargo.toml 为唯一来源（CARGO_PKG_VERSION 传进来），这里不写死。

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use winres::WindowsResource;

// 注意：不能写 <?xml ...?> 声明。winres::set_manifest 会在每一行两侧加空格，
// 声明不在字节 0 会让 SxS 解析整个 manifest 失败（os error 14001）。
const MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*" />
    </dependentAssembly>
  </dependency>
</assembly>"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    let icon = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../assets/logo/bosun.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = env::var("CARGO_PKG_VERSION").unwrap();
    assert!(!version.contains(['\r', '\n']), "invalid version");
    let (major, minor, patch, build) = numeric_version(&version);
    let numeric = (u64::from(major) << 48)
        | (u64::from(minor) << 32)
        | (u64::from(patch) << 16)
        | u64::from(build);

    let mut res = WindowsResource::new();
    res.set_icon(icon.to_str().expect("图标路径不是合法 UTF-8"));
    res.set_version_info(winres::VersionInfo::FILEVERSION, numeric);
    res.set_version_info(winres::VersionInfo::PRODUCTVERSION, numeric);
    res.set("ProductName", "Bosun");
    res.set("FileDescription", "Bosun crash watchdog");
    res.set("CompanyName", "Crequency");
    res.set("LegalCopyright", "Copyright (C) 2026 Crequency");
    res.set("OriginalFilename", "bosun-watchdog.exe");
    res.set("InternalName", "bosun-watchdog");
    res.set("FileVersion", &format!("{major}.{minor}.{patch}.{build}"));
    res.set("ProductVersion", &version);
    res.set_manifest(MANIFEST);

    // 为什么不用 res.compile()：winres 会 emit `cargo:rustc-link-lib=dylib=resource`，
    // 这个指令会传播给依赖 bosun-watchdog 的 bosun-app，两边的 VERSION 1/语言 0x0409
    // 资源撞在一起 → CVTRES CVT1100 重复资源、LNK1123。这里自己调 rc，再用
    // `rustc-link-arg-bins` 只把资源库交给本包的 bin（bosun-watchdog.exe）。
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_file = out_dir.join("bosun-watchdog.rc");
    res.write_resource_file(&rc_file)
        .expect("写入资源脚本失败");
    let rc_exe = find_rc_exe().expect("找不到 rc.exe：导入 vcvars64 或安装 Windows SDK");
    let resource_lib = out_dir.join("bosun-watchdog-resource.lib");
    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg(format!("/fo{}", resource_lib.display()))
        .arg(&rc_file)
        .status()
        .expect("无法执行 rc.exe");
    assert!(status.success(), "rc.exe 编译 Windows 资源失败：{rc_exe:?}");
    println!("cargo:rustc-link-arg-bins={}", resource_lib.display());
}

fn find_rc_exe() -> Result<PathBuf, String> {
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(sdk) = env::var_os("WindowsSdkDir") {
        roots.push(PathBuf::from(sdk).join("bin"));
    }
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin"));
    roots.push(PathBuf::from(r"C:\Program Files\Windows Kits\10\bin"));
    let mut found = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else { continue };
        for entry in entries.flatten() {
            let candidate = entry.path().join("x64").join("rc.exe");
            if candidate.is_file() {
                found.push(candidate);
            }
        }
    }
    found.sort();
    found.pop().ok_or_else(|| "找不到 rc.exe".to_string())
}

/// `1.2.3` -> (1, 2, 3, 0)；`1.0.0-alpha.1` -> (1, 0, 0, 1)。与 bosun-app/build.rs 同一套规则。
fn numeric_version(version: &str) -> (u16, u16, u16, u16) {
    let (numeric, prerelease) = version.split_once('-').unwrap_or((version, ""));
    let mut parts = numeric.split('.').map(|part| part.parse::<u16>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    let build = prerelease
        .rsplit('.')
        .next()
        .and_then(|tail| {
            let digits: String = tail.chars().skip_while(|c| !c.is_ascii_digit()).collect();
            digits.parse::<u16>().ok()
        })
        .unwrap_or(0);
    (major, minor, patch, build)
}
