#![allow(dead_code)]

pub mod events;
pub mod hal_indi;

#[cfg(windows)]
pub mod hal_ascom;
#[cfg(windows)]
pub mod hal_ascom_alpaca;

/// Shared bounded-retry logic for periodic device property polling.
/// Compiled on Windows (HAL backends) and in tests (cross-platform check).
#[cfg(any(windows, test))]
pub(crate) mod poll_budget {
    use std::fmt::Display;

    // Give up after this many consecutive poll failures (at least ~5 s at the
    // 250 ms engine tick; longer with per-call transport retries): a
    // persistently failing device still ends the session
    pub const MAX_POLL_ERRORS: usize = 20;

    /// Per-exposure consecutive-failure budget.
    #[derive(Default)]
    pub struct PollBudget {
        errors: usize,
    }

    impl PollBudget {
        /// Registers a failed poll; `fatal` means the device is gone for good.
        /// Returns `true` when the poll should be retried on the next tick.
        /// `ctx` identifies the device/property in the log.
        pub fn failed(&mut self, fatal: bool, ctx: &dyn Display, err: &dyn Display) -> bool {
            if fatal {
                log::error!("{ctx}: device is gone, giving up: {err}");
                return false;
            }
            if self.errors >= MAX_POLL_ERRORS {
                log::error!("{ctx}: {MAX_POLL_ERRORS} failures in a row, giving up: {err}");
                return false;
            }
            self.errors += 1;
            let n = self.errors;
            log::warn!("{ctx}: error #{n}/{MAX_POLL_ERRORS}, will retry: {err}");
            true
        }

        /// A successful poll proves the transport healthy: reset the budget.
        /// The wait may still be unbounded for a device that answers polls but
        /// never reports ready (an absolute exposure deadline does not exist).
        pub fn succeeded(&mut self) {
            self.errors = 0;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn retries_until_budget_exhausted() {
            let mut b = PollBudget::default();
            for i in 1..=MAX_POLL_ERRORS {
                assert!(b.failed(false, &"ctx", &"err"), "failure {i} must retry");
            }
            assert!(!b.failed(false, &"ctx", &"err"));
        }

        #[test]
        fn success_resets_budget() {
            let mut b = PollBudget::default();
            for _ in 0..MAX_POLL_ERRORS {
                assert!(b.failed(false, &"ctx", &"err"));
            }
            b.succeeded();
            assert!(b.failed(false, &"ctx", &"err"));
        }

        #[test]
        fn fatal_fails_at_once() {
            let mut b = PollBudget::default();
            assert!(!b.failed(true, &"ctx", &"err"));
        }
    }
}

use bitflags::bitflags;
use serde::{Deserialize, Serialize};
use std::{ops::RangeInclusive, path::Path, sync::Arc};

use crate::{hal::{events::{EventHandlerId, HalEvent, HalEventHandlers}, hal_indi::IndiHalImpl}, utils::log_utils::log_if_error};

#[cfg(windows)]
use super::hal::hal_ascom::AscomHalImpl;
#[cfg(windows)]
use super::hal::hal_ascom_alpaca::AscomAlpacaHalImpl;

bitflags! {
    #[derive(Debug, Clone, Copy)]
    pub struct DeviceType: u32 {
        const CAMERA    = (1 << 0);
        const TELESCOPE = (1 << 1);
        const FOCUSER   = (1 << 2);
        const FLT_WHEEL = (1 << 3);
    }
}

#[derive(Debug, Clone)]
pub struct DeviceInfo {
    /// Unique backend key, stable and safe to persist; used to look the device up
    pub id:    String,
    /// Human-readable label for display; not guaranteed to be unique
    pub name:  String,
    pub type_: DeviceType,
}

#[derive(PartialEq, Debug, Clone, Copy)]
pub enum CcdPurpose {
    MainTelescopeCcd,
    SecondaryTelescopeCcd,
    GuiderCcd,
    Unknown,
}

pub struct CameraInfo {
    /// See `DeviceInfo::id`
    pub id:   String,
    /// See `DeviceInfo::name`
    pub name: String,
    pub ccd:  CcdPurpose,
}

#[derive(Clone, Debug, PartialEq)]
pub enum HalState {
    ImplNotDefined,
    Connecting,
    Connected,
    Disconnecting,
    Disconnected,
    Error(String),
}

pub struct Hal {
    list:           Vec<Arc<dyn HalImpl + Send + Sync + 'static>>,
    indi:           Arc<IndiHalImpl>,
    #[cfg(windows)]
    ascom:          Arc<AscomHalImpl>,
    #[cfg(windows)]
    ascom_alpaca:   Arc<AscomAlpacaHalImpl>,
    event_handlers: Arc<HalEventHandlers>,
}

impl Hal {
    pub fn new() -> Arc<Self> {
        let event_handlers = Arc::new(HalEventHandlers::new());
        let indi = IndiHalImpl::new(&event_handlers);

        // `mut` is needed only on Windows, where an extra entry is pushed
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut list: Vec<Arc<dyn HalImpl + Send + Sync + 'static>> =
            vec![Arc::clone(&indi) as Arc<_>];

        #[cfg(windows)]
        let ascom_alpaca = AscomAlpacaHalImpl::new(&event_handlers);
        #[cfg(windows)]
        list.push(Arc::clone(&ascom_alpaca) as Arc<_>);

        #[cfg(windows)]
        let ascom = AscomHalImpl::new(&event_handlers);
        #[cfg(windows)]
        list.push(Arc::clone(&ascom) as Arc<_>);

        Arc::new(Self {
            #[cfg(windows)]
            ascom,
            #[cfg(windows)]
            ascom_alpaca,
            indi,
            list,
            event_handlers
        })
    }

