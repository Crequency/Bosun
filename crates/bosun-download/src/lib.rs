//! In-process download queue and a deterministic simulated transfer engine.

pub mod http;
pub mod store;

use std::collections::HashSet;
use std::time::{Duration, Instant};

use url::Url;

pub const MAX_ACTIVE: usize = 3;
const TRANSFER_TIME: Duration = Duration::from_secs(12);
const URL_LIMIT: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Source(Url);

impl Source {
    /// Query parameters can carry signed URLs or session tokens.
    pub fn recoverable_url(&self) -> Option<&str> {
        self.0.query().is_none().then_some(self.0.as_str())
    }

    pub fn host(&self) -> &str {
        self.0.host_str().unwrap_or_default()
    }

    pub fn name(&self) -> String {
        let name = self
            .0
            .path_segments()
            .and_then(|mut segments| segments.rfind(|s| !s.is_empty()))
            .or_else(|| self.0.host_str())
            .unwrap_or("下载");
        percent_encoding::percent_decode_str(name)
            .decode_utf8_lossy()
            .into_owned()
    }
}

#[derive(Clone, Debug)]
pub struct Draft {
    pub line: String,
    pub result: Result<Source, &'static str>,
}

pub fn parse_batch(text: &str) -> Vec<Draft> {
    let mut seen = HashSet::new();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            let result = if line.len() > URL_LIMIT {
                Err("链接超过 8 KiB")
            } else if !line.split_once("://").is_some_and(|(scheme, _)| {
                scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
            }) {
                Err("请输入 HTTP(S) 链接")
            } else if line
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
            {
                Err("链接包含无效字符")
            } else {
                Url::parse(line)
                    .map_err(|_| "链接格式无效")
                    .and_then(|mut url| {
                        if url.host().is_none()
                            || !url.username().is_empty()
                            || url.password().is_some()
                        {
                            return Err("链接缺少主机或包含用户名密码");
                        }
                        url.set_fragment(None);
                        Ok(Source(url))
                    })
            };
            if result
                .as_ref()
                .is_ok_and(|source| !seen.insert(source.0.clone()))
            {
                return None;
            }
            Some(Draft {
                line: line.to_owned(),
                result,
            })
        })
        .collect()
}

pub fn clipboard_link(text: &str) -> Option<Source> {
    let text = text.trim_matches([' ', '\t']);
    if text.len() > 8192 || text.contains(['\r', '\n']) {
        return None;
    }
    parse_batch(text).pop()?.result.ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Queued,
    Running,
    Paused,
    Completed,
    Failed,
    NeedsLink,
}

pub struct Download {
    pub id: u64,
    pub source: Option<Source>,
    pub name: String,
    pub state: State,
    pub progress: f32,
    spent: Duration,
    started: Option<Instant>,
}

#[derive(Default)]
pub struct Queue {
    tasks: Vec<Download>,
    next_id: u64,
    paused: bool,
    real: bool,
}

impl Queue {
    pub fn restore(
        &mut self,
        id: u64,
        name: String,
        source: Option<Source>,
        state: State,
        progress: f32,
    ) {
        self.next_id = self.next_id.max(id);
        self.tasks.push(Download {
            id,
            name,
            source,
            state,
            progress,
            spent: Duration::ZERO,
            started: None,
        });
    }

    pub fn http() -> Self {
        Self {
            real: true,
            ..Self::default()
        }
    }

