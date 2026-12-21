use super::*;
use crate::status_bar::ToastKind;
use anyhow::{ensure, Context as _, Result};
use engine::Destination;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quick {
    Configure,
    Zip,
    Seven,
    SeparateZip,
    SeparateSeven,
    Here,
    Smart,
    Separate,
    Choose,
    Recycle,
    Test,
    Hash,
}

impl RootView {
    pub(crate) fn quick_archive(
        &mut self,
        action: Quick,
        paths: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Quick::Configure => {
                if let Some(focus) = self.archive_tab(paths, true, cx) {
                    window.focus(&focus, cx);
                }
                return;
            }
            Quick::Hash => {
                self.sync_file_hash(cx);
                self.open_hash_panel(window, cx);
                return;
            }
            _ => {}
        }
        let dialog = (action == Quick::Choose).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: None,
            })
        });
        let paths: Vec<_> = paths
            .iter()
            .map(|p| PathBuf::from(bosun_core::normalize_path(p)))
            .collect();
        cx.spawn(async move |root, cx| {
            let folder = match dialog {
                Some(dialog) => match dialog.await {
                    Ok(Ok(Some(mut paths))) if !paths.is_empty() => paths.pop(),
                    _ => return,
                },
                None => None,
            };
            let result = cx
                .background_spawn(async move { run(action, &paths, folder.as_deref()) })
                .await;
            let _ = root.update(cx, |root, cx| {
                if action != Quick::Test && root.active_panel().location().starts_with("fs:") {
                    root.active_panel_mut().refresh_from_shell(cx);
                }
                match result {
                    Ok(message) => root.show_toast(message, ToastKind::Success, cx),
                    Err(error) => root.show_toast(format!("{error:#}"), ToastKind::Error, cx),
                }
            });
        })
        .detach();
    }
}

fn run(action: Quick, paths: &[PathBuf], folder: Option<&Path>) -> Result<String> {
    let job = Job::default();
    let first = paths.first().context("请先选择文件")?;
    if matches!(
        action,
        Quick::Zip | Quick::Seven | Quick::SeparateZip | Quick::SeparateSeven
    ) {
        let format = if matches!(action, Quick::Zip | Quick::SeparateZip) {
            Format::Zip
        } else {
            Format::SevenZip
        };
        let separate = matches!(action, Quick::SeparateZip | Quick::SeparateSeven);
        let mut outputs = Vec::new();
        for group in paths.chunks(if separate { 1 } else { paths.len() }) {
            let target = if group.len() == 1 {
                suggest_archive(&group[0], format)
            } else {
                let parent = first.parent().context("缺少输出目录")?;
                let mut name = parent
                    .file_name()
                    .unwrap_or_else(|| "Archive".as_ref())
                    .to_owned();
                name.push(format!(".{}", format.extension()));
                parent.join(name)
            };
            let dest = engine::available_path(&target, false)?;
            engine::create(group, &dest, format.default_method(), &job)?;
            outputs.push(dest);
        }
        return Ok(if outputs.len() == 1 {
            format!("已创建 {}", outputs[0].display())
        } else {
            format!("已创建 {} 个压缩包", outputs.len())
        });
    }
    let mut count = 0;
    let mut volumes = std::collections::HashSet::new();
    for path in paths {
        if engine::is_volume(path) && !volumes.insert(path.with_extension("")) {
            continue;
        }
        let list = engine::list(path, &job)?;
        if action == Quick::Test {
            count += engine::test(&list, "", &job)?;
            continue;
        }
        let mode = match action {
            Quick::Here | Quick::Choose => Destination::Here,
            Quick::Separate => Destination::Separate,
            Quick::Smart | Quick::Recycle => Destination::Smart,
            _ => anyhow::bail!("无效的解压操作"),
        };
        let dest = folder.or_else(|| path.parent()).context("缺少解压目录")?;
        count += engine::extract_to_folder(&list, dest, mode, "", &job)?;
        if action == Quick::Recycle {
            ensure!(
                list.can_recycle_source(),
                "解压成功，分卷或已变化的原包已保留"
            );
            use bosun_win::file_ops::{submit, Op};
            submit(Op::delete(vec![path.to_string_lossy().into_owned()], false))
                .map_err(anyhow::Error::msg)?;
        }
    }
    Ok(if action == Quick::Test {
        format!("测试通过，共 {count} 项")
    } else {
        format!("已解压 {count} 项")
    })
}
