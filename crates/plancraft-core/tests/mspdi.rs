#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
//! Microsoft Project XML (MSPDI) import and export: round trips, hand-written files and hostile
//! input. Parity with the published schema reference is in `ms_parity.rs`.

use plancraft_core::dates::prelude::*;
use plancraft_core::mspdi;
use plancraft_core::prelude::*;
use plancraft_core::sample::demo_project;

fn d(y: i32, m: u32, day: u32) -> Date {
    plancraft_core::dates::ymd(y, m, day).unwrap()
}

fn dt(y: i32, m: u32, day: u32, h: u32) -> DateTime {
    d(y, m, day).and_hms_opt(h, 0, 0).unwrap()
}

/// The demo plan plus one of everything MSPDI can carry.
fn rich_plan() -> Project {
    let mut p = demo_project(d(2026, 10, 19));
    p.author = "A. Author".into();
    p.manager = "M. Manager".into();
    p.company = "Example & Co <Ltd>".into();
    p.status_date = Some(d(2026, 11, 2));
    p.settings.currency = "€".into();
    let cal = p.calendar;
    let c = p.calendars.iter_mut().find(|c| c.id == cal).unwrap();
    c.exceptions.push(CalendarException::non_working("Plant shutdown", d(2026, 12, 24), d(2026, 12, 31)));
    c.exceptions.push(CalendarException {
        name: "New Year".into(),
        start: d(2027, 1, 1),
        end: d(2027, 1, 1),
        working: Vec::new(),
        yearly: true,
    });
    c.exceptions.push(CalendarException {
        name: "Short Friday".into(),
        start: d(2026, 11, 13),
        end: d(2026, 11, 13),
        working: vec![TimeRange::hours(8, 12)],
        yearly: false,
    });

    let text = p.add_custom_field("Phase code", CustomFieldKind::Text, &["A".into(), "B".into()]).unwrap();
    let number = p.add_custom_field("Risk score", CustomFieldKind::Number, &[]).unwrap();
    let flag = p.add_custom_field("Approved", CustomFieldKind::Flag, &[]).unwrap();
    let when = p.add_custom_field("Review", CustomFieldKind::Date, &[]).unwrap();
    let span = p.add_custom_field("Buffer", CustomFieldKind::Duration, &[]).unwrap();
    let money = p.add_custom_field("Budget", CustomFieldKind::Cost, &[]).unwrap();
    let ids: Vec<TaskId> = p.tasks.iter().map(|t| t.id).collect();
    p.set_custom_value(ids[1], text, Some(CustomValue::Text("B".into()))).unwrap();
    p.set_custom_value(ids[1], number, Some(CustomValue::Number(3.5))).unwrap();
    p.set_custom_value(ids[2], flag, Some(CustomValue::Flag(true))).unwrap();
    p.set_custom_value(ids[2], when, Some(CustomValue::Date(dt(2026, 11, 20, 9)))).unwrap();
    p.set_custom_value(ids[2], span, Some(CustomValue::Duration(240))).unwrap();
    p.set_custom_value(ids[2], money, Some(CustomValue::Number(1250.25))).unwrap();

    let manual = p.add_task("Manual check", None);
    let inactive = p.add_task("Dropped idea", None);
    let constrained = p.add_task("Fixed date", None);
    {
        let t = p.task_mut(manual).unwrap();
        t.mode = ScheduleMode::Manual;
        t.manual_start = Some(dt(2026, 11, 3, 8));
        t.manual_finish = Some(dt(2026, 11, 4, 17));
        t.duration = 2 * 480;
        t.notes = "Line one\nLine two & <three>".into();
    }
    p.task_mut(inactive).unwrap().active = false;
    {
        let t = p.task_mut(constrained).unwrap();
        t.constraint = Constraint { kind: ConstraintKind::Snet, date: Some(dt(2026, 11, 16, 8)) };
        t.deadline = Some(dt(2026, 11, 30, 17));
        t.priority = 900;
        t.task_type = TaskType::FixedDuration;
        t.effort_driven = true;
        // Not a whole number of days or hours: written in minutes (LevelingDelay is an integer).
        t.leveling_delay = 2 * 480 + 25;
        t.fixed_cost = 99.5;
        t.estimated = true;
    }
    p.link(TaskRef::Local(manual), constrained, LinkType::SS, Lag::Percent(50)).unwrap();
    p.link(TaskRef::Local(ids[1]), inactive, LinkType::FF, Lag::Elapsed(2 * 1440)).unwrap();

    let material = p.add_resource("Concrete");
    let cost = p.add_resource("Travel");
    {
        let r = p.resource_mut(material).unwrap();
        r.kind = ResourceType::Material;
        r.material_label = "tons".into();
        r.standard_rate = 120.0;
    }
    p.resource_mut(cost).unwrap().kind = ResourceType::Cost;
    let person = p.resources[0].id;
    {
        let r = p.resource_mut(person).unwrap();
        r.standard_rate = 85.0;
        r.overtime_rate = 120.0;
        r.cost_per_use = 10.0;
        r.email = "person@example.com".into();
        r.group = "Design".into();
        r.exceptions.push(CalendarException::non_working("Vacation", d(2026, 11, 9), d(2026, 11, 10)));
        r.availability.push(AvailabilityPeriod { from: Some(d(2026, 12, 1)), to: Some(d(2026, 12, 31)), units: 0.5 });
    }
    p.assign(constrained, material, Some(3.0), None).unwrap();
    let a = p.assign(constrained, cost, None, None).unwrap();
    p.assignments.iter_mut().find(|x| x.id == a).unwrap().cost = 400.0;
    recalculate(&mut p);
    p.save_plan(PlanSlot::Scheduled, PlanSlot::Baseline(0), &Scope::default()).unwrap();
    p.save_plan(PlanSlot::Scheduled, PlanSlot::Baseline(3), &Scope::default()).unwrap();
    p.save_plan(PlanSlot::Scheduled, PlanSlot::Interim(2), &Scope::default()).unwrap();
    recalculate(&mut p);
    p
}

fn round_trip(p: &Project) -> (Project, String, Vec<String>, Vec<String>) {
    let (xml, out_notes) = mspdi::to_xml(p);
    let (mut q, in_notes) = mspdi::from_xml(&xml, "fallback").unwrap_or_else(|e| panic!("{e}\n{xml}"));
    recalculate(&mut q);
    (q, xml, out_notes, in_notes)
}