    pub fn indi_impl(&self) -> &Arc<IndiHalImpl> {
        &self.indi
    }

    #[cfg(windows)]
    pub fn ascom_alpaca_impl(&self) -> &Arc<AscomAlpacaHalImpl> {
        &self.ascom_alpaca
    }

    #[cfg(windows)]
    pub fn ascom_impl(&self) -> &Arc<AscomHalImpl> {
        &self.ascom
    }

    pub fn connect_event_handler(
        &self,
        fun: impl Fn(HalEvent) + Send + Sync + 'static
    ) -> EventHandlerId {
        self.event_handlers.connect(fun)
    }

    pub fn disconnect_event_handler(&self, id: EventHandlerId) {
        self.event_handlers.disconnect(id);
    }

    pub fn disconnect_all_subscribers(&self) {
        self.event_handlers.disconnect_all();
    }

    /// Disconnects ASCOM Classic and INDI, then drops all HAL subscribers.
    /// Alpaca needs no disconnect: it is stateless HTTP, never sets `Connected`
    /// on remote devices, and its local state dies with the process.
    pub fn disconnect_all(&self) {
        // ASCOM Classic drivers must be disconnected explicitly: dropping the last
        // handle leaves `Connected` set. Must happen before HAL subscribers die.
        #[cfg(windows)]
        {
            log::info!("Disconnecting from ASCOM Classic...");
            let res = self.ascom.disconnect_all();
            log_if_error(&res, "Disconnect ASCOM Classic on Hal::disconnect_all");
        }

        log::info!("Disconnecting from INDI...");
        // Drop the connection's own event handlers before tearing down its
        // threads, so no events fire into dying subscribers.
        self.indi.indi().disconnect_all_event_handlers();
        // The UI may have disconnected earlier; then there is nothing to tear down
        let disconnect_res = match self.indi.indi().disconnect_and_wait() {
            Err(::indi::Error::WrongSequence(msg)) => {
                log::info!("INDI already disconnected: {msg}");
                Ok(())
            }
            other => other,
        };
        log_if_error(&disconnect_res, "Disconnect INDI on Hal::disconnect_all");
        log::info!("Done!");

        log::info!("Disconnecting HAL subscribers...");
        self.disconnect_all_subscribers();
        log::info!("Done!");
    }

    /// Sends a HAL event to all subscribers (used by core to report device errors)
    pub fn send_event(&self, event: HalEvent) {
        self.event_handlers.send(event);
    }

    pub fn timer_tick(&self, timer_period_ms: usize) -> eyre::Result<()> {
        // Tick all impls unconditionally: a persistently erroring backend must
        // not starve the later ones. Impl error messages are user-facing, so they
        // are passed through verbatim (joined when several fail at once).
        let mut errors: Vec<String> = Vec::new();
        for impl_ in &self.list {
            if let Err(err) = impl_.timer_tick(timer_period_ms) {
                log::error!("HAL impl tick error: {err:?}");
                errors.push(err.to_string());
            }
        }
        if !errors.is_empty() {
            eyre::bail!("{}", errors.join("; "));
        }
        Ok(())
    }

