//! PlanCraft → MSPDI. Elements are written in the schema's order. What MSPDI cannot carry is
//! described in the returned notes.

use std::collections::{BTreeMap, HashMap};

use crate::dates::prelude::*;

use super::codes::{self, Slot};
use super::xml::Writer;
use crate::calendar::{CalendarException, TimeRange, WorkWeek};
use crate::custom::{CustomFieldKind, CustomValue};
use crate::duration::{Lag, Minutes, best_unit};
use crate::ids::{CalendarId, CustomFieldId, ResourceId, TaskId};
use crate::model::*;

/// The most working times a day may have in MSPDI.
const MAX_TIMES: usize = 5;
/// How many years a yearly exception is written for.
const YEARLY_OCCURRENCES: i32 = 100;

/// How much of the plan the file should carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// Microsoft Project interchange: manual tasks, constraints, deadlines, every resource kind.
    Project,
    /// What Planner Premium's project import keeps. Manual scheduling, deadlines and finish
    /// constraints are omitted: a pinned finish with the start fallen back to the plan start
    /// stretches an 8-day task across the whole span. Each leaf keeps its calculated start as
    /// "start no earlier than", which Project does not throw away on recalculation. Milestones
    /// stay zero-duration. Only work resources are assigned, and only on leaf tasks. Those names
    /// are also written on each task in a text column named Resources. Task notes stay in the
    /// task details and are repeated in a text column named Notes. Deliverable, row mark, mark
    /// note, bar color, recipients and workflow status go in text columns too: an existing custom
    /// field of that name is filled, otherwise a column is added while ten custom fields remain.
    /// The Task Board column is also written as `PlannerBucket` for the schedule update after
    /// import. It is not one of those custom fields, and the import does not read it.
    PlannerPremium,
}

/// Writes a plan as an MSPDI document. Returns the XML and notes on what it leaves out.
pub fn export(p: &Project) -> (String, Vec<String>) {
    export_with(p, Profile::Project)
}

