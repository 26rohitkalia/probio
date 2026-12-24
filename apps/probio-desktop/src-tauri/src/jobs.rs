//! Tells the user that a long job has ended, if they went to another app while it ran.
//!
//! This is done here and not in the page because the system pauses a page nobody can see.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, WebviewWindow};
use tauri_plugin_notification::NotificationExt;

/// Shorter jobs end before anyone has settled into something else.
const LONG: Duration = Duration::from_secs(5);

/// When each running job began, and the step it last reported.
#[derive(Debug, Default)]
struct Clock(Option<HashMap<String, (Instant, usize)>>);

impl Clock {
    fn step(&mut self, task: &str, step: usize, now: Instant) {
        let jobs = self.0.get_or_insert_with(HashMap::new);
        let began = match jobs.get(task) {
            // Back at the first step: a new job, after one that failed without a word.
            Some(&(began, last)) if step > 0 && !(step == 1 && last > 1) => began,
            _ => now,
        };
        jobs.insert(task.to_string(), (began, step));
    }

    fn end(&mut self, task: &str, now: Instant) -> Duration {
        let job = self.0.as_mut().and_then(|jobs| jobs.remove(task));
        job.map_or(Duration::ZERO, |(began, _)| now.duration_since(began))
    }
}

static CLOCK: Mutex<Clock> = Mutex::new(Clock(None));

pub fn step(task: &str, step: usize) {
    let mut clock = CLOCK.lock().unwrap_or_else(PoisonError::into_inner);
    clock.step(task, step, Instant::now());
}

/// `outcome` is a word such as "finished", or `None` if the user stopped it.
pub fn end(app: &AppHandle, task: &str, outcome: Option<&str>) {
    let took = CLOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .end(task, Instant::now());
    let watching = |w: &WebviewWindow| w.is_focused().unwrap_or(true);
    let (Some(outcome), true) = (outcome, took >= LONG) else {
        return;
    };
    if app.webview_windows().values().any(watching) {
        return;
    }
    // Only a courtesy: a system that refuses notifications must not turn into an error.
    let _ = app
        .notification()
        .builder()
        .title(format!("{task} {outcome}"))
        .body(format!("After {} seconds", took.as_secs()))
        .show();
}

#[cfg(test)]
mod tests {
    use super::Clock;
    use std::time::{Duration, Instant};

    #[test]
    fn a_job_is_timed_from_its_own_first_step() {
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let mut clock = Clock::default();
        clock.step("Corners", 1, at(0));
        clock.step("Corners", 2, at(4));
        assert_eq!(clock.end("Corners", at(9)).as_secs(), 9);
        assert_eq!(clock.end("Corners", at(20)).as_secs(), 0, "already ended");

        // One that failed at step 3 says nothing; the next begins a minute later.
        clock.step("Corners", 3, at(100));
        clock.step("Corners", 1, at(160));
        assert_eq!(clock.end("Corners", at(161)).as_secs(), 1);
    }
}