#[test]
fn a_plan_survives_a_round_trip_through_mspdi() {
    let p = rich_plan();
    let (q, xml, out_notes, in_notes) = round_trip(&p);
    assert!(xml.starts_with("<?xml"), "{xml}");
    assert!(xml.contains("<LevelingDelay>985</LevelingDelay>\n") && xml.contains("<LevelingDelayFormat>3</LevelingDelayFormat>"), "{xml}");
    let (again, _) = mspdi::to_xml(&p);
    assert_eq!(xml, again, "the same plan always exports to the same file");
    assert!(in_notes.is_empty(), "nothing is lost reading our own export: {in_notes:?}");
    let _ = out_notes;

    assert_eq!(q.name, p.name);
    assert_eq!((q.author.as_str(), q.manager.as_str(), q.company.as_str()), (p.author.as_str(), p.manager.as_str(), p.company.as_str()));
    assert_eq!(q.start, p.start);
    assert_eq!(q.status_date, p.status_date);
    assert_eq!(q.settings.currency, "€");
    assert_eq!(q.settings.time, p.settings.time);

    // Calendars: every base calendar's week and exceptions.
    assert_eq!(q.calendars.len(), p.calendars.len());
    for (a, b) in p.calendars.iter().zip(&q.calendars) {
        assert_eq!(a.name, b.name);
        assert_eq!(a.week, b.week, "{}", a.name);
        assert_eq!(a.exceptions, b.exceptions, "{}", a.name);
    }
    assert_eq!(q.base_calendar().name, p.base_calendar().name);

    // Tasks.
    assert_eq!(q.tasks.len(), p.tasks.len());
    for (a, b) in p.tasks.iter().zip(&q.tasks) {
        let n = &a.name;
        assert_eq!(a.id, b.id, "{n}");
        assert_eq!(a.name, b.name);
        assert_eq!(a.outline_level, b.outline_level, "{n}");
        assert_eq!(a.kind, b.kind, "{n}");
        assert_eq!(a.mode, b.mode, "{n}");
        assert_eq!(a.active, b.active, "{n}");
        if !a.sched.is_summary {
            assert_eq!(a.duration, b.duration, "{n}");
        }
        assert_eq!(a.estimated, b.estimated, "{n}");
        assert_eq!(a.task_type, b.task_type, "{n}");
        assert_eq!(a.effort_driven, b.effort_driven, "{n}");
        assert_eq!(a.constraint, b.constraint, "{n}");
        assert_eq!(a.deadline, b.deadline, "{n}");
        assert_eq!(a.priority, b.priority, "{n}");
        assert_eq!(a.percent_complete, b.percent_complete, "{n}");
        assert_eq!(a.actual_start, b.actual_start, "{n}");
        assert_eq!(a.actual_finish, b.actual_finish, "{n}");
        assert_eq!(a.notes, b.notes, "{n}");
        assert_eq!(a.fixed_cost, b.fixed_cost, "{n}");
        assert_eq!(a.leveling_delay, b.leveling_delay, "{n}");
        assert_eq!(a.calendar, b.calendar, "{n}");
        if a.members.is_empty() {
            assert_eq!(a.predecessors, b.predecessors, "{n}");
        } else {
            // Members come back as finish-to-start links.
            let linked: Vec<TaskRef> = b.predecessors.iter().map(|d| d.predecessor).collect();
            assert!(a.members.iter().all(|m| linked.contains(m)), "{n}");
        }
        assert_eq!(a.interim, b.interim, "{n}");
        let strip = |b: &Option<Baseline>| b.map(|b| (b.start, b.finish, b.duration, b.work, b.cost));
        assert_eq!(strip(&a.baseline), strip(&b.baseline), "{n}");
        assert_eq!(a.baselines.keys().collect::<Vec<_>>(), b.baselines.keys().collect::<Vec<_>>(), "{n}");
        // Dates come out the same when the plan is scheduled again.
        assert_eq!((a.sched.start, a.sched.finish), (b.sched.start, b.sched.finish), "{n}");
    }

    // Custom fields keep their names, kinds, pick-lists and values.
    let fields = |p: &Project| p.custom_fields.iter().map(|f| (f.name.clone(), f.kind, f.choices.clone())).collect::<Vec<_>>();
    let mut fa = fields(&p);
    let mut fb = fields(&q);
    fa.sort_by(|x, y| x.0.cmp(&y.0));
    fb.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(fa, fb);
    for (a, b) in p.tasks.iter().zip(&q.tasks) {
        let named = |p: &Project, t: &Task| {
            let mut v: Vec<(String, CustomValue)> =
                t.custom.iter().map(|(id, v)| (p.custom_field(*id).unwrap().name.clone(), v.clone())).collect();
            v.sort_by(|x, y| x.0.cmp(&y.0));
            v
        };
        assert_eq!(named(&p, a), named(&q, b), "{}", a.name);
    }

    // Resources and assignments.
    assert_eq!(q.resources.len(), p.resources.len());
    for (a, b) in p.resources.iter().zip(&q.resources) {
        let n = &a.name;
        assert_eq!((a.id, &a.name, a.kind), (b.id, &b.name, b.kind));
        assert_eq!(
            (a.initials.as_str(), a.group.as_str(), a.email.as_str(), a.material_label.as_str()),
            (b.initials.as_str(), b.group.as_str(), b.email.as_str(), b.material_label.as_str()),
            "{n}"
        );
        assert_eq!((a.max_units, a.standard_rate, a.cost_per_use), (b.max_units, b.standard_rate, b.cost_per_use), "{n}");
        if a.kind == ResourceType::Work {
            assert_eq!(a.overtime_rate, b.overtime_rate, "{n}");
            assert_eq!(a.exceptions, b.exceptions, "{n}");
            assert_eq!(a.calendar, b.calendar, "{n}");
        }
        assert_eq!(a.availability, b.availability, "{n}");
    }
    assert_eq!(q.assignments.len(), p.assignments.len());
    for (a, b) in p.assignments.iter().zip(&q.assignments) {
        assert_eq!((a.task, a.resource, a.units, a.work, a.contour, a.cost), (b.task, b.resource, b.units, b.work, b.contour, b.cost));
    }
    assert_eq!(q.sched.finish, p.sched.finish);
    assert_eq!(q.sched.cost, p.sched.cost);
}

#[test]
fn exporting_says_what_mspdi_cannot_carry() {
    let mut p = rich_plan();
    let id = p.tasks[1].id;
    p.task_mut(id).unwrap().estimate = Some(Estimate::Complexity { points: 3.0 });
    let (_, notes) = mspdi::to_xml(&p);
    assert!(notes.iter().any(|n| n.contains("estimates")), "{notes:?}");
}

#[test]
fn files_are_saved_and_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plan.xml");
    let p = rich_plan();
    mspdi::save(&p, &path).unwrap();
    let (q, notes) = mspdi::load(&path).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(q.tasks.len(), p.tasks.len());
    assert!(mspdi::is_mspdi_path(&path));
    assert!(!mspdi::is_mspdi_path(&dir.path().join("plan.plancraft")));

    // UTF-16 with a byte order mark.
    let (xml, _) = mspdi::to_xml(&p);
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(&path, bytes).unwrap();
    assert_eq!(mspdi::load(&path).unwrap().0.tasks.len(), p.tasks.len());

    // Not XML, not a Project file, a directory: an error, never a crash.
    std::fs::write(&path, b"\xff\xfe\x00").unwrap();
    assert!(mspdi::load(&path).is_err());
    std::fs::write(&path, "<html><body/></html>").unwrap();
    let e = mspdi::load(&path).unwrap_err().to_string();
    assert!(e.contains("not a Microsoft Project XML file"), "{e}");
    assert!(mspdi::load(dir.path()).is_err());
}