    pub fn devices(&self, type_filter: DeviceType) -> eyre::Result<Vec<DeviceInfo>> {
        let result = self.list
            .iter()
            .filter_map(|hal| hal.devices(type_filter).ok())
            .flatten()
            .collect();
        Ok(result)
    }

    pub fn cameras(&self) -> eyre::Result<Vec<CameraInfo>> {
        let result = self.list
            .iter()
            .filter_map(|hal| hal.cameras().ok())
            .flatten()
            .collect();
        Ok(result)
    }

    pub fn camera(&self, id: &str) -> eyre::Result<Arc<dyn Camera + Send + Sync>> {
        let camera = self.list
            .iter()
            .filter_map(|hal| hal.camera(id))
            .next();
        if let Some(camera) = camera {
            Ok(camera)
        } else {
            eyre::bail!("Camera with id={id} not found");
        }
    }

    pub fn telescope(&self, id: &str) -> eyre::Result<Arc<dyn Telescope + Send + Sync>> {
        let telescope = self.list
            .iter()
            .filter_map(|hal| hal.telescope(id))
            .next();
        if let Some(telescope) = telescope {
            Ok(telescope)
        } else {
            eyre::bail!("Telescope with id={id} not found");
        }
    }

    pub fn focuser(&self, id: &str) -> eyre::Result<Arc<dyn Focuser + Send + Sync>> {
        let focuser = self.list
            .iter()
            .filter_map(|hal| hal.focuser(id))
            .next();
        if let Some(focuser) = focuser {
            Ok(focuser)
        } else {
            eyre::bail!("Focuser with id={id} not found");
        }
    }

    pub fn filter_wheel(&self, id: &str) -> eyre::Result<Arc<dyn FilterWheel + Send + Sync>> {
        let filter_wheel = self.list
            .iter()
            .filter_map(|hal| hal.filter_wheel(id))
            .next();
        if let Some(filter_wheel) = filter_wheel {
            Ok(filter_wheel)
        } else {
            eyre::bail!("Filter wheel with id={id} not found");
        }
    }

    /// Starts autoconnect of the selected devices. Backends where selecting a
    /// device means connecting to it must implement this: filter `selected_ids`
    /// against their own registry, activate the matches off the caller thread,
    /// sending `DeviceConnected` as each succeeds.
    pub fn autoconnect_on_startup(&self, selected_ids: &[String]) {
        for impl_ in &self.list {
            impl_.autoconnect_on_startup(selected_ids);
        }
    }
}

pub trait HalImpl {
    fn state(&self) -> HalState;
    fn disconnect(&self) -> eyre::Result<()>;
    /// Ticked by `Hal` unconditionally (one failing impl never skips the others).
    /// Returning Err aborts the active engine mode, and so does `HalEvent::Error`:
    /// retry transient device failures inside the device ticks and report only
    /// final failures (see `AscomHalImpl`).
    fn timer_tick(&self, timer_period_ms: usize) -> eyre::Result<()>;
    fn devices(&self, type_filter: DeviceType) -> eyre::Result<Vec<DeviceInfo>>;
    fn cameras(&self) -> eyre::Result<Vec<CameraInfo>>;
    fn camera(&self, id: &str) -> Option<Arc<dyn Camera + Send + Sync>>;
    fn telescope(&self, id: &str) -> Option<Arc<dyn Telescope + Send + Sync>>;
    fn focuser(&self, id: &str) -> Option<Arc<dyn Focuser + Send + Sync>>;
    fn filter_wheel(&self, id: &str) -> Option<Arc<dyn FilterWheel + Send + Sync>>;

    /// Called once at startup after the UI is up. Backends that connect
    /// explicitly (an INDI server, an Alpaca endpoint) leave this as the default
    /// no-op; backends where a selection is a connection should activate the
    /// devices listed in `selected_ids`, off the caller thread.
    fn autoconnect_on_startup(&self, _selected_ids: &[String]) {}
}

///////////////////////////////////////////////////////////////////////////////
// Device

pub trait Device {
    /// Unique backend key, stable and safe to persist; see `DeviceInfo::id`
    fn id(&self) -> &str;