/// Writes a plan as an MSPDI document for `profile`.
pub fn export_with(p: &Project, profile: Profile) -> (String, Vec<String>) {
    let mut notes: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut note = |m: &'static str| *notes.entry(m).or_insert(0) += 1;
    let mut w = Writer::new();
    w.open_ns("Project", Some(codes::NAMESPACE));
    w.leaf("SaveVersion", codes::SAVE_VERSION);
    w.leaf("Name", &p.name);
    w.leaf("Title", &p.name);
    if !p.company.is_empty() {
        w.leaf("Company", &p.company);
    }
    if !p.manager.is_empty() {
        w.leaf("Manager", &p.manager);
    }
    if !p.author.is_empty() {
        w.leaf("Author", &p.author);
    }
    w.leaf("ScheduleFromStart", 1);
    w.leaf("StartDate", codes::datetime_text(p.start));
    if let Some(f) = p.sched.finish {
        w.leaf("FinishDate", codes::datetime_text(f));
    }
    let mpd = p.settings.time.minutes_per_day.max(1);
    w.leaf("CriticalSlackLimit", p.settings.critical_slack / mpd);
    w.leaf("CurrencyDigits", 2);
    w.leaf("CurrencySymbol", &p.settings.currency);
    w.leaf("CurrencyCode", codes::currency_code(&p.settings.currency));
    w.leaf("CurrencySymbolPosition", 0);

    // Calendars: base calendars keep their ids; each resource gets a calendar of its own based on
    // its base calendar, with its personal exceptions, numbered after them.
    let base_uid = |id: CalendarId| i64::from(id.0);
    let mut next_uid = p.calendars.iter().map(|c| i64::from(c.id.0)).max().unwrap_or(0);
    let resource_cal: HashMap<ResourceId, i64> = p
        .resources
        .iter()
        .filter(|r| r.kind == ResourceType::Work)
        .map(|r| {
            next_uid = next_uid.saturating_add(1);
            (r.id, next_uid)
        })
        .collect();
    w.leaf("CalendarUID", base_uid(p.base_calendar().id));
    w.leaf("DefaultStartTime", codes::time_text(p.settings.time.default_start_time));
    w.leaf("DefaultFinishTime", codes::time_text(p.settings.time.default_finish_time));
    w.leaf("MinutesPerDay", p.settings.time.minutes_per_day);
    w.leaf("MinutesPerWeek", p.settings.time.minutes_per_week);
    w.leaf("DaysPerMonth", p.settings.time.days_per_month);
    w.leaf("DefaultTaskType", 0);
    w.leaf("DurationFormat", codes::format_code(p.settings.duration_unit, false, false));
    w.leaf("WorkFormat", 2);
    w.leaf("HonorConstraints", 1);
    w.leaf("NewTasksEffortDriven", 0);
    w.leaf("NewTasksEstimated", 1);
    w.leaf("WeekStartDay", 1);
    w.leaf("BaselineForEarnedValue", p.settings.earned_value_baseline);
    if let Some(d) = p.status_date {
        w.leaf("StatusDate", codes::datetime_text(d.and_time(Time::MIN)));
    }

    // Custom fields: the first fields of each kind take Text1, Text2, … (and Number1, …).
    let mut slots: HashMap<CustomFieldId, (u32, CustomFieldKind)> = HashMap::new();
    let mut used: HashMap<CustomFieldKind, usize> = HashMap::new();
    let mut defs = Vec::new();
    for f in &p.custom_fields {
        let n = used.entry(f.kind).or_insert(0);
        *n += 1;
        if *n > codes::user_slot_limit(f.kind) {
            note("custom fields beyond the number Microsoft Project has of their kind were left out");
            continue;
        }
        match codes::field_id(Slot { kind: f.kind, number: *n }) {
            Some(fid) => {
                slots.insert(f.id, (fid, f.kind));
                defs.push((fid, Slot { kind: f.kind, number: *n }, f));
            }
            None => note("custom fields beyond the number Microsoft Project has of their kind were left out"),
        }
    }
    let planner = if profile == Profile::PlannerPremium { Vec::new() } else { used_planner_fields(p) };
    // Planner Premium does not import resources. A task text column is what its import keeps
    // (up to ten custom fields). Leave the PlanCraft fields out of this profile so this column
    // is one of those ten.
    let resource_field = if profile == Profile::PlannerPremium { resource_column(&slots) } else { None };
    if profile == Profile::PlannerPremium && has_named_work_assignment(p) {
        if resource_field.is_none() {
            note("assigned people were left out of the Resources column; every text field was already in use");
        } else {
            note("assigned people were written in the Resources column; Planner Premium does not import resource rows");
        }
    }
    let columns =
        if profile == Profile::PlannerPremium { planner_columns(p, &slots, resource_field, &mut note) } else { PlannerColumns::default() };
    if !defs.is_empty() || !planner.is_empty() || resource_field.is_some() || columns.any() {
        w.open("ExtendedAttributes");
        for (fid, slot, f) in &defs {
            w.open("ExtendedAttribute");
            w.leaf("FieldID", fid);
            w.leaf("FieldName", slot.field_name());
            w.leaf("CFType", codes::cf_type_code(f.kind));
            w.leaf("ElemType", 20);
            w.leaf("UserDef", 1);
            w.leaf("Alias", &f.name);
            if !f.choices.is_empty() {
                w.leaf("RestrictValues", 1);
                w.open("ValueList");
                for (i, c) in f.choices.iter().enumerate() {
                    w.open("Value");
                    w.leaf("ID", i + 1);
                    w.leaf("Value", c);
                    w.close("Value");
                }
                w.close("ValueList");
            }
            w.close("ExtendedAttribute");
        }
        for field in planner {
            let Some(fid) = codes::field_id(field.slot()) else { continue };
            w.open("ExtendedAttribute");
            w.leaf("FieldID", fid);
            w.leaf("FieldName", field.slot().field_name());
            w.leaf("CFType", codes::cf_type_code(field.slot().kind));
            w.leaf("ElemType", 20);
            w.leaf("UserDef", 1);
            w.leaf("Alias", field.alias());
            w.close("ExtendedAttribute");
        }
        if let Some(slot) = resource_field {
            write_text_alias(&mut w, slot, RESOURCE_COLUMN);
        }
        if let Some(slot) = columns.notes {
            write_text_alias(&mut w, slot, NOTES_COLUMN);
        }
        for (slot, column) in &columns.extras {
            write_text_alias(&mut w, *slot, column.alias());
        }
        w.close("ExtendedAttributes");
    }

    w.open("Calendars");
    for c in &p.calendars {
        w.open("Calendar");
        w.leaf("UID", base_uid(c.id));
        w.leaf("Name", &c.name);
        w.leaf("IsBaseCalendar", 1);
        week(&mut w, &c.week, &mut note);
        exceptions(&mut w, &c.exceptions, &mut note);
        w.close("Calendar");
    }
    for r in &p.resources {
        let Some(uid) = resource_cal.get(&r.id) else { continue };
        w.open("Calendar");
        w.leaf("UID", uid);
        w.leaf("Name", &r.name);
        w.leaf("IsBaseCalendar", 0);
        w.leaf("BaseCalendarUID", base_uid(r.calendar.unwrap_or(p.base_calendar().id)));
        exceptions(&mut w, &r.exceptions, &mut note);
        w.close("Calendar");
    }
    w.close("Calendars");

    w.open("Tasks");
    // The project summary task (outline level 0).
    w.open("Task");
    w.leaf("UID", 0);
    w.leaf("ID", 0);
    w.leaf("Name", &p.name);
    w.leaf("OutlineLevel", 0);
    if let Some(s) = p.sched.start {
        w.leaf("Start", codes::datetime_text(s));
    }
    if let Some(f) = p.sched.finish {
        w.leaf("Finish", codes::datetime_text(f));
    }
    w.leaf("Summary", 1);
    w.close("Task");
    for (i, t) in p.tasks.iter().enumerate() {
        task(&mut w, p, i, t, &slots, resource_field, &columns, profile, &mut note);
    }
    w.close("Tasks");

    w.open("Resources");
    let mut resource_row = 0usize;
    for r in &p.resources {
        if profile == Profile::PlannerPremium && r.kind != ResourceType::Work {
            note("material and cost resources were left out; Planner Premium only assigns work resources");
            continue;
        }
        resource_row += 1;
        w.open("Resource");
        w.leaf("UID", r.id.0);
        w.leaf("ID", resource_row);
        w.leaf("Name", &r.name);
        w.leaf("Type", if r.kind == ResourceType::Material { 0 } else { 1 });
        if !r.initials.is_empty() {
            w.leaf("Initials", &r.initials);
        }
        if !r.material_label.is_empty() {
            w.leaf("MaterialLabel", &r.material_label);
        }
        if !r.group.is_empty() {
            w.leaf("Group", &r.group);
        }
        if !r.email.is_empty() {
            w.leaf("EmailAddress", &r.email);
        }
        if r.kind != ResourceType::Cost {
            w.leaf("MaxUnits", r.max_units);
            w.leaf("StandardRate", r.standard_rate);
            if r.kind == ResourceType::Work {
                w.leaf("StandardRateFormat", 2);
                w.leaf("OvertimeRate", r.overtime_rate);
                w.leaf("OvertimeRateFormat", 2);
            }
            w.leaf("CostPerUse", r.cost_per_use);
        }
        if let Some(uid) = resource_cal.get(&r.id) {
            w.leaf("CalendarUID", uid);
        }
        if !r.notes.is_empty() {
            w.leaf("Notes", &r.notes);
        }
        if r.kind == ResourceType::Cost {
            w.leaf("IsCostResource", 1);
        }
        if !r.availability.is_empty() {
            w.open("AvailabilityPeriods");
            for a in &r.availability {
                w.open("AvailabilityPeriod");
                if let Some(f) = a.from {
                    w.leaf("AvailableFrom", codes::datetime_text(f.and_time(Time::MIN)));
                }
                if let Some(t) = a.to {
                    w.leaf("AvailableTo", codes::datetime_text(t.and_hms_opt(23, 59, 0).unwrap_or(t.and_time(Time::MIN))));
                }
                // AvailableUnits is a percentage.
                w.leaf("AvailableUnits", a.units * 100.0);
                w.close("AvailabilityPeriod");
            }
            w.close("AvailabilityPeriods");
        }
        w.close("Resource");
    }
    w.close("Resources");

    w.open("Assignments");
    let tasks: HashMap<TaskId, &Task> = p.tasks.iter().map(|t| (t.id, t)).collect();
    let mut tracked: HashMap<(TaskId, ResourceId), Minutes> = HashMap::new();
    for e in &p.time_entries {
        let v = tracked.entry((e.task, e.resource)).or_insert(0);
        *v = v.saturating_add(e.minutes);
    }
    let assigned: std::collections::HashSet<(TaskId, ResourceId)> = p.assignments.iter().map(|a| (a.task, a.resource)).collect();
    if !p.time_entries.is_empty() {
        note("logged time entries were written as the assignments' actual work");
    }
    if p.time_entries.iter().any(|e| !assigned.contains(&(e.task, e.resource))) {
        note("logged time of people not assigned to the task was left out");
    }
    for a in &p.assignments {
        let resource = p.resource(a.resource);
        let summary = tasks.get(&a.task).is_some_and(|t| t.sched.is_summary);
        if profile == Profile::PlannerPremium {
            if resource.is_none_or(|r| r.kind != ResourceType::Work) {
                note("assignments of material and cost resources were left out");
                continue;
            }
            if summary {
                note("assignments on summary tasks were left out; Planner Premium assigns people on the tasks themselves");
                continue;
            }
            if a.contour != WorkContour::Flat {
                note("work contours were written as flat; Planner Premium does not import contours");
            }
        }
        w.open("Assignment");
        w.leaf("UID", a.id.0);
        w.leaf("TaskUID", a.task.0);
        w.leaf("ResourceUID", a.resource.0);
        let actual = a.actual_work.saturating_add(tracked.get(&(a.task, a.resource)).copied().unwrap_or(0));
        if actual > 0 {
            w.leaf("ActualWork", codes::duration_text(actual));
        }
        if a.cost != 0.0 {
            w.leaf("Cost", a.cost);
        }
        let t = tasks.get(&a.task);
        if let Some(f) = t.and_then(|t| t.sched.finish) {
            w.leaf("Finish", codes::datetime_text(f));
        }
        if let Some(s) = t.and_then(|t| t.sched.start) {
            w.leaf("Start", codes::datetime_text(s));
        }
        w.leaf("Units", a.units);
        w.leaf("Work", codes::duration_text(a.work));
        let contour = if profile == Profile::PlannerPremium { WorkContour::Flat } else { a.contour };
        w.leaf("WorkContour", codes::contour_code(contour));
        w.close("Assignment");
    }
    w.close("Assignments");
    w.close("Project");

    if p.tasks.iter().any(|t| t.estimate.is_some()) {
        note("work estimates (points, three-point) were left out; durations and work are kept");
    }
    if p.tasks.iter().any(|t| !t.members.is_empty()) {
        note("milestone members were written as finish-to-start links from those tasks to the milestone");
    }
    if p.tasks.iter().any(|t| !t.deliverable.is_empty()) {
        note("milestone deliverables were left out");
    }
    if p.tasks.iter().any(|t| !t.gaps.is_empty() || !t.splits.is_empty()) {
        note("split tasks were written without their splits");
    }
    if p.tasks.iter().any(|t| t.recurrence.is_some()) {
        note("recurring tasks were written as summary tasks with their occurrences; the repeat pattern was left out");
    }
    if profile != Profile::PlannerPremium && p.tasks.iter().any(|t| t.board_status.is_some() || !t.show_on_board) {
        note("Task Board columns were left out");
    }
    if p.resources.iter().any(|r| r.kind != ResourceType::Work && (r.calendar.is_some() || !r.exceptions.is_empty())) {
        note("calendars of material and cost resources were left out");
    }
    if p.resources.iter().any(|r| r.category != ResourceCategory::TeamMember) {
        note("resource categories were left out");
    }
    let out: Vec<String> = notes.into_iter().map(|(m, n)| if n > 1 { format!("{m} ({n} times)") } else { m.to_string() }).collect();
    (w.finish(), out)
}

