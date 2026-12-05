use std::{
    collections::HashMap,
    sync::{Arc, RwLock, atomic::AtomicU64},
    time::Instant,
};
use crate::{guiding::external_guider::ExtGuiderEvent, plate_solve::PlateSolverEvent};
use super::{engine::ModeKind, frame_processing::*, mode_focusing::*, mode_polar_align::PolarAlignmentEvent};

#[derive(Clone)]
pub struct Progress {
    pub cur: usize,
    pub total: usize,
}

#[derive(Clone)]
pub enum OverlayMessagePos {
    Top,
}

#[derive(Clone)]
pub enum Event {
    Error(String),
    /// Non-fatal device error: the UI must show it without aborting the active mode
    ErrorMessage(String),
    ModeContinued,
    CameraDeviceChanged(String),
    MountDeviceChanged(String),
    FocuserDeviceChanged(String),
    FilterWheelDeviceChanged(String),
    ModeChanged,
    Progress(Option<Progress>, ModeKind),
    FrameProcessing(FrameProcessNotification),
    Focusing(FocuserEvent),
    PlateSolve(PlateSolverEvent),
    PolarAlignment(PolarAlignmentEvent),
    OverlayMessage {
        pos:  OverlayMessagePos,
        text: Arc<String>,
        /// Auto-clear delay in seconds; `None` = shown until replaced.
        /// Only applied when `text` is non-empty
        time_out: Option<usize>,
    },
    Guider(ExtGuiderEvent),
    FlatExposureCalculated(f64),
    TelescopeFocalLenChanged(f64),
    TelescopeBarlowChanged,
    GuiderFocalLenChanged(f64),
    CameraCoolingOptionsChanged,
    CameraFanOptionsChanged,
    CameraHeaterOptionsChanged,
    CameraFrameTypeChanged,
    CameraExposureChanged,
    CameraFrameOptionsChanged,
    CameraLiveViewChanged,
    PreviewOptionsChanged,
    NeedRefreshOptionsView,
}

type EventHandlerFun = dyn Fn(Event) + Send + Sync + 'static;

pub struct EventHandlerId(u64);

pub struct EventHandlers {
    items: RwLock<HashMap<u64, Arc<EventHandlerFun>>>,
    next_id: AtomicU64,
    /// Last overlay message with optional expiry. Server-side cache so the
    /// warning channel is readable as panel state (web contract); written only
    /// from `send`. Keys on text only — `OverlayMessagePos` is Top-only today.
    last_overlay: RwLock<Option<(Arc<String>, Option<Instant>)>>,
}

impl EventHandlers {
    pub fn new() -> Self {
        Self {
            items:   RwLock::new(HashMap::new()),
            next_id: AtomicU64::new(0),
            last_overlay: RwLock::new(None),
        }
    }

    pub fn connect(
        &self,
        fun: impl Fn(Event) + Send + Sync + 'static
    ) -> EventHandlerId {
        let id = self.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut items = self.items.write().unwrap();
        items.insert(id, Arc::new(fun));
        EventHandlerId(id)
    }

    pub fn send(&self, event: Event) {
        if let Event::OverlayMessage { text, time_out, .. } = &event {
            self.update_overlay_cache(text, *time_out);
        }

        // Copy handlers while holding the lock, then release it before executing
        // This prevents deadlocks if handlers try to access the event system
        let handlers = {
            let items = self.items.read().unwrap();
            items.clone()
        };

        // Execute handlers without holding the lock
        for handler in handlers.values() {
            handler(event.clone());
        }
    }

    fn update_overlay_cache(&self, text: &Arc<String>, time_out: Option<usize>) {
        let mut cache = self.last_overlay.write().unwrap();
        if text.is_empty() {
            *cache = None;
        } else {
            let expiry = time_out
                .map(|secs| Instant::now() + std::time::Duration::from_secs(secs as u64));
            *cache = Some((Arc::clone(text), expiry));
        }
    }

    /// The current overlay message, or `None` when there is none or its expiry
    /// has passed (expired entries are dropped here).
    pub fn overlay_message(&self) -> Option<Arc<String>> {
        let mut cache = self.last_overlay.write().unwrap();
        if overlay_entry_expired(&cache, Instant::now()) {
            *cache = None;
            return None;
        }
        cache.as_ref().map(|(text, _)| Arc::clone(text))
    }

    pub fn disconnect(&self, EventHandlerId(id): EventHandlerId) {
        let removed = {
            let mut items = self.items.write().unwrap();
            items.remove(&id)
        };
        // Drop the handler outside the lock: its Drop may re-enter
        // the event system (e.g. call disconnect again)
        drop(removed);
    }

    /// Disconnects all handlers.
    pub fn disconnect_all(&self) {
        let mut event_handlers = HashMap::new();
        let mut items = self.items.write().unwrap();
        // Swaps the handlers out, then drops the lock
        std::mem::swap(&mut event_handlers, &mut items);
        drop(items);
        event_handlers.clear();
    }
}

/// Pure expiry check (testable): a `Some(deadline)` entry whose deadline passed.
pub(crate) fn overlay_entry_expired(
    entry: &Option<(Arc<String>, Option<Instant>)>,
    now:   Instant
) -> bool {
    matches!(entry, Some((_, Some(deadline))) if now >= *deadline)
}