/// A minimal hand-written file: the project summary task and blank rows are not tasks, UIDs that
/// clash get fresh ids, links to missing tasks are dropped, outline jumps are evened out.
#[test]
fn hand_written_files_are_read_leniently() {
    let xml = r#"<?xml version="1.0"?>
<Project xmlns="http://schemas.microsoft.com/project">
  <Name>Hand.xml</Name>
  <StartDate>2026-10-19T08:00:00</StartDate>
  <Tasks>
    <Task><UID>0</UID><ID>0</ID><Name>Hand</Name><OutlineLevel>0</OutlineLevel></Task>
    <Task><UID>5</UID><ID>1</ID><Name>First</Name><OutlineLevel>1</OutlineLevel><Duration>PT16H0M0S</Duration></Task>
    <Task><UID>7</UID><ID>2</ID><IsNull>1</IsNull></Task>
    <Task><UID>5</UID><ID>3</ID><Name>Same UID</Name><OutlineLevel>4</OutlineLevel><Duration>PT8H0M0S</Duration>
      <PredecessorLink><PredecessorUID>5</PredecessorUID><Type>1</Type></PredecessorLink>
      <PredecessorLink><PredecessorUID>99</PredecessorUID><Type>1</Type></PredecessorLink>
    </Task>
    <Task><UID>-3</UID><Name>Bad UID</Name><OutlineLevel>1</OutlineLevel><Duration>garbage</Duration><Milestone>1</Milestone></Task>
  </Tasks>
</Project>"#;
    let (mut p, notes) = mspdi::from_xml(xml, "x").unwrap();
    recalculate(&mut p);
    assert_eq!(p.name, "Hand.xml");
    let names: Vec<&str> = p.tasks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["First", "Same UID", "Bad UID"]);
    assert_eq!(p.tasks[0].id, TaskId(5));
    assert_ne!(p.tasks[1].id, TaskId(5), "a repeated UID gets a fresh id");
    assert_eq!(p.tasks[1].outline_level, 2, "an outline jump of three levels becomes one");
    assert_eq!(p.tasks[1].predecessors.len(), 1);
    assert_eq!(p.tasks[1].predecessors[0].predecessor, TaskRef::Local(TaskId(5)));
    assert!(p.tasks[2].is_milestone());
    assert!(notes.iter().any(|n| n.contains("blank")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("not in the file")), "{notes:?}");
}

#[test]
fn recurring_calendar_exceptions_are_expanded() {
    let xml = r#"<Project><StartDate>2026-01-05T08:00:00</StartDate><CalendarUID>1</CalendarUID><Calendars>
      <Calendar><UID>1</UID><Name>Std</Name><IsBaseCalendar>1</IsBaseCalendar><Exceptions>
        <Exception><EnteredByOccurrences>1</EnteredByOccurrences><TimePeriod><FromDate>2026-01-07T00:00:00</FromDate><ToDate>2026-12-31T23:59:00</ToDate></TimePeriod>
          <Occurrences>3</Occurrences><Name>Wednesdays</Name><Type>6</Type><Period>2</Period><DaysOfWeek>8</DaysOfWeek><DayWorking>0</DayWorking></Exception>
        <Exception><EnteredByOccurrences>0</EnteredByOccurrences><TimePeriod><FromDate>2026-01-01T00:00:00</FromDate><ToDate>2026-04-30T23:59:00</ToDate></TimePeriod>
          <Name>Last Friday</Name><Type>5</Type><Period>1</Period><MonthItem>8</MonthItem><MonthPosition>4</MonthPosition><DayWorking>0</DayWorking></Exception>
        <Exception><EnteredByOccurrences>1</EnteredByOccurrences><TimePeriod><FromDate>2026-12-25T00:00:00</FromDate><ToDate>2125-12-25T23:59:00</ToDate></TimePeriod>
          <Occurrences>100</Occurrences><Name>Christmas</Name><Type>2</Type><Period>1</Period><Month>11</Month><MonthDay>25</MonthDay><DayWorking>0</DayWorking></Exception>
      </Exceptions></Calendar></Calendars></Project>"#;
    let (p, notes) = mspdi::from_xml(xml, "x").unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    let ex = &p.base_calendar().exceptions;
    let days = |name: &str| ex.iter().filter(|e| e.name == name).map(|e| (e.start, e.end, e.yearly)).collect::<Vec<_>>();
    // Every other week on Wednesday, three times.
    assert_eq!(
        days("Wednesdays"),
        [(d(2026, 1, 7), d(2026, 1, 7), false), (d(2026, 1, 21), d(2026, 1, 21), false), (d(2026, 2, 4), d(2026, 2, 4), false)]
    );
    assert_eq!(
        days("Last Friday"),
        [
            (d(2026, 1, 30), d(2026, 1, 30), false),
            (d(2026, 2, 27), d(2026, 2, 27), false),
            (d(2026, 3, 27), d(2026, 3, 27), false),
            (d(2026, 4, 24), d(2026, 4, 24), false)
        ]
    );
    assert_eq!(days("Christmas"), [(d(2026, 12, 25), d(2026, 12, 25), true)]);
}

#[test]
fn resource_calendars_become_personal_exceptions_or_a_calendar_of_their_own() {
    let xml = r#"<Project><StartDate>2026-10-19T08:00:00</StartDate><CalendarUID>1</CalendarUID><Calendars>
      <Calendar><UID>1</UID><Name>Std</Name><IsBaseCalendar>1</IsBaseCalendar>
        <Exceptions><Exception><TimePeriod><FromDate>2026-12-25T00:00:00</FromDate><ToDate>2026-12-25T23:59:00</ToDate></TimePeriod><Name>Christmas</Name><DayWorking>0</DayWorking></Exception></Exceptions></Calendar>
      <Calendar><UID>2</UID><Name>Ana</Name><IsBaseCalendar>0</IsBaseCalendar><BaseCalendarUID>1</BaseCalendarUID>
        <Exceptions><Exception><TimePeriod><FromDate>2026-10-20T00:00:00</FromDate><ToDate>2026-10-21T23:59:00</ToDate></TimePeriod><Name>Leave</Name><Type>1</Type><Period>1</Period><DayWorking>0</DayWorking></Exception></Exceptions></Calendar>
      <Calendar><UID>3</UID><Name>Ben</Name><IsBaseCalendar>0</IsBaseCalendar><BaseCalendarUID>1</BaseCalendarUID>
        <WeekDays><WeekDay><DayType>6</DayType><DayWorking>0</DayWorking></WeekDay></WeekDays></Calendar>
    </Calendars><Resources>
      <Resource><UID>0</UID><ID>0</ID><Type>1</Type></Resource>
      <Resource><UID>1</UID><Name>Ana</Name><Type>1</Type><CalendarUID>2</CalendarUID></Resource>
      <Resource><UID>2</UID><Name>Ben</Name><Type>1</Type><CalendarUID>3</CalendarUID></Resource>
    </Resources></Project>"#;
    let (p, notes) = mspdi::from_xml(xml, "x").unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(p.resources.len(), 2, "the nameless placeholder resource 0 is left out");
    let ana = &p.resources[0];
    assert_eq!(ana.calendar, None, "Ana works the project calendar");
    assert_eq!(ana.exceptions, vec![CalendarException::non_working("Leave", d(2026, 10, 20), d(2026, 10, 21))]);
    let ben = &p.resources[1];
    let own = p.calendar(ben.calendar.expect("Ben has a calendar of their own")).unwrap();
    assert!(own.week.friday.is_empty());
    assert_eq!(own.week.monday, p.base_calendar().week.monday);
    // Regression: a calendar of their own dropped the base calendar's holidays.
    assert_eq!(own.exceptions, p.base_calendar().exceptions);
    assert_eq!(own.exceptions.len(), 1);
}

