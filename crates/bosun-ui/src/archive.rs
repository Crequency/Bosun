use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use bosun_archive::{self as engine, Compression, Edit, Format, Job, Listing, Preview};
use bosun_core::Location;
use gpui::{
    div, prelude::*, px, uniform_list, Context, Div, Entity, FocusHandle, IntoElement,
    KeyDownEvent, MouseButton, PathPromptOptions, Render, Stateful, Window,
};

use crate::{
    file_panel::{address_bar::Editor, toolbar_tip},
    icon_font::icon,
    theme, RootView,
};

static NEXT_TAB: AtomicU64 = AtomicU64::new(1);

struct Field {
    editor: Entity<Editor>,
    focus: FocusHandle,
}

impl Field {
    fn new(text: &str, cx: &mut Context<Page>) -> Self {
        let focus = cx.focus_handle();
        let editor = cx.new(|_| Editor::search(focus.clone(), text));
        Self { editor, focus }
    }

    fn value(&self, cx: &Context<Page>) -> String {
        self.editor
            .read(cx)
            .committed_search_text()
            .unwrap_or_default()
            .to_owned()
    }

    fn set(&self, text: &str, cx: &mut Context<Page>) {
        self.editor.update(cx, |editor, cx| {
            editor.set_search_text_start(text);
            cx.notify();
        });
    }

    fn render(
        &self,
        id: &'static str,
        hint: &'static str,
        window: &Window,
        cx: &Context<Page>,
    ) -> Stateful<Div> {
        let focused = self.focus.is_focused(window);
        let focus = self.focus.clone();
        let editor = self.editor.clone();
        div()
            .id(id)
            .track_focus(&self.focus)
            .relative()
            .flex_1()
            .min_w(px(60.))
            .h(px(30.))
            .px(px(8.))
            .flex()
            .items_center()
            .rounded(px(5.))
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::input_border()
            })
            .bg(theme::settings_card())
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&focus, cx)
            })
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                let stroke = &event.keystroke;
                if editor.update(cx, |editor, cx| {
                    let handled = editor
                        .search_key(&stroke.key, stroke.modifiers, None)
                        .unwrap_or(false);
                    if handled {
                        cx.notify();
                    }
                    handled
                }) {
                    cx.stop_propagation();
                }
            })
            .child(self.editor.clone())
            .children(self.value(cx).is_empty().then(|| {
                div()
                    .absolute()
                    .left(px(8.))
                    .text_color(theme::text_hidden())
                    .child(hint)
            }))
    }
}

enum Outcome {
    Opened(Listing),
    Written {
        path: PathBuf,
        backup: Option<PathBuf>,
        message: String,
    },
    Preview(Preview),
    Notice(String),
}

enum Picker {
    Open,
    CreateFiles,
    CreateFolder,
    AddFiles,
    AddFolder,
    Replace(usize),
}

#[derive(Clone, Copy)]
enum Confirm {
    Delete(usize),
    Rename(usize),
}

pub(crate) struct Page {
    archive: Field,
    output: Field,
    source: Field,
    search: Field,
    rename: Field,
    query: String,
    create: bool,
    sources: Vec<PathBuf>,
    compression: Compression,
    listing: Option<Arc<Listing>>,
    visible: Vec<usize>,
    selected: Option<usize>,
    preview: Option<Preview>,
    confirm: Option<Confirm>,
    job: Option<Arc<Job>>,
    message: Option<Result<String, String>>,
    backup: Option<PathBuf>,
    _inputs: [gpui::Subscription; 3],
}

impl Drop for Page {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel();
        }
    }
}

impl RootView {
    pub(crate) fn open_archive(
        &mut self,
        paths: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = NEXT_TAB.fetch_add(1, Ordering::Relaxed);
        let paths = paths.into_iter().map(PathBuf::from).collect();
        if let Err(error) = self.open_location_tab(&Location::Archive(id).to_uri(), false, cx) {
            self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
            return;
        }
        let page = cx.new(|cx| Page::new(paths, cx));
        let focus = page.read(cx).archive.focus.clone();
        window.focus(&focus, cx);
        self.archive_pages.insert(id, page);
        cx.notify();
    }
}

