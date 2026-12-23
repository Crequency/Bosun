use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=BOSUN_UPDATE_ROOT");
    println!("cargo:rerun-if-env-changed=BOSUN_UPDATE_METADATA_URL");
    let root = env::var_os("BOSUN_UPDATE_ROOT").filter(|value| !value.is_empty());
    let url = env::var("BOSUN_UPDATE_METADATA_URL")
        .ok()
        .filter(|value| !value.is_empty());
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("update-root.json");
    match (root, url) {
        (None, None) => fs::write(output, []).expect("write empty update root"),
        (Some(root), Some(url)) => {
            let root = fs::canonicalize(root).expect("locate Bosun TUF root");
            println!("cargo:rerun-if-changed={}", root.display());
            assert!(!url.contains(['\r', '\n']), "invalid update metadata URL");
            println!("cargo:rustc-env=BOSUN_EMBEDDED_UPDATE_URL={url}");
            let bytes = fs::read(root).expect("read Bosun TUF root");
            assert!(
                !bytes.is_empty() && bytes.len() <= 1024 * 1024,
                "invalid TUF root size"
            );
            fs::write(output, bytes).expect("embed Bosun TUF root");
        }
        _ => panic!("BOSUN_UPDATE_ROOT and BOSUN_UPDATE_METADATA_URL must be set together"),
    }
    if env::var_os("CARGO_FEATURE_MANAGED_LAB").is_some() {
        for (key, filename) in [
            ("BOSUN_MANAGED_LAB_ROOT", "managed-root.json"),
            ("BOSUN_MANAGED_LAB_CA", "managed-ca.pem"),
            ("BOSUN_MANAGED_LAB_SIGNER", "managed-signer.cer"),
        ] {
            println!("cargo:rerun-if-env-changed={key}");
            let bytes = env::var_os(key)
                .map(|path| {
                    let path = fs::canonicalize(path).expect("locate sandbox trust fixture");
                    println!("cargo:rerun-if-changed={}", path.display());
                    fs::read(path).expect("read sandbox trust fixture")
                })
                .unwrap_or_default();
            let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join(filename);
            fs::write(output, bytes).expect("embed sandbox trust fixture");
        }
    }
}