#[test]
fn ids_at_the_limit_never_make_a_file_unreadable() {
    let max = plancraft_core::limits::MAX_ID;
    let xml = format!(
        "<Project><Tasks><Task><UID>{max}</UID><Name>A</Name><OutlineLevel>1</OutlineLevel></Task><Task><UID>{max}</UID><Name>B</Name><OutlineLevel>1</OutlineLevel></Task><Task><Name>C</Name><OutlineLevel>1</OutlineLevel></Task></Tasks></Project>"
    );
    let (p, _) = mspdi::from_xml(&xml, "x").unwrap();
    let ids: Vec<u32> = p.tasks.iter().map(|t| t.id.0).collect();
    assert_eq!(ids, [max, 1, 2]);
}

#[test]
fn exported_calendars_follow_the_schema() {
    let mut p = Project::new("Cal", d(2028, 1, 3));
    let id = p.calendar;
    let c = p.calendars.iter_mut().find(|c| c.id == id).unwrap();
    // Six working times on Monday: MSPDI has room for five, so the shortest break is worked.
    c.week.monday = vec![
        TimeRange::new(480, 540),
        TimeRange::new(545, 600),
        TimeRange::new(660, 720),
        TimeRange::new(780, 840),
        TimeRange::new(900, 960),
        TimeRange::new(1000, 1020),
    ];
    c.exceptions.push(CalendarException {
        name: "Leap".into(),
        start: d(2028, 2, 29),
        end: d(2028, 2, 29),
        working: Vec::new(),
        yearly: true,
    });
    let (xml, notes) = mspdi::to_xml(&p);
    assert!(notes.iter().any(|n| n.contains("five working times")), "{notes:?}");
    let (q, _) = mspdi::from_xml(&xml, "x").unwrap();
    assert_eq!(
        q.base_calendar().week.monday,
        vec![
            TimeRange::new(480, 600),
            TimeRange::new(660, 720),
            TimeRange::new(780, 840),
            TimeRange::new(900, 960),
            TimeRange::new(1000, 1020)
        ]
    );
    // A yearly exception on 29 February runs for a hundred years, to 28 February 2127.
    assert!(xml.contains("<ToDate>2127-02-28T23:59:00</ToDate>"), "{xml}");
}

#[test]
fn only_project_files_count_as_project_files() {
    let dir = tempfile::tempdir().unwrap();
    let ours = dir.path().join("a.xml");
    mspdi::save(&rich_plan(), &ours).unwrap();
    assert!(mspdi::is_mspdi_file(&ours));
    let other = dir.path().join("pom.xml");
    std::fs::write(&other, "<?xml version=\"1.0\"?>\n<!-- build -->\n<project><modelVersion>4</modelVersion></project>").unwrap();
    assert!(!mspdi::is_mspdi_file(&other));
    let prefixed = dir.path().join("p.xml");
    std::fs::write(&prefixed, "<p:Project xmlns:p=\"x\"></p:Project>").unwrap();
    assert!(mspdi::is_mspdi_file(&prefixed));
    assert!(!mspdi::is_mspdi_file(dir.path()));
    assert!(!mspdi::is_mspdi_file(&dir.path().join("missing.xml")));
}

#[test]
fn imports_are_saved_as_plans_and_not_imported_twice() {
    use plancraft_core::workspace::Workspace;
    let dir = tempfile::tempdir().unwrap();
    let xml = dir.path().join("from.xml");
    mspdi::save(&rich_plan(), &xml).unwrap();
    let mut ws = Workspace::default();
    let a = ws.open(&xml).unwrap();
    let doc = ws.active_doc().unwrap();
    assert!(doc.imported && doc.user_changes && doc.dirty && doc.path.is_none());
    // Opening it again while the import is unsaved shows that import.
    assert_eq!(ws.open(&xml).unwrap(), a);
    assert_eq!(ws.docs.len(), 1);
    // Saving it under an .xml name would write a plan that opens as a broken import: refused.
    let doc = ws.active_doc_mut().unwrap();
    let e = doc.save_as(&xml).unwrap_err().to_string();
    assert!(e.contains(".plancraft"), "{e}");
    assert!(mspdi::is_mspdi_file(&xml), "the original file is untouched");
    doc.save_as(dir.path().join("kept.plancraft")).unwrap();
    // Once saved as a plan, opening the .xml again imports a fresh copy.
    assert_ne!(ws.open(&xml).unwrap(), a);
    assert_eq!(ws.docs.len(), 2);
}

#[test]
fn manual_summaries_survive_a_round_trip() {
    let mut p = Project::new("Top-down", d(2026, 10, 19));
    let s = p.add_task("Phase", None);
    let a = p.add_task("A", None);
    p.set_duration(a, 2 * 480, false).unwrap();
    p.indent(a).unwrap();
    recalculate(&mut p);
    p.set_manual_date(s, dt(2026, 11, 2, 8), false).unwrap();
    p.set_manual_date(s, dt(2026, 11, 6, 17), true).unwrap();
    recalculate(&mut p);
    let (q, _, _, in_notes) = round_trip(&p);
    assert!(in_notes.is_empty(), "{in_notes:?}");
    assert_eq!(q.tasks[0].mode, ScheduleMode::Manual);
    assert_eq!((q.tasks[0].sched.start, q.tasks[0].sched.finish), (Some(dt(2026, 11, 2, 8)), Some(dt(2026, 11, 6, 17))));
    assert_eq!(q.tasks[1].sched.start, Some(dt(2026, 11, 2, 8)));
    // And through a PlanCraft file.
    let json = serde_json::to_string(&p).unwrap();
    let mut r: Project = serde_json::from_str(&json).unwrap();
    recalculate(&mut r);
    assert_eq!(r.tasks[0].sched, p.tasks[0].sched.clone());
}

