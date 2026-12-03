//! Pair Planner Premium task rows with this plan, by name, and by start day when names repeat.
//!
//! The id Planner assigns (`msdyn_projecttaskid`) is what a later edit has to name. It is read
//! back after a send and stored on the plan. A text column cannot carry it: Planner does not
//! return those columns through the API.

use crate::dates::{Date, DateTime};
use crate::ids::TaskId;
use crate::model::Project;

/// One task row read from a Planner project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingTask {
    pub id: String,
    pub name: String,
    pub day: Option<Date>,
}

/// True for a canonical 8-4-4-4-12 hex GUID.
pub fn is_guid(text: &str) -> bool {
    let widths = [8usize, 4, 4, 4, 12];
    let parts: Vec<&str> = text.split('-').collect();
    parts.len() == widths.len()
        && parts.iter().zip(widths).all(|(part, width)| part.len() == width && part.bytes().all(|c| c.is_ascii_hexdigit()))
}

/// Pairs each plan task with at most one Planner row. A name that matches one row is enough.
/// Several rows with that name are separated by the task's start day. A row is used once.
pub fn pair_tasks(project: &Project, rows: &[IncomingTask]) -> Vec<(TaskId, String)> {
    let mut used = vec![false; rows.len()];
    let mut out = Vec::new();
    for task in &project.tasks {
        let key = name_key(&task.name);
        if key.is_empty() {
            continue;
        }
        let mut hits = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            if used.get(index).copied().unwrap_or(false) || !is_guid(&row.id) {
                continue;
            }
            if name_key(&row.name) == key {
                hits.push(index);
            }
        }
        let Some(index) = choose(&hits, rows, task.sched.start.map(day_of)) else { continue };
        if let Some(flag) = used.get_mut(index) {
            *flag = true;
        }
        if let Some(row) = rows.get(index) {
            out.push((task.id, row.id.clone()));
        }
    }
    out
}

fn day_of(moment: DateTime) -> Date {
    moment.date()
}

fn choose(hits: &[usize], rows: &[IncomingTask], day: Option<Date>) -> Option<usize> {
    if hits.len() == 1 {
        return hits.first().copied();
    }
    let day = day?;
    let mut found = None;
    for index in hits {
        let same = rows.get(*index).and_then(|row| row.day) == Some(day);
        if !same {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(*index);
    }
    found
}

fn name_key(name: &str) -> String {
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
    use crate::dates::{ymd, ymd_hm};
    use crate::model::Project;

    fn row(id: &str, name: &str, day: Option<Date>) -> IncomingTask {
        IncomingTask { id: id.into(), name: name.into(), day }
    }

    #[test]
    fn a_unique_name_pairs_and_a_repeated_name_uses_the_start_day() {
        let mut plan = Project::new("P", ymd(2026, 12, 2).unwrap());
        let gate = plan.add_task("Zomeroverleg AANT", None);
        let first = plan.add_task("Overleg", None);
        let second = plan.add_task("Overleg", None);
        plan.task_mut(first).unwrap().sched.start = ymd_hm(2027, 5, 10, 8, 0);
        plan.task_mut(second).unwrap().sched.start = ymd_hm(2027, 5, 12, 8, 0);
        let may10 = ymd(2027, 5, 10);
        let may12 = ymd(2027, 5, 12);
        let rows = vec![
            row("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb", "overleg", may12),
            row("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa", "Zomeroverleg   AANT", None),
            row("cccccccc-cccc-cccc-cccc-cccccccccccc", "Overleg", may10),
        ];
        let pairs = pair_tasks(&plan, &rows);
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs.iter().find(|(id, _)| *id == gate).map(|(_, g)| g.as_str()), Some("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"));
        assert_eq!(pairs.iter().find(|(id, _)| *id == first).map(|(_, g)| g.as_str()), Some("cccccccc-cccc-cccc-cccc-cccccccccccc"));
        assert_eq!(pairs.iter().find(|(id, _)| *id == second).map(|(_, g)| g.as_str()), Some("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb"));
    }

    #[test]
    fn two_rows_on_the_same_day_stay_unpaired_and_the_ids_are_stored() {
        let mut plan = Project::new("P", ymd(2026, 12, 2).unwrap());
        let task = plan.add_task("Overleg", None);
        plan.task_mut(task).unwrap().sched.start = ymd_hm(2027, 5, 10, 8, 0);
        let day = ymd(2027, 5, 10);
        let rows =
            vec![row("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa", "Overleg", day), row("bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb", "Overleg", day)];
        assert!(pair_tasks(&plan, &rows).is_empty());
        let kept = vec![(task, "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".into())];
        assert_eq!(plan.remember_planner("cccccccc-cccc-cccc-cccc-cccccccccccc", &kept).unwrap(), 1);
        assert_eq!(plan.planner_tasks.get(&task).map(String::as_str), Some("aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa"));
        assert!(plan.remember_planner("not-a-guid", &kept).is_err());
    }

    #[test]
    fn linking_a_new_task_keeps_the_ids_already_stored() {
        let mut plan = Project::new("P", ymd(2026, 12, 2).unwrap());
        let first = plan.add_task("Overleg", None);
        let second = plan.add_task("Jaarplan", None);
        let project = "cccccccc-cccc-cccc-cccc-cccccccccccc";
        plan.remember_planner(project, &[(first, "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".into())]).unwrap();
        let added = plan.link_planner_tasks(project, &[(second, "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".into())]).unwrap();
        assert_eq!(added, 1);
        assert_eq!(plan.planner_tasks.len(), 2);
        assert_eq!(plan.link_planner_tasks(project, &[(second, "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".into())]).unwrap(), 0);
        assert!(
            plan.link_planner_tasks("dddddddd-dddd-dddd-dddd-dddddddddddd", &[(second, "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb".into())])
                .is_err()
        );
    }
}
