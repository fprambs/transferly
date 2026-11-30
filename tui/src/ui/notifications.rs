//! Collects finished terminal jobs into desktop notifications.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::app::Effect;
use super::home::{Call, CallError, Reply, edit};
use super::transfers::{Direction, Row, Status};
use crate::i18n::Messages;

/// Minimum elapsed time, exclusive, for a job to trigger a notification.
const LONG: Duration = Duration::from_secs(10);

/// How long to collect nearby completions before sending a notification.
const WINDOW: Duration = Duration::from_secs(2);

/// A job submitted by this terminal, with its launch time.
#[derive(Debug)]
struct Running {
    started: Instant,
    local: bool,
}

/// One finished job and its optional translated failure cause.
#[derive(Debug)]
struct Finished {
    direction: Direction,
    name: String,
    cause: Option<String>,
}

/// Jobs that finished within one window.
#[derive(Debug)]
struct Batch {
    last: Instant,
    long: bool,
    jobs: Vec<Finished>,
}

/// Jobs launched here and recent completions awaiting delivery.
pub(super) struct Notifications {
    running: BTreeMap<Uuid, Running>,
    batch: Option<Batch>,
}

impl Notifications {
    /// Starts with no tracked transfers or messages.
    pub(super) fn new() -> Self {
        Self {
            running: BTreeMap::default(),
            batch: None,
        }
    }

    /// Reads the authoritative outcome of a job moved through the terminal.
    pub(super) fn local_result(reply: &Reply) -> Option<(Uuid, Result<(), CallError>)> {
        match reply {
            Reply::TransferEnded { id, outcome, .. }
            | Reply::Edit(_, edit::Reply::Saved(id, _, outcome)) => Some((*id, outcome.clone())),
            _ => None,
        }
    }

    /// Records submitted jobs and observes completions, ignoring child files and transfer history.
    pub(super) fn update(
        &mut self,
        at: Instant,
        rows: &[Row],
        local_result: Option<&(Uuid, Result<(), CallError>)>,
        effects: &mut Vec<Effect>,
        messages: &Messages,
    ) {
        if self
            .batch
            .as_ref()
            .is_some_and(|batch| at.duration_since(batch.last) >= WINDOW)
        {
            self.flush(effects, messages);
        }
        for effect in &*effects {
            let (id, local) = match effect {
                Effect::Transfer(_, job, _) | Effect::SaveEdit(_, job, _) => (job.id, true),
                Effect::Call(_, Call::Copy { id, .. }) => (*id, false),
                Effect::Abort(id) => {
                    self.running.remove(id);
                    continue;
                }
                _ => continue,
            };
            self.running.insert(id, Running { started: at, local });
        }
        if self.running.is_empty() {
            return;
        }
        for row in rows {
            let Some(running) = self.running.get(&row.id) else {
                continue;
            };
            if row.status == Status::Canceled {
                self.running.remove(&row.id);
                continue;
            }
            let cause = match local_result {
                Some((ended, outcome)) if row.id == *ended => outcome
                    .as_ref()
                    .err()
                    .map(|error| failure_cause(error.code.as_deref(), messages)),
                _ if !running.local && row.status == Status::Done => None,
                _ if !running.local && row.status == Status::Failed => {
                    Some(failure_cause(row.error_code.as_deref(), messages))
                }
                _ => continue,
            };
            let batch = self.batch.get_or_insert_with(|| Batch {
                last: at,
                long: false,
                jobs: Vec::new(),
            });
            batch.last = at;
            batch.long |= at.duration_since(running.started) > LONG;
            batch.jobs.push(Finished {
                direction: row.direction,
                name: row.name.clone(),
                cause,
            });
            self.running.remove(&row.id);
        }
    }

    /// Delivers a batch that included a long job.
    pub(super) fn flush(&mut self, effects: &mut Vec<Effect>, messages: &Messages) {
        if let Some(batch) = self.batch.take().filter(|batch| batch.long) {
            effects.insert(0, Effect::Notify(body(&batch.jobs, messages)));
        }
    }
}

