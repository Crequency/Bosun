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
}