/// A leveling delay as an integer in the unit of its format (the schema's type is an integer):
/// whole days (7) or hours (5) when it divides evenly, otherwise minutes (3).
fn leveling_delay(minutes: Minutes, minutes_per_day: Minutes) -> (Minutes, i64) {
    let day = minutes_per_day.max(1);
    if minutes % day == 0 {
        (minutes / day, 7)
    } else if minutes % 60 == 0 {
        (minutes / 60, 5)
    } else {
        (minutes, 3)
    }
}

fn week(w: &mut Writer, week: &WorkWeek, note: &mut impl FnMut(&'static str)) {
    use crate::dates::Weekday::*;
    w.open("WeekDays");
    for d in [Sunday, Monday, Tuesday, Wednesday, Thursday, Friday, Saturday] {
        w.open("WeekDay");
        w.leaf("DayType", codes::weekday_code(d));
        times(w, week.day(d), note);
        w.close("WeekDay");
    }
    w.close("WeekDays");
}

/// `DayWorking` and `WorkingTimes`: at most five, so more are joined across their shortest
/// breaks (which then count as working time).
fn times(w: &mut Writer, ranges: &[TimeRange], note: &mut impl FnMut(&'static str)) {
    w.leaf("DayWorking", u8::from(!ranges.is_empty()));
    if ranges.is_empty() {
        return;
    }
    let mut list: Vec<TimeRange> = ranges.to_vec();
    if list.len() > MAX_TIMES {
        note("days with more than five working times were written with their shortest breaks worked");
    }
    while list.len() > MAX_TIMES {
        let shortest = list
            .windows(2)
            .enumerate()
            .min_by_key(|(_, p)| p.get(1).map_or(0, |b| b.start).saturating_sub(p.first().map_or(0, |a| a.end)))
            .map(|(i, _)| i);
        let Some(i) = shortest else { break };
        let Some(next) = list.get(i + 1).copied() else { break };
        if let Some(r) = list.get_mut(i) {
            r.end = next.end;
        }
        list.remove(i + 1);
    }
    w.open("WorkingTimes");
    for r in list {
        w.open("WorkingTime");
        w.leaf("FromTime", codes::time_text(r.start));
        w.leaf("ToTime", codes::time_text(r.end));
        w.close("WorkingTime");
    }
    w.close("WorkingTimes");
}

fn exceptions(w: &mut Writer, list: &[CalendarException], note: &mut impl FnMut(&'static str)) {
    if list.is_empty() {
        return;
    }
    w.open("Exceptions");
    for e in list {
        if e.yearly && e.start == e.end {
            // Every year on this day (Type 2: yearly by day of the month).
            w.open("Exception");
            w.leaf("EnteredByOccurrences", 1);
            w.open("TimePeriod");
            w.leaf("FromDate", codes::datetime_text(e.start.and_time(Time::MIN)));
            let last = shift_year(e.start, YEARLY_OCCURRENCES - 1).unwrap_or(e.end);
            w.leaf("ToDate", codes::datetime_text(last.and_hms_opt(23, 59, 0).unwrap_or(last.and_time(Time::MIN))));
            w.close("TimePeriod");
            w.leaf("Occurrences", YEARLY_OCCURRENCES);
            w.leaf("Name", &e.name);
            w.leaf("Type", 2);
            w.leaf("Period", 1);
            w.leaf("Month", e.start.month0());
            w.leaf("MonthDay", e.start.day32());
            times(w, &e.working, note);
            w.close("Exception");
            continue;
        }
        let years = if e.yearly {
            note("yearly calendar exceptions longer than a day were written for 20 years");
            20
        } else {
            1
        };
        for y in 0..years {
            let (Some(start), Some(end)) = (shift_year(e.start, y), shift_year(e.end, y)) else { continue };
            w.open("Exception");
            w.leaf("EnteredByOccurrences", 0);
            w.open("TimePeriod");
            w.leaf("FromDate", codes::datetime_text(start.and_time(Time::MIN)));
            w.leaf("ToDate", codes::datetime_text(end.and_hms_opt(23, 59, 0).unwrap_or(end.and_time(Time::MIN))));
            w.close("TimePeriod");
            w.leaf("Occurrences", 1);
            w.leaf("Name", &e.name);
            w.leaf("Type", 1);
            w.leaf("Period", 1);
            times(w, &e.working, note);
            w.close("Exception");
        }
    }
    w.close("Exceptions");
}

fn shift_year(d: Date, years: i32) -> Option<Date> {
    let y = d.year32().checked_add(years)?;
    d.with_year(y).or_else(|| crate::dates::ymd(y, d.month32(), 28))
}

struct NativeConstraint {
    kind: ConstraintKind,
    date: Option<DateTime>,
    deadline: Option<DateTime>,
}

/// The one constraint and the deadline Microsoft Project can store. Empty bounds leave the stored
/// constraint in charge. Otherwise the bounds win, except a non-ASAP constraint whose date still
/// sits on a bound: that is a must-start, must-finish or as-late choice the four bound kinds
/// cannot say by themselves.
fn native_constraint(t: &Task, note: &mut impl FnMut(&'static str)) -> NativeConstraint {
    if t.bounds.is_empty() {
        return NativeConstraint {
            kind: t.constraint.kind,
            date: t.constraint.date.filter(|_| t.constraint.kind.needs_date()),
            deadline: t.deadline,
        };
    }
    let mut deadline = t.deadline;
    if !t.bounds.finish_latest_fixed
        && let Some(fin) = t.bounds.finish_latest
    {
        match deadline {
            None => deadline = Some(fin),
            Some(existing) if existing != fin => {
                note("a deadline and an unfixed latest finish were both set; the earlier date was exported as the deadline");
                deadline = Some(existing.min(fin));
            }
            Some(_) => {}
        }
    }
    let mut options = Vec::new();
    if t.bounds.finish_latest_fixed
        && let Some(d) = t.bounds.finish_latest
    {
        options.push((ConstraintKind::Fnlt, d));
    }
    if t.bounds.start_latest_fixed
        && let Some(d) = t.bounds.start_latest
    {
        options.push((ConstraintKind::Snlt, d));
    }
    if let Some(d) = t.bounds.start_earliest {
        options.push((ConstraintKind::Snet, d));
    }
    if let Some(d) = t.bounds.finish_earliest {
        options.push((ConstraintKind::Fnet, d));
    }
    if t.constraint.kind != ConstraintKind::Asap && constraint_matches_bounds(t) {
        if options.len() > 1 {
            note("a task already had a constraint, so its other date bounds were exported only as Planner fields");
        }
        return NativeConstraint { kind: t.constraint.kind, date: t.constraint.date.filter(|_| t.constraint.kind.needs_date()), deadline };
    }
    if t.constraint.kind != ConstraintKind::Asap {
        note("a stored constraint no longer matched the date bounds, so the bounds were exported as the constraint");
    }
    let Some((kind, date)) = options.first().copied() else {
        return NativeConstraint { kind: ConstraintKind::Asap, date: None, deadline };
    };
    if options.len() > 1 {
        note(
            "a task has several date bounds; one became the Microsoft Project constraint and the others were exported only as Planner fields",
        );
    }
    NativeConstraint { kind, date: Some(date), deadline }
}

fn constraint_matches_bounds(t: &Task) -> bool {
    if t.constraint.kind == ConstraintKind::Alap {
        return true;
    }
    let Some(date) = t.constraint.date.filter(|_| t.constraint.kind.needs_date()) else { return false };
    let same = |bound: Option<DateTime>| bound.is_some_and(|d| d == date);
    if matches!(t.constraint.kind, ConstraintKind::Snet | ConstraintKind::Mso | ConstraintKind::Snlt) {
        same(t.bounds.start_earliest) || same(t.bounds.start_latest)
    } else {
        same(t.bounds.finish_earliest) || same(t.bounds.finish_latest)
    }
}

fn progress_minutes(t: &Task, duration: Minutes) -> (Minutes, Minutes) {
    if t.sched.is_summary {
        return t.duration_progress();
    }
    if t.is_milestone() && duration <= 0 {
        return (0, 0);
    }
    let done = duration.saturating_mul(Minutes::from(t.percent_complete.min(100))) / 100;
    (done, duration.saturating_sub(done))
}

/// Alias of the task text column that carries the names of the people assigned to the task.
const RESOURCE_COLUMN: &str = "Resources";
/// Text1–Text30 hold at most this many characters.
const RESOURCE_COLUMN_CHARS: usize = 255;

fn has_named_work_assignment(p: &Project) -> bool {
    p.assignments.iter().any(|a| p.resource(a.resource).is_some_and(|r| r.kind == ResourceType::Work && !r.name.is_empty()))
}

fn text_slot_taken(slots: &HashMap<CustomFieldId, (u32, CustomFieldKind)>, number: usize) -> bool {
    slots.values().any(|(fid, kind)| *kind == CustomFieldKind::Text && codes::slot_of(*fid).is_some_and(|slot| slot.number == number))
}

/// Names of the work resources assigned to `task`, joined with "; ", cut at [`RESOURCE_COLUMN_CHARS`].
fn assigned_names(p: &Project, task: TaskId) -> (String, bool) {
    let mut text = String::new();
    let mut truncated = false;
    for a in &p.assignments {
        if a.task != task {
            continue;
        }
        let Some(r) = p.resource(a.resource) else { continue };
        if r.kind != ResourceType::Work || r.name.is_empty() {
            continue;
        }
        if !append_limited(&mut text, &r.name, RESOURCE_COLUMN_CHARS) {
            truncated = true;
            break;
        }
    }
    (text, truncated)
}

/// Appends `name`, preceded by "; " when `text` is not empty. Returns false when `name` did not fit whole.
fn append_limited(text: &mut String, name: &str, limit: usize) -> bool {
    let sep = if text.is_empty() { "" } else { "; " };
    let room = limit.saturating_sub(text.chars().count());
    let sep_len = sep.chars().count();
    if room <= sep_len {
        return false;
    }
    let take = room - sep_len;
    let mut count = 0usize;
    let mut end = 0usize;
    for (i, c) in name.char_indices() {
        if count == take {
            break;
        }
        count += 1;
        end = i.saturating_add(c.len_utf8());
    }
    let Some(piece) = name.get(..end) else { return false };
    if piece.is_empty() {
        return false;
    }
    let whole = count == name.chars().count();
    text.push_str(sep);
    text.push_str(piece);
    whole
}

/// Alias of the text column that repeats task notes. The details pane still has the full note.
const NOTES_COLUMN: &str = "Notes";
/// Planner Premium's project import keeps this many custom fields.
const PLANNER_CUSTOM_FIELDS: usize = 10;

/// A value Planner's grid does not show on its own, carried in a text column.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DisplayColumn {
    RowMark,
    MarkNote,
    MilestoneType,
    BarColor,
    Recipients,
    Status,
}

impl DisplayColumn {
    const ALL: [DisplayColumn; 6] = [
        DisplayColumn::RowMark,
        DisplayColumn::MarkNote,
        DisplayColumn::MilestoneType,
        DisplayColumn::BarColor,
        DisplayColumn::Recipients,
        DisplayColumn::Status,
    ];

    fn alias(self) -> &'static str {
        match self {
            DisplayColumn::RowMark => "Row Mark",
            DisplayColumn::MarkNote => "Mark Note",
            DisplayColumn::MilestoneType => "Milestone Type",
            DisplayColumn::BarColor => "Bar Color",
            DisplayColumn::Recipients => "Recipients",
            DisplayColumn::Status => "Status",
        }
    }

    fn export_note(self) -> &'static str {
        match self {
            DisplayColumn::RowMark => "row marks were written in the Row Mark column",
            DisplayColumn::MarkNote => "mark notes were written in the Mark Note column",
            DisplayColumn::MilestoneType => "deliverables were written in the Milestone Type column",
            DisplayColumn::BarColor => "bar colors were written in the Bar Color column",
            DisplayColumn::Recipients => "recipients were written in the Recipients column",
            DisplayColumn::Status => "workflow status was written in the Status column",
        }
    }
}

/// Text columns added for Planner, besides the Resources column and the plan's own custom fields.
#[derive(Default)]
struct PlannerColumns {
    notes: Option<Slot>,
    extras: Vec<(Slot, DisplayColumn)>,
}

impl PlannerColumns {
    fn any(&self) -> bool {
        self.notes.is_some() || !self.extras.is_empty()
    }
}

/// The first free task text slot, skipping user custom fields and `taken` slot numbers.
fn free_text_slot(slots: &HashMap<CustomFieldId, (u32, CustomFieldKind)>, taken: &[usize]) -> Option<Slot> {
    let limit = codes::user_slot_limit(CustomFieldKind::Text);
    (1..=limit)
        .find(|number| !taken.contains(number) && !text_slot_taken(slots, *number))
        .map(|number| Slot { kind: CustomFieldKind::Text, number })
}

fn resource_column(slots: &HashMap<CustomFieldId, (u32, CustomFieldKind)>) -> Option<Slot> {
    free_text_slot(slots, &[])
}

fn planner_columns(
    p: &Project,
    slots: &HashMap<CustomFieldId, (u32, CustomFieldKind)>,
    resource_field: Option<Slot>,
    note: &mut impl FnMut(&'static str),
) -> PlannerColumns {
    let mut taken = Vec::new();
    if let Some(slot) = resource_field {
        taken.push(slot.number);
    }
    let mut budget = PLANNER_CUSTOM_FIELDS.saturating_sub(slots.len());
    if resource_field.is_some() {
        budget = budget.saturating_sub(1);
    }
    let notes = if p.tasks.iter().any(|t| !t.notes.trim().is_empty()) {
        if budget == 0 {
            note("task notes were left out of the Notes column; Planner Premium keeps ten custom fields");
            None
        } else {
            match free_text_slot(slots, &taken) {
                Some(slot) => {
                    taken.push(slot.number);
                    budget = budget.saturating_sub(1);
                    note("task notes were also written in the Notes column");
                    Some(slot)
                }
                None => {
                    note("task notes were left out of the Notes column; every text field was already in use");
                    None
                }
            }
        }
    } else {
        None
    };
    let mut extras = Vec::new();
    for column in DisplayColumn::ALL {
        let named = named_column(p, slots, column);
        let has_value = p.tasks.iter().any(|t| display_value(p, t, column).is_some());
        if !has_value {
            continue;
        }
        if named {
            note(column.export_note());
            continue;
        }
        if budget == 0 {
            note("some columns were left out; Planner Premium keeps ten custom fields");
            break;
        }
        let Some(slot) = free_text_slot(slots, &taken) else {
            note("some columns were left out; every text field was already in use");
            break;
        };
        taken.push(slot.number);
        budget = budget.saturating_sub(1);
        extras.push((slot, column));
        note(column.export_note());
    }
    PlannerColumns { notes, extras }
}

/// A user text field already carries this column, so its values are filled instead of a new column.
fn named_column(p: &Project, slots: &HashMap<CustomFieldId, (u32, CustomFieldKind)>, column: DisplayColumn) -> bool {
    p.custom_fields.iter().any(|f| f.kind == CustomFieldKind::Text && slots.contains_key(&f.id) && known_column(&f.name) == Some(column))
}

fn known_column(name: &str) -> Option<DisplayColumn> {
    Some(match field_key(name).as_str() {
        "row mark" | "markering" => DisplayColumn::RowMark,
        "mark note" | "markeringnotitie" => DisplayColumn::MarkNote,
        "milestone type" | "deliverable" | "oplevering" => DisplayColumn::MilestoneType,
        "bar color" | "balkkleur" => DisplayColumn::BarColor,
        "recipients" | "ontvangers" => DisplayColumn::Recipients,
        "status" => DisplayColumn::Status,
        _ => return None,
    })
}

fn field_key(name: &str) -> String {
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
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn display_value(p: &Project, t: &Task, column: DisplayColumn) -> Option<(String, bool)> {
    match column {
        DisplayColumn::RowMark => t.row_mark.map(|mark| fit_text(mark.label())),
        DisplayColumn::MarkNote => nonempty_fit(&t.mark_note),
        DisplayColumn::MilestoneType => nonempty_fit(&t.deliverable),
        DisplayColumn::BarColor => t.bar_color.map(hex_color).map(|text| (text, false)),
        DisplayColumn::Recipients => {
            let (text, cut) = recipient_names(p, t.id);
            if text.is_empty() { None } else { Some((text, cut)) }
        }
        DisplayColumn::Status => {
            if t.status == TaskStatus::NotStarted {
                None
            } else {
                Some(fit_text(t.status.label()))
            }
        }
    }
}

fn nonempty_fit(raw: &str) -> Option<(String, bool)> {
    if raw.trim().is_empty() {
        return None;
    }
    let fitted = fit_text(raw);
    if fitted.0.is_empty() { None } else { Some(fitted) }
}

/// One line, cut at [`RESOURCE_COLUMN_CHARS`]. The bool is true when characters were dropped.
fn fit_text(raw: &str) -> (String, bool) {
    let mut flat = String::new();
    let mut gap = false;
    for c in raw.chars() {
        if c.is_whitespace() {
            gap = !flat.is_empty();
            continue;
        }
        if gap {
            flat.push(' ');
            gap = false;
        }
        flat.push(c);
    }
    let mut count = 0usize;
    let mut end = flat.len();
    for (i, _) in flat.char_indices() {
        if count == RESOURCE_COLUMN_CHARS {
            end = i;
            break;
        }
        count += 1;
    }
    let Some(piece) = flat.get(..end) else { return (String::new(), true) };
    (piece.to_string(), count < flat.chars().count())
}

fn hex_color([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Work-resource names on tasks that wait for `task` (a link or a milestone membership).
fn recipient_names(p: &Project, task: TaskId) -> (String, bool) {
    let mut text = String::new();
    let mut truncated = false;
    for other in &p.tasks {
        let waits =
            other.predecessors.iter().any(|d| d.predecessor == TaskRef::Local(task)) || other.members.contains(&TaskRef::Local(task));
        if !waits {
            continue;
        }
        for a in &p.assignments {
            if a.task != other.id {
                continue;
            }
            let Some(r) = p.resource(a.resource) else { continue };
            if r.kind != ResourceType::Work || r.name.is_empty() {
                continue;
            }
            if !append_limited(&mut text, &r.name, RESOURCE_COLUMN_CHARS) {
                truncated = true;
                break;
            }
        }
        if truncated {
            break;
        }
    }
    (text, truncated)
}

fn write_text_alias(w: &mut Writer, slot: Slot, alias: &str) {
    let Some(fid) = codes::field_id(slot) else { return };
    w.open("ExtendedAttribute");
    w.leaf("FieldID", fid);
    w.leaf("FieldName", slot.field_name());
    w.leaf("CFType", codes::cf_type_code(CustomFieldKind::Text));
    w.leaf("ElemType", 20);
    w.leaf("UserDef", 1);
    w.leaf("Alias", alias);
    w.close("ExtendedAttribute");
}

fn write_text_value(w: &mut Writer, fid: u32, text: &str) {
    w.open("ExtendedAttribute");
    w.leaf("FieldID", fid);
    w.leaf("Value", text);
    w.close("ExtendedAttribute");
}

fn custom_text(value: &CustomValue) -> Option<&str> {
    match value {
        CustomValue::Text(text) => Some(text),
        _ => None,
    }
}

fn write_display(w: &mut Writer, fid: u32, p: &Project, t: &Task, column: DisplayColumn, note: &mut impl FnMut(&'static str)) {
    let Some((text, cut)) = display_value(p, t, column) else { return };
    if text.is_empty() {
        return;
    }
    if cut {
        note("a text column was shortened to 255 characters");
    }
    write_text_value(w, fid, &text);
}

fn used_planner_fields(p: &Project) -> Vec<codes::PlannerField> {
    codes::PlannerField::ALL
        .into_iter()
        .filter(|field| p.tasks.iter().any(|t| planner_entries(t).iter().any(|(f, _)| f == field)))
        .collect()
}

fn planner_entries(t: &Task) -> Vec<(codes::PlannerField, String)> {
    let mut out = Vec::new();
    let date = |d: DateTime| codes::datetime_text(d);
    if let Some(d) = t.bounds.start_earliest {
        out.push((codes::PlannerField::StartEarliest, date(d)));
    }
    if let Some(d) = t.bounds.start_latest {
        out.push((codes::PlannerField::StartLatest, date(d)));
    }
    if let Some(d) = t.bounds.finish_earliest {
        out.push((codes::PlannerField::FinishEarliest, date(d)));
    }
    if let Some(d) = t.bounds.finish_latest {
        out.push((codes::PlannerField::FinishLatest, date(d)));
    }
    if t.bounds.start_latest_fixed {
        out.push((codes::PlannerField::StartLatestFixed, "1".into()));
    }
    if t.bounds.finish_latest_fixed {
        out.push((codes::PlannerField::FinishLatestFixed, "1".into()));
    }
    if t.fills_group {
        out.push((codes::PlannerField::FillsGroup, "1".into()));
    }
    if let Some(pct) = t.duration_percent.filter(|n| n.is_finite()) {
        out.push((codes::PlannerField::PercentOfGroup, pct.to_string()));
    }
    if let Some(mark) = t.row_mark {
        out.push((codes::PlannerField::RowMark, mark.token().into()));
    }
    if !t.mark_note.trim().is_empty() {
        out.push((codes::PlannerField::MarkNote, t.mark_note.clone()));
    }
    if t.status != TaskStatus::NotStarted {
        out.push((codes::PlannerField::Status, t.status.token().into()));
    }
    out
}

fn task(
    w: &mut Writer,
    p: &Project,
    row: usize,
    t: &Task,
    slots: &HashMap<CustomFieldId, (u32, CustomFieldKind)>,
    resource_field: Option<Slot>,
    columns: &PlannerColumns,
    profile: Profile,
    note: &mut impl FnMut(&'static str),
) {
    let s = &p.settings;
    w.open("Task");
    w.leaf("UID", t.id.0);
    w.leaf("ID", row + 1);
    w.leaf("Name", &t.name);
    // Not in the 2007 schema: named after the Task.Active and Task.Manual fields, before Type.
    if !t.active {
        w.leaf("Active", 0);
    }
    if t.mode == ScheduleMode::Manual {
        if profile == Profile::PlannerPremium {
            note("manually scheduled tasks were exported as automatically scheduled, keeping their scheduled start, finish and duration");
        } else {
            w.leaf("Manual", 1);
        }
    }
    w.leaf("Type", codes::task_type_code(t.task_type));
    w.leaf("WBS", p.wbs(row));
    w.leaf("OutlineNumber", p.wbs(row));
    w.leaf("OutlineLevel", t.outline_level);
    w.leaf("Priority", t.priority);
    let milestone = t.is_milestone();
    // The scheduled start is the given date. A milestone is one hour from that start unless a
    // different duration was typed. A zero-length milestone is still the start instant twice.
    let start = t.sched.start;
    let finish = if profile == Profile::PlannerPremium && milestone && t.sched.duration <= 0 { start } else { t.sched.finish };
    if let Some(v) = start {
        w.leaf("Start", codes::datetime_text(v));
    }
    if let Some(v) = finish {
        w.leaf("Finish", codes::datetime_text(v));
    }
    // The resolved duration. A leaf's stored duration is only the fallback; exporting it next to
    // the scheduled start and finish makes Microsoft Project collapse stretched tasks on recalc.
    let duration = if t.is_milestone() && t.sched.duration <= 0 { 0 } else { t.sched.duration.max(0) };
    w.leaf("Duration", codes::duration_text(duration));
    w.leaf("DurationFormat", codes::format_code(s.duration_unit, t.elapsed && !t.sched.is_summary, t.estimated));
    w.leaf("Work", codes::duration_text(t.sched.work));
    if let Some(v) = t.sched.stop {
        w.leaf("Stop", codes::datetime_text(v));
    }
    if let Some(v) = t.sched.resume {
        w.leaf("Resume", codes::datetime_text(v));
    }
    w.leaf("EffortDriven", u8::from(t.effort_driven));
    w.leaf("Recurring", u8::from(t.recurrence.is_some()));
    w.leaf("Estimated", u8::from(t.estimated));
    w.leaf("Milestone", u8::from(t.is_milestone()));
    w.leaf("Summary", u8::from(t.sched.is_summary));
    w.leaf("Critical", u8::from(t.sched.critical));
    if t.fixed_cost != 0.0 {
        w.leaf("FixedCost", t.fixed_cost);
    }
    w.leaf("PercentComplete", t.percent_complete);
    w.leaf("Cost", t.sched.cost);
    if let Some(v) = t.actual_start {
        w.leaf("ActualStart", codes::datetime_text(v));
    }
    if let Some(v) = t.actual_finish {
        w.leaf("ActualFinish", codes::datetime_text(v));
    }
    let (done, left) = progress_minutes(t, duration);
    w.leaf("ActualDuration", codes::duration_text(done));
    w.leaf("ActualWork", codes::duration_text(t.sched.actual_work));
    w.leaf("RemainingDuration", codes::duration_text(left));
    let calendar = t.calendar.map_or(-1, |c| i64::from(c.0));
    if profile == Profile::PlannerPremium {
        // A finish constraint (or a deadline the importer keeps as one) pins the finish and lets
        // the start fall back to the plan start, so the duration becomes the whole span.
        // As soon as possible is the other failure: Project recalculates and moves the start
        // back to the plan start, throwing away the calculated dates. Start-no-earlier-than at
        // the calculated start is a constraint both Project and Planner Premium keep.
        if t.constraint.kind != ConstraintKind::Asap || !t.bounds.is_empty() {
            note("constraints were left out; the calculated start is kept with start-no-earlier-than");
        }
        if t.deadline.is_some() || t.bounds.finish_latest.is_some() {
            note("deadlines were left out; Planner Premium does not import them");
        }
        if !t.sched.is_summary
            && let Some(when) = start
        {
            w.leaf("ConstraintType", codes::constraint_code(ConstraintKind::Snet));
            w.leaf("CalendarUID", calendar);
            w.leaf("ConstraintDate", codes::datetime_text(when));
            note("calculated starts were pinned with start-no-earlier-than");
        } else {
            w.leaf("ConstraintType", codes::constraint_code(ConstraintKind::Asap));
            w.leaf("CalendarUID", calendar);
        }
    } else {
        let native = native_constraint(t, note);
        w.leaf("ConstraintType", codes::constraint_code(native.kind));
        w.leaf("CalendarUID", calendar);
        if let Some(d) = native.date.filter(|_| native.kind.needs_date()) {
            w.leaf("ConstraintDate", codes::datetime_text(d));
        }
        if let Some(d) = native.deadline {
            w.leaf("Deadline", codes::datetime_text(d));
        }
    }
    if t.leveling_delay > 0 {
        let (value, format) = leveling_delay(t.leveling_delay, s.time.minutes_per_day);
        w.leaf("LevelingDelay", value);
        w.leaf("LevelingDelayFormat", format);
    }
    w.leaf("IgnoreResourceCalendar", u8::from(t.ignore_resource_calendars));
    if !t.notes.is_empty() {
        w.leaf("Notes", &t.notes);
    }
    for d in &t.predecessors {
        let TaskRef::Local(pred) = d.predecessor else {
            note("links to tasks in other projects were left out");
            continue;
        };
        w.open("PredecessorLink");
        w.leaf("PredecessorUID", pred.0);
        w.leaf("Type", codes::link_type_code(d.kind));
        w.leaf("CrossProject", 0);
        // LinkLag is in tenths of a minute (a percent lag in tenths of a percent).
        let (lag, format) = match d.lag {
            Lag::None => (0, codes::format_code(s.duration_unit, false, false)),
            Lag::Working(m) => (m.saturating_mul(10), codes::format_code(best_unit(m, &s.time), false, false)),
            Lag::Elapsed(m) => (m.saturating_mul(10), codes::format_code(best_unit(m, &s.time), true, false)),
            Lag::Percent(pc) => (i64::from(pc).saturating_mul(10), 19),
        };
        w.leaf("LinkLag", lag);
        w.leaf("LagFormat", format);
        w.close("PredecessorLink");
    }
    // A milestone is reached when its member tasks finish: links from each member to it.
    for m in &t.members {
        let TaskRef::Local(member) = *m else {
            note("links to tasks in other projects were left out");
            continue;
        };
        if member == t.id || t.predecessors.iter().any(|d| d.predecessor == TaskRef::Local(member)) {
            continue;
        }
        w.open("PredecessorLink");
        w.leaf("PredecessorUID", member.0);
        w.leaf("Type", codes::link_type_code(LinkType::FS));
        w.leaf("CrossProject", 0);
        w.leaf("LinkLag", 0);
        w.leaf("LagFormat", codes::format_code(s.duration_unit, false, false));
        w.close("PredecessorLink");
    }
    for (field, value) in &t.custom {
        let Some((fid, kind)) = slots.get(field) else { continue };
        if profile == Profile::PlannerPremium && custom_text(value).is_some_and(|text| text.trim().is_empty()) {
            continue;
        }
        let text = match value {
            CustomValue::Text(s) => s.clone(),
            CustomValue::Number(n) => n.to_string(),
            CustomValue::Date(d) => codes::datetime_text(*d),
            CustomValue::Duration(m) => codes::duration_text(*m),
            CustomValue::Flag(b) => u8::from(*b).to_string(),
        };
        w.open("ExtendedAttribute");
        w.leaf("FieldID", fid);
        w.leaf("Value", text);
        if *kind == CustomFieldKind::Duration {
            w.leaf("DurationFormat", codes::format_code(s.duration_unit, false, false));
        }
        w.close("ExtendedAttribute");
    }
    if profile == Profile::PlannerPremium {
        for f in &p.custom_fields {
            if f.kind != CustomFieldKind::Text {
                continue;
            }
            let Some(column) = known_column(&f.name) else { continue };
            if t.custom.get(&f.id).is_some_and(|value| custom_text(value).is_some_and(|text| !text.trim().is_empty())) {
                continue;
            }
            let Some((fid, _)) = slots.get(&f.id) else { continue };
            write_display(w, *fid, p, t, column, note);
        }
        if let Some(slot) = columns.notes
            && let Some(fid) = codes::field_id(slot)
            && let Some((text, cut)) = nonempty_fit(&t.notes)
        {
            if cut {
                note("task notes were shortened to fit the Notes column");
            }
            write_text_value(w, fid, &text);
        }
        for (slot, column) in &columns.extras {
            let Some(fid) = codes::field_id(*slot) else { continue };
            write_display(w, fid, p, t, *column, note);
        }
    }
    if profile != Profile::PlannerPremium {
        for (field, value) in planner_entries(t) {
            let Some(fid) = codes::field_id(field.slot()) else { continue };
            w.open("ExtendedAttribute");
            w.leaf("FieldID", fid);
            w.leaf("Value", value);
            w.close("ExtendedAttribute");
        }
    }
    if let Some(slot) = resource_field
        && let Some(fid) = codes::field_id(slot)
    {
        let (text, truncated) = assigned_names(p, t.id);
        if !text.is_empty() {
            if truncated {
                note("assigned names were shortened to fit the Resources column");
            }
            w.open("ExtendedAttribute");
            w.leaf("FieldID", fid);
            w.leaf("Value", text);
            w.close("ExtendedAttribute");
        }
    }
    for (n, i) in &t.interim {
        let Some((start_id, finish_id)) = codes::interim_ids(*n) else { continue };
        for (fid, v) in [(start_id, i.start), (finish_id, i.finish)] {
            w.open("ExtendedAttribute");
            w.leaf("FieldID", fid);
            w.leaf("Value", codes::datetime_text(v));
            w.close("ExtendedAttribute");
        }
    }
    let baselines = t.baseline.iter().map(|b| (0u8, b)).chain(t.baselines.iter().map(|(n, b)| (*n, b)));
    for (n, b) in baselines {
        w.open("Baseline");
        w.leaf("Number", n);
        w.leaf("Interim", 0);
        w.leaf("Start", codes::datetime_text(b.start));
        w.leaf("Finish", codes::datetime_text(b.finish));
        w.leaf("Duration", codes::duration_text(b.duration));
        w.leaf("DurationFormat", codes::format_code(s.duration_unit, false, false));
        w.leaf("Work", codes::duration_text(b.work));
        w.leaf("Cost", b.cost);
        w.close("Baseline");
    }
    if profile == Profile::PlannerPremium {
        write_planner_bucket(w, p, row, t, note);
    }
    w.close("Task");
}

/// The bucket the schedule update should set after import. A column that is not one of the four
/// Planner names is recorded so the send can say which tasks were left where Planner put them.
fn write_planner_bucket(w: &mut Writer, p: &Project, row: usize, t: &Task, note: &mut impl FnMut(&'static str)) {
    if let Some(place) = crate::planner_bucket::placement(p, row) {
        if let Some(bucket) = place.bucket {
            w.leaf("PlannerBucket", bucket);
        } else if let Some(column) = place.unmapped.as_deref() {
            w.leaf("PlannerBucketGap", column);
            note("a Task Board column has no Planner bucket; those tasks stay in the bucket Planner gives them");
        }
    }
    // The stored id is how an update finds the row. It is written whether or not the task has a bucket.
    if let Some(id) = p.planner_tasks.get(&t.id)
        && crate::planner_ids::is_guid(id)
    {
        w.leaf("PlannerTaskId", id);
    }
}