impl Page {
    pub(crate) fn probe_key(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        typed: Option<&str>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        [
            &self.archive,
            &self.output,
            &self.source,
            &self.search,
            &self.rename,
        ]
        .into_iter()
        .find(|field| field.focus.is_focused(window))
        .is_some_and(|field| {
            field.editor.update(cx, |editor, cx| {
                let handled = editor.search_key(key, modifiers, typed).unwrap_or(false);
                if handled {
                    cx.notify();
                }
                handled
            })
        })
    }

    fn new(mut paths: Vec<PathBuf>, cx: &mut Context<Self>) -> Self {
        let open = paths.len() == 1 && Format::from_path(&paths[0]).is_some() && !paths[0].is_dir();
        let path = if open { paths.pop() } else { None };
        let archive = Field::new(&path.as_deref().map_or_else(String::new, show_path), cx);
        let output = Field::new(
            &paths
                .first()
                .map_or_else(String::new, |path| show_path(&suggest_zip(path))),
            cx,
        );
        let search = Field::new("", cx);
        let watch = cx.observe(&search.editor, |page, _, cx| {
            let text = page.search.value(cx).trim().to_lowercase();
            if page.query != text {
                page.query = text;
                page.filter();
                cx.notify();
            }
        });
        let address_watch = cx.observe(&archive.editor, |_, _, cx| cx.notify());
        let output_watch = cx.observe(&output.editor, |_, _, cx| cx.notify());
        let mut page = Self {
            archive,
            output,
            source: Field::new("", cx),
            search,
            rename: Field::new("", cx),
            query: String::new(),
            create: !paths.is_empty(),
            sources: paths,
            compression: Compression::Deflate,
            listing: None,
            visible: Vec::new(),
            selected: None,
            preview: None,
            confirm: None,
            job: None,
            message: None,
            backup: None,
            _inputs: [watch, address_watch, output_watch],
        };
        if let Some(path) = path {
            page.open(path, cx);
        }
        page
    }

    fn filter(&mut self) {
        self.visible = self
            .listing
            .iter()
            .flat_map(|list| list.entries().iter().enumerate())
            .filter_map(|(index, entry)| {
                (self.query.is_empty() || entry.name.to_lowercase().contains(&self.query))
                    .then_some(index)
            })
            .collect();
        if self
            .selected
            .is_some_and(|index| !self.visible.contains(&index))
        {
            self.selected = None;
            self.preview = None;
            self.confirm = None;
        }
    }

    fn set_listing(&mut self, listing: Listing, cx: &mut Context<Self>) {
        self.output
            .set(&show_path(&suggest_extract(listing.path())), cx);
        self.archive.set(&show_path(listing.path()), cx);
        self.selected = None;
        self.preview = None;
        self.listing = Some(Arc::new(listing));
        self.filter();
    }

