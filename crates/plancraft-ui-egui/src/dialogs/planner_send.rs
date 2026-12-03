//! Send the open plan to Planner Premium. One button. Sign-in and the Tasks
//! tab happen in the browser; this window only says what is going on.

use std::sync::mpsc::{Receiver, TryRecvError};

use egui::{Context, RichText};

use plancraft_core::planner_ids::IncomingTask;
use plancraft_core::workspace::Workspace;

use crate::planner_send::{self, ListEvent, PlannerChoice, RowEvent, SendEvent, SendFail, SendStep};
use crate::theme;

pub struct PlannerSend {
    name: String,
    primed: bool,
    step: Option<SendStep>,
    project_id: String,
    url: String,
    schedule: String,
    tasks: Vec<String>,
    warnings: Vec<String>,
    error: Option<String>,
    done: bool,
    job: Option<Receiver<SendEvent>>,
    choices: Vec<PlannerChoice>,
    picked: Option<usize>,
    list_note: String,
    link_note: String,
    saved: String,
    list_job: Option<Receiver<ListEvent>>,
    link_job: Option<Receiver<RowEvent>>,
    rows: Vec<IncomingTask>,
    update_job: Option<Receiver<SendEvent>>,
    linked: Vec<(u32, String)>,
}

impl Default for PlannerSend {
    fn default() -> Self {
        Self {
            name: String::new(),
            primed: false,
            step: None,
            project_id: String::new(),
            url: String::new(),
            schedule: String::new(),
            tasks: Vec::new(),
            warnings: Vec::new(),
            error: None,
            done: false,
            job: None,
            choices: Vec::new(),
            picked: None,
            list_note: String::new(),
            link_note: String::new(),
            saved: String::new(),
            list_job: None,
            link_job: None,
            rows: Vec::new(),
            update_job: None,
            linked: Vec::new(),
        }
    }
}

