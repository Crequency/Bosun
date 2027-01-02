use std::{ops::Range, sync::Arc};

use bosun_compare::folder_sync::{self, Action, Failure, Plan, Receipt};
use gpui::{Context, IntoElement, div, prelude::*, px, uniform_list};

use super::Page;
use crate::{file_panel::toolbar_tip, theme};

#[derive(Default)]
pub(super) struct State {
    pub(super) reverse: bool,
    pub(super) delete_extras: bool,
    pub(super) plan: Option<Arc<Plan>>,
    confirm: bool,
    receipts: Vec<Receipt>,
    reported_batch: Option<usize>,
    undo_failures: Option<Vec<Failure>>,
    message: Option<String>,
}

impl State {
    pub(super) fn invalidate(&mut self) {
        self.plan = None;
        self.confirm = false;
    }
}

impl Page {
    fn execute_sync(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self
            .sync
            .plan
            .clone()
            .filter(|plan| plan.change_count() > 0 && !self.running)
        else {
            return;
        };
        if !self.sync.confirm {
            self.sync.confirm = true;
            cx.notify();
            return;
        }
        self.sync.invalidate();
        self.running = true;
        self.sync.message = None;
        self.sync.undo_failures = None;
        let pending = cx.background_spawn(async move { folder_sync::execute(&plan) });
        cx.spawn(async move |page, cx| {
            let result = pending.await;
            let _ = page.update(cx, |page, cx| {
                page.running = false;
                match result {
                    Ok(receipt) => {
                        page.sync.message = Some(crate::tr_src_args!("compare", "已完成 {} 项，失败 {} 项", "已完成 {arg0} 项，失败 {arg1} 项", &[("arg0", &(receipt.completed)), ("arg1", &(receipt.failures.len()))]));
                        page.sync.reported_batch = Some(page.sync.receipts.len());
                        page.sync.receipts.push(receipt);
                    }
                    Err(error) => page.sync.message = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn undo_sync(&mut self, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let Some(index) = self
            .sync
            .receipts
            .iter()
            .rposition(|receipt| receipt.undo_remaining() > 0)
        else {
            return;
        };
        let mut receipt = self.sync.receipts.remove(index);
        let count = receipt.undo_remaining();
        self.sync.invalidate();
        self.result = None;
        self.running = true;
        let pending = cx.background_spawn(async move {
            let result = folder_sync::undo(&mut receipt);
            (receipt, result)
        });
        cx.spawn(async move |page, cx| {
            let (receipt, result) = pending.await;
            let _ = page.update(cx, |page, cx| {
                page.running = false;
                let remaining = receipt.undo_remaining();
                page.sync.receipts.insert(index, receipt);
                page.sync.reported_batch = Some(index);
                page.sync.undo_failures = None;
                match result {
                    Ok(failures) => {
                        page.sync.message = Some(crate::tr_src_args!("compare", "已撤销 {} 项，未恢复 {} 项", "已撤销 {arg0} 项，未恢复 {arg1} 项", &[("arg0", &(count - remaining)), ("arg1", &(remaining))]));
                        page.sync.undo_failures = Some(failures);
                    }
                    Err(error) => page.sync.message = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn sync_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(
                control(
                    "sync-direction",
                    if self.sync.reverse {
                        crate::tr_src!("compare", "方向：右 → 左")
                    } else {
                        crate::tr_src!("compare", "方向：左 → 右")
                    },
                    !self.running,
                )
                .on_click(cx.listener(|page, _, _, cx| {
                    if !page.running {
                        page.sync.reverse = !page.sync.reverse;
                        page.sync.invalidate();
                        page.result = None;
                        cx.notify();
                    }
                })),
            )
            .child(
                control(
                    "sync-delete-extras",
                    if self.sync.delete_extras {
                        crate::tr_src!("compare", "☑ 删除目标端多余文件")
                    } else {
                        crate::tr_src!("compare", "☐ 删除目标端多余文件")
                    },
                    !self.running,
                )
                .on_click(cx.listener(|page, _, _, cx| {
                    if !page.running {
                        page.sync.delete_extras = !page.sync.delete_extras;
                        page.sync.invalidate();
                        page.result = None;
                        cx.notify();
                    }
                })),
            )
            .child(
                control(
                    "sync-undo",
                    crate::tr_src!("compare", "撤销最近一批"),
                    !self.running
                        && self
                            .sync
                            .receipts
                            .iter()
                            .any(|receipt| receipt.undo_remaining() > 0),
                )
                .on_click(cx.listener(|page, _, _, cx| page.undo_sync(cx))),
            )
    }

    pub(super) fn sync_result(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let plan = self.sync.plan.as_ref();
        let latest = self
            .sync
            .reported_batch
            .and_then(|index| self.sync.receipts.get(index));
        let failures = self
            .sync
            .undo_failures
            .as_deref()
            .or_else(|| latest.map(|receipt| receipt.failures.as_slice()))
            .unwrap_or_default();
        let count = plan.map_or(failures.len(), |plan| plan.steps().len());
        let mut panel = div().flex_1().min_h(px(0.)).flex().flex_col();
        if self.running {
            return panel.p(px(14.)).child(crate::tr_src!("compare", "正在生成计划、执行或回退…"));
        }
        if let Some(plan) = plan {
            let text = crate::tr_src_args!("compare", "{} 项将变更 · {} 项跳过", "{arg0} 项将变更 · {arg1} 项跳过", &[("arg0", &(plan.change_count())), ("arg1", &(count - plan.change_count()))]);
            let target = folder_sync::display_path(plan.target());
            panel = panel
                .child(
                    div()
                        .px(px(14.))
                        .py(px(8.))
                        .text_size(px(12.5))
                        .child(crate::tr_src_args!("compare", "源：{} → 目标：{target}", "源：{arg0} → 目标：{target}", &[("arg0", &(folder_sync::display_path(plan.source()))), ("target", &(target))])),
                )
                .child(
                    div()
                        .px(px(14.))
                        .pb(px(8.))
                        .flex()
                        .gap(px(8.))
                        .items_center()
                        .child(div().flex_1().text_size(px(12.)).child(text))
                        .children(self.sync.confirm.then(|| {
                            control("sync-cancel", crate::tr_src!("compare", "取消"), true).on_click(cx.listener(
                                |page, _, _, cx| {
                                    page.sync.confirm = false;
                                    cx.notify();
                                },
                            ))
                        }))
                        .child(
                            control(
                                "sync-apply",
                                if self.sync.confirm {
                                    if plan
                                        .steps()
                                        .iter()
                                        .any(|step| step.action == Action::Delete)
                                    {
                                        crate::tr_src!("compare", "确认执行（含移入备份）")
                                    } else {
                                        crate::tr_src!("compare", "确认执行")
                                    }
                                } else {
                                    crate::tr_src!("compare", "执行计划…")
                                },
                                plan.change_count() > 0,
                            )
                            .on_click(cx.listener(|page, _, _, cx| page.execute_sync(cx))),
                        ),
                );
        } else {
            panel = panel
                .px(px(14.))
                .pt(px(9.))
                .gap(px(6.))
                .child(
                    self.sync
                        .message
                        .as_deref()
                        .unwrap_or(crate::tr_src!("compare", "选择方向后生成计划；预览不会修改任何文件。"))
                        .to_owned(),
                )
                .children(latest.map(|receipt| {
                    div()
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child(crate::tr_src_args!("compare", "备份与记录：{}", "备份与记录：{arg0}", &[("arg0", &(folder_sync::display_path(receipt.backup())))]))
                }))
                .children((!failures.is_empty()).then(|| {
                    div()
                        .text_size(px(11.))
                        .text_color(theme::text_secondary())
                        .child(crate::tr_src!("compare", "处理失败原因后可重新生成计划，继续执行剩余变更。"))
                }));
        }
        panel.child(
            uniform_list(
                "sync-plan-rows",
                count,
                cx.processor(|page, range: Range<usize>, _, _| {
                    range
                        .filter_map(|index| {
                            let (label, path, details) = if let Some(plan) = &page.sync.plan {
                                let step = plan.steps().get(index)?;
                                let details = match step.action {
                                    Action::Skip(reason) => reason,
                                    _ => "",
                                };
                                (step.action.label(), &step.path, details)
                            } else {
                                let failures =
                                    page.sync.undo_failures.as_deref().or_else(|| {
                                        page.sync
                                            .reported_batch
                                            .and_then(|index| page.sync.receipts.get(index))
                                            .map(|receipt| receipt.failures.as_slice())
                                    })?;
                                let failure = failures.get(index)?;
                                (crate::tr_src!("compare", "失败"), &failure.path, failure.reason.as_str())
                            };
                            let text = format!("{}  {details}", folder_sync::display_path(path));
                            Some(
                                div()
                                    .id(("sync-row", index))
                                    .h(px(26.))
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .px(px(8.))
                                    .gap(px(8.))
                                    .text_size(px(12.))
                                    .border_b_1()
                                    .border_color(theme::divider())
                                    .tooltip(toolbar_tip(text.clone()))
                                    .child(
                                        div()
                                            .w(px(76.))
                                            .flex_shrink_0()
                                            .text_color(if label == "失败" {
                                                theme::danger()
                                            } else {
                                                theme::text_secondary()
                                            })
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(text),
                                    ),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .min_h(px(0.))
            .w_full(),
        )
    }
}

fn control(id: &'static str, label: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(9.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .text_size(px(12.))
        .bg(theme::settings_card())
        .text_color(if enabled {
            theme::text_primary()
        } else {
            theme::text_hidden()
        })
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(theme::hover_background()))
        })
        .child(label)
}
