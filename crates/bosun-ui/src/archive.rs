use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use bosun_archive::{self as engine, Compression, Edit, Format, Job, Listing};
use crate::theme::MaterialSurface;

mod browser;
mod presets;
mod preview;
pub(crate) use preview::ArchivePreview;
use preview::PreviewAction;
mod quick;
pub(crate) use browser::ArchiveDrag;
pub(crate) use quick::Quick;

pub(crate) fn recognized(path: &Path) -> bool {
    Format::from_path(path).is_some() || engine::is_volume(path) || is_pkzip_part(path)
}
use bosun_core::{entry::format_size, Location};
use gpui::{
    div, prelude::*, px, uniform_list, Context, Div, Entity, FocusHandle, IntoElement,
    KeyDownEvent, MouseButton, PathPromptOptions, Render, Stateful, Window,
};

use crate::{
    file_icons,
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
    fn password(cx: &mut Context<Page>) -> Self {
        let focus = cx.focus_handle();
        let editor = cx.new(|_| Editor::password(focus.clone()));
        Self { editor, focus }
    }

    fn new(text: &str, cx: &mut Context<Page>) -> Self {
        let focus = cx.focus_handle();
        let editor = cx.new(|_| Editor::search(focus.clone(), text));
        Self { editor, focus }
    }

    fn value(&self, cx: &gpui::App) -> String {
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
            .h(px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .overflow_hidden()
            .rounded(px(5.))
            .border_1()
            .border_color(if focused {
                theme::accent()
            } else {
                theme::input_border()
            })
            .bg(theme::field(focused))
            .when(!focused, |d| d.hover(|s| s.border_color(theme::selection_border())))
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
            .child(icon(
                match id {
                    "archive-password" | "archive-new-password" | "archive-repeat-password" => {
                        "lock"
                    }
                    "archive-volume" => "archive",
                    "archive-search" => "search",
                    "archive-new-name" => "rename",
                    "archive-input" => "archive-zip",
                    "archive-source-path" => "link",
                    _ => "folder",
                },
                15.,
                if focused {
                    theme::accent()
                } else {
                    theme::icon_color()
                },
            ))
            .child(self.editor.clone())
            .children(
                (self.editor.read(cx).committed_search_text() == Some("")).then(|| {
                    div()
                        .absolute()
                        .left(px(33.))
                        .right(px(6.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(theme::text_hidden())
                        .child(hint)
                }),
            )
    }
}

enum Outcome {
    Created(PathBuf, usize, String),
    Opened(Listing),
    Written {
        path: PathBuf,
        backup: Option<PathBuf>,
        message: String,
    },
    Nested(Listing, engine::Scratch),
    Notice(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Dropdown {
    Format,
    Method,
}

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Format(Format),
    Method(Compression),
}

impl Choice {
    fn label(self, format: Format) -> &'static str {
        match self {
            Self::Format(f) => f.label(),
            Self::Method(m) => format.method_label(m),
        }
    }
}

struct Menu {
    kind: Dropdown,
    target: gpui::Bounds<gpui::Pixels>,
    choices: Vec<Choice>,
    cursor: usize,
    scroll: gpui::ScrollHandle,
}

enum Picker {
    Open,
    Destination,
    CreateFiles,
    CreateFolder,
    AddFiles,
    AddFolder,
    Replace(usize),
}

#[derive(Clone, Copy)]
enum Confirm {
    Delete,
    Rename(usize),
}

pub(crate) struct Page {
    pub(crate) drop_bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    pub(crate) drop_hover: bool,
    presets: presets::Presets,
    width: f32,
    icons: file_icons::MaterialIcons,
    total_size: u64,
    encrypted: bool,
    format: Format,
    other_output: String,
    archive: Field,
    output: Field,
    source: Field,
    search: Field,
    rename: Field,
    query: String,
    create: bool,
    sources: Vec<PathBuf>,
    source_folders: std::collections::HashSet<PathBuf>,
    compression: Compression,
    menu: Option<Menu>,
    menu_focus: FocusHandle,
    level: u8,
    volume: Field,
    encrypt: bool,
    encrypt_names: bool,
    new_password: Field,
    repeat_password: Field,
    password: Field,
    listing: Option<Arc<Listing>>,
    visible: Vec<usize>,
    browser: browser::Browser,
    list_focus: FocusHandle,
    parents: Vec<(Arc<Listing>, String, String, String, engine::Scratch)>,
    selected: Option<usize>,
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
        if let Some(focus) = self.archive_tab(paths, false, cx) {
            window.focus(&focus, cx);
        }
    }

    pub(crate) fn archive_tab(
        &mut self,
        paths: Vec<String>,
        force_create: bool,
        cx: &mut Context<Self>,
    ) -> Option<FocusHandle> {
        let id = NEXT_TAB.fetch_add(1, Ordering::Relaxed);
        let paths = paths.into_iter().map(PathBuf::from).collect();
        if let Err(error) = self.open_location_tab(&Location::Archive(id).to_uri(), false, cx) {
            self.show_toast(error, crate::status_bar::ToastKind::Error, cx);
            return None;
        }
        let directory = PathBuf::from(self.data_dir().as_ref());
        let page = cx.new(|cx| Page::new(paths, force_create, directory, cx));
        cx.observe(&page, move |root, _, cx| {
            if root.archive_summary.as_ref().is_some_and(|(page, ..)| *page == id) {
                root.archive_summary = None;
            }
            cx.notify();
        }).detach();
        cx.subscribe(&page, move |root, _, action: &PreviewAction, cx| {
            if !matches!(Location::parse(root.active_panel().location()), Ok(Location::Archive(current)) if current == id) {
                return;
            }
            let visible = root.shell.right.visible && root.shell.right.view == "preview";
            match action {
                PreviewAction::Open if visible => {
                    root.archive_preview = None;
                    cx.notify();
                }
                PreviewAction::Close if !visible => {}
                _ => root.click_right_tool("preview", cx),
            }
        }).detach();
        let state = page.read(cx);
        let focus = if state.create {
            &state.source
        } else {
            &state.archive
        }
        .focus
        .clone();
        self.archive_pages.insert(id, page);
        cx.notify();
        Some(focus)
    }
}

impl Page {
    pub(crate) fn resize(page: &Entity<Self>, width: f32, cx: &mut gpui::App) {
        if page.read(cx).width != width.round() {
            page.update(cx, |page, cx| {
                page.width = width.round();
                cx.notify();
            });
        }
    }

    pub(crate) fn probe_state(&self) -> serde_json::Value {
        serde_json::json!({
            "folder":self.browser.folder,"visible":self.visible.len(),"selected":self.browser.marked.len(),
            "depth":self.parents.len(),"busy":self.job.is_some(),
            "error":self.message.as_ref().and_then(|m|m.as_ref().err())
        })
    }

    pub(crate) fn probe_key(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        typed: Option<&str>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.menu.is_some() {
            return self.menu_key(key, cx);
        }
        if self.list_focus.is_focused(window) {
            return self.browser_key(key, modifiers, cx);
        }
        [
            &self.archive,
            &self.output,
            &self.source,
            &self.search,
            &self.rename,
            &self.volume,
            &self.presets.name,
            &self.new_password,
            &self.repeat_password,
            &self.password,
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

    fn new(mut paths: Vec<PathBuf>, force_create: bool, directory: PathBuf, cx: &mut Context<Self>) -> Self {
        let open = !force_create && paths.len() == 1 && recognized(&paths[0]) && !paths[0].is_dir();
        let path = if open { paths.pop() } else { None };
        let archive = Field::new(&path.as_deref().map_or_else(String::new, show_path), cx);
        let output = Field::new(
            &paths.first().map_or_else(String::new, |path| {
                show_path(&suggest_archive(path, Format::Zip))
            }),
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
        let address_watch = cx.observe(&archive.editor, |page, _, cx| {
            if page
                .listing
                .as_ref()
                .is_some_and(|list| list.path() != input_path(&page.archive.value(cx)))
            {
                page.password.set("", cx);
            }
            cx.notify();
        });
        let output_watch = cx.observe(&output.editor, |page, _, cx| {
            if page.create {
                if let Some(format) = Format::output_format(&input_path(&page.output.value(cx))) {
                    if page.format != format {
                        page.set_format(format, cx);
                    }
                }
            }
            cx.notify();
        });
        let mut page = Self {
            drop_bounds: Default::default(),
            drop_hover: false,
            presets: presets::Presets::new(directory, cx),
            width: 0.,
            icons: file_icons::MaterialIcons::new(),
            total_size: 0,
            encrypted: false,
            format: Format::Zip,
            other_output: String::new(),
            archive,
            output,
            source: Field::new("", cx),
            search,
            rename: Field::new("", cx),
            query: String::new(),
            create: !paths.is_empty(),
            sources: paths,
            source_folders: Default::default(),
            compression: Compression::Deflate,
            menu: None,
            menu_focus: cx.focus_handle(),
            level: 6,
            volume: Field::new("", cx),
            encrypt: false,
            encrypt_names: false,
            password: Field::password(cx),
            new_password: Field::password(cx),
            repeat_password: Field::password(cx),
            listing: None,
            visible: Vec::new(),
            selected: None,
            browser: Default::default(),
            list_focus: cx.focus_handle(),
            parents: Vec::new(),
            confirm: None,
            job: None,
            message: None,
            backup: None,
            _inputs: [watch, address_watch, output_watch],
        };
        if let Some(path) = path {
            page.open(path, cx);
        } else if !page.sources.is_empty() {
            Self::identify_folders(page.sources.clone(), cx);
        }
        page
    }

    // 来源可能位于网络驱动器，列表滚动时不能同步读取文件系统。
    fn identify_folders(paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move {
            paths
                .into_iter()
                .filter(|path| path.is_dir())
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |page, cx| {
            let folders = task.await;
            let _ = page.update(cx, |page, cx| {
                if !folders.is_empty() {
                    page.source_folders.extend(folders);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn filter(&mut self) {
        self.visible = self.browser.rows(&self.query);
        self.browser
            .marked
            .retain(|i| self.browser.shown.contains(i));
        self.browser.anchor = None;
        self.browser.band = None;
        if self
            .selected
            .is_some_and(|index| !self.visible.contains(&index))
        {
            self.selected = self.browser.marked.iter().next().copied();
            self.confirm = None;
        }
    }

    fn set_listing(&mut self, listing: Listing, cx: &mut Context<Self>) {
        self.total_size = listing
            .entries()
            .iter()
            .fold(0u64, |sum, e| sum.saturating_add(e.size));
        self.encrypted = listing.entries().iter().any(|e| e.encrypted);
        self.output
            .set(&show_path(&suggest_extract(listing.path())), cx);
        self.archive.set(&show_path(listing.path()), cx);
        self.selected = None;
        self.browser = browser::Browser::from_entries(listing.entries());
        self.listing = Some(Arc::new(listing));
        self.filter();
    }

    fn start(
        &mut self,
        title: &'static str,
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
        let path = if self.create || title == "解压" {
            self.output.value(cx)
        } else {
            self.archive.value(cx)
        };
        let ticket = crate::tasks::Ticket::new(title, &input_path(&path), job.clone());
        let task = cx.background_spawn(async move {
            ticket
                .run(|| work(&worker_job))
                .await
                .map_err(|error| format!("{error:#}"))
        });
        cx.spawn(async move |page, cx| {
            let result = task.await;
            let _ = page.update(cx, |page, cx| {
                page.job = None;
                match result {
                    Ok(Outcome::Opened(listing)) => page.set_listing(listing, cx),
                    Ok(Outcome::Created(path, count, password)) => {
                        page.other_output = page.output.value(cx);
                        page.create = false;
                        page.backup = None;
                        page.new_password.set("", cx);
                        page.repeat_password.set("", cx);
                        page.password.set(&password, cx);
                        page.archive.set(&show_path(&path), cx);
                        page.open(path, cx);
                        page.message = Some(Ok(crate::tr_src_args!("archive", "已创建压缩包，共 {count} 项", "已创建压缩包，共 {count} 项", &[("count", &(count))])));
                    }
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
                    Ok(Outcome::Nested(list, temp)) => {
                        if let Some(parent) = page.listing.take() {
                            page.parents.push((
                                parent,
                                page.browser.folder.clone(),
                                page.output.value(cx),
                                page.password.value(cx),
                                temp,
                            ));
                            page.password.set("", cx);
                            let output = page.output.value(cx);
                            page.search.set("", cx);
                            page.query.clear();
                            page.set_listing(list, cx);
                            page.output.set(&output, cx);
                            page.backup = None;
                        }
                    }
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
        if self.listing.as_ref().is_none_or(|l| l.path() != path) {
            self.parents.clear();
        }
        self.listing = None;
        self.browser = Default::default();
        self.search.set("", cx);
        self.query.clear();
        self.selected = None;
        self.filter();
        let password = self.password.value(cx);
        self.start(crate::tr_src!("archive", "读取归档"), cx, move |job| {
            if is_pkzip_part(&path) {
                anyhow::bail!(crate::tr_src!("archive", "暂不支持 PKZIP 的 .z01 分卷，请使用 .zip.001 或 .7z.001 数字分卷。"));
            }
            Ok(Outcome::Opened(engine::list_with_password(
                &path, &password, job,
            )?))
        });
    }

    fn change_mode(&mut self, create: bool, cx: &mut Context<Self>) {
        if self.job.is_some() || self.confirm.is_some() || self.create == create {
            return;
        }
        self.create = create;
        let next = std::mem::replace(&mut self.other_output, self.output.value(cx));
        self.output.set(&next, cx);
        self.message = None;
        cx.notify();
    }

    pub(crate) fn accepts_paths(&self, cx: &gpui::App) -> bool {
        self.job.is_none() && self.confirm.is_none() && self.menu.is_none()
            && (self.create || self.parents.is_empty() && self.listing.as_ref().is_some_and(|l|
                l.can_edit() && l.path() == input_path(&self.archive.value(cx))))
    }

    pub(crate) fn drop_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> bool {
        if paths.is_empty() || !self.accepts_paths(cx) { return false; }
        if self.create {
            self.sources.extend(paths.clone());
            Self::identify_folders(paths, cx);
            cx.notify();
        } else {
            self.manage(Edit::Add(paths), cx);
        }
        true
    }

    fn manage(&mut self, operation: Edit, cx: &mut Context<Self>) {
        if !self.parents.is_empty() {
            return;
        }
        let operation = match operation {
            Edit::Add(paths) if !self.browser.folder.is_empty() => Edit::AddAt {
                paths,
                directory: self.browser.folder.clone(),
            },
            other => other,
        };
        let Some(list) = self.listing.clone().filter(|list| list.can_edit()) else {
            return;
        };
        let password = self.password.value(cx);
        self.start(crate::tr_src!("archive", "修改归档"), cx, move |job| {
            let backup = engine::edit_with_password(&list, operation, &password, job)?;
            Ok(Outcome::Written {
                path: list.path().to_owned(),
                backup: Some(backup),
                message: crate::tr_src!("archive", "压缩包已更新，原包已备份。").into(),
            })
        });
    }

    fn choose(&mut self, picker: Picker, cx: &mut Context<Self>) {
        if self.job.is_some() || self.confirm.is_some() {
            return;
        }
        let directories = matches!(
            picker,
            Picker::CreateFolder | Picker::AddFolder | Picker::Destination
        );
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
                            if input_path(&page.archive.value(cx)) != path {
                                page.password.set("", cx);
                            }
                            page.archive.set(&show_path(&path), cx);
                            page.open(path, cx);
                        }
                        Picker::Destination => {
                            // 解压引擎只发布到新目录，选择的是其父目录。
                            let current = input_path(&page.output.value(cx));
                            let fallback = if page.create {
                                format!("archive.{}", page.format.extension())
                            } else {
                                crate::tr_src!("archive", "解压文件").into()
                            };
                            let name = current
                                .file_name()
                                .unwrap_or_else(|| std::ffi::OsStr::new(&fallback));
                            page.output.set(&show_path(&paths[0].join(name)), cx);
                        }
                        Picker::CreateFiles | Picker::CreateFolder => {
                            if page.sources.is_empty() && page.output.value(cx).is_empty() {
                                page.output
                                    .set(&show_path(&suggest_archive(&paths[0], page.format)), cx);
                            }
                            for path in paths {
                                if directories {
                                    page.source_folders.insert(path.clone());
                                }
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
            indices = self.browser.indices(list.entries().len());
            if indices.is_empty() {
                return;
            }
        }
        let path = input_path(&self.output.value(cx));
        let password = self.password.value(cx);
        self.start(crate::tr_src!("archive", "解压"), cx, move |job| {
            let path = engine::available_path(&path, true)?;
            let count = engine::extract(&list, &indices, &path, &password, job)?;
            Ok(Outcome::Notice(crate::tr_src_args!("archive", "已解压 {count} 项 → {}", "已解压 {count} 项 → {arg0}", &[("count", &(count)), ("arg0", &(show_path(&path)))])))
        });
    }
}

impl Page {
    fn mode_bar(&self, available: bool, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .p(px(3.))
            .gap(px(3.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::settings_card_border())
            .child(
                segment(
                    "archive-browse-mode",
                    "folder-open",
                    crate::tr_src!("archive", "打开压缩包"),
                    !self.create,
                    available,
                )
                .on_click(cx.listener(|page, _, _, cx| page.change_mode(false, cx))),
            )
            .child(
                segment(
                    "archive-create-mode",
                    "add",
                    crate::tr_src!("archive", "新建压缩包"),
                    self.create,
                    available,
                )
                .on_click(cx.listener(|page, _, _, cx| page.change_mode(true, cx))),
            )
    }

    fn destination(available: bool, cx: &Context<Self>) -> Stateful<Div> {
        button("archive-destination", crate::tr_src!("archive", "位置"), available, false)
            .tooltip(toolbar_tip(crate::tr_src!("archive", "选择输出文件夹，保留末尾的文件名或目录名")))
            .on_click(cx.listener(|page, _, _, cx| page.choose(Picker::Destination, cx)))
    }

    fn source_controls(&self, window: &Window, cx: &Context<Self>) -> Div {
        let idle = self.job.is_none();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(7.))
                    .child(
                        button("archive-source-files", crate::tr_src!("archive", "添加文件"), idle, false).on_click(
                            cx.listener(|page, _, _, cx| page.choose(Picker::CreateFiles, cx)),
                        ),
                    )
                    .child(
                        button("archive-source-folder", crate::tr_src!("archive", "添加文件夹"), idle, false).on_click(
                            cx.listener(|page, _, _, cx| page.choose(Picker::CreateFolder, cx)),
                        ),
                    )
                    .child(div().flex_1())
                    .child(
                        button(
                            "archive-clear-sources",
                            crate::tr_src!("archive", "清空"),
                            idle && !self.sources.is_empty(),
                            false,
                        )
                        .on_click(cx.listener(|page, _, _, cx| {
                            if page.job.is_none() {
                                page.sources.clear();
                                page.source_folders.clear();
                                page.output.set("", cx);
                                page.message = None;
                                cx.notify();
                            }
                        })),
                    ),
            )
            .child(
                row(
                    crate::tr_src!("archive", "源路径"),
                    self.source.render(
                        "archive-source-path",
                        crate::tr_src!("archive", "粘贴文件或文件夹的绝对路径"),
                        window,
                        cx,
                    ),
                )
                .child(
                    button("archive-add-source-path", crate::tr_src!("archive", "添加路径"), idle, false).on_click(
                        cx.listener(|page, _, _, cx| {
                            if page.job.is_some() {
                                return;
                            }
                            let path = input_path(&page.source.value(cx));
                            if !path.is_absolute() {
                                page.message = Some(Err(crate::tr_src!("archive", "请输入源文件或文件夹的绝对路径").into()));
                            } else if !page.sources.contains(&path) {
                                if page.sources.is_empty() && page.output.value(cx).is_empty() {
                                    page.output
                                        .set(&show_path(&suggest_archive(&path, page.format)), cx);
                                }
                                Self::identify_folders(vec![path.clone()], cx);
                                page.sources.push(path);
                                page.source.set("", cx);
                                page.message = None;
                            }
                            cx.notify();
                        }),
                    ),
                ),
            )
    }

    fn set_format(&mut self, format: Format, cx: &mut Context<Self>) {
        self.format = format;
        self.compression = format.default_method();
        self.message = None;
        if !format.supports_password() && self.encrypt {
            self.encrypt = false;
            self.new_password.set("", cx);
            self.repeat_password.set("", cx);
            self.message = Some(Err(
                crate::tr_src!("archive", "该格式不支持密码，已关闭加密。需要加密请选择 ZIP 或 7z。").into(),
            ));
        }
    }

    fn select_choice(&mut self, choice: Choice, cx: &mut Context<Self>) {
        self.menu = None;
        if self.job.is_some() {
            return;
        }
        let next = match choice {
            Choice::Format(format) => format,
            Choice::Method(method) => match self.format {
                Format::Tar(_) => Format::Tar(method),
                Format::Stream(_) => Format::Stream(method),
                _ => {
                    self.compression = method;
                    cx.notify();
                    return;
                }
            },
        };
        let path = input_path(&self.output.value(cx));
        if self.format != next {
            self.set_format(next, cx);
        }
        if path.file_name().is_some() {
            let base = Format::stem(&path);
            self.output
                .set(&show_path(&suggest_archive(&base, next)), cx);
        }
        cx.notify();
    }

    fn menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.menu.as_mut() else {
            return false;
        };
        match key {
            "up" | "down" | "home" | "end" => {
                let n = menu.choices.len();
                if n == 0 {
                    return false;
                }
                menu.cursor = match key {
                    "up" => (menu.cursor + n - 1) % n,
                    "down" => (menu.cursor + 1) % n,
                    "home" => 0,
                    _ => n - 1,
                };
                menu.scroll.scroll_to_item(menu.cursor);
            }
            "enter" => {
                let Some(&choice) = menu.choices.get(menu.cursor) else {
                    return false;
                };
                self.select_choice(choice, cx);
            }
            "escape" => self.menu = None,
            _ => return false,
        }
        cx.notify();
        true
    }

    fn dropdown(&self, kind: Dropdown, cx: &Context<Self>) -> Div {
        let (id, title, current) = match kind {
            Dropdown::Format => ("archive-format", crate::tr_src!("archive", "格式"), Choice::Format(self.format)),
            Dropdown::Method => (
                "archive-method",
                crate::tr_src!("archive", "压缩算法"),
                Choice::Method(self.compression),
            ),
        };
        let active = self.menu.as_ref().is_some_and(|m| m.kind == kind);
        let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
        let anchor = bounds.clone();
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(label(title))
            .child(
                div()
                    .id(id)
                    .relative()
                    .flex()
                    .items_center()
                    .justify_between()
                    .w(px(137.))
                    .h(px(32.))
                    .px(px(10.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if active {
                        theme::accent()
                    } else {
                        theme::input_border()
                    })
                    .bg(theme::settings_card())
                    .when(self.job.is_none(), |d| {
                        d.cursor_pointer()
                            .hover(|s| s.border_color(theme::accent()))
                    })
                    .child(current.label(self.format))
                    .child(icon(
                        if active { "chevron-up" } else { "chevron-down" },
                        14.,
                        theme::icon_color(),
                    ))
                    .child(
                        gpui::canvas(move |rect, _, _| anchor.set(rect), |_, _, _, _| ())
                            .absolute()
                            .inset_0(),
                    )
                    .on_click(cx.listener(move |page, _, window, cx| {
                        if page.job.is_some() {
                            return;
                        }
                        if page.menu.as_ref().is_some_and(|m| m.kind == kind) {
                            page.menu = None;
                        } else {
                            let choices: Vec<_> = match kind {
                                Dropdown::Format => {
                                    Format::writable().map(Choice::Format).collect()
                                }
                                Dropdown::Method => page
                                    .format
                                    .methods()
                                    .iter()
                                    .copied()
                                    .filter(|m| !page.encrypt || page.format.can_encrypt(*m))
                                    .map(Choice::Method)
                                    .collect(),
                            };
                            let cursor = choices.iter().position(|c| *c == current).unwrap_or(0);
                            let scroll = gpui::ScrollHandle::new();
                            scroll.scroll_to_item(cursor);
                            page.menu = Some(Menu {
                                kind,
                                target: bounds.get(),
                                choices,
                                cursor,
                                scroll,
                            });
                            window.focus(&page.menu_focus, cx);
                        }
                        cx.notify();
                    })),
            )
    }

    fn popup(&self, menu: &Menu, cx: &Context<Self>) -> gpui::AnyElement {
        let target = menu.target;
        let body = div()
            .id("archive-choices")
            .track_focus(&self.menu_focus)
            .w(px(if menu.kind == Dropdown::Format {
                216.
            } else {
                172.
            }))
            .max_h((target.top() - px(92.)).clamp(px(168.), px(508.)))
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::input_border())
            .floating_surface(8.)
            .shadow_lg()
            .overflow_y_scroll()
            .track_scroll(&menu.scroll)
            .occlude()
            .on_mouse_down_out(
                cx.listener(move |page, event: &gpui::MouseDownEvent, _, cx| {
                    if !target.contains(&event.position) {
                        page.menu = None;
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(|page, event: &KeyDownEvent, _, cx| {
                if page.menu_key(&event.keystroke.key, cx) {
                    cx.stop_propagation();
                }
            }))
            .children(menu.choices.iter().copied().enumerate().map(|(i, choice)| {
                let selected = match choice {
                    Choice::Format(f) => f == self.format,
                    Choice::Method(m) => m == self.compression,
                };
                div()
                    .id(("archive-choice", i))
                    .h(px(29.))
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .gap(px(7.))
                    .cursor_pointer()
                    .rounded(px(4.))
                    .when(menu.cursor == i, |d| d.bg(theme::row_selected_background()))
                    .hover(|s| s.bg(theme::row_hover_background()))
                    .child(
                        div()
                            .w(px(15.))
                            .when(selected, |d| d.child(icon("check", 14., theme::accent()))),
                    )
                    .child(choice.label(self.format))
                    .child(div().flex_1())
                    .children(
                        match choice {
                            Choice::Format(Format::Stream(_)) => Some(crate::tr_src!("archive", "单文件")),
                            Choice::Format(Format::Tar(_)) => Some(crate::tr_src!("archive", "归档")),
                            Choice::Format(_) => Some(crate::tr_src!("archive", "可加密")),
                            Choice::Method(
                                Compression::Lz4 | Compression::Brotli | Compression::Zstd,
                            ) if self.format == Format::SevenZip => Some(crate::tr_src!("archive", "扩展")),
                            _ => None,
                        }
                        .map(|hint| label(hint).text_size(px(11.))),
                    )
                    .on_click(cx.listener(move |page, _, _, cx| page.select_choice(choice, cx)))
            }));
        gpui::deferred(
            gpui::anchored()
                .attach(target, gpui::Anchor::BottomLeft)
                .offset(gpui::point(px(0.), px(4.)))
                .child(body),
        )
        .with_priority(2)
        .into_any_element()
    }

    fn create_archive(&mut self, cx: &mut Context<Self>) {
        if self.sources.is_empty() || self.job.is_some() {
            return;
        }
        let sources = self.sources.clone();
        let path = input_path(&self.output.value(cx));
        let compression = self.compression;
        let level = self.level;
        let encrypt_names = self.encrypt && self.encrypt_names && self.format == Format::SevenZip;
        let password = if self.encrypt {
            let value = self.new_password.value(cx);
            if value.is_empty() || value != self.repeat_password.value(cx) {
                self.message = Some(Err(crate::tr_src!("archive", "请填写密码，并确认两次输入一致。").into()));
                cx.notify();
                return;
            }
            value
        } else {
            String::new()
        };
        let volume = self.volume.value(cx);
        self.start(crate::tr_src!("archive", "创建压缩包"), cx, move |job| {
            let volume_bytes = if volume.trim().is_empty() {
                None
            } else {
                let mib = volume
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .filter(|n| (1..=65536).contains(n))
                    .ok_or_else(|| {
                        anyhow::anyhow!(crate::tr_src!("archive", "分卷大小应为 1 至 65536 的整数（MiB），不分卷请留空"))
                    })?;
                Some(mib * 1024 * 1024)
            };
            let options = engine::CreateOptions {
                compression,
                level,
                password: &password,
                encrypt_names,
                volume_bytes,
            };
            let count = engine::create_with_options(&sources, &path, &options, job)?;
            let output = if volume_bytes.is_some() {
                engine::first_volume(&path)
            } else {
                path
            };
            Ok(Outcome::Created(output, count, password))
        });
    }

    fn create_options(&self, window: &Window, cx: &Context<Self>) -> Div {
        let idle = self.job.is_none();
        let seven_zip = self.format == Format::SevenZip;
        let destination = Self::destination(idle, cx);
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(7.))
            .p(px(9.))
            .rounded(px(9.))
            .border_1()
            .border_color(theme::settings_card_border())
            .child(row(
                crate::tr_src!("archive", "常用方案"),
                div().flex().gap(px(6.)).flex_wrap().children(
                    [
                        (
                            "preset-fast",
                            crate::tr_src!("archive", "快速 ZIP"),
                            Format::Zip,
                            Compression::Deflate,
                            1,
                        ),
                        ("preset-store", crate::tr_src!("archive", "仅打包"), Format::Zip, Compression::Store, 0),
                        (
                            "preset-dense",
                            crate::tr_src!("archive", "高压缩 7z"),
                            Format::SevenZip,
                            Compression::Lzma2,
                            9,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, name, format, method, level)| {
                        button(id, name, idle, false).on_click(cx.listener(move |p, _, _, cx| {
                            if p.job.is_some() {
                                return;
                            }
                            p.select_choice(Choice::Format(format), cx);
                            p.compression = method;
                            p.level = level;
                            cx.notify();
                        }))
                    }),
                ).child(self.preset_controls(window, cx)),
            ))
            .children(self.saved_presets(cx))
            .child(
                row(
                    crate::tr_src!("archive", "输出文件"),
                    self.output
                        .render("archive-output", crate::tr_src!("archive", "输入新压缩包的绝对路径"), window, cx),
                )
                .child(destination),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .when(self.compression.has_level(), |bar| {
                        bar.child(label(crate::tr_src!("archive", "等级"))).child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .p(px(2.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(theme::input_border())
                                .children(
                                    [
                                        ("level-fast", crate::tr_src!("archive", "快速"), 1),
                                        ("level-normal", crate::tr_src!("archive", "标准"), 6),
                                        ("level-best", crate::tr_src!("archive", "极限"), 9),
                                    ]
                                    .into_iter()
                                    .map(
                                        |(id, name, level)| {
                                            segment(id, "", name, self.level == level, idle)
                                                .on_click(cx.listener(move |page, _, _, cx| {
                                                    if page.job.is_none() {
                                                        page.level = level;
                                                        cx.notify();
                                                    }
                                                }))
                                        },
                                    ),
                                ),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(label(crate::tr_src!("archive", "分卷")))
                            .child(div().flex().w(px(133.)).child(self.volume.render(
                                "archive-volume",
                                crate::tr_src!("archive", "留空不分卷"),
                                window,
                                cx,
                            )))
                            .child(label("MiB")),
                    )
                    .when(self.format.supports_password(), |bar| {
                        bar.child(div().flex_1()).child(
                            div()
                                .id("archive-encrypt")
                                .flex()
                                .flex_shrink_0()
                                .h(px(32.))
                                .items_center()
                                .gap(px(8.))
                                .px(px(8.))
                                .rounded(px(5.))
                                .when(idle, |d| {
                                    d.cursor_pointer()
                                        .hover(|s| s.bg(theme::hover_background()))
                                })
                                .when(!idle, |d| d.opacity(0.55))
                                .child(
                                    div()
                                        .size(px(16.))
                                        .rounded(px(4.))
                                        .border_1()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .border_color(if self.encrypt {
                                            theme::accent()
                                        } else {
                                            theme::text_secondary()
                                        })
                                        .when(self.encrypt, |d| {
                                            d.bg(theme::accent()).child(icon(
                                                "check",
                                                12.,
                                                theme::on_accent(),
                                            ))
                                        }),
                                )
                                .child(crate::tr_src!("archive", "AES-256 加密"))
                                .on_click(cx.listener(|page, _, _, cx| {
                                    if page.job.is_some() {
                                        return;
                                    }
                                    page.encrypt = !page.encrypt;
                                    page.message = None;
                                    if page.encrypt && !page.format.can_encrypt(page.compression) {
                                        page.compression = page.format.default_method();
                                        page.message = Some(Ok(
                                            crate::tr_src!("archive", "Brotli 不支持 7z 加密，已切换至 LZMA2。").into(),
                                        ));
                                    }
                                    if !page.encrypt {
                                        page.new_password.set("", cx);
                                        page.repeat_password.set("", cx);
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .when(matches!(self.format, Format::Stream(_)), |bar| {
                        bar.child(label(crate::tr_src!("archive", "仅支持单文件 · 多项请选择 TAR 系列")))
                    }),
            )
            .when(self.encrypt, |panel| {
                panel.child(
                    row(
                        crate::tr_src!("archive", "密码"),
                        self.new_password
                            .render("archive-new-password", crate::tr_src!("archive", "输入密码"), window, cx),
                    )
                    .child(self.repeat_password.render(
                        "archive-repeat-password",
                        crate::tr_src!("archive", "再次输入密码"),
                        window,
                        cx,
                    ))
                    .when(seven_zip, |bar| {
                        bar.child(
                            segment(
                                "archive-encrypt-names",
                                "lock",
                                crate::tr_src!("archive", "加密文件名"),
                                self.encrypt_names,
                                idle,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                if page.job.is_none() {
                                    page.encrypt_names = !page.encrypt_names;
                                    cx.notify();
                                }
                            })),
                        )
                    }),
                )
            })
            .child(
                div()
                    .flex()
                    .gap(px(7.))
                    .items_center()
                    .flex_wrap()
                    .child(self.dropdown(Dropdown::Format, cx))
                    .child(self.dropdown(Dropdown::Method, cx))
                    .child(div().flex_1())
                    .child(
                        button(
                            "archive-create",
                            crate::tr_src!("archive", "创建压缩包"),
                            idle && !self.sources.is_empty(),
                            true,
                        )
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.create_archive(cx);
                        })),
                    ),
            )
    }

    fn browse_controls(
        &self,
        listing: Option<&Listing>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let available = self.job.is_none() && self.confirm.is_none();
        let has_list = listing.is_some();
        let editable =
            available && self.parents.is_empty() && listing.is_some_and(|list| list.can_edit());
        let selected = self
            .selected
            .filter(|_| self.browser.marked.len() == 1)
            .and_then(|index| listing?.entries().get(index));
        let destination = Self::destination(available, cx);
        let mut controls = div().flex().flex_col().gap(px(6.)).child(
            row(
                crate::tr_src!("archive", "压缩包"),
                self.archive
                    .render("archive-input", crate::tr_src!("archive", "输入压缩包的绝对路径"), window, cx),
            )
            .child(
                button("archive-pick", crate::tr_src!("archive", "浏览"), available, false)
                    .on_click(cx.listener(|page, _, _, cx| page.choose(Picker::Open, cx))),
            )
            .child(
                button(
                    "archive-open",
                    if has_list { crate::tr_src!("archive", "重载") } else { crate::tr_src!("archive", "打开") },
                    available,
                    !has_list,
                )
                .on_click(cx.listener(|page, _, _, cx| {
                    if page.archive.value(cx).trim().is_empty() {
                        page.choose(Picker::Open, cx);
                    } else if page.confirm.is_none() {
                        page.backup = None;
                        page.open(input_path(&page.archive.value(cx)), cx);
                    }
                })),
            ),
        );
        if !has_list || self.encrypted || !self.password.value(cx).is_empty() {
            controls = controls.child(
                row(
                    crate::tr_src!("archive", "密码"),
                    self.password.render(
                        "archive-password",
                        if has_list {
                            crate::tr_src!("archive", "输入原密码后可预览、测试、解压或修改")
                        } else {
                            crate::tr_src!("archive", "可选 · 加密文件名的 7z 请先填写密码再打开")
                        },
                        window,
                        cx,
                    ),
                )
                .when(self.parents.is_empty(), |r| {
                    r.children(
                        [
                            ("cred-save", crate::tr_src!("archive", "保存密码")),
                            ("cred-load", crate::tr_src!("archive", "读取")),
                            ("cred-clear", crate::tr_src!("archive", "忘记")),
                        ]
                        .into_iter()
                        .map(|(id, label)| {
                            button(id, label, available, false).on_click(cx.listener(
                                move |page, _, _, cx| {
                                    use bosun_win::archive_credentials::{password, Action};
                                    if page.job.is_some() || page.confirm.is_some() {
                                        return;
                                    }
                                    let secret = page.password.value(cx);
                                    let action = match id {
                                        "cred-save" => Action::Save(&secret),
                                        "cred-load" => Action::Load,
                                        _ => Action::Forget,
                                    };
                                    page.message = Some(
                                        password(&input_path(&page.archive.value(cx)), action).map(
                                            |value| {
                                                if let Some(s) = value {
                                                    page.password.set(&s, cx);
                                                }
                                                if id == "cred-clear" {
                                                    page.password.set("", cx);
                                                }
                                                crate::tr_src_args!("archive", "Windows 凭据管理器：{label}成功", "Windows 凭据管理器：{label}成功", &[("label", &(label))])
                                            },
                                        ),
                                    );
                                    cx.notify();
                                },
                            ))
                        }),
                    )
                }),
            );
        }
        if has_list {
            controls = controls
                .child(
                    row(
                        crate::tr_src!("archive", "解压到"),
                        self.output.render(
                            "archive-output",
                            crate::tr_src!("archive", "输入解压目录，同名时自动改名"),
                            window,
                            cx,
                        ),
                    )
                    .child(destination)
                    .child(
                        button("archive-extract", crate::tr_src!("archive", "解压全部"), available, true).on_click(
                            cx.listener(|page, _, _, cx| {
                                if page.confirm.is_none() {
                                    page.extracted(false, cx);
                                }
                            }),
                        ),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(4.))
                        .pt(px(9.))
                        .border_t_1()
                        .border_color(theme::divider())
                        .child(
                            button(
                                "archive-extract-one",
                                crate::tr_src!("archive", "解压选中"),
                                available && !self.browser.marked.is_empty(),
                                false,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                if page.confirm.is_none()
                                    && !page
                                        .listing
                                        .as_ref()
                                        .and_then(|l| l.entries().get(page.selected?))
                                        .is_some_and(|e| e.link)
                                {
                                    page.extracted(true, cx);
                                }
                            })),
                        )
                        .child(
                            button("archive-test", crate::tr_src!("archive", "完整性测试"), available, false).on_click(
                                cx.listener(|page, _, _, cx| {
                                    if let Some(list) =
                                        page.listing.clone().filter(|_| page.confirm.is_none())
                                    {
                                        let password = page.password.value(cx);
                                        page.start(crate::tr_src!("archive", "完整性测试"), cx, move |job| {
                                            Ok(Outcome::Notice(crate::tr_src_args!("archive", "完整性测试通过，共 {} 项", "完整性测试通过，共 {arg0} 项", &[("arg0", &(engine::test(&list, &password, job)?))])))
                                        });
                                    }
                                }),
                            ),
                        )
                        .child(
                            button(
                                "archive-preview",
                                crate::tr_src!("archive", "预览"),
                                available
                                    && selected
                                        .is_some_and(|entry| !entry.directory && !entry.link),
                                false,
                            )
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.preview_selected(cx);
                            })),
                        )
                        .when(
                            self.parents.is_empty() && listing.is_some_and(|list| list.can_edit()),
                            |tools| {
                                tools
                                    .child(
                                        div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(theme::divider()),
                                    )
                                    .child(
                                        button("archive-add", crate::tr_src!("archive", "添加文件"), editable, false)
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                page.choose(Picker::AddFiles, cx)
                                            })),
                                    )
                                    .child(
                                        button("archive-add-folder", crate::tr_src!("archive", "添加文件夹"), editable, false)
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                page.choose(Picker::AddFolder, cx)
                                            })),
                                    )
                                    .child(
                                        button(
                                            "archive-replace",
                                            crate::tr_src!("archive", "替换"),
                                            editable
                                                && selected.is_some_and(|entry| !entry.directory),
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(|page, _, _, cx| {
                                                if let Some(index) = page.selected.filter(|i| {
                                                    page.listing.as_ref().is_some_and(|l| {
                                                        page.browser.marked.len() == 1
                                                            && l.entries()
                                                                .get(*i)
                                                                .is_some_and(|e| !e.directory)
                                                    })
                                                }) {
                                                    page.choose(Picker::Replace(index), cx);
                                                }
                                            }),
                                        ),
                                    )
                                    .child(
                                        button(
                                            "archive-rename",
                                            crate::tr_src!("archive", "重命名 / 移动"),
                                            editable && selected.is_some(),
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(|page, _, window, cx| {
                                                if page.job.is_some() || page.confirm.is_some() {
                                                    return;
                                                }
                                                if let Some((list, index)) = page
                                                    .listing
                                                    .as_ref()
                                                    .filter(|list| {
                                                        list.can_edit()
                                                            && page.browser.marked.len() == 1
                                                            && page.selected.is_some_and(|i| {
                                                                i < list.entries().len()
                                                            })
                                                    })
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
                                            }),
                                        ),
                                    )
                                    .child(
                                        button(
                                            "archive-delete",
                                            crate::tr_src!("archive", "删除"),
                                            editable && !self.browser.marked.is_empty(),
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(|page, _, _, cx| {
                                                if page.job.is_none()
                                                    && page.confirm.is_none()
                                                    && page
                                                        .listing
                                                        .as_ref()
                                                        .is_some_and(|list| list.can_edit())
                                                {
                                                    page.confirm =
                                                        page.selected.map(|_| Confirm::Delete);
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                            },
                        ),
                );
        }
        controls
    }

    fn confirmation(&self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let idle = self.job.is_none();
        self.confirm.map(|confirm| {
            let text = match confirm {
                Confirm::Delete => crate::tr_src!("archive", "确认删除所选条目？目录中的子项也会删除；原包将保留为备份。"),
                Confirm::Rename(_) => crate::tr_src!("archive", "输入新包内路径；原包将保留为备份。"),
            };
            div()
                .flex()
                .flex_wrap()
                .gap(px(7.))
                .items_center()
                .child(text)
                .children(matches!(confirm, Confirm::Rename(_)).then(|| {
                    self.rename
                        .render("archive-new-name", crate::tr_src!("archive", "例如 docs/readme.txt"), window, cx)
                }))
                .child(
                    button("archive-confirm-cancel", crate::tr_src!("archive", "取消"), true, false).on_click(cx.listener(
                        |page, _, _, cx| {
                            page.confirm = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("archive-confirm", crate::tr_src!("archive", "确认修改"), idle, true).on_click(cx.listener(
                        |page, _, _, cx| {
                            let Some(confirm) = page.confirm else { return };
                            let operation = match confirm {
                                Confirm::Delete => Edit::Remove(page.browser.indices(
                                    page.listing.as_ref().map_or(0, |l| l.entries().len()),
                                )),
                                Confirm::Rename(index) => Edit::Rename {
                                    index,
                                    name: page.rename.value(cx),
                                },
                            };
                            page.manage(operation, cx);
                        },
                    )),
                )
        })
    }

    fn content(&self, listing: Option<&Listing>, window: &Window, cx: &Context<Self>) -> Div {
        let idle = self.job.is_none();
        let available = idle && self.confirm.is_none();
        let wide = self.width >= 740.;
        let compact = self.width < 540.;
        let mut body = div()
            .flex_1()
            .min_h(px(if self.create && !self.sources.is_empty() {
                90.
            } else {
                190.
            }))
            .flex()
            .flex_col()
            .rounded(px(9.))
            .border_1()
            .border_color(theme::settings_card_border())
            .overflow_hidden();
        if self.create {
            body = body
                .child(
                    table_bar()
                        .child(icon("view-details", 15., theme::icon_color()))
                        .child(crate::tr_src!("archive", "待压缩项目"))
                        .child(count_badge(self.sources.len().to_string()))
                        .child(div().flex_1())
                        .child(label(crate::tr_src!("archive", "移除"))),
                )
                .when_else(
                    self.sources.is_empty(),
                    |body| {
                        body.child(empty_state(
                            "folder-add",
                            crate::tr_src!("archive", "添加要压缩的内容"),
                            crate::tr_src!("archive", "选择文件、文件夹，或在上方粘贴路径。"),
                        ))
                    },
                    |body| {
                        body.child(
                            uniform_list(
                                "archive-sources",
                                self.sources.len(),
                                cx.processor(|page, range: Range<usize>, window, cx| {
                                    range
                                        .filter_map(|index| {
                                            let path = page.sources.get(index)?;
                                            let name = path
                                                .file_name()
                                                .unwrap_or_default()
                                                .to_string_lossy()
                                                .into_owned();
                                            let parent =
                                                path.parent().map(show_path).unwrap_or_default();
                                            Some(
                                                div()
                                                    .id(("archive-src", index))
                                                    .w_full()
                                                    .px(px(14.))
                                                    .h(px(48.))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(10.))
                                                    .hover(|s| s.bg(theme::row_hover_background()))
                                                    .tooltip(toolbar_tip(show_path(path)))
                                                    .child(entry_icon(
                                                        &mut page.icons,
                                                        &name,
                                                        page.source_folders.contains(path),
                                                        window,
                                                        cx,
                                                    ))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w(px(0.))
                                                            .flex()
                                                            .flex_col()
                                                            .child(line(name))
                                                            .child(
                                                                line(parent)
                                                                    .text_size(px(11.))
                                                                    .text_color(
                                                                        theme::text_secondary(),
                                                                    ),
                                                            ),
                                                    )
                                                    .child(
                                                        icon_button(
                                                            ("remove-source", index),
                                                            "close",
                                                            crate::tr_src!("archive", "从列表移除"),
                                                        )
                                                        .on_click(cx.listener(
                                                            move |page, _, _, cx| {
                                                                if page.job.is_none()
                                                                    && index < page.sources.len()
                                                                {
                                                                    let removed =
                                                                        page.sources.remove(index);
                                                                    page.source_folders
                                                                        .remove(&removed);
                                                                    if page.sources.is_empty() {
                                                                        page.output.set("", cx);
                                                                    }
                                                                    cx.notify();
                                                                }
                                                            },
                                                        )),
                                                    ),
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .flex_1()
                            .min_h(px(0.)),
                        )
                    },
                );
        } else if let Some(list) = listing {
            let summary = if self.query.is_empty() {
                crate::tr_src_args!("archive", "{} 项", "{arg0} 项", &[("arg0", &(self.visible.len()))])
            } else {
                crate::tr_src_args!("archive", "{} / {} 项", "{arg0} / {arg1} 项", &[("arg0", &(self.visible.len())), ("arg1", &(list.entries().len()))])
            };
            let format = list.format().label();
            body = body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .gap(px(9.))
                        .px(px(13.))
                        .py(px(9.))
                        .child(count_badge(format.into()))
                        .child(summary)
                        .children(
                            list.volume_count()
                                .map(|count| count_badge(crate::tr_src_args!("archive", "{count} 卷", "{count} 卷", &[("count", &(count))]))),
                        )
                        .when(!compact, |bar| {
                            bar.child(
                                div()
                                    .text_color(theme::text_secondary())
                                    .child(crate::tr_src_args!("archive", "展开后 {}", "展开后 {arg0}", &[("arg0", &(format_size(self.total_size)))])),
                            )
                        })
                        .when(!list.can_edit() || !self.parents.is_empty(), |bar| bar.child(label(crate::tr_src!("archive", "只读"))))
                        .child(div().flex_1())
                        .child(
                            div()
                                .w(px(if compact { 135. } else { 228. }))
                                .flex()
                                .items_center()
                                .child(self.search.render(
                                    "archive-search",
                                    crate::tr_src!("archive", "搜索包内路径"),
                                    window,
                                    cx,
                                ))
                                .when(!self.query.is_empty(), |bar| {
                                    bar.child(
                                        icon_button("clear-archive-search", "close", crate::tr_src!("archive", "清除搜索"))
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                page.search.set("", cx)
                                            })),
                                    )
                                }),
                        ),
                )
                .child(self.navigation(cx))
                .child(
                    table_bar()
                        .child(div().flex_1().child(crate::tr_src!("archive", "名称与路径")))
                        .child(size_cell(crate::tr_src!("archive", "原始大小").into()))
                        .when(wide, |bar| bar.child(size_cell(crate::tr_src!("archive", "压缩后").into())))
                        .when(!compact, |bar| bar.child(method_cell(crate::tr_src!("archive", "压缩方法").into()))),
                )
                .when_else(
                    self.visible.is_empty(),
                    |body| {
                        body.child(if list.entries().is_empty() {
                            empty_state("archive", crate::tr_src!("archive", "压缩包为空"), crate::tr_src!("archive", "此压缩包中没有条目。"))
                        } else {
                            empty_state("search", crate::tr_src!("archive", "没有匹配的条目"), crate::tr_src!("archive", "更换关键词或清除搜索条件。"))
                        })
                    },
                    |body| {
                        body.child(
                            uniform_list(
                                "archive-entries",
                                self.visible.len(),
                                cx.processor(move |page, range: Range<usize>, window, cx| {
                                    range
                                        .filter_map(|position| {
                                            let index = *page.visible.get(position)?;
                                            let entry =
                                                page.browser.entry(page.listing.as_ref()?.entries(),index)?;
                                            let selected = page.browser.marked.contains(&index);
                                            let size = format_size(page.browser.sizes[index]);
                                            // 固实 7z 的压缩大小可能只属于整个块。
                                            let packed = if entry.directory
                                                || (entry.size > 0 && entry.compressed == 0)
                                            {
                                                "—".into()
                                            } else {
                                                format_size(entry.compressed)
                                            };
                                            let method = if entry.directory {
                                                crate::tr_src!("archive", "目录").to_owned()
                                            } else {
                                                entry.method.clone()
                                            };
                                            Some(
                                                div()
                                                    .id(("archive-entry", index))
                                                    .w_full()
                                                    .h(px(35.))
                                                    .pr(px(14.))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(11.))
                                                    .hover(move |style| {
                                                        style.bg(if selected {
                                                            theme::row_selected_background()
                                                        } else {
                                                            theme::row_hover_background()
                                                        })
                                                    })
                                                    .cursor_pointer()
                                                    .on_mouse_move(cx.listener(move|page,event:&gpui::MouseMoveEvent,_,cx|{
                                                        if event.pressed_button==Some(MouseButton::Left) && page.browser.band.is_some_and(|pos|pos!=position) {
                                                            page.browser.band=Some(position);
                                                            page.select_row(position,gpui::Modifiers{shift:true,..Default::default()},false,cx);
                                                        }
                                                    }))
                                                    .when(selected, |div| {
                                                        div.bg(theme::row_selected_background())
                                                    })
                                                    .tooltip(toolbar_tip(crate::tr_src_args!("archive", "{} · {} · {} · 压缩后 {}", "{arg0} · {arg1} · {arg2} · 压缩后 {arg3}", &[("arg0", &(entry.name)), ("arg1", &(method)), ("arg2", &(size)), ("arg3", &(packed))])))
                                                    .on_click(cx.listener(move |page, event:&gpui::ClickEvent, window, cx| {
                                                        window.focus(&page.list_focus,cx);
                                                        page.select_row(position,event.modifiers(),event.click_count()>=2,cx);
                                                    }))
                                                    .child(
                                                        div()
                                                            .w(px(3.))
                                                            .h(px(18.))
                                                            .rounded_full()
                                                            .when(selected, |bar| {
                                                                bar.bg(theme::accent())
                                                            }),
                                                    )
                                                    .child(div().id(("arc-export",index)).cursor_pointer()
                                                        .tooltip(toolbar_tip(crate::tr_src!("archive", "拖动图标到其他分栏解压")))
                                                        .on_drag(ArchiveDrag(cx.weak_entity(),index),|_,_,_,cx|cx.new(|_|browser::DragLabel))
                                                        .child(entry_icon(
                                                        &mut page.icons,
                                                        &entry.name,
                                                        entry.directory,
                                                        window,
                                                        cx,
                                                    )))
                                                    .child(
                                                        line(if page.query.is_empty(){entry.name.trim_end_matches(['/','\\']).rsplit(['/','\\']).next().unwrap_or("").to_owned()}else{entry.name.clone()})
                                                            .on_mouse_down(MouseButton::Left,cx.listener(move|p,e:&gpui::MouseDownEvent,w,cx|{
                                                                if !e.modifiers.control && !e.modifiers.shift && e.click_count==1 && p.job.is_none() && p.confirm.is_none(){
                                                                    w.focus(&p.list_focus,cx);
                                                                    p.browser.band=Some(position);
                                                                    p.select_row(position,e.modifiers,false,cx);
                                                                }
                                                            }))
                                                            .flex_1()
                                                            .min_w(px(0.)),
                                                    )
                                                    .when(entry.encrypted, |row| {
                                                        row.child(icon(
                                                            "lock",
                                                            14.,
                                                            theme::accent(),
                                                        ))
                                                    })
                                                    .when(entry.link, |row| {
                                                        row.child(icon(
                                                            "link",
                                                            14.,
                                                            theme::icon_color(),
                                                        ))
                                                    })
                                                    .child(size_cell(size))
                                                    .when(wide, |row| row.child(size_cell(packed)))
                                                    .when(!compact, |row| {
                                                        row.child(method_cell(method))
                                                    }),
                                            )
                                        })
                                        .collect::<Vec<_>>()
                                }),
                            )
                            .flex_1()
                            .min_h(px(0.)),
                        )
                    },
                );
        } else {
            body = body.child(if idle {
                empty_state(
                    "archive-zip",
                    crate::tr_src!("archive", "选择要打开的压缩包"),
                    crate::tr_src!("archive", "支持 ZIP、7z、TAR、RAR、CAB、ISO 等格式。"),
                )
                .child(
                    button("archive-empty-open", crate::tr_src!("archive", "选择压缩包"), available, true)
                        .on_click(cx.listener(|page, _, _, cx| page.choose(Picker::Open, cx))),
                )
            } else {
                empty_state("clock", crate::tr_src!("archive", "正在读取压缩包"), crate::tr_src!("archive", "正在载入条目…"))
            });
        }

        body
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let listing = self
            .listing
            .as_deref()
            .filter(|list| list.path() == input_path(&self.archive.value(cx)));
        let has_list = listing.is_some();
        let mode_bar = self.mode_bar(self.job.is_none() && self.confirm.is_none(), cx);
        let controls = if self.create {
            self.source_controls(window, cx)
        } else {
            self.browse_controls(listing, window, cx)
        };
        let body = self.content(listing, window, cx);
        let confirm = self.confirmation(window, cx);
        div()
            .id("archive-page")
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|p, _, _, _| p.browser.band = None),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|p, _, _, _| p.browser.band = None),
            )
            .track_focus(&self.list_focus)
            .on_key_down(cx.listener(|p, e: &KeyDownEvent, w, cx| {
                if p.list_focus.is_focused(w)
                    && p.browser_key(&e.keystroke.key, e.keystroke.modifiers, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_drop(cx.listener(|p, paths: &gpui::ExternalPaths, _, cx| {
                if p.job.is_some() || p.confirm.is_some() || paths.paths().is_empty() {
                    return;
                }
                if !p.drop_paths(paths.paths().to_vec(), cx) {
                    p.message = Some(Err(crate::tr_src!("archive", "请先打开可编辑的 ZIP 或 7z 压缩包").into()));
                    cx.notify();
                }
            }))
            .size_full()
            .overflow_y_scroll()
            .px(px(if self.width < 540. { 9. } else { 18. }))
            .py(px(14.))
            .gap(px(12.))
            .flex()
            .flex_col()
            .text_color(theme::text_primary())
            .text_size(px(12.))
            .when(self.drop_hover, |d| d.bg(theme::band_fill()))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .size(px(28.))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(8.))
                                            .bg(theme::accent().opacity(0.13))
                                            .child(icon("archive-zip", 22., theme::accent())),
                                    )
                                    .text_size(px(18.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(crate::tr_src!("archive", "压缩工具")),
                            )
                            .child(mode_bar),
                    )
                    .child(controls)
                    .children(confirm)
                    .children(self.job.as_ref().map(|job| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(icon("clock", 15., theme::accent()))
                            .child(crate::tr_src_args!("archive", "正在处理 · {}", "正在处理 · {arg0}", &[("arg0", &(format_size(job.bytes())))]))
                            .child(button("archive-cancel", crate::tr_src!("archive", "取消作业"), true, false).on_click(
                                cx.listener(|page, _, _, _| {
                                    if let Some(job) = &page.job {
                                        job.cancel();
                                    }
                                }),
                            ))
                    }))
                    .children(self.message.as_ref().map(|message| match message {
                        Ok(text) => notice("check", text.clone(), false),
                        Err(text) => notice("warning", text.clone(), true),
                    }))
                    .children(
                        self.backup
                            .as_ref()
                            .filter(|_| !self.create && has_list)
                            .map(|path| {
                                line(crate::tr_src_args!("archive", "原包备份：{}", "原包备份：{arg0}", &[("arg0", &(show_path(path)))]))
                                    .text_color(theme::text_secondary())
                            }),
                    ),
            )
            .child(body)
            .when(self.create, |page| {
                page.child(self.create_options(window, cx))
            })
            .children(self.menu.as_ref().map(|menu| self.popup(menu, cx)))
    }
}

fn is_pkzip_part(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    ext.strip_prefix('z')
        .is_some_and(|part| part.len() >= 2 && digits(part))
}

fn show_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn input_path(text: &str) -> PathBuf {
    PathBuf::from(text.trim().trim_matches('"'))
}

fn suggest_archive(path: &Path, format: Format) -> PathBuf {
    let Some(name) = path.file_name() else {
        return path.join("archive").with_extension(format.extension());
    };
    let mut name = name.to_os_string();
    name.push(".");
    name.push(format.extension());
    path.with_file_name(name)
}

fn suggest_extract(path: &Path) -> PathBuf {
    let destination = if engine::is_volume(path) {
        Format::stem(&path.with_extension(""))
    } else {
        Format::stem(path)
    };
    if !destination.exists() {
        return destination;
    }
    if let Some(name) = destination.file_name() {
        let mut name = name.to_os_string();
        name.push(crate::tr_src!("archive", " - 解压"));
        return destination.with_file_name(name);
    }
    destination
}

fn row(label: &'static str, input: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .flex_wrap()
        .child(
            div()
                .w(px(52.))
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

fn label(text: &'static str) -> Div {
    div().text_color(theme::text_secondary()).child(text)
}

fn entry_icon(
    icons: &mut file_icons::MaterialIcons,
    name: &str,
    directory: bool,
    window: &Window,
    cx: &gpui::App,
) -> gpui::AnyElement {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let key = if directory {
        "folder"
    } else {
        file_icons::probe_name(file).icon
    };
    icons
        .image(&cx.svg_renderer(), key, 18., window.scale_factor())
        .map(|image| file_icons::icon_element(image, 18.))
        .unwrap_or_else(|| icon("document", 17., theme::icon_color()))
}

fn empty_state(glyph: &'static str, title: &'static str, hint: &'static str) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .child(
            div()
                .size(px(58.))
                .rounded(px(16.))
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::accent().opacity(0.09))
                .child(icon(glyph, 32., theme::accent())),
        )
        .child(
            div()
                .text_size(px(16.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(label(hint).mb(px(5.)))
}

fn notice(glyph: &'static str, text: String, error: bool) -> Div {
    let color = if error {
        theme::danger()
    } else {
        theme::accent()
    };
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(6.))
        .bg(color.opacity(0.08))
        .child(icon(glyph, 15., color))
        .child(div().flex_1().min_w(px(0.)).child(text))
}

fn table_bar() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(11.))
        .px(px(14.))
        .h(px(34.))
        .flex_shrink_0()
        .text_color(theme::text_secondary())
        .border_b_1()
        .border_color(theme::divider())
}

fn count_badge(text: String) -> Div {
    div()
        .rounded(px(4.))
        .px(px(7.))
        .py(px(2.))
        .text_size(px(11.))
        .bg(theme::accent().opacity(0.12))
        .text_color(theme::accent())
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text)
}

fn size_cell(text: String) -> Div {
    line(text)
        .w(px(90.))
        .flex_shrink_0()
        .text_right()
        .text_color(theme::text_secondary())
}

fn method_cell(text: String) -> Div {
    line(text)
        .w(px(120.))
        .pl(px(16.))
        .flex_shrink_0()
        .text_color(theme::text_secondary())
}

fn icon_button(
    id: impl Into<gpui::ElementId>,
    glyph: &'static str,
    hint: &'static str,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(26.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .tooltip(toolbar_tip(hint))
        .hover(|s| s.bg(theme::hover_background()))
        .child(icon(glyph, 14., theme::icon_color()))
}

fn segment(
    id: &'static str,
    glyph: &'static str,
    text: &'static str,
    active: bool,
    enabled: bool,
) -> Stateful<Div> {
    let color = if active {
        theme::accent()
    } else {
        theme::text_secondary()
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(11.))
        .rounded(px(5.))
        .text_color(color)
        .border_1()
        .border_color(if active {
            color.opacity(0.32)
        } else {
            gpui::rgba(0)
        })
        .when(active, |d| d.bg(color.opacity(0.12)))
        .when(enabled && !active, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(theme::row_hover_background()))
        })
        .when(!glyph.is_empty(), |d| d.child(icon(glyph, 15., color)))
        .child(text)
}

fn button(id: &'static str, label: &'static str, enabled: bool, primary: bool) -> Stateful<Div> {
    let glyph = match id {
        "archive-add" | "archive-source-files" => "file-add",
        "archive-add-folder" | "archive-source-folder" => "folder-add",
        "archive-add-source-path" => "add",
        "archive-delete" | "archive-clear-sources" => "delete",
        "archive-create" => "compress",
        "archive-open" if label == "重载" => "refresh",
        "archive-open" => "archive-zip",
        "archive-pick" | "archive-empty-open" | "archive-destination" => "folder-open",
        "archive-extract" | "archive-extract-one" => "extract",
        "archive-test" => "shield",
        "archive-preview" => "eye",
        "archive-replace" => "replace",
        "archive-rename" => "rename",
        "archive-confirm" => "check",
        "cred-save" => "lock",
        "cred-load" => "history",
        "cred-clear" => "delete",
        "preset-fast" | "preset-store" | "preset-dense" => "archive",
        "preset-save" | "preset-delete" => "",
        _ => "close",
    };
    let color = if !enabled {
        theme::text_hidden()
    } else if primary {
        theme::on_accent()
    } else if glyph == "delete" {
        theme::danger()
    } else {
        theme::text_primary()
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(9.))
        .rounded(px(5.))
        .flex_shrink_0()
        .bg(if enabled && primary {
            theme::accent()
        } else {
            gpui::rgba(0)
        })
        .text_color(color)
        .when(enabled, |button| {
            button.cursor_pointer().hover(move |style| {
                style.bg(if primary {
                    theme::accent_hover()
                } else {
                    theme::hover_background()
                })
            })
        })
        .when(!glyph.is_empty(), |d| d.child(icon(glyph, 15., color)))
        .child(label)
}