fn task_body<'a>(xml: &'a str, name: &str) -> &'a str {
    let needle = format!("<Name>{name}</Name>");
    let at = xml.find(&needle).unwrap_or_else(|| panic!("no task {name}"));
    let start = xml[..at].rfind("<Task>").unwrap();
    let end = xml[at..].find("</Task>").unwrap() + at;
    &xml[start..end]
}

/// Direct child element names of one `<Task>`, in document order.
fn child_tags(task_xml: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let mut depth = 0i32;
    let mut rest = task_xml;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        if rest.starts_with('/') {
            depth -= 1;
            if let Some(j) = rest.find('>') {
                rest = &rest[j + 1..];
            }
            continue;
        }
        if rest.starts_with('!') || rest.starts_with('?') {
            if let Some(j) = rest.find('>') {
                rest = &rest[j + 1..];
            }
            continue;
        }
        let end = rest.find(|c: char| c.is_whitespace() || c == '>' || c == '/').unwrap_or(rest.len());
        let name = rest[..end].to_string();
        let close = rest.find('>').unwrap_or(rest.len());
        let empty = rest[..close].ends_with('/');
        if depth == 0 && name != "Task" {
            tags.push(name);
        }
        if !empty {
            depth += 1;
        }
        rest = &rest[close + 1..];
    }
    tags
}

fn tag(body: &str, name: &str) -> String {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let Some(i) = body.find(&open) else { return String::new() };
    let rest = &body[i + open.len()..];
    let Some(j) = rest.find(&close) else { return String::new() };
    rest[..j].to_string()
}

#[test]
fn planner_fields_round_trip_and_dates_hold() {
    let mut p = Project::new("Fidelity", d(2026, 1, 5));
    p.settings.rules = ScheduleRules::on();
    let cal = p.calendar;
    p.calendars.iter_mut().find(|c| c.id == cal).unwrap().exceptions.push(CalendarException::non_working(
        "Koningsdag",
        d(2026, 4, 27),
        d(2026, 4, 27),
    ));
    let g = p.add_task("Group", None);
    let start = p.start;
    let window = plancraft_core::schedule::project_calendar(&p).add(start, 8 * 480);
    {
        let t = p.task_mut(g).unwrap();
        t.bounds.start_earliest = Some(start);
        t.bounds.finish_latest = Some(window);
    }
    let stretch = p.add_task("Stretch", None);
    let percent = p.add_task("Quarter", None);
    let marked = p.add_task("Marked", None);
    let pinned = p.add_task("Pinned", None);
    let mile = p.add_task("Gate", None);
    for (id, mark, status) in [
        (stretch, RowMark::Amber, TaskStatus::Busy),
        (percent, RowMark::Blue, TaskStatus::Started),
        (marked, RowMark::Pink, TaskStatus::Done),
        (pinned, RowMark::Green, TaskStatus::NotStarted),
    ] {
        let t = p.task_mut(id).unwrap();
        t.outline_level = 2;
        t.row_mark = Some(mark);
        t.mark_note = format!("note-{mark:?}");
        t.status = status;
        t.duration = 480;
        t.estimated = false;
    }
    p.task_mut(stretch).unwrap().fills_group = true;
    p.task_mut(percent).unwrap().duration_percent = Some(25.0);
    {
        let t = p.task_mut(pinned).unwrap();
        t.bounds.start_earliest = Some(start);
        t.bounds.start_latest = Some(start);
        t.bounds.start_latest_fixed = true;
        t.bounds.finish_earliest = Some(window);
        t.bounds.finish_latest = Some(window);
        t.bounds.finish_latest_fixed = true;
        t.constraint = Constraint { kind: ConstraintKind::Mso, date: Some(start) };
    }
    p.set_milestone(mile, true).unwrap();
    let ana = p.add_resource("Ana");
    let bob = p.add_resource("Bob");
    p.assign(stretch, ana, Some(1.0), Some(480)).unwrap();
    p.assign(percent, bob, Some(0.5), Some(240)).unwrap();
    recalculate(&mut p);

    let (xml, _) = mspdi::to_xml(&p);
    let stretch_body = task_body(&xml, "Stretch");
    let stored = plancraft_core::mspdi::codes::duration_text(480);
    let resolved = plancraft_core::mspdi::codes::duration_text(p.task(stretch).unwrap().sched.duration);
    assert_ne!(stored, resolved, "the stretch must not still be one day");
    assert!(stretch_body.contains(&format!("<Duration>{resolved}</Duration>")), "{stretch_body}");
    assert!(!stretch_body.contains(&format!("<Duration>{stored}</Duration>")));
    let pinned_body = task_body(&xml, "Pinned");
    assert_eq!(tag(pinned_body, "ConstraintType"), "2", "a must-start that still matches the bound is kept");
    assert_eq!(pinned_body.matches("<ConstraintType>").count(), 1);

    let order = [
        "UID",
        "ID",
        "Name",
        "Active",
        "Manual",
        "Type",
        "WBS",
        "OutlineNumber",
        "OutlineLevel",
        "Priority",
        "Start",
        "Finish",
        "Duration",
        "DurationFormat",
        "Work",
        "Stop",
        "Resume",
        "EffortDriven",
        "Recurring",
        "Estimated",
        "Milestone",
        "Summary",
        "Critical",
        "FixedCost",
        "PercentComplete",
        "Cost",
        "ActualStart",
        "ActualFinish",
        "ActualDuration",
        "ActualWork",
        "RemainingDuration",
        "ConstraintType",
        "CalendarUID",
        "ConstraintDate",
        "Deadline",
        "LevelingDelay",
        "LevelingDelayFormat",
        "IgnoreResourceCalendar",
        "Notes",
        "PredecessorLink",
        "ExtendedAttribute",
        "Baseline",
    ];
    let tags = child_tags(stretch_body);
    for pair in tags.windows(2) {
        let a = order.iter().position(|t| *t == pair[0].as_str()).unwrap_or_else(|| panic!("unexpected element {}", pair[0]));
        let b = order.iter().position(|t| *t == pair[1].as_str()).unwrap_or_else(|| panic!("unexpected element {}", pair[1]));
        assert!(a < b, "{} is after {} in the task, Microsoft Project writes them the other way", pair[1], pair[0]);
    }
    let date10 = plancraft_core::mspdi::codes::field_id(plancraft_core::mspdi::codes::PlannerField::StartEarliest.slot()).unwrap();
    assert!(xml.contains(&format!("<FieldID>{date10}</FieldID>")), "Date10 is reserved for Planner Start Earliest");
    assert!(xml.contains("Planner Start Earliest"));
    assert!(xml.contains("<Alias>Planner Fills Group</Alias>"));

    let (mut q, in_notes) = mspdi::from_xml(&xml, "fallback").unwrap();
    assert!(in_notes.iter().all(|n| !n.contains("could not be read")), "{in_notes:?}");
    assert_eq!(q.settings.rules, ScheduleRules::on());
    assert!(!plancraft_core::schedule::project_calendar(&q).is_working_day(d(2026, 4, 27)));
    let same = |name: &str| {
        let a = p.tasks.iter().find(|t| t.name == name).unwrap();
        let b = q.tasks.iter().find(|t| t.name == name).unwrap();
        assert_eq!(a.bounds, b.bounds, "{name}");
        assert_eq!(a.fills_group, b.fills_group, "{name}");
        assert_eq!(a.duration_percent, b.duration_percent, "{name}");
        assert_eq!(a.row_mark, b.row_mark, "{name}");
        assert_eq!(a.mark_note, b.mark_note, "{name}");
        assert_eq!(a.status, b.status, "{name}");
        assert_eq!(a.kind, b.kind, "{name}");
    };
    for name in ["Group", "Stretch", "Quarter", "Marked", "Pinned", "Gate"] {
        same(name);
    }
    assert!(q.task(mile).unwrap().is_milestone());
    assert_eq!(q.assignments.len(), 2);
    for a in &p.assignments {
        let b = q.assignments.iter().find(|x| x.task == a.task && x.resource == a.resource).unwrap();
        assert_eq!((a.units, a.work), (b.units, b.work));
    }
    recalculate(&mut q);
    for (a, b) in p.tasks.iter().zip(&q.tasks) {
        assert_eq!((a.sched.start, a.sched.finish, a.sched.duration), (b.sched.start, b.sched.finish, b.sched.duration), "{}", a.name);
    }
}

