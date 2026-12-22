use std::{
    path::Path,
    time::{Duration, Instant},
};

use bosun_core::settings::{UPDATE_AUTO, UPDATE_CHANNEL};
use bosun_update::managed::{Health, Policy, Status};
use bosun_update::{Channel, Outcome};
use gpui::{Context, Task};

use crate::RootView;
use futures::StreamExt;

#[derive(Default, Clone, Copy)]
pub(crate) struct Progress {
    pub received: u64,
    pub total: u64,
    pub speed: u64,
}

pub(crate) struct Updates {
    pub(crate) allowed: bool,
    pub(crate) checking: bool,
    pub(crate) result: Option<Result<Outcome, String>>,
    timer: Option<Task<()>>,
    pub(crate) reminder: bool,
    pub(crate) progress: Progress,
    transfer: Option<Task<()>>,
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
            reminder: false,
            progress: Progress::default(),
            transfer: None,
            managed: None,
            installing: false,
            downloading: false,
            managed_status: None,
            health: None,
            downloaded: None,
        }
    }

    pub(crate) fn available(&self) -> bool {
        self.allowed || self.managed.is_some()
    }

    pub(crate) fn ready(&self) -> bool {
        matches!(self.downloaded, Some(Ok(_)))
            || matches!(&self.managed_status, Some(Ok(Some(status))) if status.phase == bosun_update::managed::Phase::Prepared)
    }

    pub(crate) fn reset_channel(&mut self) {
        self.result = None;
        self.downloaded = None;
        self.reminder = false;
        if !self.downloading {
            self.progress = Progress::default();
        }
    }
}

impl RootView {
    fn update_changed(&self, cx: &mut Context<Self>) {
        self.refresh_settings_window(cx);
        cx.notify();
    }

    // Only forward a bounded number of samples per second across the UI boundary.
    fn begin_transfer(
        &mut self,
        total: u64,
        cx: &mut Context<Self>,
    ) -> impl FnMut(u64, u64) + Send + 'static {
        self.updates.downloading = true;
        self.updates.progress = Progress {
            total,
            ..Default::default()
        };
        let (sender, mut receiver) = futures::channel::mpsc::unbounded();
        self.updates.transfer = Some(cx.spawn(async move |root, cx| {
            while let Some(sample) = receiver.next().await {
                if root
                    .update(cx, |root, cx| {
                        root.updates.progress = sample;
                        root.update_changed(cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        self.update_changed(cx);
        let mut last = Instant::now();
        let mut base = last;
        let mut bytes = 0;
        let mut speed = 0;
        move |received, total| {
            let now = Instant::now();
            if received != 0
                && received != total
                && now.duration_since(last) < Duration::from_millis(120)
            {
                return;
            }
            let elapsed = now.duration_since(base).as_secs_f64();
            if elapsed >= 0.6 {
                speed = ((received - bytes) as f64 / elapsed) as u64;
                bytes = received;
                base = now;
            }
            last = now;
            let _ = sender.unbounded_send(Progress {
                received,
                total,
                speed,
            });
        }
    }

    pub fn initialize_managed_update(&mut self, policy: Policy, health: Option<Health>) {
        self.updates.managed_status = Some(policy.status());
        self.updates.managed = Some(policy);
        self.updates.health = health;
    }

    pub(crate) fn download_managed_update(&mut self, cx: &mut Context<Self>) {
        let Some(policy) = self.updates.managed.clone() else {
            return;
        };
        if self.updates.downloading || self.updates.installing || self.updates.checking {
            return;
        }
        let progress = self.begin_transfer(0, cx);
        let task = cx.background_executor().spawn(async move {
            policy.download(progress)?;
            policy.status()
        });
        cx.spawn(async move |root, cx| {
            let status = task.await;
            let _ = root.update(cx, |root, cx| {
                root.updates.downloading = false;
                root.updates.managed_status = Some(status);
                root.update_changed(cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn download_github_update(&mut self, cx: &mut Context<Self>) {
        if self.updates.downloading
            || self.updates.installing
            || self.updates.checking
            || !self.updates.allowed
        {
            return;
        }
        let Some(Ok(Outcome::Available(release))) = self.updates.result.as_ref() else {
            return;
        };
        let release = release.clone();
        let directory = Path::new(self.data_dir().as_ref())
            .join("updates")
            .join("downloads");
        let channel = self.update_channel();
        let progress = self.begin_transfer(release.setup_bytes, cx);
        self.updates.downloaded = None;
        let task = cx
            .background_executor()
            .spawn(async move { bosun_update::github::download(&release, &directory, progress) });
        cx.spawn(async move |root, cx| {
            let result = task.await;
            let _ = root.update(cx, |root, cx| {
                root.updates.downloading = false;
                if root.update_channel() == channel {
                    root.updates.downloaded = Some(result);
                } else {
                    root.updates.progress = Progress::default();
                    root.schedule_update_check(cx);
                }
                root.update_changed(cx);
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
        if !self.settings().bool_value(UPDATE_AUTO) {
            self.updates.reminder = false;
        }
        let delay = Duration::from_secs(25 + u64::from(std::process::id() % 30));
        self.set_update_timer(delay, cx);
    }

    fn set_update_timer(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.updates.timer = (self.updates.allowed && self.settings().bool_value(UPDATE_AUTO))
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
        if self.updates.downloading || self.updates.installing || self.updates.ready() {
            if automatic {
                self.set_update_timer(bosun_update::BACKOFF, cx);
            }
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
                    if !matches!(result, Ok(None)) {
                        root.updates.reminder = automatic
                            && root.settings().bool_value(UPDATE_AUTO)
                            && matches!(result, Ok(Some(Outcome::Available(_))));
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
                root.update_changed(cx);
            });
        })
        .detach();
        self.update_changed(cx);
    }
}
