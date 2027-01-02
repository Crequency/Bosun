use super::*;
use std::collections::BTreeMap;

// 只序列化格式、算法、等级、分卷和加密开关。密码和文件路径不属于方案。
type Options = (String, String, u8, Option<u32>, bool, bool);
type Saved = BTreeMap<String, Options>;

pub(super) struct Presets {
    path: PathBuf,
    pub(super) name: Field,
    saved: Saved,
}

fn read(path: &Path) -> anyhow::Result<Saved> {
    if !path.try_exists()? {
        return Ok(Saved::new());
    }
    anyhow::ensure!(path.metadata()?.len() <= 65536, crate::tr_src!("archive", "压缩方案文件过大"));
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

fn save(path: &Path, saved: &Saved) -> anyhow::Result<()> {
    let file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer(file.as_file(), saved)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

impl Presets {
    pub(super) fn new(directory: PathBuf, cx: &mut Context<Page>) -> Self {
        let path = directory.join("archive-presets.json");
        Self {
            saved: read(&path).unwrap_or_default(),
            path,
            name: Field::new("", cx),
        }
    }
}

impl Page {
    fn update_preset(&mut self, delete: bool, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let name = self.presets.name.value(cx).trim().to_owned();
        anyhow::ensure!(
            (1..=32).contains(&name.chars().count()),
            crate::tr_src!("archive", "方案名称需要 1 至 32 个字符")
        );
        let mut saved = read(&self.presets.path)?;
        if delete {
            anyhow::ensure!(saved.remove(&name).is_some(), crate::tr_src!("archive", "找不到该方案"));
        } else {
            let volume = self.volume.value(cx);
            let volume = if volume.trim().is_empty() {
                None
            } else {
                let mib = volume.trim().parse::<u32>()?;
                anyhow::ensure!((1..=65536).contains(&mib), crate::tr_src!("archive", "分卷大小应为 1 至 65536 MiB"));
                Some(mib)
            };
            anyhow::ensure!(
                !self.encrypt || self.format.can_encrypt(self.compression),
                crate::tr_src!("archive", "所选算法不支持加密")
            );
            saved.insert(
                name,
                (
                    self.format.extension().into(),
                    self.compression.label().into(),
                    self.level,
                    volume,
                    self.encrypt,
                    self.encrypt_names,
                ),
            );
            anyhow::ensure!(saved.len() <= 20, crate::tr_src!("archive", "最多保存 20 个方案"));
        }
        save(&self.presets.path, &saved)?;
        self.presets.saved = saved;
        if delete {
            self.presets.name.set("", cx);
        }
        Ok(())
    }

    pub(super) fn preset_controls(&self, window: &Window, cx: &Context<Self>) -> Div {
        let mut bar = div()
            .flex()
            .flex_1()
            .min_w(px(195.))
            .gap(px(3.))
            .items_center()
            .child(
                self.presets
                    .name
                    .render("preset-name", crate::tr_src!("archive", "方案名 · 同名更新"), window, cx),
            );
        for (id, label, delete) in [
            ("preset-save", crate::tr_src!("archive", "保存"), false),
            ("preset-delete", crate::tr_src!("archive", "删除"), true),
        ] {
            bar = bar.child(
                button(id, label, self.job.is_none(), false).on_click(cx.listener(
                    move |p, _, _, cx| {
                        if p.job.is_some() {
                            return;
                        }
                        p.message = Some(
                            p.update_preset(delete, cx)
                                .map(|_| {
                                    if delete {
                                        crate::tr_src!("archive", "方案已删除").into()
                                    } else {
                                        crate::tr_src!("archive", "方案已保存，不含密码").into()
                                    }
                                })
                                .map_err(|e| e.to_string()),
                        );
                        cx.notify();
                    },
                )),
            );
        }
        bar
    }

    pub(super) fn saved_presets(&self, cx: &Context<Self>) -> Option<Div> {
        let mut bar = div().flex().flex_wrap().gap(px(5.));
        for (i, (name, (ext, method, level, volume, encrypt, names))) in
            self.presets.saved.iter().enumerate()
        {
            let format = Format::writable().find(|f| f.extension() == ext)?;
            let compression = format
                .methods()
                .iter()
                .copied()
                .find(|m| m.label() == method)?;
            let (level, volume, encrypt, names) = (*level, *volume, *encrypt, *names);
            let name = name.clone();
            bar = bar.child(
                div()
                    .id(("saved-preset", i))
                    .rounded(px(5.))
                    .px(px(8.))
                    .py(px(4.))
                    .bg(theme::settings_card())
                    .hover(|s| s.bg(theme::hover_background()))
                    .cursor_pointer()
                    .child(name.clone())
                    .on_click(cx.listener(move |p, _, _, cx| {
                        if p.job.is_some() {
                            return;
                        }
                        p.select_choice(Choice::Format(format), cx);
                        p.compression = compression;
                        p.level = level.min(9);
                        p.volume
                            .set(&volume.map(|n| n.to_string()).unwrap_or_default(), cx);
                        p.encrypt = encrypt;
                        p.encrypt_names = names;
                        p.new_password.set("", cx);
                        p.repeat_password.set("", cx);
                        p.presets.name.set(&name, cx);
                        cx.notify();
                    })),
            );
        }
        (!self.presets.saved.is_empty()).then_some(bar)
    }
}

#[test]
fn save_update_delete() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("presets.json");
    let mut saved = read(&path).unwrap();
    for level in [1, 9] {
        saved.insert(
            crate::tr_src!("archive", "备份").into(),
            ("7z".into(), "LZMA2".into(), level, Some(512), true, true),
        );
        save(&path, &saved).unwrap();
        assert_eq!(read(&path).unwrap(), saved);
    }
    save(&path, &Saved::new()).unwrap();
    assert!(read(&path).unwrap().is_empty());
}