    /// Human-readable label for display and logs; see `DeviceInfo::name`
    fn name(&self) -> &str;

    fn is_active(&self) -> eyre::Result<bool>;

    /// Connects the device. Must be idempotent. Called outside of any locks
    /// (it may block and HAL events are executed synchronously on the caller thread).
    /// No-op for implementations where device selection means connection.
    fn activate(&self) -> eyre::Result<()> { Ok(()) }

    /// Disconnects the device. Must be idempotent and never fail hard.
    fn deactivate(&self) -> eyre::Result<()> { Ok(()) }
}

///////////////////////////////////////////////////////////////////////////////
// Camera

#[derive(Debug, Serialize, Deserialize, PartialEq, Clone, Copy, Default)]
pub enum FrameType {
    #[default]
    Lights,
    Flats,
    Darks,
    Biases,
}

#[derive(PartialEq, Clone, Copy)]
pub enum CameraShotType {
    RawCcdData,
    ReadyImage,
}

bitflags! {
    #[derive(Debug, Clone, Copy)]
    pub struct CameraFeatures: u32 {
        const CAN_START_EXP_AT_DOWNLOAD_BEGIN = (1 << 0);
    }
}

/// Interface to extract data from camera shot
pub trait CameraShot {
    fn get_type(&self) -> CameraShotType;
    fn get_raw(&self) -> eyre::Result<crate::image::raw::RawImage>;
    fn get_image(&self, image: &mut crate::image::image::Image) -> eyre::Result<()>;
    fn download_time(&self) -> f64;
    fn file_ext(&self) -> &str;
    fn save_to_file(&self, file_name: &Path) -> eyre::Result<()>;
}

pub trait Camera : Device {
    fn features(&self) -> CameraFeatures;
    fn init_before_shot(&self) -> eyre::Result<()>;

    // Exposure
    fn exposure_range(&self) -> eyre::Result<RangeInclusive<f64>>;
    /// Starts an exposure. ASCOM/Alpaca impls must send `HalEvent::CameraBeforeShot`
    /// synchronously before touching the driver and before taking any lock:
    /// event handlers may re-enter the device
    fn start_exposure(&self, duration: f64) -> eyre::Result<()>;
    fn abort_exposure(&self) -> eyre::Result<()>;
    fn remaining_time(&self) -> Option<f64>;

    // Frame type
    fn set_frame_type(&self, frame_type: FrameType) -> eyre::Result<()>;

    // Frame
    fn pixel_size_um(&self) -> eyre::Result<(f64, f64)>;
    fn is_frame_supported(&self) -> eyre::Result<bool>;
    fn ccd_size(&self) -> eyre::Result<(usize, usize)>;
    /// Sub-frame in unbinned sensor pixels (INDI SET_REGION semantics).
    /// Implementations whose driver counts binned pixels (ASCOM) must convert.
    fn set_frame(&self, x: usize, y: usize, width: usize, height: usize) -> eyre::Result<()>;

    // Gain
    fn is_gain_supported(&self) -> eyre::Result<bool>;
    fn gain_range(&self) -> eyre::Result<RangeInclusive<f64>>;
    fn set_gain(&self, value: f64) -> eyre::Result<()>;

    // Offset
    fn is_offset_supported(&self) -> eyre::Result<bool>;
    fn offset_range(&self) -> eyre::Result<RangeInclusive<f64>>;
    fn set_offset(&self, value: f64) -> eyre::Result<()>;

    // Bin
    fn is_binning_supported(&self) -> eyre::Result<bool>;
    fn max_binning(&self) -> eyre::Result<(usize/*x*/, usize/*y*/)>;
    fn set_binning(&self, bin_x: usize, bin_y: usize) -> eyre::Result<()>;

    // Cooler
    fn is_cooler_supported(&self) -> eyre::Result<bool>;
    fn temperature(&self) -> eyre::Result<f64>;
    fn temperature_range(&self) -> eyre::Result<RangeInclusive<f64>>;
    fn set_temperature(&self, temperature: Option<f64>) -> eyre::Result<()>;

    // Heater
    fn is_heater_supported(&self) -> eyre::Result<bool>;
    fn heater_ctrl_list(&self) -> eyre::Result<Vec<(String/*id*/, String/*text*/)>>;
    fn control_heater(&self, id: &str) -> eyre::Result<()>;

