//! The page with what starts by itself and what is in the right-click menu.
//! Lists are read and items are changed on threads of their own, because the
//! system can take a moment to answer, and it can ask for a password.
use super::{MainWindow, Shared, SystemData, SystemRow};
use crate::Core::{
    localise::{self, diagnostic, t},
    number,
    spacemap::safe_display,
    system::{
        menus::{self, Entry, Manager, Spot},
        startup::{self, Group, Item},
    },
};
use slint::{ComponentHandle, Model, VecModel};
use std::{
    collections::BTreeSet,
    io,
    rc::Rc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub(super) const MENU: i32 = 0;
pub(super) const STARTUP: i32 = 1;

/// The names of the two parts.
const PARTS: [(i32, &str); 2] = [(MENU, "Right-click menu"), (STARTUP, "Startup items")];

/// Lists that are older than this are read again when the page opens.
const FRESH: Duration = Duration::from_secs(20);

/// A list, and the thread that reads a new one.
struct List<T> {
    found: Option<T>,
    read: Option<Instant>,
    reading: Option<JoinHandle<T>>,
    /// Something was changed since the thread began, so it may not know that.
    outdated: bool,
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self {
            found: None,
            read: None,
            reading: None,
            outdated: false,
        }
    }
}

impl<T: Send + 'static> List<T> {
    /// Read the list on a thread, unless one is at it already.
    fn read(&mut self, name: &str, load: impl FnOnce() -> T + Send + 'static) {
        if self.reading.is_none() {
            self.reading = thread::Builder::new().name(name.into()).spawn(load).ok();
        }
    }

    /// Whether a new list has come in.
    fn arrived(&mut self) -> bool {
        if !self.reading.as_ref().is_some_and(JoinHandle::is_finished) {
            return false;
        }
        let found = self.reading.take().and_then(|task| task.join().ok());
        if std::mem::take(&mut self.outdated) {
            self.read = None;
            return false;
        }
        if found.is_some() {
            self.found = found;
        }
        self.read = Some(Instant::now());
        true
    }

    /// Something in the list is about to be changed.
    fn change(&mut self) {
        self.outdated = self.reading.is_some();
    }

    /// Whether the last list was of no use and there is no new one on its way.
    fn missed(&self) -> bool {
        self.found.is_some() && self.read.is_none() && self.reading.is_none()
    }

    fn stale(&self) -> bool {
        self.read.is_none_or(|read| read.elapsed() > FRESH)
    }
}

/// What is being turned on or off.
enum Change {
    Item(usize),
    Entry(usize),
}

struct Changing {
    change: Change,
    on: bool,
    task: JoinHandle<io::Result<()>>,
}

pub(super) struct SystemState {
    demo: bool,
    section: i32,
    startup: List<startup::Found>,
    menus: List<menus::Found>,
    changing: Option<Changing>,
    /// File managers that only look at an entry that was changed when they
    /// start.
    restart: BTreeSet<Manager>,
    restarting: Option<JoinHandle<io::Result<()>>>,
    /// What was typed in the search of each part, and the spot chosen.
    queries: [String; 2],
    spot: i32,
}

/// The number of an index that can't be one.
const NONE: i32 = -1;

impl SystemState {
    pub(super) fn new(demo: bool) -> Self {
        Self {
            demo,
            section: MENU,
            startup: List::default(),
            menus: List::default(),
            changing: None,
            restart: BTreeSet::new(),
            restarting: None,
            queries: Default::default(),
            spot: 0,
        }
    }

    fn load(&mut self) {
        let demo = self.demo;
        if self.section == STARTUP {
            self.startup.read("startup-items", move || {
                if demo {
                    startup::demo()
                } else {
                    startup::load()
                }
            });
        } else {
            self.menus.read("menu-entries", move || {
                if demo { menus::demo() } else { menus::load() }
            });
        }
    }

    /// Open one of the two parts.
    pub(super) fn open(&mut self, w: &MainWindow, section: i32) {
        if PARTS.iter().any(|(part, _)| *part == section) {
            self.section = section;
            self.refresh(w);
        }
    }

    pub(super) fn refresh(&mut self, w: &MainWindow) {
        let stale = if self.section == STARTUP {
            self.startup.stale()
        } else {
            self.menus.stale()
        };
        if stale && self.changing.is_none() {
            self.load();
        }
        // The demo has nothing to wait for.
        while self.demo && self.reading() {
            self.arrived();
            thread::yield_now();
        }
        let ui = w.global::<SystemData>();
        ui.set_section(self.section);
        ui.set_query(self.queries[self.section as usize].as_str().into());
        self.show_names(w);
        self.show(w);
    }

