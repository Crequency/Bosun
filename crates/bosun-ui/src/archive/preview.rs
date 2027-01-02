use super::*;

pub(super) enum PreviewAction {
    Open,
    Toggle,
    Close,
}
impl gpui::EventEmitter<PreviewAction> for Page {}

impl Page {
    pub(super) fn preview_target(&self, cx: &gpui::App) -> Option<(&Arc<Listing>, usize)> {
        if self.create || self.browser.marked.len() != 1 {
            return None;
        }
        let list = self.listing.as_ref()?;
        let i = self.selected?;
        let entry = list.entries().get(i)?;
        if entry.directory
            || entry.link
            || recognized(Path::new(&entry.name))
            || list.path() != input_path(&self.archive.value(cx))
        {
            return None;
        }
        Some((list, i))
    }
}

pub(super) fn extract_member(
    list: &Listing,
    i: usize,
    password: &str,
    job: &Job,
) -> anyhow::Result<(engine::Scratch, PathBuf)> {
    let entry = &list.entries()[i];
    anyhow::ensure!(!entry.link && !entry.directory, crate::tr_src!("archive", "只能预览普通文件"));
    anyhow::ensure!(
        entry.size <= 128 * 1024 * 1024,
        crate::tr_src!("archive", "预览文件超过 128 MiB，请先解压")
    );
    let temp = engine::Scratch::new()?;
    let dir = temp.path().join("preview");
    engine::extract(list, &[i], &dir, password, job)?;
    let file = dir.join(entry.name.replace('/', "\\"));
    anyhow::ensure!(
        file.canonicalize()?.starts_with(dir.canonicalize()?),
        crate::tr_src!("archive", "预览路径无效")
    );
    Ok((temp, file))
}

// 整个窗口只保留当前条目的临时文件。切栏或关闭预览时取消旧请求，
// 即使后台解压已经完成，迟到的结果也不能替换新的选择。
pub(crate) struct ArchivePreview {
    list: Arc<Listing>,
    index: usize,
    job: Arc<Job>,
    file: Option<(engine::Scratch, String)>,
}

impl ArchivePreview {
    pub(crate) fn path(&self) -> Option<&str> {
        self.file.as_ref().map(|(_, path)| path.as_str())
    }

    pub(crate) fn entry(&self) -> &engine::Entry {
        &self.list.entries()[self.index]
    }
}

impl Drop for ArchivePreview {
    fn drop(&mut self) {
        self.job.cancel();
    }
}

#[test]
fn preview_only_stages_the_selected_member_and_releases_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let sources = ["first.txt", "second.txt"].map(|name| dir.path().join(name));
    for path in &sources {
        std::fs::write(path, b"preview")?;
    }
    let output = dir.path().join("test.zip");
    engine::create(&sources, &output, Compression::Deflate, &Job::default())?;
    let list = Arc::new(engine::list(&output, &Job::default())?);
    let job = Arc::new(Job::default());
    let (temp, file) = extract_member(&list, 0, "", &job)?;
    let preview = ArchivePreview {
        list,
        index: 0,
        job: job.clone(),
        file: Some((temp, show_path(&file))),
    };
    assert_eq!(std::fs::read(&file)?, b"preview");
    assert_eq!(std::fs::read_dir(file.parent().unwrap())?.count(), 1);
    drop(preview);
    assert!(job.cancelled());
    assert!(!file.exists());
    Ok(())
}

impl RootView {
    pub(crate) fn sync_archive_preview(&mut self, cx: &mut Context<Self>) {
        let target = (|| {
            if !self.shell.right.visible || self.shell.right.view != "preview" {
                return None;
            }
            let id = self
                .active_panel()
                .location()
                .strip_prefix("archive:")?
                .parse::<u64>()
                .ok()?;
            let page = self.archive_pages.get(&id)?.read(cx);
            if !page.create && page.browser.marked.len() > 1 {
                // 多选只读取目录索引；不为汇总批量解包，也不授权任何临时路径。
                if self
                    .archive_summary
                    .as_ref()
                    .is_none_or(|(old, ..)| *old != id)
                {
                    let entries = page.listing.as_ref()?.entries();
                    let mut folders = 0;
                    let mut bytes = 0u64;
                    for &i in &page.browser.marked {
                        match entries.get(i) {
                            Some(entry) if !entry.directory => {
                                bytes = bytes.saturating_add(entry.size)
                            }
                            _ => folders += 1,
                        }
                    }
                    self.archive_summary = Some((id, page.browser.marked.len(), folders, bytes));
                }
                return None;
            }
            self.archive_summary = None;
            let (list, index) = page.preview_target(cx)?;
            Some((page, list, index))
        })();
        let Some((page, list, index)) = target else {
            self.archive_preview = None;
            if !self.shell.right.visible
                || self.shell.right.view != "preview"
                || !self.active_panel().location().starts_with("archive:")
            {
                self.archive_summary = None;
            }
            return;
        };
        if self
            .archive_preview
            .as_ref()
            .is_some_and(|old| old.index == index && Arc::ptr_eq(&old.list, list))
        {
            return;
        }
        let list = list.clone();
        let password = page.password.value(cx);
        let job = Arc::new(Job::default());
        self.archive_preview = Some(ArchivePreview {
            list: list.clone(),
            index,
            job: job.clone(),
            file: None,
        });
        cx.spawn(async move |root, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            if job.cancelled() {
                return;
            }
            let worker = job.clone();
            let result = cx
                .background_spawn(async move { extract_member(&list, index, &password, &worker) })
                .await;
            let _ = root.update(cx, |root, cx| {
                let Some(current) = root
                    .archive_preview
                    .as_mut()
                    .filter(|p| Arc::ptr_eq(&job, &p.job))
                else {
                    return;
                };
                match result {
                    Ok((temp, path)) => current.file = Some((temp, show_path(&path))),
                    Err(error) => root.show_toast(
                        crate::tr_src_args!("archive", "归档预览失败：{error:#}", "归档预览失败：{error}", &[("error", &(format!("{error:#}")))]),
                        crate::status_bar::ToastKind::Error,
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
