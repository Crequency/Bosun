//! 主窗口根视图：标题栏 + 内容占位 + 状态栏。
//!
//! 视图本身是无状态的（M0），但保留 `mica` 字段：窗口背景是系统材质时，标题栏与面板必须
//! 换成透明/半透明底色，这个值只有 `bosun-app` 在 DWM 调用之后才知道。

use gpui::{div, InteractiveElement, IntoElement, ParentElement, Render, SharedString, Styled};

use crate::{file_panel, status_bar, theme, titlebar};

pub struct RootView {
    /// 窗口标题（M0 固定 "Bosun"）。
    title: SharedString,
    /// `--path` 生效后的数据目录，状态栏与探针 state 共用同一份。
    data_dir: SharedString,
    /// Mica 是否真的被 DWM 接受（不是"设置里开着"）。
    mica: bool,
}

impl RootView {
    pub fn new(title: SharedString, data_dir: SharedString) -> Self {
        Self {
            title,
            data_dir,
            mica: false,
        }
    }

    /// 由 app 在窗口首个 frame 后设置；必须触发重绘，否则标题栏底色一直是不透明黑。
    pub fn set_mica(&mut self, enabled: bool, cx: &mut gpui::Context<Self>) {
        if self.mica != enabled {
            self.mica = enabled;
            cx.notify();
        }
    }

    pub fn mica(&self) -> bool {
        self.mica
    }

    pub fn data_dir(&self) -> SharedString {
        self.data_dir.clone()
    }
}

impl Render for RootView {
    fn render(&mut self, _window: &mut gpui::Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let mica = self.mica;
        div()
            .id("bosun-root")
            .size_full()
            .flex()
            .flex_col()
            // 根不设底色：Mica 下必须让系统材质从透明像素透出来。
            .bg(theme::titlebar_background(mica))
            .child(titlebar::render(mica, self.title.clone()))
            .child(file_panel::render(mica))
            .child(status_bar::render(mica, self.data_dir.clone()))
            .into_any_element()
    }
}