    /// The names of the parts in alphabetical order, and those of the spots.
    fn show_names(&self, w: &MainWindow) {
        let ui = w.global::<SystemData>();
        let mut parts = PARTS.map(|(part, name)| (part, t(name)));
        parts.sort_by(|a, b| localise::compare(&a.1, &b.1));
        let names: Vec<slint::SharedString> = parts.iter().map(|(_, name)| name.into()).collect();
        // Setting the same names again would take the focus off the menu.
        if !ui.get_names().iter().eq(names.iter().cloned()) {
            ui.set_sections(slint::ModelRc::from(parts.map(|(part, _)| part)));
            ui.set_names(slint::ModelRc::from(names.as_slice()));
        }
        let spots = ["Everywhere"]
            .into_iter()
            .chain(Spot::ALL.map(Spot::label))
            .chain(["Turned off"]);
        let spots: Vec<slint::SharedString> = spots.map(|name| t(name).into()).collect();
        if !ui.get_spots().iter().eq(spots.iter().cloned()) {
            ui.set_spots(slint::ModelRc::from(spots.as_slice()));
        }
        ui.set_spot(self.spot);
    }

    /// The spot that is chosen, if it is one.
    fn spot(&self) -> Option<Spot> {
        let index = usize::try_from(self.spot).ok()?.checked_sub(1)?;
        Spot::ALL.get(index).copied()
    }

    fn only_off(&self) -> bool {
        self.spot as usize == Spot::ALL.len() + 1
    }

    fn reading(&self) -> bool {
        self.startup.reading.is_some() || self.menus.reading.is_some()
    }

    fn arrived(&mut self) -> bool {
        // The place of what is being changed is one in the list that is there.
        if self.changing.is_some() {
            return false;
        }
        // Both are asked, so that neither waits for the other.
        let news = self.startup.arrived() | self.menus.arrived();
        let missed = if self.section == STARTUP {
            self.startup.missed()
        } else {
            self.menus.missed()
        };
        if missed {
            self.load();
        }
        news
    }

    fn startup_rows(&self, query: &str) -> (Vec<SystemRow>, [usize; 2]) {
        let (mut rows, mut count) = (Vec::new(), [0; 2]);
        let items = self.startup.found.iter().flat_map(|found| &found.items);
        let items: Vec<_> = items.enumerate().collect();
        for group in Group::ALL {
            let shown = items.iter().filter(|(_, item)| {
                let fields = [&item.name, &item.command];
                item.group() == group
                    && fields
                        .iter()
                        .any(|field| field.to_lowercase().contains(query))
            });
            let mut shown = shown.peekable();
            if shown.peek().is_some() {
                rows.push(SystemRow {
                    header: true,
                    title: t(group.title()).into(),
                    detail: t(group.note()).into(),
                    index: NONE,
                    ..Default::default()
                });
            }
            for (index, item) in shown {
                count[usize::from(!item.on)] += 1;
                rows.push(startup_row(item, *index as i32));
            }
        }
        (rows, count)
    }

    fn menu_rows(&self, query: &str) -> (Vec<SystemRow>, [usize; 2]) {
        let (mut rows, mut count) = (Vec::new(), [0; 2]);
        let spot = self.spot();
        let mut manager = None;
        let entries = self.menus.found.iter().flat_map(|found| &found.entries);
        for (index, entry) in entries.enumerate() {
            let fields = [entry.name.as_str(), entry.manager.name()];
            let found = if let Some(kind) = query.strip_prefix('.') {
                let mut types = entry.types.iter().filter_map(|own| own.strip_prefix('.'));
                kind.is_empty() && !entry.types.is_empty() || types.any(|own| own.starts_with(kind))
            } else {
                fields
                    .iter()
                    .any(|field| field.to_lowercase().contains(query))
            };
            if !found
                || spot.is_some_and(|spot| !entry.spots.contains(&spot))
                || self.only_off() && entry.on
            {
                continue;
            }
            if manager.replace(entry.manager) != Some(entry.manager) {
                rows.push(SystemRow {
                    header: true,
                    title: t(entry.manager.name()).into(),
                    index: NONE,
                    ..Default::default()
                });
            }
            count[usize::from(!entry.on)] += 1;
            rows.push(menu_row(entry, index as i32));
        }
        (rows, count)
    }

