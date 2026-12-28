//! The documents that an app can be started with: finding them, opening the one
//! that was picked, and closing the app when their storage goes (mogrix).
//!
//! One thread waits for the storage. A card that hangs then holds up neither the
//! player nor more threads, and only the newest request of a kind is answered.
use crate::app_manager::AppManager;
use crate::Runtime;
use mogrix_apphost::catalog::{self, Installed};
use mogrix_apphost::documents::{self, Entry};
use mogrix_apphost::manifest::Opens;
use mogrix_apphost::spawn::Document;
use reborn_core::{AppModel, MediaSource, PlatformTask, Source};
use reborn_observability::{Level, Observer};
use reborn_ui::{DocumentRow, Ui};
use serde_json::json;
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
    time::Instant,
};

/// The storage a document is in, as `mogrix_apphost::inbox::STORAGE` has them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Internal,
    Card,
}

impl Place {
    fn of(folder: &Path, storage: &[PathBuf]) -> Place {
        match storage.iter().position(|place| place == folder) {
            Some(0) => Place::Internal,
            _ => Place::Card,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Place::Internal => "Internal Storage",
            Place::Card => "SD card",
        }
    }
}

/// Where a document is that an app has, or is to have.
#[derive(Debug, Clone)]
pub(crate) struct Origin {
    place: Place,
    /// The card as it was then.
    card: Option<Source>,
}

impl Origin {
    pub(crate) fn new(place: Place, m: &AppModel) -> Origin {
        let card = card(m).cloned();
        Origin { place, card }
    }

    /// Whether its card has been pulled or lent to the computer since. One that is
    /// back already is another mount.
    fn gone(&self, m: &AppModel) -> bool {
        self.place == Place::Card && (self.card.is_none() || self.card.as_ref() != card(m))
    }

    /// Why the app of this name closes with it.
    fn farewell(&self, name: &str) -> String {
        let place = match self.place {
            Place::Internal => "in Internal Storage",
            Place::Card => "on the SD card",
        };
        format!("{name} closed: its file was {place}")
    }
}

/// The card that Reborn plays from. There is none while it is lent, or about to be.
pub(crate) fn card(m: &AppModel) -> Option<&Source> {
    let mut sources = m.sources.iter();
    sources.find(|s| s.online && matches!(s.kind, MediaSource::SdCard(_)))
}

/// An open document for one start of an app.
pub(crate) struct Handed {
    pub(crate) document: Document,
    pub(crate) origin: Origin,
}

/// What the owner picked.
struct Pick {
    app: String,
    entry: Entry,
    origin: Origin,
}

/// Where to look for documents.
struct Look {
    app: String,
    storage: Vec<PathBuf>,
    opens: Opens,
}

/// One kind of request, and its answer.
struct Slot<Q, A> {
    asked: Option<Q>,
    /// Of the newest request.
    number: u64,
    answer: Option<A>,
}

impl<Q, A> Default for Slot<Q, A> {
    fn default() -> Self {
        Slot {
            asked: None,
            number: 0,
            answer: None,
        }
    }
}

impl<Q, A> Slot<Q, A> {
    fn ask(&mut self, request: Option<Q>) {
        self.number += 1;
        self.asked = request;
        self.answer = None;
    }

    fn take(&mut self) -> Option<(u64, Q)> {
        Some((self.number, self.asked.take()?))
    }

    /// Whether anybody still wants it.
    fn answer(&mut self, number: u64, answer: A) -> bool {
        let wanted = number == self.number;
        if wanted {
            self.answer = Some(answer);
        }
        wanted
    }
}

#[derive(Default)]
struct Slots {
    list: Slot<Look, (String, Vec<Entry>)>,
    open: Slot<Pick, (Pick, io::Result<File>)>,
    /// Nobody will ask any more.
    over: bool,
}

/// What the thread and the main loop share. Neither keeps the lock while it does
/// anything else.
#[derive(Default)]
struct Desk {
    slots: Mutex<Slots>,
    asked: Condvar,
    /// Held by a test, it is a storage that hangs.
    #[cfg(test)]
    storage: Mutex<()>,
}

