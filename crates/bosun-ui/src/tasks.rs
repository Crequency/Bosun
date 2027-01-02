use bosun_archive::Job;
use futures::channel::oneshot;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Instant;

#[derive(Default)]
struct Rate {
    sample: Option<(Instant, u64)>,
    speed: f64,
}

impl Rate {
    fn update(&mut self, now: Instant, bytes: u64) -> f64 {
        if let Some((last, previous)) = self.sample {
            let seconds = now.duration_since(last).as_secs_f64();
            if bytes < previous || seconds > 5. {
                self.speed = 0.;
            } else if seconds < 0.25 {
                return self.speed;
            } else {
                let instant = (bytes - previous) as f64 / seconds;
                let weight = if self.speed == 0. {
                    1.
                } else {
                    1. - (-seconds / 2.).exp()
                };
                self.speed += weight * (instant - self.speed);
            }
        }
        self.sample = Some((now, bytes));
        self.speed
    }
}

pub fn file_rate(id: u64, bytes: u64, paused: bool) -> u64 {
    thread_local! {
        static CURRENT: std::cell::RefCell<(u64, Rate)> = Default::default();
    }
    CURRENT.with_borrow_mut(|(last, rate)| {
        if *last != id || paused {
            *last = id;
            *rate = Rate::default();
        }
        rate.update(Instant::now(), bytes) as u64
    })
}

#[test]
fn speed_rejects_stale_samples_and_smooths_bursts() {
    use std::time::Duration;
    let mut rate = Rate::default();
    let start = Instant::now();
    rate.update(start, 0);
    assert_eq!(rate.update(start + Duration::from_secs(1), 1000), 1000.);
    let speed = rate.update(start + Duration::from_secs(2), 1000);
    assert!(speed > 0. && speed < 1000.);
    assert_eq!(rate.update(start + Duration::from_secs(20), 2000), 0.);
}

struct Record {
    rate: Rate,
    retry: Option<QuickRetry>,
    id: usize,
    title: String,
    folder: String,
    job: Arc<Job>,
    waiting: Option<oneshot::Sender<()>>,
    started: Instant,
    result: Option<Result<String, String>>,
}

pub type QuickRetry = (crate::archive::Quick, Vec<String>);

pub fn take_retry(id: usize) -> Option<QuickRetry> {
    center()
        .rows
        .iter_mut()
        .find(|r| r.id == id && matches!(r.result, Some(Err(_))))?
        .retry
        .take()
}

struct Center {
    batch_size: usize,
    next: usize,
    limit: usize,
    rows: Vec<Record>,
}

static CENTER: LazyLock<Mutex<Center>> = LazyLock::new(|| {
    Mutex::new(Center {
        batch_size: 0,
        next: 1,
        limit: 2,
        rows: vec![],
    })
});

fn center() -> MutexGuard<'static, Center> {
    CENTER.lock().unwrap_or_else(|e| e.into_inner())
}

impl Center {
    fn dispatch(&mut self) {
        let running = self
            .rows
            .iter()
            .filter(|r| r.waiting.is_none() && r.result.is_none())
            .count();
        for row in self
            .rows
            .iter_mut()
            .filter(|r| r.waiting.is_some())
            .take(self.limit.saturating_sub(running))
        {
            row.started = Instant::now();
            let _ = row.waiting.take().unwrap().send(());
        }
        while self.rows.iter().filter(|r| r.result.is_some()).count() > 50 {
            let i = self.rows.iter().position(|r| r.result.is_some()).unwrap();
            self.rows.remove(i);
        }
    }
}

pub fn busy() -> bool {
    center().rows.iter().any(|r| r.result.is_none())
}

pub fn aggregate() -> (usize, u64, bool) {
    let (mut count, mut fraction, mut paused) = bosun_win::file_ops::workload();
    let mut c = center();
    for row in c.rows.iter().filter(|r| r.result.is_none()) {
        if count == 0 {
            paused = true;
        }
        count += 1;
        if row.waiting.is_none() {
            paused &= row.job.paused();
            let total = row.job.expected().0;
            if total > 0 {
                fraction += (row.job.bytes() as f64 / total as f64).min(0.99);
            }
        }
    }
    // Mix different units (bytes, items, unknown work) by giving each job
    // equal weight until both queues have drained.
    c.batch_size = if count == 0 {
        0
    } else {
        c.batch_size.max(count)
    };
    let completed = c.batch_size - count;
    (
        count,
        ((fraction + completed as f64) * 100. / c.batch_size.max(1) as f64) as u64,
        paused,
    )
}

#[cfg(test)]
#[test]
fn queued_archive_priority_and_cancel_release_slots() {
    let ticket = || {
        Ticket::new(
            "测试",
            std::path::Path::new("archive.zip"),
            Arc::new(Job::default()),
        )
    };
    let a = ticket();
    let b = ticket();
    let c = ticket();
    let d = ticket();
    assert_eq!(counts().0, 4);
    control(d.0, "置顶");
    drop(a);
    assert!(
        center()
            .rows
            .iter()
            .find(|r| r.id == d.0)
            .unwrap()
            .waiting
            .is_none()
    );
    control(c.0, "取消");
    assert!(futures::executor::block_on(c.run(|| Ok(()))).is_err());
    control(d.0, "暂停");
    assert!(
        center()
            .rows
            .iter()
            .find(|r| r.id == d.0)
            .unwrap()
            .job
            .paused()
    );
    control(d.0, "继续");
    drop((b, d));
    assert!(!busy());
    clear();
}