    fn show(&self, w: &MainWindow) {
        let ui = w.global::<SystemData>();
        let query = self.queries[self.section as usize].trim().to_lowercase();
        let startup = self.section == STARTUP;
        let (rows, [on, off]) = if startup {
            self.startup_rows(&query)
        } else {
            self.menu_rows(&query)
        };
        let ready = if startup {
            self.startup.found.is_some()
        } else {
            self.menus.found.is_some()
        };
        ui.set_ready(ready);
        ui.set_busy(if startup {
            self.startup.reading.is_some()
        } else {
            self.menus.reading.is_some()
        });
        ui.set_changing(self.changing.is_some());
        ui.set_summary(if ready {
            format!(
                "{}   ·   {}",
                t("{} on").replace("{}", &number(on as u128)),
                t("{} off").replace("{}", &number(off as u128))
            )
            .into()
        } else {
            Default::default()
        });
        let warning = if startup {
            let gaps = self.startup.found.iter().flat_map(|found| &found.gaps);
            let gaps: Vec<_> = gaps.map(|group| t(group.title())).collect();
            if gaps.is_empty() {
                String::new()
            } else {
                format!("{}  {}", t("Could not be read:"), gaps.join(", "))
            }
        } else if self.menus.found.as_ref().is_some_and(|found| found.partial) {
            t("Not every entry could be read.")
        } else {
            String::new()
        };
        ui.set_warning(warning.into());
        ui.set_restart(!self.restart.is_empty());
        ui.set_restarting(self.restarting.is_some());
        // Change the rows that are there, so that the list doesn't move.
        let model = ui.get_rows();
        let model = model.as_any().downcast_ref::<VecModel<SystemRow>>();
        match model.filter(|model| model.row_count() == rows.len()) {
            Some(model) => {
                for (index, row) in rows.into_iter().enumerate() {
                    if model.row_data(index).as_ref() != Some(&row) {
                        model.set_row_data(index, row);
                    }
                }
            }
            None => ui.set_rows(Rc::new(VecModel::from(rows)).into()),
        }
    }

    fn turn(&mut self, w: &MainWindow, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        if self.changing.is_some() || self.restarting.is_some() {
            return;
        }
        let demo = self.demo;
        let started = if self.section == STARTUP {
            let items = self.startup.found.as_ref().map(|found| &found.items);
            let Some(item) = items.and_then(|items| items.get(index)).cloned() else {
                return;
            };
            let on = !item.on;
            let work = move || {
                if demo {
                    Ok(())
                } else {
                    startup::turn(&item, on)
                }
            };
            (Change::Item(index), on, spawn(work))
        } else {
            let entries = self.menus.found.as_ref().map(|found| &found.entries);
            let Some(entry) = entries.and_then(|all| all.get(index)).cloned() else {
                return;
            };
            let on = !entry.on;
            let work = move || {
                if demo {
                    Ok(())
                } else {
                    menus::turn(&entry, on)
                }
            };
            (Change::Entry(index), on, spawn(work))
        };
        match started {
            (change, on, Ok(task)) => {
                match change {
                    Change::Item(_) => self.startup.change(),
                    Change::Entry(_) => self.menus.change(),
                }
                self.changing = Some(Changing { change, on, task });
            }
            (.., Err(error)) => w.set_notice(diagnostic(error).into()),
        }
        while self.demo && self.changing.is_some() {
            self.changed(w);
            thread::yield_now();
        }
        self.show(w);
    }

    /// Take over the result of a change.
    fn changed(&mut self, w: &MainWindow) -> bool {
        if !self
            .changing
            .as_ref()
            .is_some_and(|changing| changing.task.is_finished())
        {
            return false;
        }
        let Some(Changing { change, on, task }) = self.changing.take() else {
            return false;
        };
        let result = task
            .join()
            .unwrap_or_else(|_| Err(io::ErrorKind::Other.into()));
        match (&change, result) {
            (_, Err(error)) => {
                let what = if on {
                    t("Could not turn this item on.")
                } else {
                    t("Could not turn this item off.")
                };
                w.set_notice(format!("{what} {}", diagnostic(error)).into());
                // Part of it can have been changed.
                self.load();
            }
            (Change::Item(index), Ok(())) => {
                let items = self.startup.found.as_mut().map(|found| &mut found.items);
                if let Some(item) = items.and_then(|items| items.get_mut(*index)) {
                    item.on = on;
                }
            }
            (Change::Entry(index), Ok(())) => {
                let entries = self.menus.found.as_mut().map(|found| &mut found.entries);
                if let Some(entry) = entries.and_then(|all| all.get_mut(*index)) {
                    entry.on = on;
                    if entry.needs_restart() {
                        self.restart.insert(entry.manager);
                    }
                }
            }
        }
        true
    }

    fn restart_manager(&mut self, w: &MainWindow) {
        if self.restarting.is_some() || self.changing.is_some() {
            return;
        }
        if self.demo {
            self.restart.clear();
        } else {
            let managers = self.restart.clone();
            match spawn(move || menus::restart(&managers)) {
                Ok(task) => self.restarting = Some(task),
                Err(error) => w.set_notice(diagnostic(error).into()),
            }
        }
        self.show(w);
    }