    pub fn update_task(&mut self, id: u64, update: impl FnOnce(&mut Download)) {
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            update(task);
        }
    }

    pub fn tasks(&self) -> &[Download] {
        &self.tasks
    }
    pub fn is_paused(&self) -> bool {
        self.paused
    }
    pub fn has_running(&self) -> bool {
        self.tasks.iter().any(|task| task.state == State::Running)
    }

    pub fn enqueue(&mut self, sources: impl IntoIterator<Item = Source>, now: Instant) {
        self.tick(now);
        for source in sources {
            self.next_id += 1;
            let name = source.name();
            self.tasks.push(Download {
                id: self.next_id,
                source: Some(source),
                name,
                state: State::Queued,
                progress: 0.,
                spent: Duration::ZERO,
                started: None,
            });
        }
        self.schedule(now);
    }

    pub fn set_task_paused(&mut self, id: u64, paused: bool, now: Instant) {
        self.refresh(now);
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == id) {
            match (paused, task.state) {
                (true, State::Running | State::Queued) => {
                    task.freeze(now);
                    task.state = State::Paused;
                }
                (false, State::Paused | State::Failed) => task.state = State::Queued,
                _ => {}
            }
        }
        self.schedule(now);
    }

    pub fn set_paused(&mut self, paused: bool, now: Instant) {
        self.refresh(now);
        self.paused = paused;
        if paused {
            for task in self
                .tasks
                .iter_mut()
                .filter(|task| task.state == State::Running)
            {
                task.freeze(now);
                task.state = State::Queued;
            }
        }
        self.schedule(now);
    }

    pub fn tick(&mut self, now: Instant) {
        self.refresh(now);
        self.schedule(now);
    }

    fn refresh(&mut self, now: Instant) {
        if self.real {
            return;
        }
        for task in self
            .tasks
            .iter_mut()
            .filter(|task| task.state == State::Running)
        {
            let elapsed = task.elapsed(now);
            task.progress = (elapsed.as_secs_f32() / TRANSFER_TIME.as_secs_f32()).min(1.);
            if elapsed >= TRANSFER_TIME {
                task.state = State::Completed;
                task.started = None;
                task.spent = TRANSFER_TIME;
            }
        }
    }

    fn schedule(&mut self, now: Instant) {
        if self.paused {
            return;
        }
        let running = self
            .tasks
            .iter()
            .filter(|task| task.state == State::Running)
            .count();
        for task in self
            .tasks
            .iter_mut()
            .filter(|task| task.state == State::Queued)
            .take(MAX_ACTIVE.saturating_sub(running))
        {
            task.state = State::Running;
            task.started = Some(now);
        }
    }
}

impl Download {
    fn elapsed(&self, now: Instant) -> Duration {
        self.spent
            + self
                .started
                .map_or(Duration::ZERO, |start| now.saturating_duration_since(start))
    }

    fn freeze(&mut self, now: Instant) {
        self.spent = self.elapsed(now);
        self.started = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_holds_progress_and_releases_the_next_slot() {
        let start = Instant::now();
        let second = |seconds| start + Duration::from_secs(seconds);
        let mut queue = Queue::default();
        queue.enqueue(
            parse_batch(
                "https://test/a\nhttps://test/b\nhttps://test/c\nhttps://test/d\nhttps://test/e",
            )
            .into_iter()
            .filter_map(|draft| draft.result.ok()),
            start,
        );
        assert_eq!(queue.tasks()[3].state, State::Queued);
        queue.set_task_paused(1, true, second(3));
        assert_eq!(
            (queue.tasks()[0].state, queue.tasks()[0].progress),
            (State::Paused, 0.25)
        );
        assert_eq!(queue.tasks()[3].state, State::Running);
        queue.set_paused(true, second(4));
        queue.tick(second(45));
        assert_eq!(queue.tasks()[3].progress, 1. / 12.);
        assert!(!queue.has_running());
        queue.set_task_paused(1, false, second(45));
        queue.set_paused(false, second(46));
        queue.tick(second(55));
        assert_eq!(queue.tasks()[0].state, State::Completed);
        assert_eq!(queue.tasks()[3].state, State::Running);
    }

    #[test]
    fn validates_in_line_order_and_keeps_distinct_queries() {
        let batch = parse_batch(" https://t/a#one \r\nhttps://t/a#two\nftp://t/x\nhttps://t/a?n=1\nhttps://t/a?n=2\nhttps://user:secret@t/a");
        assert_eq!(
            batch
                .iter()
                .map(|row| row.result.is_ok())
                .collect::<Vec<_>>(),
            [true, false, true, true, false]
        );
    }
    #[test]
    fn clipboard_requires_one_http_link() {
        assert_eq!(
            clipboard_link(" https://example.test/a?token=one ")
                .unwrap()
                .host(),
            "example.test"
        );
        for text in [
            "https://a.test\n",
            "https://a.test\nhttps://b.test",
            "See https://a.test",
            "file:///tmp/a",
            "https://user@a.test",
        ] {
            assert!(clipboard_link(text).is_none());
        }
    }
}