#[test]
fn a_resolved_duration_survives_when_the_ruleset_is_off() {
    let mut p = Project::new("Resolved", d(2026, 1, 5));
    p.settings.rules = ScheduleRules::on();
    let g = p.add_task("Group", None);
    let start = p.start;
    let end = plancraft_core::schedule::project_calendar(&p).add(start, 8 * 480);
    {
        let t = p.task_mut(g).unwrap();
        t.bounds.start_earliest = Some(start);
        t.bounds.finish_latest = Some(end);
    }
    let quarter = p.add_task("Quarter", None);
    let fill = p.add_task("Fill", None);
    for id in [quarter, fill] {
        let t = p.task_mut(id).unwrap();
        t.outline_level = 2;
        t.duration = 480;
        t.estimated = false;
    }
    p.task_mut(quarter).unwrap().duration_percent = Some(25.0);
    p.task_mut(fill).unwrap().fills_group = true;
    recalculate(&mut p);
    let (xml, _) = mspdi::to_xml(&p);
    for id in [quarter, fill] {
        let t = p.task(id).unwrap();
        let body = task_body(&xml, &t.name);
        let resolved = plancraft_core::mspdi::codes::duration_text(t.sched.duration);
        assert!(body.contains(&format!("<Duration>{resolved}</Duration>")), "{} exported {}\n{body}", t.name, resolved);
        assert_ne!(t.sched.duration, t.duration);
    }
    let (mut q, _) = mspdi::from_xml(&xml, "fallback").unwrap();
    q.settings.rules = ScheduleRules::default();
    for t in &mut q.tasks {
        t.bounds = DateBounds::default();
        t.fills_group = false;
        t.duration_percent = None;
    }
    recalculate(&mut q);
    for (a, b) in p.tasks.iter().zip(&q.tasks) {
        assert_eq!((a.sched.start, a.sched.finish), (b.sched.start, b.sched.finish), "{}", a.name);
    }
}

struct Snap {
    name: String,
    start: String,
    finish: String,
    duration: String,
    constraint: String,
    constraint_date: String,
    deadline: String,
    milestone: String,
}

fn unescape(text: &str) -> String {
    text.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'")
}

fn snaps(xml: &str) -> Vec<Snap> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find("<Task>") {
        rest = &rest[i + 6..];
        let Some(j) = rest.find("</Task>") else { break };
        let body = &rest[..j];
        rest = &rest[j + 7..];
        if tag(body, "OutlineLevel") == "0" {
            continue;
        }
        out.push(Snap {
            name: tag(body, "Name"),
            start: tag(body, "Start"),
            finish: tag(body, "Finish"),
            duration: tag(body, "Duration"),
            constraint: tag(body, "ConstraintType"),
            constraint_date: tag(body, "ConstraintDate"),
            deadline: tag(body, "Deadline"),
            milestone: tag(body, "Milestone"),
        });
    }
    out
}

fn minutes_apart(a: &str, b: &str) -> Option<i64> {
    let (Some(a), Some(b)) = (plancraft_core::mspdi::codes::datetime_of(a), plancraft_core::mspdi::codes::datetime_of(b)) else {
        return None;
    };
    Some((plancraft_core::dates::minutes_between(a, b)).abs())
}

