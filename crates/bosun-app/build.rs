//! 把图标与版本资源编进 Bosun 可执行文件（Explorer 的"文件属性"读的就是这里）。
//!
//! 为什么不用 cargo 的 [package] metadata：Windows 的版本资源是 Win32 资源段，
//! 只能由 rc.exe 生成 .res 再交给链接器；winres 只是替我们写 .rc 并调用 rc.exe。
//!
//! 版本号的唯一来源仍是 workspace Cargo.toml 的 [workspace.package] version
//! （通过 CARGO_PKG_VERSION 传进来），这里不写死任何数字。
//!
//! 两个必须知道的约束：
//! 1. Windows 的 FILEVERSION 是 4 个 u16，装不下 prerelease 后缀。所以数值段取
//!    `1.0.0-alpha.1` 的 1.0.0 + 预发布序号 1（= 1.0.0.1），而**人读**的
//!    ProductVersion 字符串保留完整版本号；Explorer 显示的是字符串那一栏。
//! 2. 版本资源里的字符串只写 ASCII：rc.exe 按系统代码页解析 .rc，中文 Windows 是
//!    cp936、英文是 cp1252，写中文会让同一个 .rc 在不同机器上编出乱码。

use std::env;
use std::path::PathBuf;

use winres::WindowsResource;

fn main() {
    // 只对 Windows 目标有用；交叉编译到别的平台时整段跳过。
    println!("cargo:rerun-if-changed=build.rs");
    let icon = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../assets/logo/bosun.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    println!("cargo:rerun-if-env-changed=BOSUN_MANAGED_LAB_VERSION");
    let version = if env::var_os("CARGO_FEATURE_MANAGED_LAB").is_some() {
        env::var("BOSUN_MANAGED_LAB_VERSION").unwrap_or_else(|_| env::var("CARGO_PKG_VERSION").unwrap())
    } else {
        env::var("CARGO_PKG_VERSION").unwrap()
    };
    let is_release = env::var("PROFILE").as_deref() == Ok("release");
    let exe_name = if is_release { "bosun.exe" } else { "bosun-dev.exe" };
    let internal_name = if is_release { "bosun" } else { "bosun-dev" };
    assert!(!version.contains(['\r', '\n']), "invalid version");
    println!("cargo:rustc-env=BOSUN_APP_VERSION={version}");
    let (major, minor, patch, build) = numeric_version(&version);

    let mut res = WindowsResource::new();
    res.set_icon(icon.to_str().expect("图标路径不是合法 UTF-8"));
    // 数值版本：1.0.0-alpha.1 -> 1.0.0.1（见文件头第 1 条）。
    res.set_version_info(
        winres::VersionInfo::FILEVERSION,
        (u64::from(major) << 48) | (u64::from(minor) << 32) | (u64::from(patch) << 16)
            | u64::from(build),
    );
    res.set_version_info(
        winres::VersionInfo::PRODUCTVERSION,
        (u64::from(major) << 48) | (u64::from(minor) << 32) | (u64::from(patch) << 16)
            | u64::from(build),
    );

    res.set("ProductName", "Bosun");
    res.set("FileDescription", "Bosun file manager (Rust + GPUI)");
    res.set("CompanyName", "Crequency");
    res.set("LegalCopyright", "Copyright (C) 2026 Crequency");
    res.set("OriginalFilename", exe_name);
    res.set("InternalName", internal_name);
    // 字符串栏给人看：这里保留完整语义版本（含 -alpha.N）。
    let file_version = format!("{major}.{minor}.{patch}.{build}");
    res.set("FileVersion", &file_version);
    res.set("ProductVersion", &version);

    res.compile().expect("编译 Windows 资源失败（rc.exe 不可用？先导入 vcvars64）");
}

/// `1.0.0-alpha.1` -> (1, 0, 0, 1)；无预发布后缀时 build = 0。
fn numeric_version(version: &str) -> (u16, u16, u16, u16) {
    let (numeric, prerelease) = version.split_once('-').unwrap_or((version, ""));
    let mut parts = numeric.split('.').map(|part| part.parse::<u16>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    let patch = parts.next().unwrap_or(0);
    // 预发布尾部序号：alpha.1 -> 1，rc2 -> 2，其余 0。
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