    // Fan
    fn is_fan_ctrl_supported(&self) -> eyre::Result<bool>;
    fn enable_fan(&self, enable: bool) -> eyre::Result<()>;

    // Low noise mode
    fn is_low_noise_supported(&self) -> eyre::Result<bool>;
    fn enable_low_noise_mode(&self, enable: bool) -> eyre::Result<()>;

    // High fullwell mode
    fn is_high_fullwell_supported(&self) -> eyre::Result<bool>;
    fn enable_high_fullwell_mode(&self, enable: bool) -> eyre::Result<()>;

    // Conversion gain
    fn is_conversion_gain_supported(&self) -> eyre::Result<bool>;
    fn conversion_gain_list(&self) -> eyre::Result<Vec<(String/*id*/, String/*text*/)>>;
    fn set_conversion_gain(&self, id: &str) -> eyre::Result<()>;

    // Telescope
    fn set_telescope_focal_len(&self, focal_len: f64) -> eyre::Result<()>;

    /// Mount pointing at exposure start: RA and Dec **in degrees**
    /// (`Telescope::eq_coord()` returns RA in hours - convert before calling).
    /// HALs which build FITS headers themselves use it for the RA/DEC keywords.
    fn set_shot_eq_coord(&self, _ra: f64, _dec: f64) {}
}

/// Set Engine-sampled shot metadata in a fresh `RawImageInfo`
/// (shared by the ASCOM Classic and Alpaca backends)
pub(crate) fn apply_shot_metadata(
    info:      &mut crate::image::raw::RawImageInfo,
    time:      Option<chrono::DateTime<chrono::Utc>>,
    eq_ra:     Option<f64>,
    eq_dec:    Option<f64>,
    focal_len: Option<f64>,
) {
    info.time      = time;
    info.ra        = eq_ra;
    info.dec       = eq_dec;
    info.focal_len = focal_len;
}

/// Converts an unbinned-pixel rect to binned pixels, clamped to the binned sensor.
///
/// The binned cells exactly cover the requested unbinned span `[x, x + width)`
/// (start floors, size extends to the last touched cell), then the rect is
/// clamped inside `sensor / bin`. Returns (x, y, width, height) in binned pixels.
pub(crate) fn unbinned_rect_to_binned(
    x: usize, y: usize, width: usize, height: usize,
    bin_x: usize, bin_y: usize,
    sensor_x: usize, sensor_y: usize,
) -> (usize, usize, usize, usize) {
    let bin_x = usize::max(bin_x, 1);
    let bin_y = usize::max(bin_y, 1);
    let limit_x = usize::max(sensor_x / bin_x, 1);
    let limit_y = usize::max(sensor_y / bin_y, 1);

    let bx = usize::min(x / bin_x, limit_x - 1);
    let by = usize::min(y / bin_y, limit_y - 1);
    // Cells touched by [x % bin + width] starting at the floored cell
    let bw = ((x % bin_x + width).div_ceil(bin_x)).min(limit_x - bx).max(1);
    let bh = ((y % bin_y + height).div_ceil(bin_y)).min(limit_y - by).max(1);
    (bx, by, bw, bh)
}

#[cfg(test)]
mod tests {
    use super::unbinned_rect_to_binned;

    #[test]
    fn bin1_is_identity() {
        assert_eq!(unbinned_rect_to_binned(10, 20, 300, 400, 1, 1, 6216, 4152),
            (10, 20, 300, 400));
    }

    #[test]
    fn full_frame_at_bin2() {
        // The take_shot case that failed on the ASCOM ToupTek driver
        assert_eq!(unbinned_rect_to_binned(0, 0, 6216, 4152, 2, 2, 6216, 4152),
            (0, 0, 3108, 2076));
    }

    #[test]
    fn centered_crop_at_bin2() {
        // CenterHalf of 6216x4152: x=1554, y=1038, 3108x2076 unbinned
        assert_eq!(unbinned_rect_to_binned(1554, 1038, 3108, 2076, 2, 2, 6216, 4152),
            (777, 519, 1554, 1038));
    }

    #[test]
    fn misaligned_start_keeps_full_coverage() {
        // Centered 3/4 crop of 6216: x=777 (odd), width=4662
        let (bx, _, bw, _) = unbinned_rect_to_binned(777, 0, 4662, 100, 2, 2, 6216, 4152);
        assert_eq!((bx, bw), (388, 2332));
        // Binned cells [388, 2720) cover unbinned [776, 5440) >= requested [777, 5439)
        assert!(bx * 2 <= 777 && (bx + bw) * 2 >= 777 + 4662);
    }

