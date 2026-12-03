//! The Planner Premium bucket for a task's workflow status.
//!
//! Planner's buckets are the English names Not Started, Next up, In progress and Done.
//! The status in this plan is stored as not started, started, busy or done, and the
//! screen shows that in Dutch (Niet gestart, Gestart, Bezig, Gereed). The bucket is
//! the English name of that status: Gereed lands in Done.

use crate::model::{Project, TaskStatus};

/// Planner's bucket for work that has not started. The board stores this name.
pub const NOT_STARTED: &str = "Not Started";
/// Planner's bucket for the Started column. The board stores it as "Next up".
pub const NEXT_UP: &str = "Next up";
/// Planner's bucket for the Busy column. The board stores it as "In progress".
pub const IN_PROGRESS: &str = "In progress";
/// Planner's bucket for finished work. The board stores this name.
pub const DONE: &str = "Done";

/// Where one task should land, or the column name when it is not one of the four buckets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BucketPlacement {
    pub bucket: Option<&'static str>,
    pub unmapped: Option<String>,
}

/// The bucket for a board column. A status link wins: that is the label the board shows.
/// A custom column matches its name against the stored names and the English and Dutch labels.
pub fn bucket_for_column(name: &str, linked: Option<TaskStatus>) -> Option<&'static str> {
    if let Some(status) = linked {
        return Some(bucket_for_status(status));
    }
    bucket_for_label(name)
}

/// The bucket when the board itself has no column. Percent 100 is Done. A percent from
/// 1 to 99 is In progress. Otherwise the workflow status decides.
pub fn bucket_from_progress(status: TaskStatus, percent: u8) -> &'static str {
    if percent >= 100 {
        DONE
    } else if percent >= 1 {
        IN_PROGRESS
    } else {
        bucket_for_status(status)
    }
}

/// The English bucket for the task at `idx`. The workflow status decides it.
/// Gereed / done is Done, Bezig / busy is In progress, Gestart / started is Next up,
/// and Niet gestart / not started is Not Started.
pub fn placement(project: &Project, idx: usize) -> Option<BucketPlacement> {
    let task = project.tasks.get(idx)?;
    Some(BucketPlacement { bucket: Some(bucket_for_status(task.status)), unmapped: None })
}

fn bucket_for_status(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::NotStarted => NOT_STARTED,
        TaskStatus::Started => NEXT_UP,
        TaskStatus::Busy => IN_PROGRESS,
        TaskStatus::Done => DONE,
    }
}

fn bucket_for_label(name: &str) -> Option<&'static str> {
    Some(match label_key(name).as_str() {
        "not started" | "niet gestart" => NOT_STARTED,
        "next up" | "started" | "gestart" => NEXT_UP,
        "in progress" | "bezig" => IN_PROGRESS,
        "done" | "gereed" => DONE,
        _ => return None,
    })
}

/// Case and surrounding space don't count, and a run of spaces inside the name is one space.
fn label_key(name: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in name.chars() {
        if c.is_whitespace() {
            gap = !out.is_empty();
            continue;
        }
        if gap {
            out.push(' ');
            gap = false;
        }
        for lower in c.to_lowercase() {
            out.push(lower);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dates::ymd;

    fn plan() -> (Project, crate::ids::TaskId) {
        let mut p = Project::new("B", ymd(2026, 10, 19).unwrap());
        let task = p.add_task("A", None);
        (p, task)
    }

    #[test]
    fn column_labels_map_onto_the_four_buckets() {
        let cases = [
            ("Not Started", NOT_STARTED),
            ("not started", NOT_STARTED),
            ("Not started", NOT_STARTED),
            ("Niet gestart", NOT_STARTED),
            ("Next up", NEXT_UP),
            ("  NEXT   UP ", NEXT_UP),
            ("Started", NEXT_UP),
            ("Gestart", NEXT_UP),
            ("In progress", IN_PROGRESS),
            ("Bezig", IN_PROGRESS),
            ("Done", DONE),
            ("Gereed", DONE),
        ];
        for (label, bucket) in cases {
            assert_eq!(bucket_for_column(label, None), Some(bucket), "{label}");
        }
        assert_eq!(bucket_for_column("Review", None), None);
        assert_eq!(
            bucket_for_column("WIP", Some(TaskStatus::Busy)),
            Some(IN_PROGRESS),
            "a linked column shows the status, not its stored name"
        );
    }

    #[test]
    fn the_status_lands_in_the_english_bucket() {
        let (mut p, task) = plan();
        p.set_task_status(task, TaskStatus::Done).unwrap();
        for column in &mut p.board_columns {
            column.status = None;
        }
        let idx = p.task_index(task).unwrap();
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(DONE), "Gereed is the Done bucket, not the first column");

        let review = p.add_board_column("Review", None, None).unwrap();
        p.set_board_status(&[task], review).unwrap();
        assert_eq!(placement(&p, p.task_index(task).unwrap()).unwrap().bucket, Some(DONE), "a custom column does not replace the status");

        p.set_task_status(task, TaskStatus::Busy).unwrap();
        assert_eq!(placement(&p, p.task_index(task).unwrap()).unwrap().bucket, Some(IN_PROGRESS));
        p.set_task_status(task, TaskStatus::Started).unwrap();
        assert_eq!(placement(&p, p.task_index(task).unwrap()).unwrap().bucket, Some(NEXT_UP));
        p.set_task_status(task, TaskStatus::NotStarted).unwrap();
        assert_eq!(placement(&p, p.task_index(task).unwrap()).unwrap().bucket, Some(NOT_STARTED));
    }

    #[test]
    fn a_linked_column_follows_the_status_it_shows() {
        let (mut p, task) = plan();
        let idx = p.task_index(task).unwrap();
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(NOT_STARTED));
        p.set_task_status(task, TaskStatus::Started).unwrap();
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(NEXT_UP));
        p.set_task_status(task, TaskStatus::Busy).unwrap();
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(IN_PROGRESS));
        p.set_task_status(task, TaskStatus::Done).unwrap();
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(DONE));
    }

    #[test]
    fn the_status_wins_over_the_percent() {
        let (mut p, task) = plan();
        p.board_columns.clear();
        let idx = p.task_index(task).unwrap();
        p.task_mut(task).unwrap().status = TaskStatus::Started;
        p.task_mut(task).unwrap().percent_complete = 0;
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(NEXT_UP));
        p.task_mut(task).unwrap().status = TaskStatus::NotStarted;
        p.task_mut(task).unwrap().percent_complete = 40;
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(NOT_STARTED), "40% does not move a task that is not started");
        p.task_mut(task).unwrap().percent_complete = 100;
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(NOT_STARTED));
        p.task_mut(task).unwrap().status = TaskStatus::Busy;
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(IN_PROGRESS));
        p.task_mut(task).unwrap().status = TaskStatus::Done;
        assert_eq!(placement(&p, idx).unwrap().bucket, Some(DONE));
        assert_eq!(bucket_from_progress(TaskStatus::NotStarted, 0), NOT_STARTED);
    }
}
