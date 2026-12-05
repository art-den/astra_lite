#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use super::phd2;

pub enum ExtGuiderType {
    Phd2,
}

#[derive(Debug, Clone)]
pub enum ExtGuiderEvent {
    Connected,
    Disconnected,
    State(ExtGuiderState),
    Error(String),
    DitheringFinished,
    DitheringFinishedWithErr(String),
}

pub type ExtGuiderEventFn = Box<dyn Fn(ExtGuiderEvent) + Send + Sync + 'static>;

#[derive(Debug, Copy, Clone, PartialEq)]
pub enum ExtGuiderState {
    Stopped,
    Calibrating,
    Guiding,
    Paused,
    Looping,
    Other,
}

pub trait ExternalGuider {
    fn get_type(&self) -> ExtGuiderType;
    fn state(&self) -> ExtGuiderState;
    fn connect(&self) -> eyre::Result<()>;
    fn is_connected(&self) -> bool;
    fn start_guiding(&self) -> eyre::Result<()>;
    fn pause_guiding(&self, pause: bool) -> eyre::Result<()>;
    fn start_dithering(&self, pixels: i32) -> eyre::Result<()>;
    fn disconnect(&self) -> eyre::Result<()>;
    fn connect_events_handler(&self, handler: ExtGuiderEventFn);
}

pub struct ExternalGuiderCtrl {
    phd2:          Arc<phd2::Connection>,
    ext_guider:    Mutex<Option<Arc<dyn ExternalGuider + Send + Sync>>>,
    event_handler: Mutex<Option<ExtGuiderEventFn>>,
    last_err:      Mutex<Option<String>>,
}

impl ExternalGuiderCtrl {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            phd2:          Arc::new(phd2::Connection::new()),
            ext_guider:    Mutex::new(None),
            event_handler: Mutex::new(None),
            last_err:      Mutex::new(None),
        })
    }

    pub fn set_events_handler(&self, handler: ExtGuiderEventFn) {
        *self.event_handler.lock().unwrap() = Some(handler);
    }

    pub fn disconnect_events_handler(&self) {
        *self.event_handler.lock().unwrap() = None;
    }

    pub fn phd2_conn(&self) -> &Arc<phd2::Connection> {
        &self.phd2
    }

    pub fn state(&self) -> Option<ExtGuiderState> {
        let ext_guider = self.ext_guider.lock().unwrap();
        ext_guider.as_ref().map(|g| g.state())
    }

    pub fn last_err(&self) -> Option<String> {
        self.last_err.lock().unwrap().clone()
    }

    pub fn create_and_connect(self: &Arc<Self>, guider: ExtGuiderType) -> eyre::Result<()> {
        let mut ext_guider = self.ext_guider.lock().unwrap();

        // Disconnect previous one

        if let Some(ext_guider) = &mut *ext_guider {
            ext_guider.disconnect()?;
        }

        // Create new guider

        let guider: Arc<dyn ExternalGuider + Send + Sync> = match guider {
            ExtGuiderType::Phd2 =>
                phd2::ExternalGuiderPhd2::new(&self.phd2),
        };

        // Connect to guider

        guider.connect()?;

        // Connect guider events

        let self_ = Arc::clone(self);
        guider.connect_events_handler(Box::new(move |event| {
            log::info!("External guider event = {:?}", event);
            // Scoped: the handler call below takes modes.write(), never hold this lock across it
            {
                let mut last_err = self_.last_err.lock().unwrap();
                *last_err = match &event {
                    ExtGuiderEvent::Error(err) |
                    ExtGuiderEvent::DitheringFinishedWithErr(err) => Some(err.clone()),
                    _ => None,
                };
            }
            let mut events_handler = self_.event_handler.lock().unwrap();
            if let Some(events_handler) = &mut *events_handler {
                events_handler(event);
            }
        }));

        // Assign guider

        *ext_guider = Some(guider);
        drop(ext_guider);

        Ok(())
    }

    pub fn disconnect(&self) -> eyre::Result<()> {
        let mut ext_guider = self.ext_guider.lock().unwrap();
        if let Some(guider) = ext_guider.take() {
            guider.disconnect()?;
        } else {
            return Err(eyre::eyre!("Not connected"));
        }
        Ok(())
    }

    pub fn is_connected(&self) -> bool {
        let ext_guider = self.ext_guider.lock().unwrap();
        if let Some(ext_guider) = &*ext_guider {
            ext_guider.is_connected()
        } else {
            false
        }
    }

    pub fn start_dithering(&self, pixels: i32) -> eyre::Result<()> {
        let ext_guider = self.ext_guider.lock().unwrap();
        let Some(ext_guider) = &*ext_guider else {
            eyre::bail!("External guider is not created");
        };
        ext_guider.start_dithering(pixels)?;
        Ok(())
    }

    pub fn start_guiding(&self) -> eyre::Result<()> {
        let ext_guider = self.ext_guider.lock().unwrap();
        let Some(ext_guider) = &*ext_guider else {
            eyre::bail!("External guider is not created");
        };
        ext_guider.start_guiding()?;
        Ok(())
    }
}