impl Desk {
    fn slots(&self) -> MutexGuard<'_, Slots> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self, mut bell: UnixStream) {
        let mut slots = self.slots();
        while !slots.over {
            let answered = if let Some((number, pick)) = slots.open.take() {
                drop(slots);
                self.wait_for_storage();
                let file = documents::open(&pick.entry);
                slots = self.slots();
                slots.open.answer(number, (pick, file))
            } else if let Some((number, look)) = slots.list.take() {
                drop(slots);
                self.wait_for_storage();
                let found = documents::list(&look.storage, &look.opens);
                slots = self.slots();
                slots.list.answer(number, (look.app, found))
            } else {
                let asked = self.asked.wait(slots);
                slots = asked.unwrap_or_else(PoisonError::into_inner);
                false
            };
            if answered {
                // One that is full has rung already.
                let _ = bell.write(&[0]);
            }
        }
    }

    #[cfg(not(test))]
    fn wait_for_storage(&self) {}

    #[cfg(test)]
    fn wait_for_storage(&self) {
        drop(self.storage.lock());
    }
}

/// The documents as they were last found, and the thread that looks for them.
#[derive(Default)]
pub(crate) struct Finder {
    desk: Arc<Desk>,
    /// Started for the first request. The other end is readable once there is an
    /// answer.
    thread: Option<(JoinHandle<()>, UnixStream)>,
    entries: Vec<Entry>,
    /// Where the document is that is being opened, or is open and not taken yet.
    picked: Option<Origin>,
    /// How many threads were started.
    #[cfg(test)]
    pub(crate) threads: usize,
}

impl Finder {
    /// What the main loop can wait for.
    pub(crate) fn fd(&self) -> Option<BorrowedFd<'_>> {
        self.thread.as_ref().map(|(_, bell)| bell.as_fd())
    }

    /// Makes a request in the thread's name.
    fn ask(&mut self, request: impl FnOnce(&mut Slots)) -> io::Result<()> {
        let running = self.thread.as_ref().is_some_and(|(t, _)| !t.is_finished());
        if !running {
            let (heard, bell) = UnixStream::pair()?;
            heard.set_nonblocking(true)?;
            bell.set_nonblocking(true)?;
            let desk = Arc::clone(&self.desk);
            let thread = thread::Builder::new()
                .name("app-documents".to_owned())
                .spawn(move || {
                    // The music and the screen come first.
                    reborn_platform::lower_thread_priority();
                    desk.work(bell);
                })?;
            self.thread = Some((thread, heard));
            #[cfg(test)]
            {
                self.threads += 1;
            }
        }
        request(&mut self.desk.slots());
        self.desk.asked.notify_one();
        Ok(())
    }

    fn hear(&mut self) {
        let mut over = false;
        if let Some((_, bell)) = self.thread.as_mut() {
            while let Ok(heard) = bell.read(&mut [0; 16]) {
                over = heard == 0;
                if over {
                    break;
                }
            }
        }
        if over {
            // It has died, and its end would wake the main loop for ever.
            self.thread = None;
        }
    }

    /// The documents of this app, if they have been found since the last call.
    fn found(&mut self) -> Option<(String, &[Entry])> {
        self.hear();
        let (app, entries) = self.desk.slots().list.answer.take()?;
        self.entries = entries;
        Some((app, &self.entries))
    }

    /// The picked document, once it has been opened or could not be.
    fn opened(&mut self) -> Option<(Pick, io::Result<File>)> {
        let opened = self.desk.slots().open.answer.take()?;
        self.picked = None;
        Some(opened)
    }

    /// Closes the picked document if it is there. If it is just being opened it is
    /// closed as soon as it is.
    fn forget_pick(&mut self) {
        self.picked = None;
        self.desk.slots().open.ask(None);
    }

    /// For tests: the storage hangs for as long as the guard of this is held.
    #[cfg(test)]
    pub(crate) fn storage(&self) -> StorageKey {
        StorageKey(Arc::clone(&self.desk))
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        self.desk.slots().over = true;
        self.desk.asked.notify_one();
    }
}