    #[test]
    fn asymmetric_binning() {
        // Legal with CanAsymmetricBin: axes divide independently
        assert_eq!(unbinned_rect_to_binned(0, 0, 6216, 4152, 2, 4, 6216, 4152),
            (0, 0, 3108, 1038));
    }

    #[test]
    fn odd_rect_stays_inside_binned_sensor() {
        // Odd start floors, size ceils, result clamps inside 1554x1038
        let (x, y, w, h) = unbinned_rect_to_binned(3107, 4151, 6216, 4152, 4, 4, 6216, 4152);
        assert_eq!((x, y), (776, 1037));
        assert!(x + w <= 1554 && y + h <= 1038);
        assert!(w >= 1 && h >= 1);
    }
}

///////////////////////////////////////////////////////////////////////////////
// Telescope (mount)

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelescopeMoveDir {
    North, South, West, East,
    NorthWest, NorthEast, SouthWest, SouthEast,
}

#[derive(Clone, Copy, Eq, PartialEq, Default)]
pub enum TelescopeState {
    #[default]
    Stopped,
    Parked,
    Tracking,
    Slewing,
    Error,
    Correction,
    Moved,
}

pub struct TelescopeSite {
    pub latitude: f64,
    pub longitude: f64,
    pub elevation: f64,
}

pub trait Telescope : Device {
    fn state(&self) -> eyre::Result<TelescopeState>;
    fn site(&self) -> eyre::Result<TelescopeSite>;

    fn is_abort_motion_supported(&self) -> bool;
    fn abort_motion(&self) -> eyre::Result<()>;

    fn is_parked(&self) -> eyre::Result<bool>;
    fn park(&self) -> eyre::Result<()>;
    fn unpark(&self) -> eyre::Result<()>;

    fn is_tracking(&self) -> eyre::Result<bool>;
    fn track(&self, enabled: bool) -> eyre::Result<()>;

    fn revert_motion(&self, reverse_ns: bool, reverse_we: bool) -> eyre::Result<()>;
    fn move_(&self, direction: TelescopeMoveDir) -> eyre::Result<()>;

    fn slew_speed_list(&self) -> eyre::Result<Vec<(String/*id*/, String/*text*/)>>;
    fn set_slew_speed(&self, speed_id: &str) -> eyre::Result<()>;
    fn eq_coord(&self) -> eyre::Result<(f64/*ra*/, f64/*dec*/)>;
    fn goto_and_track(&self, ra: f64, dec: f64) -> eyre::Result<()>;
    fn is_slewing(&self) -> eyre::Result<bool>;

    fn sync(&self, ra: f64, dec: f64) -> eyre::Result<()>;

    fn is_guide_rate_supported(&self) -> eyre::Result<bool>;
    fn guide_rate(&self) -> eyre::Result<(f64/*ns*/, f64/*we*/)>;
    fn pulse_max_duration(&self) -> eyre::Result<(f64/*ns*/, f64/*we*/)>;
    fn can_set_guide_rate(&self) -> eyre::Result<bool>;
    fn set_guide_rate(&self, rate_ns: f64, rate_we: f64) -> eyre::Result<()>;
    fn pulse_guide(&self, duration_ns: f64, duration_we: f64) -> eyre::Result<()>;
    fn is_pulse_guiding(&self) -> eyre::Result<bool>;
}

///////////////////////////////////////////////////////////////////////////////
// Focuser

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum FocuserState {
    Stopped,
    Moving,
    Error,
}

pub trait Focuser : Device {
    fn state(&self) -> eyre::Result<FocuserState>;
    fn abs_position_range(&self) -> eyre::Result<RangeInclusive<f64>>;
    fn abs_position(&self) -> eyre::Result<f64>;
    fn set_abs_position(&self, value: f64) -> eyre::Result<()>;
    fn temperature(&self) -> eyre::Result<f64>;
}

///////////////////////////////////////////////////////////////////////////////
// Filter wheel

pub trait FilterWheel : Device {
    fn list_and_active(&self) -> eyre::Result<(Vec<String>, usize)>;
    fn set_active(&self, active_elem: usize) -> eyre::Result<()>;
}