    fn start(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&Job) -> anyhow::Result<Outcome> + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        self.message = None;
        self.confirm = None;
        let job = Arc::new(Job::default());
        self.job = Some(job.clone());
        let worker_job = job.clone();
        let task =
            cx.background_spawn(
                async move { work(&worker_job).map_err(|error| format!("{error:#}")) },
            );
        cx.spawn(async move |page, cx| {
            let result = task.await;
            let _ = page.update(cx, |page, cx| {
                page.job = None;
                match result {
                    Ok(Outcome::Opened(listing)) => page.set_listing(listing, cx),
                    Ok(Outcome::Written {
                        path,
                        backup,
                        message,
                    }) => {
                        page.create = false;
                        page.backup = backup;
                        page.open(path, cx);
                        page.message = Some(Ok(message));
                    }
                    Ok(Outcome::Preview(preview)) => page.preview = Some(preview),
                    Ok(Outcome::Notice(message)) => page.message = Some(Ok(message)),
                    Err(error) => page.message = Some(Err(error)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.spawn(async move |page, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            if !page
                .update(cx, |page, cx| {
                    let pending = page
                        .job
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &job));
                    if pending {
                        cx.notify();
                    }
                    pending
                })
                .unwrap_or(false)
            {
                break;
            }
        })
        .detach();
        cx.notify();
    }

    fn open(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.job.is_some() {
            return;
        }
        self.listing = None;
        self.selected = None;
        self.preview = None;
        self.filter();
        self.start(cx, move |job| {
            Ok(Outcome::Opened(engine::list(&path, job)?))
        });
    }

    fn manage(&mut self, operation: Edit, cx: &mut Context<Self>) {
        let Some(list) = self.listing.clone().filter(|list| list.can_edit()) else {
            return;
        };
        self.start(cx, move |job| {
            let backup = engine::edit(&list, operation, job)?;
            Ok(Outcome::Written {
                path: list.path().to_owned(),
                backup: Some(backup),
                message: "压缩包已更新，原包已备份。".into(),
            })
        });
    }

    fn choose(&mut self, picker: Picker, cx: &mut Context<Self>) {
        if self.job.is_some() || self.confirm.is_some() {
            return;
        }
        let directories = matches!(picker, Picker::CreateFolder | Picker::AddFolder);
        let multiple = matches!(picker, Picker::CreateFiles | Picker::AddFiles);
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: !directories,
            directories,
            multiple,
            prompt: None,
        });
        cx.spawn(async move |page, cx| {
            let result = dialog.await;
            let _ = page.update(cx, |page, cx| {
                match result {
                    Ok(Ok(Some(mut paths))) if !paths.is_empty() => match picker {
                        Picker::Open => {
                            page.create = false;
                            page.backup = None;
                            let path = paths.remove(0);
                            page.archive.set(&show_path(&path), cx);
                            page.open(path, cx);
                        }
                        Picker::CreateFiles | Picker::CreateFolder => {
                            if page.sources.is_empty() {
                                page.output.set(&show_path(&suggest_zip(&paths[0])), cx);
                            }
                            for path in paths {
                                if !page.sources.contains(&path) {
                                    page.sources.push(path);
                                }
                            }
                        }
                        Picker::AddFiles | Picker::AddFolder => page.manage(Edit::Add(paths), cx),
                        Picker::Replace(index) => page.manage(
                            Edit::Replace {
                                index,
                                source: paths.remove(0),
                            },
                            cx,
                        ),
                    },
                    Ok(Err(error)) => page.message = Some(Err(error.to_string())),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn extracted(&mut self, selected: bool, cx: &mut Context<Self>) {
        let Some(list) = self.listing.clone() else {
            return;
        };
        let mut indices = Vec::new();
        if selected {
            let Some(index) = self.selected else { return };
            let entry = &list.entries()[index];
            indices.push(index);
            if entry.directory {
                let prefix = format!(
                    "{}/",
                    entry.name.trim_end_matches(['/', '\\']).replace('\\', "/")
                );
                indices.extend(
                    list.entries()
                        .iter()
                        .enumerate()
                        .filter_map(|(other, child)| {
                            (other != index && child.name.replace('\\', "/").starts_with(&prefix))
                                .then_some(other)
                        }),
                );
            }
        }
        let path = input_path(&self.output.value(cx));
        self.start(cx, move |job| {
            let count = engine::extract(&list, &indices, &path, "", job)?;
            Ok(Outcome::Notice(format!(
                "已解压 {count} 项 → {}",
                show_path(&path)
            )))
        });
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let idle = self.job.is_none();
        let available = idle && self.confirm.is_none();
        let listing = self
            .listing
            .as_ref()
            .filter(|list| list.path() == input_path(&self.archive.value(cx)));
        let has_list = listing.is_some();
        let editable = available && listing.is_some_and(|list| list.can_edit());
        let seven_zip =
            Format::from_path(&input_path(&self.output.value(cx))) == Some(Format::SevenZip);
        let selected = self
            .selected
            .and_then(|index| listing?.entries().get(index));
        let mode_bar = div()
            .flex()
            .gap(px(7.))
            .flex_wrap()
            .child(
                button("archive-browse-mode", "打开压缩包", available, !self.create).on_click(
                    cx.listener(|page, _, _, cx| {
                        if page.job.is_some() || !page.create {
                            return;
                        }
                        page.create = false;
                        if let Some(list) = &page.listing {
                            page.output
                                .set(&show_path(&suggest_extract(list.path())), cx);
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(
                button("archive-create-mode", "新建压缩包", available, self.create).on_click(
                    cx.listener(|page, _, _, cx| {
                        if page.job.is_some() || page.confirm.is_some() || page.create {
                            return;
                        }
                        page.create = true;
                        let output = page
                            .sources
                            .first()
                            .map_or_else(String::new, |path| show_path(&suggest_zip(path)));
                        page.output.set(&output, cx);
                        cx.notify();
                    }),
                ),
            );

        let mut controls = div().flex().flex_col().gap(px(7.));
        if self.create {
            controls = controls
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(7.))
                        .child(
                            button("archive-source-files", "选择文件…", idle, false).on_click(
                                cx.listener(|page, _, _, cx| page.choose(Picker::CreateFiles, cx)),
                            ),
                        )
                        .child(
                            button("archive-source-folder", "选择文件夹…", idle, false).on_click(
                                cx.listener(|page, _, _, cx| page.choose(Picker::CreateFolder, cx)),
                            ),
                        )
                        .child(
                            button(
                                "archive-clear-sources",
                                "清空",
                                idle && !self.sources.is_empty(),
                                false,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                if page.job.is_none() {
                                    page.sources.clear();
                                    cx.notify();
                                }
                            })),
                        ),
                )
                .child(
                    row(
                        "源路径",
                        self.source.render(
                            "archive-source-path",
                            "粘贴文件或文件夹的绝对路径",
                            window,
                            cx,
                        ),
                    )
                    .child(
                        button("archive-add-source-path", "添加路径", idle, false).on_click(
                            cx.listener(|page, _, _, cx| {
                                if page.job.is_some() {
                                    return;
                                }
                                let path = input_path(&page.source.value(cx));
                                if !path.is_absolute() {
                                    page.message =
                                        Some(Err("请输入源文件或文件夹的绝对路径".into()));
                                } else if !page.sources.contains(&path) {
                                    if page.sources.is_empty() {
                                        page.output.set(&show_path(&suggest_zip(&path)), cx);
                                    }
                                    page.sources.push(path);
                                    page.source.set("", cx);
                                    page.message = None;
                                }
                                cx.notify();
                            }),
                        ),
                    ),
                )
                .child(row(
                    "输出文件",
                    self.output.render(
                        "archive-output",
                        "输入新 .zip 或 .7z 的绝对路径",
                        window,
                        cx,
                    ),
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(7.))
                        .items_center()
                        .flex_wrap()
                        .child(
                            button(
                                "archive-format",
                                if seven_zip {
                                    "格式：7z"
                                } else {
                                    "格式：ZIP"
                                },
                                idle,
                                false,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                if page.job.is_some() {
                                    return;
                                }
                                let output = input_path(&page.output.value(cx));
                                if !output.is_absolute() {
                                    return;
                                }
                                let extension =
                                    if Format::from_path(&output) == Some(Format::SevenZip) {
                                        "zip"
                                    } else {
                                        "7z"
                                    };
                                page.output
                                    .set(&show_path(&output.with_extension(extension)), cx);
                            })),
                        )
                        .child(
                            button(
                                "archive-compression",
                                if matches!(self.compression, Compression::Store) {
                                    "算法：仅存储"
                                } else if seven_zip {
                                    "算法：LZMA2"
                                } else {
                                    "算法：Deflate"
                                },
                                idle,
                                false,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                if page.job.is_none() {
                                    page.compression = match page.compression {
                                        Compression::Store => Compression::Deflate,
                                        Compression::Deflate => Compression::Store,
                                    };
                                    cx.notify();
                                }
                            })),
                        )
                        .child(
                            button(
                                "archive-create",
                                "创建压缩包",
                                idle && !self.sources.is_empty(),
                                true,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                if page.sources.is_empty() {
                                    return;
                                }
                                let sources = page.sources.clone();
                                let path = input_path(&page.output.value(cx));
                                let compression = page.compression;
                                page.start(cx, move |job| {
                                    let count = engine::create(&sources, &path, compression, job)?;
                                    Ok(Outcome::Written {
                                        path,
                                        backup: None,
                                        message: format!("已创建压缩包，共 {count} 项"),
                                    })
                                });
                            })),
                        ),
                );
        } else {
            controls = controls.child(
                row(
                    "压缩包",
                    self.archive
                        .render("archive-input", "输入 ZIP 或 7z 的绝对路径", window, cx),
                )
                .child(
                    button("archive-open", "读取", available, true).on_click(cx.listener(
                        |page, _, _, cx| {
                            if page.confirm.is_none() {
                                page.backup = None;
                                page.open(input_path(&page.archive.value(cx)), cx);
                            }
                        },
                    )),
                )
                .child(
                    button("archive-pick", "浏览…", available, false)
                        .on_click(cx.listener(|page, _, _, cx| page.choose(Picker::Open, cx))),
                ),
            );
            if has_list {
                controls = controls
                    .child(
                        row(
                            "解压到",
                            self.output.render(
                                "archive-output",
                                "输入一个尚不存在的目录",
                                window,
                                cx,
                            ),
                        )
                        .child(
                            button("archive-extract", "解压全部", available, true).on_click(
                                cx.listener(|page, _, _, cx| {
                                    if page.confirm.is_none() {
                                        page.extracted(false, cx);
                                    }
                                }),
                            ),
                        )
                        .child(
                            button(
                                "archive-extract-one",
                                "解压选中",
                                available && selected.is_some(),
                                false,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                if page.confirm.is_none() {
                                    page.extracted(true, cx);
                                }
                            })),
                        ),
                    )
                    .child(row(
                        "搜索条目",
                        self.search
                            .render("archive-search", "按包内路径筛选", window, cx),
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .flex_wrap()
                            .child(
                                button("archive-test", "完整性测试", available, false).on_click(
                                    cx.listener(|page, _, _, cx| {
                                        if let Some(list) =
                                            page.listing.clone().filter(|_| page.confirm.is_none())
                                        {
                                            page.start(cx, move |job| {
                                                Ok(Outcome::Notice(format!(
                                                    "完整性测试通过，共 {} 项",
                                                    engine::test(&list, "", job)?
                                                )))
                                            });
                                        }
                                    }),
                                ),
                            )
                            .child(
                                button(
                                    "archive-preview",
                                    "预览文本",
                                    available
                                        && selected
                                            .is_some_and(|entry| !entry.directory && !entry.link),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |page, _, _, cx| {
                                        if let Some((list, index)) = page
                                            .listing
                                            .clone()
                                            .zip(page.selected)
                                            .filter(|_| page.confirm.is_none())
                                        {
                                            page.preview = None;
                                            page.start(cx, move |job| {
                                                Ok(Outcome::Preview(engine::preview(
                                                    &list, index, "", job,
                                                )?))
                                            });
                                        }
                                    },
                                )),
                            )
                            .child(
                                button("archive-add", "添加文件…", editable, false).on_click(
                                    cx.listener(|page, _, _, cx| page.choose(Picker::AddFiles, cx)),
                                ),
                            )
                            .child(
                                button("archive-add-folder", "添加文件夹…", editable, false)
                                    .on_click(cx.listener(|page, _, _, cx| {
                                        page.choose(Picker::AddFolder, cx)
                                    })),
                            )
                            .child(
                                button(
                                    "archive-replace",
                                    "替换…",
                                    editable && selected.is_some_and(|entry| !entry.directory),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |page, _, _, cx| {
                                        if let Some(index) = page.selected {
                                            page.choose(Picker::Replace(index), cx);
                                        }
                                    },
                                )),
                            )
                            .child(
                                button(
                                    "archive-rename",
                                    "重命名 / 移动…",
                                    editable && selected.is_some(),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |page, _, window, cx| {
                                        if page.job.is_some() || page.confirm.is_some() {
                                            return;
                                        }
                                        if let Some((list, index)) = page
                                            .listing
                                            .as_ref()
                                            .filter(|list| list.can_edit())
                                            .zip(page.selected)
                                        {
                                            page.rename.set(
                                                list.entries()[index]
                                                    .name
                                                    .trim_end_matches(['/', '\\']),
                                                cx,
                                            );
                                            page.confirm = Some(Confirm::Rename(index));
                                            window.focus(&page.rename.focus, cx);
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                            .child(
                                button(
                                    "archive-delete",
                                    "删除…",
                                    editable && selected.is_some(),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |page, _, _, cx| {
                                        if page.job.is_none()
                                            && page.confirm.is_none()
                                            && page
                                                .listing
                                                .as_ref()
                                                .is_some_and(|list| list.can_edit())
                                        {
                                            page.confirm = page.selected.map(Confirm::Delete);
                                            cx.notify();
                                        }
                                    },
                                )),
                            ),
                    );
            }
        }

        let confirm = self.confirm.map(|confirm| {
            let text = match confirm {
                Confirm::Delete(_) => "确认删除所选条目？目录中的子项也会删除；原包将保留为备份。",
                Confirm::Rename(_) => "输入新包内路径；原包将保留为备份。",
            };
            div()
                .flex()
                .flex_wrap()
                .gap(px(7.))
                .items_center()
                .child(text)
                .children(matches!(confirm, Confirm::Rename(_)).then(|| {
                    self.rename
                        .render("archive-new-name", "例如 docs/readme.txt", window, cx)
                }))
                .child(
                    button("archive-confirm-cancel", "取消", true, false).on_click(cx.listener(
                        |page, _, _, cx| {
                            page.confirm = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("archive-confirm", "确认修改", idle, true).on_click(cx.listener(
                        |page, _, _, cx| {
                            let Some(confirm) = page.confirm else { return };
                            let operation = match confirm {
                                Confirm::Delete(index) => Edit::Delete(index),
                                Confirm::Rename(index) => Edit::Rename {
                                    index,
                                    name: page.rename.value(cx),
                                },
                            };
                            page.manage(operation, cx);
                        },
                    )),
                )
        });

        let mut body = div().flex_1().min_h(px(0.)).flex().flex_col();
        if self.create {
            body = body
                .child(
                    div()
                        .px(px(14.))
                        .py(px(8.))
                        .child(format!("已选择 {} 个源项目", self.sources.len())),
                )
                .child(
                    uniform_list(
                        "archive-sources",
                        self.sources.len(),
                        cx.processor(|page, range: Range<usize>, _, _| {
                            range
                                .filter_map(|index| page.sources.get(index))
                                .map(|path| line(show_path(path)).h(px(27.)).px(px(14.)))
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h(px(0.)),
                );
        } else if has_list {
            body = body
                .child(
                    div()
                        .px(px(14.))
                        .py(px(7.))
                        .text_color(theme::text_secondary())
                        .child(format!(
                            "{} / {} 项 · 名称 / 大小 / 压缩方法",
                            self.visible.len(),
                            listing.map_or(0, |list| list.entries().len())
                        )),
                )
                .child(
                    uniform_list(
                        "archive-entries",
                        self.visible.len(),
                        cx.processor(|page, range: Range<usize>, _, cx| {
                            range
                                .filter_map(|position| {
                                    let index = *page.visible.get(position)?;
                                    let entry = page.listing.as_ref()?.entries().get(index)?;
                                    let label = if entry.encrypted {
                                        "需要密码".into()
                                    } else if entry.link {
                                        "链接".into()
                                    } else if entry.directory {
                                        "目录".into()
                                    } else {
                                        format!("{} B · {}", entry.size, entry.method)
                                    };
                                    Some(
                                        div()
                                            .id(("archive-entry", index))
                                            .w_full()
                                            .h(px(30.))
                                            .px(px(14.))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .border_b_1()
                                            .border_color(theme::divider())
                                            .hover(|style| style.bg(theme::row_hover_background()))
                                            .cursor_pointer()
                                            .when(page.selected == Some(index), |div| {
                                                div.bg(theme::settings_card())
                                            })
                                            .tooltip(toolbar_tip(format!(
                                                "{} · 压缩后 {} B",
                                                entry.name, entry.compressed
                                            )))
                                            .on_click(cx.listener(move |page, _, _, cx| {
                                                if page.job.is_none() && page.confirm.is_none() {
                                                    page.selected = Some(index);
                                                    page.preview = None;
                                                    cx.notify();
                                                }
                                            }))
                                            .child(icon(
                                                if entry.directory {
                                                    "folder"
                                                } else {
                                                    "document"
                                                },
                                                14.,
                                                theme::icon_color(),
                                            ))
                                            .child(line(entry.name.clone()).flex_1().min_w(px(0.)))
                                            .child(
                                                div()
                                                    .text_color(theme::text_secondary())
                                                    .child(label),
                                            ),
                                    )
                                })
                                .collect::<Vec<_>>()
                        }),
                    )
                    .flex_1()
                    .min_h(px(0.)),
                );
            if let Some(preview) = &self.preview {
                body = body.child(
                    div()
                        .border_t_1()
                        .border_color(theme::divider())
                        .h(px(190.))
                        .flex()
                        .flex_col()
                        .child(div().px(px(14.)).py(px(7.)).child(preview.name.clone()))
                        .child(
                            div()
                                .id("archive-preview-text")
                                .flex_1()
                                .min_h(px(0.))
                                .overflow_y_scroll()
                                .px(px(14.))
                                .font_family("Consolas")
                                .child(preview.text.clone()),
                        ),
                );
            }
        } else {
            body = body.child(
                div()
                    .p(px(14.))
                    .text_color(theme::text_secondary())
                    .child("打开 ZIP 或 7z，或切换到「新建压缩包」。"),
            );
        }

        div()
            .id("archive-page")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::settings_column(true))
            .text_color(theme::text_primary())
            .text_size(px(12.))
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(11.))
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .border_b_1()
                    .border_color(theme::divider())
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("压缩工具"),
                    )
                    .child(mode_bar)
                    .child(controls)
                    .children(
                        (!self.create)
                            .then_some(listing)
                            .flatten()
                            .filter(|list| !list.can_edit())
                            .map(|list| {
                                div().text_color(theme::text_secondary()).child(
                                    match list.format() {
                                        Format::SevenZip => {
                                            "7z 已支持读取、解压和创建；本阶段不修改已有 7z。"
                                        }
                                        Format::Zip => {
                                            "此 ZIP 含暂不能原样保留的元数据或条目，仅支持读取。"
                                        }
                                    },
                                )
                            }),
                    )
                    .children(confirm)
                    .children(self.job.as_ref().map(|job| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(format!("正在处理 · {} MiB", job.bytes() / (1024 * 1024)))
                            .child(button("archive-cancel", "取消作业", true, false).on_click(
                                cx.listener(|page, _, _, _| {
                                    if let Some(job) = &page.job {
                                        job.cancel();
                                    }
                                }),
                            ))
                    }))
                    .children(self.message.as_ref().map(|message| match message {
                        Ok(text) => div().text_color(theme::accent()).child(text.clone()),
                        Err(text) => div().text_color(theme::danger()).child(text.clone()),
                    }))
                    .children(self.backup.as_ref().map(|path| {
                        line(format!("原包备份：{}", show_path(path)))
                            .text_color(theme::text_secondary())
                    })),
            )
            .child(body)
    }
}

fn show_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn input_path(text: &str) -> PathBuf {
    PathBuf::from(text.trim().trim_matches('"'))
}

fn suggest_zip(path: &Path) -> PathBuf {
    let Some(name) = path.file_name() else {
        return path.join("archive.zip");
    };
    let mut name = name.to_os_string();
    name.push(".zip");
    path.with_file_name(name)
}

fn suggest_extract(path: &Path) -> PathBuf {
    let destination = path.with_extension("");
    if !destination.exists() {
        return destination;
    }
    if let Some(name) = destination.file_name() {
        let mut name = name.to_os_string();
        name.push(" - 解压");
        return destination.with_file_name(name);
    }
    destination
}

fn row(label: &'static str, input: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(7.))
        .child(
            div()
                .w(px(61.))
                .flex_shrink_0()
                .text_color(theme::text_secondary())
                .child(label),
        )
        .child(input)
}

fn line(text: String) -> Div {
    div()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
}

fn button(id: &'static str, label: &'static str, enabled: bool, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(28.))
        .px(px(8.))
        .rounded(px(5.))
        .flex_shrink_0()
        .bg(if enabled && primary {
            theme::accent()
        } else {
            theme::settings_card()
        })
        .text_color(if !enabled {
            theme::text_hidden()
        } else if primary {
            theme::on_accent()
        } else {
            theme::text_primary()
        })
        .when(enabled, |button| {
            button.cursor_pointer().hover(|style| {
                style
                    .bg(theme::hover_background())
                    .text_color(theme::text_primary())
            })
        })
        .child(label)
}