pub fn counts() -> (usize, usize, usize, usize) {
    let mut totals = (0, 0, 0, 0);
    for r in &center().rows {
        match &r.result {
            None => totals.0 += 1,
            Some(Ok(_)) => totals.1 += 1,
            Some(Err(_)) if r.job.cancelled() => totals.3 += 1,
            Some(Err(_)) => totals.2 += 1,
        }
    }
    totals
}

pub struct Ticket(usize, Option<oneshot::Receiver<()>>);
impl Ticket {
    pub fn retryable(self, action: crate::archive::Quick, paths: &[std::path::PathBuf]) -> Self {
        if let Some(r) = center().rows.iter_mut().find(|r| r.id == self.0) {
            r.retry = Some((
                action,
                paths.iter().map(|p| p.display().to_string()).collect(),
            ));
        }
        self
    }
    pub fn new(title: &str, path: &std::path::Path, job: Arc<Job>) -> Self {
        let mut c = center();
        let id = c.next;
        c.next += 1;
        let (tx, rx) = oneshot::channel();
        c.rows.push(Record {
            rate: Rate::default(),
            retry: None,
            id,
            title: format!("{title} · {}", path.display()),
            folder: path
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            job,
            waiting: Some(tx),
            started: Instant::now(),
            result: None,
        });
        c.dispatch();
        Self(id, Some(rx))
    }

    pub async fn run<T>(mut self, work: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
        self.1
            .take()
            .unwrap()
            .await
            .map_err(|_| anyhow::anyhow!(crate::tr_src!("tasks", "排队时取消")))?;
        let result = work();
        let mut c = center();
        if let Some(r) = c.rows.iter_mut().find(|r| r.id == self.0) {
            r.result = Some(
                result
                    .as_ref()
                    .map(|_| crate::tr_src_args!("tasks", "完成 · {:.1} 秒", "完成 · {secs} 秒", &[("secs", &(format!("{:.1}", r.started.elapsed().as_secs_f32())))]))
                    .map_err(|e| format!("{e:#}")),
            );
        }
        c.dispatch();
        result
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut c = center();
        if let Some(r) = c
            .rows
            .iter_mut()
            .find(|r| r.id == self.0 && r.result.is_none())
        {
            r.waiting.take();
            r.result = Some(Err(crate::tr_src!("tasks", "已取消").into()));
            c.dispatch();
        }
    }
}

pub fn clear() {
    center().rows.retain(|r| r.result.is_none());
}
pub fn limit() -> usize {
    center().limit
}
pub fn cycle_limit() {
    let mut c = center();
    c.limit = c.limit % 4 + 1;
    c.dispatch();
}
pub fn control(id: usize, action: &str) {
    let mut c = center();
    let Some(i) = c.rows.iter().position(|r| r.id == id && r.result.is_none()) else {
        return;
    };
    let row = &mut c.rows[i];
    match action {
        "取消" => {
            row.job.cancel();
            if row.waiting.take().is_some() {
                row.result = Some(Err(crate::tr_src!("tasks", "排队时取消").into()));
            }
        }
        "置顶" => {
            let row = c.rows.remove(i);
            c.rows.insert(0, row);
        }
        _ => {
            row.rate = Rate::default();
            row.job.pause(!row.job.paused());
        }
    }
    c.dispatch();
}
pub fn rows() -> Vec<(usize, String, String, Option<&'static str>, bool, bool)> {
    use bosun_core::entry::format_size;
    let mut c = center();
    let mut rows: Vec<_> = c.rows.iter_mut().rev().collect();
    rows.sort_by_key(|r| (r.result.is_some(), r.waiting.is_some()));
    let start = rows.partition_point(|r| r.result.is_none() && r.waiting.is_none());
    let end = rows.partition_point(|r| r.result.is_none());
    rows[start..end].reverse();
    rows.into_iter()
        .map(|r| {
            let (status, action, error) = match &r.result {
                Some(Ok(s)) => (s.clone(), None, false),
                Some(Err(s)) => (s.clone(), None, !r.job.cancelled()),
                None if r.waiting.is_some() => (crate::tr_src!("tasks", "等待中").into(), Some("置顶"), false),
                None if r.job.paused() => (crate::tr_src!("tasks", "已暂停").into(), Some("继续"), false),
                None => {
                    let bytes = r.job.bytes();
                    let speed = r.rate.update(Instant::now(), bytes);
                    let (total, count) = r.job.expected();
                    let estimate = if total > 0 && speed >= 1. && bytes < total {
                        crate::tr_src_args!("tasks", " · {count} 项 · 约 {} 秒", " · {count} 项 · 约 {secs} 秒", &[("count", &(count)), ("secs", &(((total - bytes) as f64 / speed).ceil() as u64))])
                    } else {
                        String::new()
                    };
                    (
                        crate::tr_src_args!("tasks", "处理中 · {} · {}/s{estimate}", "处理中 · {bytes} · {speed}/s{estimate}", &[("bytes", &(format_size(bytes))), ("speed", &(format_size(speed as u64))), ("estimate", &(estimate))]),
                        Some("暂停"),
                        false,
                    )
                }
            };
            (
                r.id,
                format!("{status} · {}", r.title),
                r.folder.clone(),
                action,
                error,
                error && r.retry.is_some(),
            )
        })
        .collect()
}