    pub(super) fn tick(&mut self, w: &MainWindow) {
        let mut news = self.arrived();
        news |= self.changed(w);
        if self
            .restarting
            .as_ref()
            .is_some_and(|task| task.is_finished())
            && let Some(task) = self.restarting.take()
        {
            match task.join() {
                Ok(Ok(())) => self.restart.clear(),
                Ok(Err(error)) => {
                    let what =
                        t("Could not restart the file manager. Sign out to see all changes.");
                    w.set_notice(format!("{what} {}", diagnostic(error)).into());
                }
                Err(_) => (),
            }
            news = true;
        }
        if news {
            self.show(w);
        }
    }
}

fn spawn(
    work: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> io::Result<JoinHandle<io::Result<()>>> {
    thread::Builder::new()
        .name("system-change".into())
        .spawn(work)
}

fn startup_row(item: &Item, index: i32) -> SystemRow {
    // Services are under a title that says what they are for.
    let side = if item.everyone && item.group() == Group::Programs {
        t("All users")
    } else {
        String::new()
    };
    let warning = if item.missing {
        t("File not found")
    } else {
        String::new()
    };
    SystemRow {
        header: false,
        title: safe_display(&item.name).into(),
        detail: safe_display(&item.command).into(),
        side: side.into(),
        warning: warning.into(),
        on: item.on,
        enabled: true,
        index,
    }
}

fn menu_row(entry: &Entry, index: i32) -> SystemRow {
    let spots: Vec<_> = entry.spots.iter().map(|spot| t(spot.label())).collect();
    let mut detail = spots.join(", ");
    if !entry.types.is_empty() {
        const SHOWN: usize = 6;
        let all = entry.types.len();
        // The last one takes no more room than saying that there is one more.
        let shown = if all == SHOWN + 1 { all } else { SHOWN };
        let types = entry.types.iter().take(shown);
        let types: Vec<_> = types.map(|kind| safe_display(kind)).collect();
        let mut list = types.join(" ");
        if all > shown {
            let more = number((all - shown) as u128);
            list = format!("{list}   {}", t("and {} more").replace("{}", &more));
        }
        detail = format!("{detail}   ·   {list}");
    }
    let warning = if entry.missing {
        t("File not found")
    } else {
        String::new()
    };
    SystemRow {
        header: false,
        title: safe_display(&entry.name).into(),
        detail: detail.into(),
        side: t(entry.kind.label()).into(),
        warning: warning.into(),
        on: entry.on,
        enabled: true,
        index,
    }
}

pub(super) fn bind(w: &MainWindow, state: Shared<SystemState>) {
    let ui = w.global::<SystemData>();
    let connect = |act: fn(&mut SystemState, &MainWindow, i32)| {
        let (weak, state) = (w.as_weak(), state.clone());
        move |value: i32| {
            if let Some(w) = weak.upgrade() {
                act(&mut state.borrow_mut(), &w, value);
            }
        }
    };
    ui.on_pick(connect(|state, w, section| state.open(w, section)));
    ui.on_turn(connect(|state, w, index| state.turn(w, index)));
    let again = connect(|state, w, _| {
        state.load();
        state.show(w);
    });
    ui.on_refresh(move || again(0));
    let filter = connect(|state, w, _| {
        let ui = w.global::<SystemData>();
        state.queries[state.section as usize] = ui.get_query().into();
        state.spot = ui.get_spot();
        state.show(w);
    });
    ui.on_filter(move || filter(0));
    let restart = connect(|state, w, _| state.restart_manager(w));
    ui.on_restart_manager(move || restart(0));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(list: &mut List<i32>) -> bool {
        while !list.reading.as_ref().is_some_and(JoinHandle::is_finished) {
            thread::yield_now();
        }
        list.arrived()
    }

    #[test]
    fn a_list_from_before_a_change_is_left_out() {
        let mut list = List::default();
        list.read("one", || 1);
        assert!(wait(&mut list) && list.found == Some(1) && !list.stale());
        list.read("two", || 2);
        list.change();
        assert!(!wait(&mut list));
        assert_eq!(list.found, Some(1));
        assert!(list.missed() && list.stale());
        list.read("three", || 3);
        assert!(!list.missed());
        assert!(wait(&mut list) && list.found == Some(3) && !list.missed());
        // Without a thread at work, nothing has to be left out.
        list.change();
        list.read("four", || 4);
        assert!(wait(&mut list) && list.found == Some(4));
    }
}
