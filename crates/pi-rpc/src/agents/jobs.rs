//! The commands and watches a session's agent leaves running in the
//! background, as Desktop RPC lists them.

use serde_json::{Value, json};

use super::now_ms;

/// The most that ended are kept.
const ENDED: usize = 20;

struct Job {
    id: String,
    label: String,
    /// `running`, `exited`, `failed` or `stopped`.
    status: &'static str,
    started: u64,
    ended: Option<u64>,
    /// 0 for one claude calls `completed`; it says no other. agy says it.
    code: Option<i32>,
}

#[derive(Default)]
pub(super) struct Jobs {
    list: Vec<Job>,
}

impl Jobs {
    /// The ones at work are `tasks` now, as claude lists them; its subagents
    /// are told apart. Whether that changed.
    pub fn at_work(&mut self, tasks: &[Value]) -> bool {
        let id = |task: &Value| task["task_id"].as_str().map(String::from);
        let tasks = tasks.iter().filter(|t| t["task_type"] != "local_agent");
        let tasks: Vec<_> = tasks.filter_map(|t| Some((id(t)?, t))).collect();
        let is_over = |job: &Job| !tasks.iter().any(|(id, _)| *id == job.id);
        let ends = self.list.iter().filter(|job| job.ended.is_none());
        let ending = ends.filter(|job| is_over(job)).count();
        // Before these end, so that how each went is told once at least.
        self.keep(ENDED.saturating_sub(ending));
        let mut changed = ending > 0;
        for job in self.list.iter_mut().filter(|job| job.ended.is_none()) {
            if is_over(job) {
                // How it went, when that was told, came before.
                if job.status == "running" {
                    job.status = "exited";
                }
                job.ended = Some(now());
            }
        }
        for (id, task) in tasks {
            let mut known = self.list.iter();
            if known.any(|job| job.id == id && job.ended.is_none()) {
                continue;
            }
            // One that goes on again keeps its id.
            self.list.retain(|job| job.id != id);
            let label = task["description"].as_str().unwrap_or_default();
            self.list.push(Job {
                id,
                label: label.into(),
                status: "running",
                started: task["start_time"].as_u64().unwrap_or_else(now),
                ended: None,
                code: None,
            });
            changed = true;
        }
        changed
    }

    /// Keep the last `most` that ended.
    fn keep(&mut self, most: usize) {
        let ends = self.list.iter().filter(|job| job.ended.is_some());
        let mut ends: Vec<_> = ends.collect();
        ends.sort_by_key(|job| job.ended);
        let old = ends.len().saturating_sub(most);
        let old: Vec<_> = ends[..old].iter().map(|job| job.id.clone()).collect();
        self.list.retain(|job| !old.contains(&job.id));
    }

    /// How `id` ended, in claude's words. Claude says it before it lists what
    /// is left, and until then the job is at work. Whether to tell it now, as
    /// it was told as ended already.
    pub fn went(&mut self, id: &str, status: &str) -> bool {
        let mut list = self.list.iter_mut();
        let Some(job) = list.find(|job| job.id == id) else {
            return false;
        };
        (job.status, job.code) = match status {
            "completed" => ("exited", Some(0)),
            "stopped" | "killed" => ("stopped", None),
            _ => ("failed", None),
        };
        job.ended.is_some()
    }

    /// `id`, which began at `started`, goes on in the background. Whether that
    /// wasn't known.
    pub fn goes_on(&mut self, id: &str, label: &str, started: u64) -> bool {
        if self.knows(id) {
            return false;
        }
        self.list.push(Job {
            id: id.into(),
            label: label.into(),
            status: "running",
            started,
            ended: None,
            code: None,
        });
        true
    }

    pub fn knows(&self, id: &str) -> bool {
        self.list.iter().any(|job| job.id == id)
    }

    /// `id` ended with `code`, or was stopped. Whether it was at work.
    pub fn ends(&mut self, id: &str, code: Option<i32>) -> bool {
        let at_work = |job: &Job| job.id == id && job.ended.is_none();
        if !self.list.iter().any(at_work) {
            return false;
        }
        self.keep(ENDED - 1);
        if let Some(job) = self.list.iter_mut().find(|job| at_work(job)) {
            job.status = match code {
                Some(0) => "exited",
                Some(_) => "failed",
                None => "stopped",
            };
            (job.code, job.ended) = (code, Some(now()));
        }
        true
    }

    /// Its agent is gone, and they with it. Whether there were any.
    pub fn clear(&mut self) -> bool {
        !std::mem::take(&mut self.list).is_empty()
    }

    pub fn list(&self) -> Value {
        let job = |job: &Job| {
            let mut told = json!({"id": job.id, "label": job.label, "status": job.status,
                "startedAt": job.started, "endedAt": job.ended});
            // Without it none was recorded; `null` is an exit without a code.
            if let Some(code) = job.code.filter(|_| job.ended.is_some()) {
                told["exitCode"] = json!(code);
            }
            told
        };
        json!({"jobs": self.list.iter().map(job).collect::<Vec<_>>()})
    }
}

pub(super) fn now() -> u64 {
    u64::try_from(now_ms()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Those that end at once tie, and the list goes by when each began.
    #[test]
    fn the_oldest_ends_go_first_whatever_the_order_they_began_in() {
        let mut jobs = Jobs::default();
        for (id, ended) in [("a", 20), ("b", 20), ("c", 10), ("d", 30)] {
            jobs.list.push(Job {
                id: id.into(),
                label: id.into(),
                status: "exited",
                started: 1,
                ended: Some(ended),
                code: None,
            });
        }
        jobs.keep(2);
        let left: Vec<_> = jobs.list.iter().map(|job| job.id.as_str()).collect();
        assert_eq!(left, ["b", "d"]);
    }
}
