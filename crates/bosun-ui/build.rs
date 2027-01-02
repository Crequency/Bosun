//! 把按语言、模块拆分的 JSON 编译成只读表，发布时无需复制资源目录。
use std::{collections::BTreeMap, env, fs, path::Path};

fn json(path: &Path) -> serde_json::Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn main() {
    println!("cargo:rerun-if-changed=locales");
    let mut catalogs = BTreeMap::new();
    for dir in fs::read_dir("locales").unwrap() {
        let dir = dir.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        let tag = dir.file_name().unwrap().to_str().unwrap().to_owned();
        assert!(
            tag.split('-')
                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())),
            "invalid locale: {tag}"
        );
        let name = json(&dir.join("_name.json"));
        let name = name
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| panic!("{tag}/_name.json: expected a language name"));
        let mut entries = BTreeMap::new();
        for file in fs::read_dir(&dir).unwrap() {
            let file = file.unwrap().path();
            if file.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let module = file.file_stem().unwrap().to_str().unwrap();
            if module == "_name" {
                continue;
            }
            let messages = json(&file);
            for (key, value) in messages
                .as_object()
                .unwrap_or_else(|| panic!("{}: expected an object", file.display()))
            {
                let text = value
                    .as_str()
                    .unwrap_or_else(|| panic!("{tag}/{module}.{key}: expected a string"));
                let id = format!("{module}.{key}");
                assert!(
                    !key.trim().is_empty() && entries.insert(id.clone(), text.to_owned()).is_none(),
                    "{tag}: invalid or duplicate message {id}"
                );
            }
        }
        catalogs.insert(tag, (name.to_owned(), entries));
    }
    assert!(
        catalogs.contains_key("zh-CN"),
        "missing default locale zh-CN"
    );
    let mut code = String::from("static CATALOGS: &[Catalog] = &[\n");
    for (tag, (name, entries)) in catalogs {
        code.push_str(&format!(
            "Catalog {{ tag: {tag:?}, name: {name:?}, entries: &[\n"
        ));
        for (key, value) in entries {
            code.push_str(&format!("({key:?}, {value:?}),\n"));
        }
        code.push_str("]},\n");
    }
    code.push_str("];\n");
    fs::write(
        Path::new(&env::var_os("OUT_DIR").unwrap()).join("catalogs.rs"),
        code,
    )
    .unwrap();
}