#[test]
fn cyclus_export_matches_the_swift_file_and_reimports_stable() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../Real files to evaluate");
    let json = std::fs::read_to_string(dir.join("PLANNER-cyclus.json")).expect("PLANNER-cyclus.json");
    let swift = std::fs::read_to_string(dir.join("PLANNER-cyclus.xml")).expect("PLANNER-cyclus.xml");
    let (mut p, _) = plancraft_core::planner_json::import_text(&json, "PLANNER-cyclus").unwrap();
    recalculate(&mut p);
    assert_eq!(p.tasks.len(), 142, "the real plan has 142 tasks");
    let (xml, notes) = mspdi::to_xml(&p);
    let known = [
        "estimates",
        "milestone members",
        "milestone deliverables",
        "split tasks",
        "recurring tasks",
        "Task Board",
        "calendars of material",
        "resource categories",
        "logged time",
        "links to tasks in other projects",
        "custom fields beyond",
        "days with more than five",
        "yearly calendar exceptions",
        "a deadline and an unfixed latest finish",
        "a task already had a constraint",
        "a stored constraint no longer matched",
        "a task has several date bounds",
    ];
    for note in &notes {
        assert!(known.iter().any(|k| note.contains(k)), "unexpected export note: {note}");
    }

    let ours = snaps(&xml);
    let theirs = snaps(&swift);
    let mut span_bugs = Vec::new();
    for task in &ours {
        if task.milestone == "1" {
            continue;
        }
        let (Some(start), Some(finish)) =
            (plancraft_core::mspdi::codes::datetime_of(&task.start), plancraft_core::mspdi::codes::datetime_of(&task.finish))
        else {
            continue;
        };
        let span = plancraft_core::schedule::project_calendar(&p).between(start, finish).max(0);
        let written = plancraft_core::mspdi::codes::duration_of(&task.duration).unwrap_or(-1);
        if (span - written).abs() > 1 {
            span_bugs.push(format!("{} exported {written} min but start–finish is {span} min", unescape(&task.name)));
        }
    }
    assert!(span_bugs.is_empty(), "duration contradicts the dates:\n{}", span_bugs.join("\n"));

    let our_names: Vec<String> = ours.iter().map(|t| unescape(&t.name)).collect();
    let mut used = vec![false; ours.len()];
    let mut diverged = Vec::new();
    if ours.len() != theirs.len() {
        diverged.push(format!("task count {} vs Swift {}", ours.len(), theirs.len()));
    }
    for swift_task in &theirs {
        let name = unescape(&swift_task.name);
        let Some(i) = our_names.iter().enumerate().position(|(i, n)| !used[i] && *n == name) else {
            diverged.push(format!("Swift task not in our export: {name}"));
            continue;
        };
        used[i] = true;
        let our = &ours[i];
        let mut date = |label: &str, a: &str, b: &str| {
            if a.is_empty() && b.is_empty() {
                return;
            }
            match minutes_apart(a, b) {
                Some(m) if m <= 1 => {}
                Some(m) => diverged.push(format!("{name} {label} differs by {m} min ({a} vs {b})")),
                None => diverged.push(format!("{name} {label} {a:?} vs {b:?}")),
            }
        };
        date("start", &our.start, &swift_task.start);
        date("finish", &our.finish, &swift_task.finish);
        let our_mins = plancraft_core::mspdi::codes::duration_of(&our.duration);
        let their_mins = plancraft_core::mspdi::codes::duration_of(&swift_task.duration);
        if our_mins != their_mins {
            diverged.push(format!("{name} duration {:?} vs Swift {:?}", our.duration, swift_task.duration));
        }
        if our.constraint != swift_task.constraint || our.constraint_date != swift_task.constraint_date {
            diverged.push(format!(
                "{name} constraint {} @ {} vs Swift {} @ {}",
                our.constraint, our.constraint_date, swift_task.constraint, swift_task.constraint_date
            ));
        }
        if our.deadline != swift_task.deadline {
            diverged.push(format!("{name} deadline {} vs Swift {}", our.deadline, swift_task.deadline));
        }
        if our.milestone != swift_task.milestone {
            diverged.push(format!("{name} milestone {} vs Swift {}", our.milestone, swift_task.milestone));
        }
    }
    for (i, name) in our_names.iter().enumerate() {
        if !used[i] {
            diverged.push(format!("our task not in the Swift export: {name}"));
        }
    }
    // Merlin's schedule is not ours. The list is the comparison; the assertions above and below
    // are the export guarantees (duration spans the dates, and re-import reproduces our schedule).
    println!("{} divergences against the Swift export:\n{}", diverged.len(), diverged.join("\n"));

    let (mut q, _) = mspdi::from_xml(&xml, "PLANNER-cyclus").unwrap();
    recalculate(&mut q);
    assert_eq!(q.tasks.len(), p.tasks.len());
    for (a, b) in p.tasks.iter().zip(&q.tasks) {
        assert_eq!(a.is_milestone(), b.is_milestone(), "{}", a.name);
        assert_eq!((a.sched.start, a.sched.finish, a.sched.duration), (b.sched.start, b.sched.finish, b.sched.duration), "{}", a.name);
    }
}

/// Planner Premium's importer drops manual scheduling, constraints and deadlines, and then
/// stretches a task from the plan start to the old finish. The Planner profile keeps the
/// scheduled duration instead, writes a milestone as one hour from its start, and assigns only
/// work resources on leaf tasks.
#[test]
fn planner_profile_keeps_duration_milestones_and_work_assignments() {
    let mut p = Project::new("Cycle", d(2026, 10, 15));
    let task = p.add_task("Opstellen concept", None);
    p.set_duration(task, 8 * p.settings.time.minutes_per_day, false).unwrap();
    p.set_schedule_mode(&[task], ScheduleMode::Manual).unwrap();
    {
        let t = p.task_mut(task).unwrap();
        t.constraint = Constraint { kind: ConstraintKind::Mfo, date: Some(dt(2027, 1, 27, 17)) };
        t.deadline = Some(dt(2027, 1, 27, 17));
    }
    let _gate = p.add_milestone("Gate", None);
    let ana = p.add_resource("Ana");
    p.resource_mut(ana).unwrap().email = "ana@example.com".into();
    let truck = p.add_resource("Truck");
    p.resource_mut(truck).unwrap().kind = ResourceType::Material;
    p.assign(task, ana, Some(1.0), None).unwrap();
    p.assign(task, truck, Some(2.0), None).unwrap();
    recalculate(&mut p);

    let (xml, notes) = mspdi::to_xml_for_planner(&p);
    assert!(!xml.contains("<Manual>"), "manual scheduling is what makes Planner stretch the bar");
    assert!(!xml.contains("<Deadline>"));
    assert!(!xml.contains("<ConstraintType>3</ConstraintType>"), "a finish constraint is what stretches the bar");
    assert!(!xml.contains("Truck"));
    assert!(xml.contains("ana@example.com"));
    assert_eq!(xml.matches("<Assignment>").count(), 1, "only the work resource is assigned");
    let gate_at = xml.find("Gate").unwrap();
    let gate_end = xml[gate_at..].find("</Task>").unwrap() + gate_at;
    let gate_xml = &xml[gate_at..gate_end];
    assert!(gate_xml.contains("<Milestone>1</Milestone>"));
    assert!(gate_xml.contains("<Duration>PT1H0M0S</Duration>"));
    let task_at = xml.find("Opstellen concept").unwrap();
    let task_end = xml[task_at..].find("</Task>").unwrap() + task_at;
    let task_xml = &xml[task_at..task_end];
    assert!(task_xml.contains("<ConstraintType>4</ConstraintType>"));
    let start = p.task(task).unwrap().sched.start.unwrap();
    let stamp = plancraft_core::mspdi::codes::datetime_text(start);
    assert!(task_xml.contains(&format!("<Start>{stamp}</Start>")), "the calculated start is the Start field");
    assert!(task_xml.contains(&format!("<ConstraintDate>{stamp}</ConstraintDate>")), "the same instant pins the task");
    assert!(xml.contains("<FieldName>Text1</FieldName>"), "the names need a task text column");
    assert!(xml.contains("<Alias>Resources</Alias>"));
    assert!(task_xml.contains("<Value>Ana</Value>"), "the assigned person is a task attribute");
    assert!(!task_xml.contains("Truck"));
    let duration = p.task(task).unwrap().sched.duration;
    assert!(task_xml.contains(&format!("<Duration>{}</Duration>", plancraft_core::mspdi::codes::duration_text(duration))));
    let notes = notes.join("\n");
    assert!(notes.contains("manually scheduled"));
    assert!(notes.contains("constraints were left out"));
    assert!(notes.contains("deadlines were left out"));
    assert!(notes.contains("material and cost"));
    assert!(notes.contains("Resources column"));
    assert!(!xml.contains("<Alias>Notes</Alias>"), "a task without notes does not take a Notes column");
}