#[cfg(test)]
pub(crate) struct StorageKey(Arc<Desk>);

#[cfg(test)]
impl StorageKey {
    pub(crate) fn hang(&self) -> MutexGuard<'_, ()> {
        let storage = self.0.storage.lock();
        storage.unwrap_or_else(PoisonError::into_inner)
    }
}

impl AppManager {
    /// Shows what this app, which `find` gave, can be started with. It does not
    /// start.
    pub(crate) fn show_documents(&mut self, ui: &mut Ui, m: &mut AppModel, app: &Installed) {
        self.give_back();
        if let Some(opens) = &app.manifest.opens {
            let manifest = &app.manifest;
            ui.show_documents(m, &manifest.id, &manifest.name, &opens.folder);
        }
    }

    /// Has the documents of the list on the screen looked for, if there is one. A
    /// card that is lent is left alone. Returns whether to draw again.
    pub(crate) fn list_documents(&mut self, ui: &mut Ui, m: &mut AppModel) -> bool {
        let Some(id) = ui.apps.listed_app(m) else {
            return false;
        };
        let mut apps = catalog::installed(&self.root).into_iter();
        let app = apps.find(|app| app.manifest.id == id);
        let Some(opens) = app.and_then(|app| app.manifest.opens) else {
            ui.leave_documents(m);
            return true;
        };
        let storage = self.installer.storage();
        let there = |s: &&PathBuf| Place::of(s, storage) == Place::Internal || card(m).is_some();
        let storage: Vec<PathBuf> = storage.iter().filter(there).cloned().collect();
        let app = id.to_owned();
        let look = Look {
            app,
            storage,
            opens,
        };
        // Without a thread the list stays as it was. Each visit tries again.
        let _ = self.documents.ask(|slots| slots.list.ask(Some(look)));
        false
    }

    /// Has the picked document opened. The start follows in a later pass.
    pub(crate) fn pick_document(
        &mut self,
        ui: &mut Ui,
        m: &AppModel,
        app: String,
        path: &Path,
        log: &Observer,
    ) {
        let entry = self.documents.entries.iter().find(|e| e.path == path);
        let pick = entry.cloned().map(|entry| {
            let place = Place::of(&entry.storage, self.installer.storage());
            let origin = Origin::new(place, m);
            Pick { app, entry, origin }
        });
        let Some(pick) = pick.filter(|pick| !pick.origin.gone(m)) else {
            return self.not_opened(ui, &io::ErrorKind::NotFound.into(), log);
        };
        self.documents.picked = Some(pick.origin.clone());
        if let Err(error) = self.documents.ask(|slots| slots.open.ask(Some(pick))) {
            self.documents.picked = None;
            self.not_opened(ui, &error, log);
        }
    }

    fn not_opened(&mut self, ui: &mut Ui, error: &io::Error, log: &Observer) {
        let message = match error.kind() {
            io::ErrorKind::NotFound => "That file is no longer there",
            _ => "Couldn't open that file",
        };
        ui.flash(message);
        self.refresh = true;
        let fields = json!({"why": error.to_string()});
        log.emit(Level::Warn, "core", "app_document", message, None, fields);
    }

    /// The documents' part of a pass. Returns whether to draw again.
    pub(crate) fn documents_pass(&mut self, ui: &mut Ui, m: &mut AppModel, now: Instant) -> bool {
        let waited = self.waiting.is_some();
        self.close_for(ui, |origin| origin.gone(m), now);
        let told = waited && self.waiting.is_none();
        if self.card.as_ref() != card(m) {
            self.card = card(m).cloned();
            self.look |= ui.apps.listed_app(m).is_some();
        }
        let storage = self.installer.storage();
        let Some((app, entries)) = self.documents.found() else {
            return told;
        };
        let row = |entry: &Entry| DocumentRow {
            path: entry.path.clone(),
            name: entry.name.clone(),
            storage: Place::of(&entry.storage, storage).name(),
        };
        let rows: Vec<DocumentRow> = entries.iter().map(row).collect();
        ui.set_documents(m, &app, &rows) || told
    }