/// The short cause of a transfer failure, including failures without a server code.
fn failure_cause(code: Option<&str>, messages: &Messages) -> String {
    code.map_or_else(
        || messages.get("notifications.unknownFailure"),
        |code| messages.error_cause(code),
    )
}

/// Describes a single completion by name or a batch by counts.
fn body(jobs: &[Finished], messages: &Messages) -> String {
    if let [job] = jobs {
        if let Some(cause) = &job.cause {
            return messages.fill(
                "notifications.failure",
                &[("cause", cause), ("name", &job.name)],
            );
        }
        let key = match job.direction {
            Direction::Upload => "notifications.uploaded",
            Direction::Download => "notifications.downloaded",
            Direction::Copy => "notifications.copied",
        };
        return messages.fill(key, &[("name", &job.name)]);
    }
    let causes: Vec<_> = jobs.iter().filter_map(|job| job.cause.as_deref()).collect();
    let done = jobs.len() - causes.len();
    let mut parts = Vec::new();
    if done > 0 {
        let key = if done == 1 {
            "notifications.oneDone"
        } else {
            "notifications.manyDone"
        };
        parts.push(messages.fill(key, &[("count", &done.to_string())]));
    }
    if !causes.is_empty() {
        let failed = causes.len().to_string();
        let distinct: BTreeSet<_> = causes.into_iter().collect();
        let cause = distinct.into_iter().collect::<Vec<_>>().join("; ");
        parts.push(messages.fill(
            "notifications.failedCount",
            &[("count", &failed), ("cause", &cause)],
        ));
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;
    use crate::ui::home::{Session, Side};
    use crate::ui::home_tests::nothing;
    use crate::ui::transfers::Job;

    /// Makes a terminal job with the same identifier as its queue row.
    fn launch(row: &Row, folder: bool) -> Effect {
        let session = Session {
            server: "https://files.example.com".parse().expect("server"),
            token: "token".to_owned(),
        };
        match row.direction {
            Direction::Copy => Effect::Call(
                session,
                Call::Copy {
                    workspace: Uuid::nil(),
                    source: Uuid::nil(),
                    from: "/source".to_owned(),
                    target: Uuid::nil(),
                    to: "/target".to_owned(),
                    policy: "fail".to_owned(),
                    id: row.id,
                    side: Side::Right,
                },
            ),
            Direction::Download | Direction::Upload => Effect::Transfer(
                session,
                Job {
                    id: row.id,
                    direction: row.direction,
                    workspace: Uuid::nil(),
                    site: Uuid::nil(),
                    local: "/local".into(),
                    remote: "/remote".to_owned(),
                    mode: "create".to_owned(),
                    from: 0,
                    side: Side::Right,
                    folder,
                },
                Side::Right,
            ),
        }
    }

    /// Builds a waiting queue row with a stable test identifier.
    fn row(id: u128, direction: Direction, name: &str) -> Row {
        Row::started(Uuid::from_u128(id), direction, name, "site", None)
    }

    /// Terminal jobs use their local result, including folders, and exactly ten seconds is too short.
    #[test]
    fn waits_for_long_local_jobs_and_ignores_child_files() {
        let messages = Messages::new(Language::English);
        let mut notices = Notifications::new();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut rows = [
            row(1, Direction::Download, "notes.zip"),
            row(2, Direction::Upload, "docs/"),
            row(3, Direction::Upload, "child.txt"),
        ];
        let mut effects = vec![launch(&rows[0], false), launch(&rows[1], true)];
        notices.update(at(0), &rows, None, &mut effects, &messages);
        effects.clear();
        notices.update(
            at(10),
            &rows,
            Some(&(rows[0].id, Ok(()))),
            &mut effects,
            &messages,
        );
        rows[2].status = Status::Done;
        notices.update(at(13), &rows, None, &mut effects, &messages);
        nothing(&effects, "");
        rows[1].status = Status::Done;
        notices.update(at(14), &rows, None, &mut effects, &messages);
        notices.update(at(16), &rows, None, &mut effects, &messages);
        nothing(&effects, "the stream cannot finish the folder job");
        let ended = (rows[1].id, Ok(()));
        notices.update(at(17), &rows, Some(&ended), &mut effects, &messages);
        notices.update(at(18), &rows, Some(&ended), &mut effects, &messages);
        nothing(&effects, "");
        notices.update(at(19), &rows, None, &mut effects, &messages);
        assert_eq!(effects, [Effect::Notify("docs/ uploaded".to_owned())]);
    }

    /// Copies use server states and a burst of completions produces a single translated summary.
    #[test]
    fn groups_completions_when_the_queue_drains() {
        let messages = Messages::new(Language::Spanish);
        let mut notices = Notifications::new();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut rows = [
            row(1, Direction::Copy, "a.zip"),
            row(2, Direction::Copy, "b.zip"),
            row(3, Direction::Copy, "c.zip"),
            row(4, Direction::Copy, "d.zip"),
            row(5, Direction::Copy, "e.zip"),
        ];
        let mut effects = rows.iter().map(|row| launch(row, false)).collect();
        notices.update(at(0), &rows, None, &mut effects, &messages);
        effects = vec![Effect::Abort(rows[3].id)];
        rows[4].status = Status::Canceled;
        notices.update(at(1), &rows, None, &mut effects, &messages);
        effects.clear();
        rows[0].status = Status::Failed;
        rows[0].error_code = Some("already_exists".to_owned());
        notices.update(at(11), &rows, None, &mut effects, &messages);
        rows[1].status = Status::Done;
        rows[2].status = Status::Done;
        rows[3].status = Status::Done;
        notices.update(at(12), &rows, None, &mut effects, &messages);
        notices.update(at(13), &rows, None, &mut effects, &messages);
        nothing(&effects, "");
        notices.update(at(14), &rows, None, &mut effects, &messages);
        assert_eq!(
            effects,
            [Effect::Notify(
                "2 transferencias completadas, 1 con errores: Ya existe algo con ese nombre."
                    .to_owned()
            )]
        );
    }

    /// Single completions preserve direction and name, and failed-only groups report their cause.
    #[test]
    fn formats_single_jobs_and_failed_only_batches() {
        let messages = Messages::new(Language::English);
        let finished = |direction, name: &str, cause| Finished {
            direction,
            name: name.to_owned(),
            cause,
        };
        assert_eq!(
            body(
                &[finished(Direction::Download, "notes.zip", None)],
                &messages
            ),
            "notes.zip downloaded"
        );
        assert_eq!(
            body(&[finished(Direction::Copy, "notes.zip", None)], &messages),
            "notes.zip copied"
        );
        let cause = failure_cause(None, &messages);
        let failure = || finished(Direction::Download, "notes.zip", Some(cause.clone()));
        assert_eq!(
            body(&[failure()], &messages),
            "notes.zip failed: Transfer failed."
        );
        assert_eq!(
            body(&[failure(), failure()], &messages),
            "2 failed: Transfer failed."
        );
        assert_eq!(
            body(
                &[finished(Direction::Copy, "notes.zip", None), failure()],
                &messages
            ),
            "1 transfer done, 1 failed: Transfer failed."
        );
    }

    /// A batch where every job succeeded names only the count.
    #[test]
    fn counts_a_batch_without_failures() {
        let messages = Messages::new(Language::English);
        let done = |name: &str| Finished {
            direction: Direction::Upload,
            name: name.to_owned(),
            cause: None,
        };
        let text = body(&[done("a"), done("b")], &messages);
        assert!(!text.contains(','), "{text}");
        assert_ne!(text, "");
    }
}
