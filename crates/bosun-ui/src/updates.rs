use std::{path::Path, time::Duration};

use bosun_core::settings::{UPDATE_AUTO, UPDATE_CHANNEL};
use bosun_update::managed::{Health, Policy, Status};
use bosun_update::{Channel, Outcome};
use gpui::{Context, Task};

use crate::{status_bar::ToastKind, RootView};

pub(crate) struct Updates {
    pub(crate) allowed: bool,
    pub(crate) checking: bool,
    pub(crate) result: Option<Result<Outcome, String>>,
    timer: Option<Task<()>>,
    announced: Option<String>,
    pub(crate) managed: Option<Policy>,
    pub(crate) installing: bool,
    pub(crate) downloading: bool,
    pub(crate) managed_status: Option<Result<Option<Status>, String>>,
    pub(crate) health: Option<Health>,
    pub(crate) downloaded: Option<Result<bosun_update::github::DownloadedUpdate, String>>,
}

impl Updates {
    pub(crate) fn new(allowed: bool) -> Self {
        Self {
            allowed,
            checking: false,
            result: None,
            timer: None,
            announced: None,
            managed: None,
            installing: false,
            downloading: false,
            managed_status: None,
            health: None,
            downloaded: None,
        }
    }

    pub(crate) fn available(&self) -> bool {
        self.allowed
    }
}

impl RootView {
    pub fn initialize_managed_update(&mut self, policy: Policy, health: Option<Health>) {
        self.updates.managed_status = Some(policy.status());
        self.updates.managed = Some(policy);
        self.updates.health = health;
    }

    pub(crate) fn download_managed_update(&mut self, cx: &mut Context<Self>) {
        let Some(policy) = self.updates.managed.clone() else {
            return;
        };
        if self.updates.downloading || self.updates.installing {
            return;
        }
        self.updates.downloading = true;
        let task = cx.background_executor().spawn(async move {
            policy.download()?;
            policy.status()
        });
        cx.spawn(async move |root, cx| {
            let status = task.await;
            let _ = root.update(cx, |root, cx| {
                root.updates.downloading = false;
                root.updates.managed_status = Some(status);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn download_github_update(&mut self, cx: &mut Context<Self>) {
        if self.updates.downloading || self.updates.installing {
            return;
        }
        let Some(Ok(Outcome::Available(release))) = self.updates.result.as_ref() else {
            return;
        };
        let release = release.clone();
        let directory = Path::new(self.data_dir().as_ref())
            .join("updates")
            .join("downloads");
        self.updates.downloading = true;
        self.updates.downloaded = None;
        let task = cx.background_executor().spawn(async move {
            bosun_update::github::download(&release, &directory)
        });
        cx.spawn(async move |root, cx| {
            let result = task.await;
            let _ = root.update(cx, |root, cx| {
                root.updates.downloading = false;
                root.updates.downloaded = Some(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }


    pub(crate) fn update_channel(&self) -> Channel {
        match self.settings().text_value(UPDATE_CHANNEL).as_str() {
            "preview" => Channel::Preview,
            _ => Channel::Stable,
        }
    }

    pub(crate) fn schedule_update_check(&mut self, cx: &mut Context<Self>) {
        let delay = Duration::from_secs(25 + u64::from(std::process::id() % 30));
        self.set_update_timer(delay, cx);
    }

    fn set_update_timer(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.updates.timer = (self.updates.available() && self.settings().bool_value(UPDATE_AUTO))
            .then(|| {
                cx.spawn(async move |root, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = root.update(cx, |root, cx| root.check_for_updates(true, cx));
                })
            });
    }

    pub(crate) fn check_for_updates(&mut self, automatic: bool, cx: &mut Context<Self>) {
        if !self.updates.available()
            || self.updates.checking
            || (automatic && !self.settings().bool_value(UPDATE_AUTO))
        {
            return;
        }
        self.updates.timer = None;
        self.updates.checking = true;
        let channel = self.update_channel();
        let managed = self.updates.managed.is_some();
        let cache = Path::new(self.data_dir().as_ref())
            .join("updates")
            .join("tuf");
        let request = cx.background_executor().spawn(async move {
            if managed {
                bosun_update::check(&cache, env!("CARGO_PKG_VERSION"), channel, automatic)
            } else {
                bosun_update::github::check(env!("CARGO_PKG_VERSION"), channel).map(Some)
            }
        });
        cx.spawn(async move |root, cx| {
            let result = request.await;
            let _ = root.update(cx, |root, cx| {
                root.updates.checking = false;
                if root.update_channel() == channel {
                    let delay = if matches!(result, Ok(Some(_))) {
                        bosun_update::DAILY
                    } else {
                        bosun_update::BACKOFF
                    };
                    if let Ok(Some(Outcome::Available(release))) = &result {
                        let version = release.version.to_string();
                        let already = root
                            .updates
                            .downloaded
                            .as_ref()
                            .and_then(|item| item.as_ref().ok())
                            .is_some_and(|item| item.version == release.version);
                        if !already {
                            root.updates.downloaded = None;
                        }
                        if automatic && root.updates.announced.as_ref() != Some(&version) {
                            root.show_toast(
                                format!("Bosun {version} 已发布 · 在「关于 Bosun」查看"),
                                ToastKind::Success,
                                cx,
                            );
                        }
                        root.updates.announced = Some(version);
                    } else {
                        root.updates.downloaded = None;
                    }
                    match result {
                        Ok(Some(outcome)) => root.updates.result = Some(Ok(outcome)),
                        Err(error) => root.updates.result = Some(Err(error)),
                        Ok(None) => {}
                    }
                    root.set_update_timer(delay, cx);
                } else {
                    root.schedule_update_check(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