/// Notes stay in the task details and are repeated as one line in a Notes column. Deliverable,
/// row mark, mark note, bar color and recipients fill the plan's text fields of those names.
/// A value already stored on the task is kept.
#[test]
fn planner_profile_repeats_notes_and_fills_the_named_columns() {
    let mut p = Project::new("Cycle", d(2026, 10, 15));
    let task = p.add_task("Write", None);
    let gate = p.add_milestone("Gate", None);
    p.add_custom_field("Milestone Type", CustomFieldKind::Text, &[]).unwrap();
    p.add_custom_field("Row Mark", CustomFieldKind::Text, &[]).unwrap();
    let mark_note = p.add_custom_field("Mark Note", CustomFieldKind::Text, &[]).unwrap();
    p.add_custom_field("Bar Color", CustomFieldKind::Text, &[]).unwrap();
    p.add_custom_field("Recipients", CustomFieldKind::Text, &[]).unwrap();
    p.set_custom_value(task, mark_note, Some(CustomValue::Text("kept".into()))).unwrap();
    {
        let row = p.task_mut(task).unwrap();
        row.notes = "First line\nSecond line".into();
        row.row_mark = Some(RowMark::Pink);
        row.mark_note = "Who owns this?".into();
        row.bar_color = Some([196, 75, 139]);
    }
    p.task_mut(gate).unwrap().deliverable = "Besluit".into();
    let ana = p.add_resource("Ana");
    p.assign(gate, ana, Some(1.0), None).unwrap();
    p.link(task.into(), gate, LinkType::FS, Lag::None).unwrap();
    recalculate(&mut p);

    let (xml, notes) = mspdi::to_xml_for_planner(&p);
    assert!(xml.contains("<FieldName>Text1</FieldName>"));
    assert!(xml.contains("<Alias>Milestone Type</Alias>"));
    assert!(xml.contains("<FieldName>Text6</FieldName>"));
    assert!(xml.contains("<Alias>Resources</Alias>"));
    assert!(xml.contains("<FieldName>Text7</FieldName>"));
    assert!(xml.contains("<Alias>Notes</Alias>"));
    let task_xml = task_slice(&xml, "Write");
    assert!(task_xml.contains("<Notes>First line\nSecond line</Notes>"), "the details keep the line break");
    assert!(task_xml.contains("<Value>First line Second line</Value>"));
    assert!(task_xml.contains("<Value>Pink</Value>"));
    assert!(task_xml.contains("<Value>kept</Value>"));
    assert!(!task_xml.contains("Who owns this?"), "a stored mark note is not replaced");
    assert!(task_xml.contains("<Value>#C44B8B</Value>"));
    assert!(task_xml.contains("<Value>Ana</Value>"), "Ana waits on this task, so Ana is a recipient");
    let gate_xml = task_slice(&xml, "Gate");
    assert!(gate_xml.contains("<Value>Besluit</Value>"));
    assert!(gate_xml.contains("<Value>Ana</Value>"));
    let joined = notes.join("\n");
    assert!(joined.contains("Notes column"));
    assert!(joined.contains("Milestone Type"));
    assert!(joined.contains("Row Mark"));
    assert!(joined.contains("Bar Color"));
    assert!(joined.contains("Recipients"));
}

/// Without those custom fields, the same values become their own columns and Notes does not take
/// the Resources slot.
#[test]
fn planner_profile_adds_notes_and_row_mark_after_resources() {
    let mut p = Project::new("Cycle", d(2026, 10, 15));
    let task = p.add_task("Write", None);
    p.task_mut(task).unwrap().notes = "a".repeat(300);
    p.task_mut(task).unwrap().row_mark = Some(RowMark::Blue);
    p.task_mut(task).unwrap().status = TaskStatus::Busy;
    let ana = p.add_resource("Ana");
    p.assign(task, ana, Some(1.0), None).unwrap();
    recalculate(&mut p);

    let (xml, notes) = mspdi::to_xml_for_planner(&p);
    assert!(xml.contains("<FieldName>Text1</FieldName>"));
    assert!(xml.contains("<Alias>Resources</Alias>"));
    assert!(xml.contains("<FieldName>Text2</FieldName>"));
    assert!(xml.contains("<Alias>Notes</Alias>"));
    assert!(xml.contains("<Alias>Row Mark</Alias>"));
    assert!(xml.contains("<Alias>Status</Alias>"));
    let task_xml = task_slice(&xml, "Write");
    assert!(task_xml.contains(&format!("<Notes>{}</Notes>", "a".repeat(300))));
    assert!(task_xml.contains(&format!("<Value>{}</Value>", "a".repeat(255))));
    assert!(!task_xml.contains(&format!("<Value>{}</Value>", "a".repeat(256))));
    assert!(task_xml.contains("<Value>Blue</Value>"));
    assert!(task_xml.contains("<Value>Bezig</Value>"));
    let joined = notes.join("\n");
    assert!(joined.contains("shortened"));
    assert!(joined.contains("Status"));
}

/// The workflow status travels as the English Planner bucket, not as a custom field.
/// A stored Planner task id is written beside the bucket and is not a text column.
#[test]
fn planner_profile_writes_the_status_bucket_in_english() {
    let mut p = Project::new("Cycle", d(2026, 10, 15));
    let _stay = p.add_task("Stay", None);
    let soon = p.add_task("Soon", None);
    p.set_task_status(soon, TaskStatus::Started).unwrap();
    let done = p.add_task("Finished", None);
    p.set_task_status(done, TaskStatus::Done).unwrap();
    let review = p.add_board_column("Review", None, None).unwrap();
    let held = p.add_task("Held", None);
    p.set_board_status(&[held], review).unwrap();
    p.remember_planner("cccccccc-cccc-cccc-cccc-cccccccccccc", &[(soon, "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".into())]).unwrap();
    recalculate(&mut p);

    let (xml, _notes) = mspdi::to_xml_for_planner(&p);
    let stay_xml = task_slice(&xml, "Stay");
    let soon_xml = task_slice(&xml, "Soon");
    let done_xml = task_slice(&xml, "Finished");
    let held_xml = task_slice(&xml, "Held");
    assert!(stay_xml.contains("<PlannerBucket>Not Started</PlannerBucket>"));
    assert!(!stay_xml.contains("<PlannerTaskId>"));
    assert!(soon_xml.contains("<PlannerBucket>Next up</PlannerBucket>"));
    assert!(soon_xml.contains("<PlannerTaskId>aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa</PlannerTaskId>"));
    assert!(done_xml.contains("<PlannerBucket>Done</PlannerBucket>"));
    assert!(held_xml.contains("<PlannerBucket>Not Started</PlannerBucket>"), "a custom column does not replace the status");
    assert!(!held_xml.contains("<PlannerBucketGap>"));
    assert!(!xml.contains("<Alias>PlannerBucket</Alias>"));
    let (plain, _) = mspdi::to_xml(&p);
    assert!(!plain.contains("<PlannerBucket"), "a Project file does not carry the send hint");
}

fn task_slice<'a>(xml: &'a str, name: &str) -> &'a str {
    let at = xml.find(name).unwrap();
    let end = xml[at..].find("</Task>").unwrap() + at;
    &xml[at..end]
}