    /// Closes the app if it has, or waits with, a document whose storage goes, and
    /// tells the owner why. Returns whether it is still there.
    fn close_for(&mut self, ui: &mut Ui, goes: impl Fn(&Origin) -> bool, now: Instant) -> bool {
        if self.documents.picked.as_ref().is_some_and(&goes) {
            self.documents.forget_pick();
        }
        let waiting = self.waiting.as_ref().and_then(|waiting| {
            let origin = &waiting.document.as_ref()?.origin;
            goes(origin).then(|| origin.farewell(&waiting.app.manifest.name))
        });
        if let Some(farewell) = waiting {
            self.close(now);
            ui.flash(farewell);
        }
        let Some(running) = self.running.as_mut() else {
            return false;
        };
        let Some(origin) = running.origin.as_ref().filter(|origin| goes(origin)) else {
            return false;
        };
        if !running.closing {
            running.farewell = Some(origin.farewell(&running.name));
            running.close(now);
        }
        true
    }
}

/// The storage that this task unmounts.
fn unmounts(task: PlatformTask) -> Option<Place> {
    match task {
        PlatformTask::SdRepair => Some(Place::Card),
        PlatformTask::InternalStorageSetup => Some(Place::Internal),
        // `SdDisk` only allows it. The card goes later, and is then no source.
        _ => None,
    }
}

impl Runtime {
    /// Before a task that unmounts a storage: an app with a document from there is
    /// closed first, and one that reads the card lets go of it. Returns whether the
    /// task has to wait for that. It is then queued, and `platform_tick` tries it
    /// again in each pass. An app is killed 2 seconds after it was asked to close,
    /// so that has an end.
    pub(crate) fn app_makes_way(&mut self, task: PlatformTask) -> bool {
        let Some(place) = unmounts(task) else {
            return false;
        };
        let now = Instant::now();
        let closing = self.apps.running.as_ref().is_some_and(|app| app.closing);
        let goes = |origin: &Origin| origin.place == place;
        let open = self.apps.close_for(&mut self.ui, goes, now);
        let (reads, told) = match place {
            Place::Card => self.apps.card_goes(now),
            Place::Internal => (false, false),
        };
        let (open, asked) = (open || reads, closing || told);
        self.settle_guest();
        if open && asked {
            // `queue_platform` would log it in each pass.
            self.queued_platform = Some(task);
        } else if open {
            self.queue_platform(task);
        }
        open
    }

    /// Whether a storage is being unmounted, or about to be: nothing is to be
    /// looked for in it.
    pub(crate) fn storage_goes(&self) -> bool {
        let tasks = [self.queued_platform, self.model.platform.busy];
        tasks.into_iter().flatten().any(|t| unmounts(t).is_some())
    }

    /// Whether the card is being repaired, or about to be. It is still a source.
    pub(crate) fn card_repairs(&self) -> bool {
        let tasks = [self.queued_platform, self.model.platform.busy];
        tasks.contains(&Some(PlatformTask::SdRepair))
    }

    /// Starts the app whose document has been opened, if the owner still waits for
    /// it.
    pub(crate) fn start_picked(&mut self) {
        let Some((pick, file)) = self.apps.documents.opened() else {
            return;
        };
        let waits = self.ui.apps.listed_app(&self.model) == Some(pick.app.as_str());
        if !waits || self.sleep_prepared {
            return;
        }
        match file {
            Ok(file) => {
                let document = Document {
                    name: pick.entry.name,
                    file: Arc::new(file),
                };
                let origin = pick.origin;
                self.launch_app(&pick.app, Some(Handed { document, origin }));
            }
            Err(error) => self.apps.not_opened(&mut self.ui, &error, &self.log),
        }
        self.dirty.mark_render();
    }
}
