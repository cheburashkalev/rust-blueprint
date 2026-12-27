use super::*;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    document: Option<(PathBuf, u64)>,
    function: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Request {
    context: Snapshot,
    serial: u64,
    filter: String,
    sensitive: bool,
}

struct Job {
    request: Request,
    choices: Arc<Vec<Choice>>,
    from: bool,
    to: bool,
}

type Channels = (Sender<Job>, Receiver<(Request, Vec<Row>)>);

#[derive(Default)]
pub(super) struct Search {
    channels: Option<Channels>,
    current: Option<Request>,
    serial: u64,
}

impl Search {
    pub(super) fn cancel(&mut self) {
        self.current = None;
    }
    pub(super) fn pending(&self) -> bool {
        self.current.is_some()
    }
    fn submit(&mut self, mut job: Job) -> bool {
        if self.channels.is_none() {
            let (tx, rx) = mpsc::channel::<Job>();
            let (reply, results) = mpsc::channel();
            if std::thread::Builder::new()
                .name("palette-search".into())
                .spawn(move || {
                    while let Ok(first) = rx.recv() {
                        let job = rx.try_iter().last().unwrap_or(first);
                        let rows = matching_rows(
                            &job.choices,
                            &BTreeSet::new(),
                            &job.request.filter,
                            job.request.sensitive,
                            job.from,
                            job.to,
                        );
                        if reply.send((job.request, rows)).is_err() {
                            break;
                        }
                    }
                })
                .is_err()
            {
                return false;
            }
            self.channels = Some((tx, results));
        }
        self.serial = self.serial.wrapping_add(1);
        job.request.serial = self.serial;
        self.current = Some(job.request.clone());
        self.channels
            .as_ref()
            .is_some_and(|(tx, _)| tx.send(job).is_ok())
    }
}

impl ActionMenu {
    pub(super) fn search(&mut self) {
        if self.choices.len() >= 512 && !self.filter.trim().is_empty() {
            let request = Request {
                context: self.snapshot.clone(),
                serial: 0,
                filter: self.filter.clone(),
                sensitive: self.sensitive,
            };
            if self.jobs.submit(Job {
                request,
                choices: self.choices.clone(),
                from: self.from.is_some(),
                to: self.to.is_some(),
            }) {
                self.rows.clear();
                self.active = 0;
                return;
            }
        }
        self.refresh();
    }
    fn poll(&mut self) -> bool {
        let Some((_, rx)) = &self.jobs.channels else {
            return false;
        };
        loop {
            match rx.try_recv() {
                Ok((request, rows)) => {
                    if Some(&request) != self.jobs.current.as_ref()
                        || request.context != self.snapshot
                        || request.filter != self.filter
                        || request.sensitive != self.sensitive
                    {
                        continue;
                    }
                    self.jobs.cancel();
                    self.rows = rows;
                    self.restore_keyboard_choice();
                    return true;
                }
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.jobs.channels = None;
                    self.refresh();
                    return true;
                }
            }
        }
    }
}

impl Editor {
    pub(super) fn palette_snapshot(&self) -> Snapshot {
        Snapshot {
            document: self.session
                .document
                .as_ref()
                .map(|d| (d.identity.clone(), d.revision().value())),
            function: self.session.function,
        }
    }
    pub(in crate::gpui_editor) fn searching_actions(&self) -> bool {
        self.panel.menu.as_ref().is_some_and(|m| m.jobs.pending())
    }
    pub(in crate::gpui_editor) fn poll_actions(&mut self) -> bool {
        if !self.searching_actions() {
            return false;
        }
        if self.palette_stale() {
            self.panel.menu = None;
            return true;
        }
        self.panel.menu.as_mut().is_some_and(ActionMenu::poll)
    }
    pub(super) fn palette_stale(&self) -> bool {
        self.panel
            .menu
            .as_ref()
            .is_some_and(|m| m.snapshot != self.palette_snapshot())
    }
    pub(in crate::gpui_editor) fn reload_actions(&mut self) {
        let Some(menu) = &self.panel.menu else { return };
        if self.palette_stale() {
            self.panel.menu = None;
            return;
        }
        let choices = self.action_choices(menu.from, menu.to);
        let pin_label = self.action_pin_label(menu.from, menu.to);
        if let Some(menu) = &mut self.panel.menu
            && let Ok(choices) = choices
        {
            menu.keep_keyboard_choice();
            menu.choices = Arc::new(choices);
            menu.pin_label = pin_label;
            menu.rows.clear();
            menu.active = 0;
            menu.search();
        }
    }
}
