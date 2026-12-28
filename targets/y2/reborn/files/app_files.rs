//! The SD card for an app that may read it (mogrix).
//!
//! `mogrix_apphost::files` talks with the app, on a thread of its own. Here it is
//! told where the card is, in each pass, and the app is closed if it does not let
//! go of a card that is about to be unmounted.
use crate::app_documents::card;
use crate::app_manager::AppManager;
use mogrix_apphost::card::{opaque_id, Card};
use mogrix_apphost::files::{Files, RELEASE_LIMIT};
use mogrix_apphost::session::Session;
use reborn_core::{platform::SdCard, AppModel, Source};
use reborn_observability::{Level, Observer};
use serde_json::json;
use std::{
    io,
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

/// What a running app has of the card.
pub(crate) struct CardAccess {
    files: Files,
    /// The card that the app knows of.
    card: Option<Source>,
    /// When it must have let go of one that is going.
    until: Option<Instant>,
}

impl CardAccess {
    fn start(session: &Session, socket: OwnedFd, there: Option<&Source>) -> io::Result<CardAccess> {
        let files = Files::start(socket, there.map(for_app))?;
        session.watch(files.fd())?;
        let card = there.cloned();
        let until = None;
        Ok(CardAccess { files, card, until })
    }

    /// The card is to be unmounted. The app is told once.
    fn give_up_card(&mut self, now: Instant) {
        if self.card.take().is_some() {
            self.files.card_going();
            self.until = Some(now + RELEASE_LIMIT);
        }
        self.settle();
    }

    /// An app that has let go has no more time limit.
    fn settle(&mut self) {
        self.files.hear();
        if self.files.is_free() {
            self.until = None;
        }
    }

    /// The card, or none, that is there now. `goes`: one that is not was lent.
    fn follow(&mut self, there: Option<&Source>, goes: impl Fn() -> bool, now: Instant) {
        if self.card.as_ref() == there {
            return self.settle();
        }
        if self.card.is_some() && there.is_none() && goes() {
            return self.give_up_card(now);
        }
        if self.card.is_some() {
            self.files.card_gone();
        }
        if let Some(card) = there {
            self.files.card_here(for_app(card));
        }
        self.card = there.cloned();
        self.until = None;
    }

    /// How long the app still has, if it is waited for.
    pub(crate) fn rest(&self, now: Instant) -> Option<Duration> {
        Some(self.until?.saturating_duration_since(now))
    }
}

/// The app is not told the card's name, as the id of a source has its number.
fn for_app(card: &Source) -> Card {
    Card {
        id: opaque_id(&card.id),
        root: card.root.clone(),
        mount: card.mount_id,
    }
}

/// Whether the computer has the card, or is about to. Asked only when a card is no
/// source any more. The snapshot may be older than that.
fn lent(m: &AppModel) -> bool {
    m.platform.snapshot.storage.sd == SdCard::OnComputer || reborn_platform::storage::sd_lent()
}

impl AppManager {
    /// The card's part of a pass.
    pub(crate) fn card_pass(&mut self, m: &AppModel, now: Instant, log: &Observer) {
        let repairing = self.repairing;
        let Some(running) = self.running.as_mut() else {
            return;
        };
        let there = card(m).filter(|_| !repairing);
        // In the first pass after its start. What it asked before has waited.
        if let Some(socket) = running.session.take_files() {
            match CardAccess::start(&running.session, socket, there) {
                Ok(access) => running.card = Some(access),
                Err(error) => {
                    let fields = json!({"app": running.name, "why": error.to_string()});
                    let message = "An app cannot read the SD card";
                    log.emit(Level::Warn, "core", "app_card", message, None, fields);
                }
            }
        }
        let Some(access) = running.card.as_mut() else {
            return;
        };
        access.follow(there, || repairing || lent(m), now);
        if access.rest(now).is_some_and(|rest| rest.is_zero()) && !running.closing {
            let farewell = format!("{} closed: its files were on the SD card", running.name);
            running.farewell = Some(farewell);
            running.close(now);
        }
    }

    /// Before the card is repaired, which unmounts it: tells the app. Returns
    /// whether it still has to let go, and whether it had been told before.
    pub(crate) fn card_goes(&mut self, now: Instant) -> (bool, bool) {
        self.repairing = true;
        let running = self.running.as_mut();
        let Some(access) = running.and_then(|running| running.card.as_mut()) else {
            return (false, false);
        };
        let told = access.until.is_some();
        access.give_up_card(now);
        (access.until.is_some(), told)
    }

    /// For tests: the running app's side of the card.
    #[cfg(test)]
    pub(crate) fn card_files(&self) -> Option<&Files> {
        Some(&self.running.as_ref()?.card.as_ref()?.files)
    }
}
