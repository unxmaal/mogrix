//! What is near, for an app that may see it (mogrix).
//!
//! `mogrix_apphost::near` talks with the app, and `runtime::near` has the radios and the light.
//! Here one is told what the other says. Names and addresses go to no log.
use crate::app_manager::dialog_open;
use crate::runtime::NearHeard;
use crate::Runtime;
use mogrix_apphost::near::{Air, Heard, Near, Radio, Sender};
use reborn_core::Screen;
use reborn_observability::Level;
use serde_json::json;
use std::time::Instant;

fn theirs(radio: Radio) -> reborn_platform::Radio {
    match radio {
        Radio::Wifi => reborn_platform::Radio::Wifi,
        Radio::Bluetooth => reborn_platform::Radio::Bluetooth,
    }
}

impl Air for Runtime {
    fn refusal(&self, radio: Radio) -> Option<&str> {
        // Whether the app is in front is asked before.
        Some(self.near_refusal(theirs(radio), true)?.as_str())
    }

    fn search(&mut self, radio: Option<Radio>) -> Result<(), String> {
        self.near_search(radio.map(theirs))
    }

    fn search_ended(&mut self) -> Option<&str> {
        Some(self.near_search_ended()?.as_str())
    }

    fn heard(&mut self) -> Option<Heard> {
        Some(match self.near_heard()? {
            NearHeard::Wifi(points) => {
                let sender = |point: reborn_platform::wifi::Heard| Sender {
                    address: point.address,
                    name: point.name,
                    dbm: point.dbm,
                    age_s: 0,
                    mhz: Some(point.mhz),
                };
                (Radio::Wifi, points.into_iter().map(sender).collect())
            }
            NearHeard::Bluetooth(devices) => {
                let sender = |device: reborn_platform::bluetooth::Heard| Sender {
                    address: device.address,
                    name: device.name,
                    dbm: device.dbm,
                    age_s: device.age_s,
                    mhz: None,
                };
                (Radio::Bluetooth, devices.into_iter().map(sender).collect())
            }
        })
    }

    fn light(&mut self, on: bool) -> Result<(), &str> {
        self.near_light(on).map_err(|why| why.as_str())
    }

    fn light_ended(&mut self) -> Option<&str> {
        Some(self.near_light_ended()?.as_str())
    }
}

impl Runtime {
    /// The part of a pass that an app has in what is near. It ends with the app, and as soon as
    /// the app is asked to close.
    pub(crate) fn app_near_pass(&mut self, now: Instant) {
        let running = self.apps.running.as_mut().filter(|app| !app.closing);
        let Some(running) = running else {
            return self.end_app_near();
        };
        // In the first pass after its start. What it asked before has waited.
        if let Some(socket) = running.session.take_near() {
            let near = Near::new(socket, running.sees);
            let watched = near.fd().map_or(Ok(()), |fd| running.session.watch(fd));
            let name = running.name.clone();
            // Of an app that ended in this same pass.
            self.end_app_near();
            match watched {
                Ok(()) => self.apps.near = Some(near),
                Err(error) => {
                    let fields = json!({"app": name, "why": error.to_string()});
                    let message = "An app cannot see what is near";
                    self.log
                        .emit(Level::Warn, "core", "app_near", message, None, fields);
                }
            }
        }
        let Some(mut near) = self.apps.near.take() else {
            return;
        };
        let m = &self.model;
        let shown = m.screen == Screen::AppRunning && !m.screen_off;
        let in_front = shown && !dialog_open(&self.ui, m);
        near.pass(self, in_front, now);
        self.apps.near = Some(near);
    }

    fn end_app_near(&mut self) {
        if let Some(mut near) = self.apps.near.take() {
            near.end(self);
        }
    }
}