impl PlannerSend {
    pub fn show(&mut self, ctx: &Context, ws: &mut Workspace, handle: u64, org: &str, toasts: &mut Vec<String>) -> bool {
        {
            let Some(doc) = ws.index_of(handle).and_then(|i| ws.docs.get(i)) else { return false };
            if !self.primed {
                self.name = doc.project.name.clone();
                self.primed = true;
            }
        }
        self.poll(ctx, toasts);
        self.poll_list(ctx);
        self.poll_update(ctx, ws, handle, toasts);
        if let Some(rows) = self.take_rows(ctx) {
            self.store(ws, handle, &rows, toasts);
        }
        let linked_project =
            ws.index_of(handle).and_then(|i| ws.docs.get(i)).and_then(|doc| doc.project.planner_project.clone()).unwrap_or_default();
        let linked_count = ws.index_of(handle).and_then(|i| ws.docs.get(i)).map(|doc| doc.project.planner_tasks.len()).unwrap_or(0);
        let mut open = true;
        let busy = self.job.is_some() || self.list_job.is_some() || self.link_job.is_some() || self.update_job.is_some();
        egui::Window::new(t("send.title"))
            .id(egui::Id::unique("planner_send"))
            .title_bar(false)
            .default_width(480.0)
            .resizable(false)
            .show(ctx, |ui| {
                ui.set_min_width(440.0);
                if !crate::widgets::craft::dialog_header(ui, t("send.title")) {
                    open = false;
                }
                ui.label(t("send.explain"));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(t("send.name"));
                    ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.name).desired_width(260.0));
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let label = if self.done { t("send.again") } else { t("send.button") };
                    if crate::widgets::craft::primary_button_enabled(ui, label, !busy).clicked() {
                        self.start(ws, handle, org);
                    }
                    if busy {
                        ui.spinner();
                        if let Some(step) = self.step {
                            ui.label(step_text(step));
                        } else {
                            ui.label(t("send.working"));
                        }
                    }
                });
                if self.done && self.error.is_none() {
                    ui.add_space(8.0);
                    ui.label(RichText::new(t("send.done")).color(theme::pal().OK));
                }
                if !self.schedule.is_empty() {
                    ui.label(RichText::new(format!("{}: {}", t("send.dates"), self.schedule)).small());
                }
                if !self.tasks.is_empty() {
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for task in &self.tasks {
                            ui.label(RichText::new(task).small());
                        }
                    });
                }
                for warning in self.warnings.iter().take(6) {
                    ui.label(RichText::new(warning_text(warning)).small().color(theme::pal().WARN));
                }
                if !self.url.is_empty() {
                    ui.add_space(4.0);
                    ui.hyperlink_to(t("send.open"), &self.url);
                }
                if !self.project_id.is_empty() {
                    ui.label(RichText::new(&self.project_id).small().color(theme::pal().TEXT_WEAK));
                }
                if let Some(err) = &self.error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).color(theme::pal().ERROR));
                }
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                ui.label(t("send.pick"));
                ui.label(RichText::new(t("send.pick_help")).small().color(theme::pal().TEXT_WEAK));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if crate::widgets::craft::primary_button_enabled(ui, t("send.list"), !busy).clicked() {
                        self.list(org);
                    }
                    if self.list_job.is_some() {
                        ui.spinner();
                        ui.label(if self.list_note.is_empty() { t("send.listing") } else { self.list_note.as_str() });
                    }
                });
                if !self.choices.is_empty() {
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for (index, choice) in self.choices.iter().enumerate() {
                            let label = format!("{}   {}", planner_send::when_label(&choice.created), choice.name);
                            if ui.selectable_label(self.picked == Some(index), label).clicked() {
                                self.picked = Some(index);
                                self.saved.clear();
                            }
                        }
                    });
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let ready = self.picked.is_some() && !busy;
                    if crate::widgets::craft::primary_button_enabled(ui, t("send.keep"), ready).clicked() {
                        self.keep(org);
                    }
                    if self.link_job.is_some() {
                        ui.spinner();
                        ui.label(if self.link_note.is_empty() { t("send.keeping") } else { self.link_note.as_str() });
                    }
                });
                if !self.saved.is_empty() {
                    ui.label(RichText::new(&self.saved).color(theme::pal().OK));
                }
                if !linked_project.is_empty() {
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label(t("send.update_title"));
                    ui.label(RichText::new(t("send.update_help")).small().color(theme::pal().TEXT_WEAK));
                    ui.label(RichText::new(fill(t("send.linked_count"), linked_count, linked_count)).small().color(theme::pal().TEXT_WEAK));
                    ui.label(RichText::new(&linked_project).small().color(theme::pal().TEXT_WEAK));
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if crate::widgets::craft::primary_button_enabled(ui, t("send.update"), !busy).clicked() {
                            self.begin_update(ws, handle, org, &linked_project);
                        }
                        if self.update_job.is_some() {
                            ui.spinner();
                            ui.label(t("send.updating"));
                        }
                    });
                }
            });
        open
    }

    fn list(&mut self, org: &str) {
        self.choices.clear();
        self.picked = None;
        self.list_note.clear();
        self.saved.clear();
        self.error = None;
        self.list_job = Some(planner_send::start_projects(org.to_string()));
    }

    fn keep(&mut self, org: &str) {
        let Some(choice) = self.picked.and_then(|index| self.choices.get(index)) else { return };
        self.rows.clear();
        self.link_note.clear();
        self.saved.clear();
        self.error = None;
        self.link_job = Some(planner_send::start_rows(org.to_string(), choice.id.clone()));
    }

    fn poll_list(&mut self, ctx: &Context) {
        let Some(rx) = self.list_job.take() else { return };
        loop {
            match rx.try_recv() {
                Ok(ListEvent::Note(text)) => self.list_note = text,
                Ok(ListEvent::Choice(choice)) => {
                    if self.choices.len() < 20 {
                        self.choices.push(choice);
                    }
                }
                Ok(ListEvent::Done(Ok(()))) => {
                    if self.choices.is_empty() {
                        self.error = Some(t("send.no_projects").into());
                    }
                    return;
                }
                Ok(ListEvent::Done(Err(fail))) => {
                    self.error = Some(fail_text(&fail));
                    return;
                }
                Err(TryRecvError::Empty) => {
                    self.list_job = Some(rx);
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.error = Some(t("send.start").into());
                    return;
                }
            }
        }
    }

    fn take_rows(&mut self, ctx: &Context) -> Option<Vec<IncomingTask>> {
        let Some(rx) = self.link_job.take() else { return None };
        loop {
            match rx.try_recv() {
                Ok(RowEvent::Note(text)) => self.link_note = text,
                Ok(RowEvent::Row(row)) => {
                    if self.rows.len() < 2000 {
                        self.rows.push(row);
                    }
                }
                Ok(RowEvent::Done(Ok(()))) => return Some(std::mem::take(&mut self.rows)),
                Ok(RowEvent::Done(Err(fail))) => {
                    self.error = Some(fail_text(&fail));
                    return None;
                }
                Err(TryRecvError::Empty) => {
                    self.link_job = Some(rx);
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return None;
                }
                Err(TryRecvError::Disconnected) => {
                    self.error = Some(t("send.start").into());
                    return None;
                }
            }
        }
    }

    fn store(&mut self, ws: &mut Workspace, handle: u64, rows: &[IncomingTask], toasts: &mut Vec<String>) {
        let Some(project_id) = self.picked.and_then(|index| self.choices.get(index)).map(|choice| choice.id.clone()) else {
            return;
        };
        let (pairs, total) = {
            let Some(doc) = ws.index_of(handle).and_then(|i| ws.docs.get(i)) else { return };
            (plancraft_core::planner_ids::pair_tasks(&doc.project, rows), doc.project.tasks.len())
        };
        if pairs.is_empty() {
            self.saved.clear();
            self.error = Some(t("send.none_paired").into());
            return;
        }
        match crate::dialogs::edit_bound(ws, handle, "Planner ids", |plan| {
            plan.remember_planner(&project_id, &pairs).map_err(|err| err.to_string())
        }) {
            Ok(saved) => {
                self.error = None;
                let mut text = fill(t("send.kept"), saved, total);
                if saved < total {
                    text.push(' ');
                    text.push_str(t("send.left_out"));
                }
                self.saved = text.clone();
                toasts.push(text);
            }
            Err(err) => self.error = Some(err),
        }
    }

    fn start(&mut self, ws: &Workspace, handle: u64, org: &str) {
        let Some(doc) = ws.index_of(handle).and_then(|i| ws.docs.get(i)) else { return };
        self.step = None;
        self.project_id.clear();
        self.url.clear();
        self.schedule.clear();
        self.tasks.clear();
        self.warnings.clear();
        self.error = None;
        self.done = false;
        let project = doc.project.clone();
        let name = planner_send::clean_name(&self.name);
        self.name = name.clone();
        self.job = Some(planner_send::start(project, name, org.to_string()));
    }

    fn poll(&mut self, ctx: &Context, toasts: &mut Vec<String>) {
        let Some(rx) = self.job.take() else { return };
        loop {
            match rx.try_recv() {
                Ok(SendEvent::Done(result)) => {
                    self.finish(result, toasts);
                    return;
                }
                Ok(event) => self.apply(event),
                Err(TryRecvError::Empty) => {
                    self.job = Some(rx);
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    if !self.done {
                        self.error = Some(t("send.start").into());
                    }
                    return;
                }
            }
        }
    }

    fn apply(&mut self, event: SendEvent) {
        match event {
            SendEvent::Step(step) => self.step = Some(step),
            SendEvent::Project(id) => {
                self.project_id = id;
                self.step = Some(SendStep::Created);
            }
            SendEvent::Link(url) => self.url = url,
            SendEvent::Schedule(text) => {
                self.schedule = text;
                self.step = Some(SendStep::Scheduling);
            }
            SendEvent::Task(text) => {
                if self.tasks.len() < 40 {
                    self.tasks.push(text);
                }
            }
            SendEvent::Warning(text) => {
                if self.warnings.len() < 8 {
                    self.warnings.push(text);
                }
            }
            SendEvent::Linked(task, id) => self.linked.push((task, id)),
            SendEvent::Done(_) => {}
        }
    }

    fn begin_update(&mut self, ws: &Workspace, handle: u64, org: &str, project_id: &str) {
        let Some(doc) = ws.index_of(handle).and_then(|i| ws.docs.get(i)) else { return };
        self.step = None;
        self.schedule.clear();
        self.tasks.clear();
        self.warnings.clear();
        self.error = None;
        self.done = false;
        self.linked.clear();
        let project = doc.project.clone();
        self.update_job = Some(planner_send::start_update(project, org.to_string(), project_id.to_string()));
    }

    fn poll_update(&mut self, ctx: &Context, ws: &mut Workspace, handle: u64, toasts: &mut Vec<String>) {
        let Some(rx) = self.update_job.take() else { return };
        loop {
            match rx.try_recv() {
                Ok(SendEvent::Done(result)) => {
                    self.finish_update(result, ws, handle, toasts);
                    return;
                }
                Ok(event) => self.apply(event),
                Err(TryRecvError::Empty) => {
                    self.update_job = Some(rx);
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.error = Some(t("send.start").into());
                    return;
                }
            }
        }
    }

    fn finish_update(&mut self, result: Result<(), SendFail>, ws: &mut Workspace, handle: u64, toasts: &mut Vec<String>) {
        self.update_job = None;
        let project_id =
            ws.index_of(handle).and_then(|i| ws.docs.get(i)).and_then(|doc| doc.project.planner_project.clone()).unwrap_or_default();
        if !self.linked.is_empty() && !project_id.is_empty() {
            let links: Vec<(plancraft_core::ids::TaskId, String)> =
                self.linked.iter().map(|(task, id)| (plancraft_core::ids::TaskId(*task), id.clone())).collect();
            if let Err(err) = crate::dialogs::edit_bound(ws, handle, "Planner ids", |plan| {
                plan.link_planner_tasks(&project_id, &links).map_err(|e| e.to_string())
            }) {
                self.error = Some(err);
                return;
            }
        }
        match result {
            Ok(()) => {
                self.done = true;
                self.error = None;
                let text = t("send.updated").to_string();
                self.saved = text.clone();
                toasts.push(text);
            }
            Err(fail) => self.error = Some(fail_text(&fail)),
        }
    }

    fn finish(&mut self, result: Result<(), SendFail>, toasts: &mut Vec<String>) {
        self.job = None;
        match result {
            Ok(()) => {
                self.done = true;
                self.error = None;
                self.step = Some(SendStep::TasksOpen);
                toasts.push(t("send.done").into());
            }
            Err(fail) => {
                self.done = false;
                self.error = Some(fail_text(&fail));
            }
        }
    }
}

fn step_text(step: SendStep) -> &'static str {
    match step {
        SendStep::SignIn => t("send.sign_in"),
        SendStep::FileReady => t("send.file_ready"),
        SendStep::Created => t("send.created"),
        SendStep::Scheduling => t("send.scheduling"),
        SendStep::TasksOpen => t("send.tasks_open"),
    }
}

fn fail_text(fail: &SendFail) -> String {
    match fail {
        SendFail::NoTool => t("send.missing_tool").into(),
        SendFail::NoTemplate => t("send.missing_template").into(),
        SendFail::Write => t("send.write").into(),
        SendFail::Start => t("send.start").into(),
        SendFail::Rejected(message) => message.clone(),
    }
}

fn warning_text(warning: &str) -> String {
    if warning.contains("W_IMPORT_RESOURCE_NOTSUPPORTED") { t("send.resources").into() } else { warning.to_string() }
}

fn t(key: &'static str) -> &'static str {
    crate::lang::text(key)
}

fn fill(template: &str, n: usize, total: usize) -> String {
    template.replace("{n}", &n.to_string()).replace("{total}", &total.to_string())
}
