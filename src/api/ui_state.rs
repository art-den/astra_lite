//! UI-independent panel states for the future web interface.
//!
//! Each `*_panel_state` function computes the complete set of widget
//! properties for one panel from server-side sources (engine, options,
//! HAL). The GTK UI applies the result mechanically. No GTK types here.
//!
//! NOTE: these getters are not fully side-effect free: a failing HAL query
//! reports `Event::ErrorMessage` through the engine (see `hal_or_report`).
//! Once a web API exists, such errors should travel inside the state structs.

use std::ops::RangeInclusive;
use std::sync::Arc;

use serde::Serialize;

use crate::core::commands::{ModeCommand, ModeCommandReply};
use crate::core::engine::{Engine, ModeKind};
use crate::core::events::Event;
use crate::core::mode_polar_align::{PolarAlignCommand, PolarAlignState, PolarAlignmentEvent};
use crate::core::preview::ResultImageInfo;
use crate::core::utils::{FileNameArg, FileNameUtils};
use crate::guiding::external_guider::ExtGuiderState;
use crate::hal::{Camera, DeviceType, FrameType, HalImpl, HalState, Telescope, TelescopeState};
use crate::image::cam_db::get_cam_info;
use crate::image::histogram::HistogramChan;
use crate::image::info::{FlatInfoChan, LightFrameInfo, seconds_to_total_time_str};
use crate::image::raw::CalibrMethods;
use crate::image::stars::Stars;
use crate::options::{Binning, GuidingMode, PreviewSource};
use crate::sky_math::math::{HorizCoord, radian_to_degree};
use crate::utils::log_utils::{error_to_log_string, error_to_user_string};
use ::indi::{degree_to_str, degree_to_str_short, hour_to_str};

/// Serializable spinbutton range + parameters (mirrors `correct_spinbutton_by_range`).
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct SpinRange {
    pub start:  f64,
    pub end:    f64,
    pub digits: u32,
    pub step:   Option<f64>,
}

impl SpinRange {
    fn from_range(range: RangeInclusive<f64>, digits: u32, step: Option<f64>) -> Self {
        Self { start: *range.start(), end: *range.end(), digits, step }
    }
}

/// (id, label) pair for a combobox item.
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct IdLabel {
    pub id:    String,
    pub label: String,
}

/// HAL query used to build panel state: on failure log + send `Event::ErrorMessage`
/// (the UI shows it; unlike `Event::Error` it does not abort the active mode) and
/// return `None` so the caller can fall back to a default.
fn hal_or_report<T>(
    engine: &Engine,
    what:   &str,
    query:  impl FnOnce() -> eyre::Result<T>
) -> Option<T> {
    match query() {
        Ok(v) => Some(v),
        Err(e) => {
            log::error!("Panel state: {} failed: {}", what, error_to_log_string(&e));
            engine.events.send(Event::ErrorMessage(format!("{}: {}", what, error_to_user_string(&e))));
            None
        }
    }
}

/// Device list for a device selection combobox
fn device_id_labels(engine: &Engine, type_: DeviceType) -> Vec<IdLabel> {
    engine.hal.devices(type_)
        .unwrap_or_default()
        .into_iter()
        .map(|d| IdLabel { id: d.id, label: d.name })
        .collect()
}

/// Slew speed list for a mount speed combobox
fn slew_speed_labels(engine: &Engine, telescope: Option<&(dyn Telescope + Send + Sync)>) -> Vec<IdLabel> {
    let Some(t) = telescope else { return Vec::new(); };
    hal_or_report(engine, "Mount slew speed list", || t.slew_speed_list())
        .unwrap_or_default()
        .into_iter()
        .map(|(id, label)| IdLabel { id, label })
        .collect()
}

/// Camera exposure range for auxiliary panel spinners (plate solve, focuser, guiding).
fn aux_exp_spin_range(camera: Option<&(dyn Camera + Send + Sync)>) -> Option<SpinRange> {
    let range = camera?.exposure_range().ok()?;
    Some(SpinRange::from_range(range, 1, Some(1.0)))
}

// ---------------------------------------------------------------------------
// Camera

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CamCommonState {
    pub bx_take_shot_sensitive:  bool,
    pub l_cam_list_sensitive:    bool,
    pub cb_cam_list_sensitive:   bool,
    pub chb_live_view_sensitive: bool,
    pub cb_cam_list_active_id:   Option<String>,
    // NOTE: cheap local HAL query; keep it here
    pub cam_list:                Vec<IdLabel>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CamCtrlState {
    pub grid_sensitive:          bool,
    pub chb_fan_visible:         bool,
    pub chb_fan_sensitive:       bool,
    pub l_heater_visible:        bool,
    pub cb_heater_visible:       bool,
    pub chb_low_noise_visible:   bool,
    pub chb_low_noise_sensitive: bool,
    pub l_conv_gain_visible:     bool,
    pub cb_conv_gain_visible:    bool,
    pub l_conv_gain_sensitive:   bool,
    pub cb_conv_gain_sensitive:  bool,
    pub chb_high_fw_visible:     bool,
    pub chb_high_fw_sensitive:   bool,
    pub chb_cooler_sensitive:    bool,
    pub spb_temp_sensitive:      bool,
    pub spb_temp_range:          Option<SpinRange>,
    // NOTE: HAL property queries, recomputed on every state build; consider a
    // separate on-demand struct (only the ctrl panel uses them)
    pub heater_list:             Vec<IdLabel>,
    pub conv_gain_list:          Vec<IdLabel>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CamFrameState {
    pub grid_sensitive:         bool,
    pub cb_mode_sensitive:      bool,
    pub chb_auto_exp_sensitive: bool,
    pub spb_exp_sensitive:      bool,
    pub cb_crop_sensitive:      bool,
    pub spb_gain_sensitive:     bool,
    pub spb_offset_sensitive:   bool,
    pub cb_bin_sensitive:       bool,
    pub spb_exp_range:          Option<SpinRange>,
    pub spb_gain_range:         Option<SpinRange>,
    pub spb_offset_range:       Option<SpinRange>,
    // NOTE: cheap camera queries; keep it here
    pub bin_list:               Vec<IdLabel>,
    pub calibr_label:           String,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CamCalibrState {
    pub grid_sensitive:          bool,
    pub chb_dark_sensitive:      bool,
    pub chb_flat_sensitive:      bool,
    pub fch_flat_sensitive:      bool,
    pub l_hot_px_warn_visible:   bool,
    pub l_hot_px_warn_sensitive: bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CamRawState {
    pub grid_sensitive:            bool,
    pub btn_start_label:           String,
    pub chb_save_master_sensitive: bool,
    pub chb_frames_cnt_sensitive:  bool,
    pub spb_frames_cnt_sensitive:  bool,
    pub total_raw_time_text:       String,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CamLiveStState {
    pub grid_sensitive:            bool,
    pub chb_save_period_sensitive: bool,
    pub spb_save_period_sensitive: bool,
    pub chb_save_orig_sensitive:   bool,
    pub chb_frames_cnt_sensitive:  bool,
    pub spb_frames_cnt_sensitive:  bool,
    pub fch_path_sensitive:        bool,
    pub l_no_tracks_visible:       bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CamQualityState {
    pub bx_sensitive:                bool,
    pub spb_max_fwhm_sensitive:      bool,
    pub spb_max_oval_sensitive:      bool,
    pub spb_max_temp_diff_sensitive: bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CamActionsState {
    pub take_shot:              bool,
    pub stop_shot:              bool,
    pub start_save_raw_frames:  bool,
    pub stop_save_raw_frames:   bool,
    pub continue_save_raw:      bool,
    pub start_live_stacking:    bool,
    pub stop_live_stacking:     bool,
    pub continue_live_stacking: bool,
    pub load_image:             bool,
}

/// CCD temperature / cooler power readouts (info panel). `None` renders as
/// an empty label (today's initial state).
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CamInfoState {
    pub ccd_temp:   Option<f64>,
    pub cooler_pwr: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct CameraPanelState {
    pub module_panel_visible: bool,
    pub common:               CamCommonState,
    pub ctrl:                 CamCtrlState,
    pub frame:                CamFrameState,
    pub calibr:               CamCalibrState,
    pub raw:                  CamRawState,
    pub live_st:              CamLiveStState,
    pub quality:              CamQualityState,
    pub actions:              CamActionsState,
    pub info:                 CamInfoState,
}

/// Active calibration methods label ("Dark, Flat, Hot pixels", or "---" if none)
fn compute_calibr_label(engine: &Engine, camera: &Arc<dyn Camera + Send + Sync>) -> String {
    let options = engine.options.read().unwrap();
    let mut result_str = String::new();
    if matches!(options.cam.frame.frame_type, FrameType::Lights | FrameType::Flats) {
        let to_calibrate = FileNameArg::Options(&options.cam);
        let mut fn_utils = FileNameUtils::default();
        fn_utils.init(&(Arc::clone(camera) as Arc<_>));
        let defect_pixel_file = fn_utils.defect_pixels_file_name(
            &to_calibrate,
            &options.calibr.dark_library_path
        );
        let (subtract_fname, subtract_method) = fn_utils.get_subtract_master_fname(
            &to_calibrate,
            &options.calibr.dark_library_path
        );
        if options.calibr.dark_frame_en && subtract_fname.is_file() {
            if subtract_method.contains(CalibrMethods::BY_DARK) {
                result_str += "Dark";
            } else if subtract_method.contains(CalibrMethods::BY_BIAS) {
                result_str += "Bias";
            }
        }
        if options.cam.frame.frame_type == FrameType::Lights
        && options.calibr.flat_frame_en
        && options.calibr.flat_frame_fname.is_file() {
            if !result_str.is_empty() { result_str += ", "; }
            result_str += "Flat";
        }
        if options.calibr.dark_frame_en && defect_pixel_file.is_file() {
            if !result_str.is_empty() { result_str += ", "; }
            result_str += "Hot pixels";
        }
    }
    if result_str.is_empty() {
        result_str += "---";
    }
    result_str
}

pub fn camera_panel_state(engine: &Engine) -> CameraPanelState {
    // Device selection must work without a connected camera, so mode + cam_list
    // are computed before the camera lookup
    let modes = engine.modes();
    let mode_kind = modes.active.kind();
    let waiting = mode_kind == ModeKind::Waiting;
    let single_shot = mode_kind == ModeKind::SingleShot;
    let liveview_active = mode_kind == ModeKind::LiveView;
    let saving_frames = mode_kind == ModeKind::SavingRawFrames;
    let saving_frames_paused = modes.aborted
        .as_ref()
        .map(|mode| mode.kind() == ModeKind::SavingRawFrames)
        .unwrap_or(false);
    let live_active = mode_kind == ModeKind::LiveStacking;
    let livestacking_paused = modes.aborted
        .as_ref()
        .map(|mode| mode.kind() == ModeKind::LiveStacking)
        .unwrap_or(false);
    drop(modes);

    let cam_list = device_id_labels(engine, DeviceType::CAMERA);

    // Pure-options inputs, computed before the camera lookup: device selection,
    // the warning labels and the total-time label must work without a camera
    let (cb_cam_list_active_id, total_raw_time_text, hot_pixels, l_no_tracks_visible) = {
        let options = engine.options.read().unwrap();
        let device_id = options.cam.device_id.as_str();
        let exposure = options.cam.frame.exposure();
        let frame_cnt = options.raw_frames.frame_cnt;
        (
            if device_id.is_empty() { None } else { Some(device_id.to_string()) },
            format!(
                "{:.1}s x {} ~ {}",
                exposure,
                frame_cnt,
                seconds_to_total_time_str(exposure * frame_cnt as f64, false)
            ),
            options.calibr.hot_pixels,
            options.live.remove_tracks,
        )
    };

    let Some(camera) = engine.cur_devices.camera() else {
        // Only device selection stays usable; picking a camera starts its connection
        return CameraPanelState {
            common: CamCommonState {
                l_cam_list_sensitive:  waiting,
                cb_cam_list_sensitive: waiting,
                cb_cam_list_active_id,
                cam_list,
                ..Default::default()
            },
            calibr: CamCalibrState {
                l_hot_px_warn_visible:   hot_pixels,
                l_hot_px_warn_sensitive: hot_pixels,
                ..Default::default()
            },
            raw: CamRawState {
                total_raw_time_text,
                ..Default::default()
            },
            live_st: CamLiveStState {
                l_no_tracks_visible,
                ..Default::default()
            },
            ..Default::default()
        };
    };

    // Info readouts: engine-side cache of the last HAL event payloads
    let info = CamInfoState {
        ccd_temp:   engine.cur_devices.cam_ccd_temp(),
        cooler_pwr: engine.cur_devices.cam_cooler_pwr(),
    };

    // Exposure
    let exp_range = camera.exposure_range().ok();
    let exposure_supported = exp_range.is_some();
    let spb_exp_range = exp_range.map(|r| SpinRange::from_range(r, 4, Some(1.0)));

    // Temperature
    let temp_supported = camera.is_cooler_supported().unwrap_or(false);
    let spb_temp_range = if temp_supported {
        camera.temperature_range().ok().map(|r| SpinRange::from_range(r, 0, Some(1.0)))
    } else {
        None
    };

    // Gain
    let gain_supported = camera.is_gain_supported().unwrap_or(false);
    let spb_gain_range = if gain_supported {
        camera.gain_range().ok().map(|r| SpinRange::from_range(r, 0, None))
    } else {
        None
    };

    // Offset
    let offset_supported = camera.is_offset_supported().unwrap_or(false);
    let spb_offset_range = if offset_supported {
        camera.offset_range().ok().map(|r| SpinRange::from_range(r, 0, None))
    } else {
        None
    };

    let crop_supported = camera.is_frame_supported().unwrap_or(false);
    // TODO: use max bin
    let binning_supported = camera.is_binning_supported().unwrap_or(false);
    let fan_supported = camera.is_fan_ctrl_supported().unwrap_or(false);
    let heater_supported = camera.is_heater_supported().unwrap_or(false);
    let low_noise_supported = camera.is_low_noise_supported().unwrap_or(false);
    let conv_gain_supported = camera.is_conversion_gain_supported().unwrap_or(false);
    let high_fullwell_supported = camera.is_high_fullwell_supported().unwrap_or(false);

    let (cooler_active, frame_mode, quality_use_max_fwhm, quality_use_max_ovality, quality_check_ccd_temp, raw_has_finite_count) = {
        let options = engine.options.read().unwrap();
        (
            options.cam.ctrl.enable_cooler,
            options.cam.frame.frame_type,
            options.quality.use_max_fwhm,
            options.quality.use_max_ovality,
            options.quality.check_ccd_temp,
            options.raw_frames.has_finite_count(),
        )
    };

    // Bin list
    let bin_list = {
        let mut list = Vec::new();
        if let Ok((max_width, max_height)) = camera.ccd_size()
            && let Ok((max_hor_bin, max_vert_bin)) = camera.max_binning() {
            let max_bin = usize::min(max_hor_bin, max_vert_bin);
            for bin in [Binning::Orig, Binning::Bin2, Binning::Bin4] {
                let ratio = bin.get_ratio();
                if ratio > max_bin { break; }
                let label = if ratio == 1 {
                    format!("{} x {}", max_width, max_height)
                } else {
                    format!("{} x {} (bin{})", max_width / ratio, max_height / ratio, ratio)
                };
                list.push(IdLabel { id: bin.to_active_id().unwrap_or_default().to_string(), label });
            }
        }
        list
    };

    // Heater + conversion gain lists
    let heater_list = if camera.is_heater_supported().unwrap_or(false) {
        hal_or_report(engine, "Heater control list", || camera.heater_ctrl_list())
            .unwrap_or_default()
            .into_iter()
            .map(|(id, label)| IdLabel { id, label })
            .collect()
    } else {
        Vec::new()
    };
    let conv_gain_list = if camera.is_conversion_gain_supported().unwrap_or(false) {
        hal_or_report(engine, "Conversion gain list", || camera.conversion_gain_list())
            .unwrap_or_default()
            .into_iter()
            .map(|(id, label)| IdLabel { id, label })
            .collect()
    } else {
        Vec::new()
    };

    let frame_mode_is_lights = frame_mode == FrameType::Lights;
    let frame_mode_is_flat = frame_mode == FrameType::Flats;
    let frame_mode_is_dark = frame_mode == FrameType::Darks;

    let save_raw_btn_cap = match frame_mode {
        FrameType::Lights => "Start save\nLIGHTS",
        FrameType::Darks  => "Start save\nDARKS",
        FrameType::Biases => "Start save\nBIASES",
        FrameType::Flats  => "Start save\nFLATS",
    };

    let calibr_label = compute_calibr_label(engine, &camera);

    let cam_active = camera.is_active().unwrap_or(false);

    let can_change_cam_opts = !saving_frames && !live_active;
    let can_change_mode = waiting || single_shot || liveview_active;
    let can_change_frame_opts = waiting || liveview_active;
    let can_change_live_stacking_opts = waiting || liveview_active;
    let can_change_cal_ops = !liveview_active;

    CameraPanelState {
        module_panel_visible: cam_active,
        common:               CamCommonState {
            bx_take_shot_sensitive:  true,
            l_cam_list_sensitive:    waiting,
            cb_cam_list_sensitive:   waiting,
            chb_live_view_sensitive: (exposure_supported && liveview_active) || can_change_mode,
            cb_cam_list_active_id,
            cam_list,
        },
        ctrl: CamCtrlState {
            grid_sensitive:          cam_active,
            chb_fan_visible:         fan_supported,
            chb_fan_sensitive:       !cooler_active,
            l_heater_visible:        heater_supported,
            cb_heater_visible:       heater_supported,
            chb_low_noise_visible:   low_noise_supported,
            chb_low_noise_sensitive: cam_active && can_change_cam_opts,
            l_conv_gain_visible:     conv_gain_supported,
            cb_conv_gain_visible:    conv_gain_supported,
            l_conv_gain_sensitive:   cam_active && can_change_cam_opts,
            cb_conv_gain_sensitive:  cam_active && can_change_cam_opts,
            chb_high_fw_visible:     high_fullwell_supported,
            chb_high_fw_sensitive:   cam_active && can_change_cam_opts,
            chb_cooler_sensitive:    temp_supported && can_change_cam_opts,
            spb_temp_sensitive:      cooler_active && temp_supported && can_change_cam_opts,
            spb_temp_range,
            heater_list,
            conv_gain_list,
        },
        frame: CamFrameState {
            grid_sensitive:         cam_active,
            cb_mode_sensitive:      waiting,
            chb_auto_exp_sensitive: exposure_supported && can_change_frame_opts && frame_mode_is_flat,
            spb_exp_sensitive:      exposure_supported && can_change_frame_opts,
            cb_crop_sensitive:      crop_supported && can_change_frame_opts,
            spb_gain_sensitive:     gain_supported && can_change_frame_opts,
            spb_offset_sensitive:   offset_supported && can_change_frame_opts,
            cb_bin_sensitive:       binning_supported && can_change_frame_opts,
            spb_exp_range,
            spb_gain_range,
            spb_offset_range,
            bin_list,
            calibr_label,
        },
        calibr: CamCalibrState {
            grid_sensitive:          cam_active,
            chb_dark_sensitive:      can_change_cal_ops,
            chb_flat_sensitive:      can_change_cal_ops,
            fch_flat_sensitive:      can_change_cal_ops,
            l_hot_px_warn_visible:   hot_pixels,
            l_hot_px_warn_sensitive: hot_pixels,
        },
        raw: CamRawState {
            grid_sensitive:            cam_active,
            btn_start_label:           save_raw_btn_cap.to_string(),
            chb_save_master_sensitive: can_change_cal_ops && (frame_mode_is_flat || frame_mode_is_dark) && !saving_frames && raw_has_finite_count,
            chb_frames_cnt_sensitive:  !saving_frames && can_change_mode,
            spb_frames_cnt_sensitive:  !saving_frames && can_change_mode,
            total_raw_time_text,
        },
        live_st: CamLiveStState {
            grid_sensitive:            cam_active,
            chb_save_period_sensitive: can_change_live_stacking_opts,
            spb_save_period_sensitive: can_change_live_stacking_opts,
            chb_save_orig_sensitive:   can_change_live_stacking_opts,
            chb_frames_cnt_sensitive:  can_change_live_stacking_opts,
            spb_frames_cnt_sensitive:  can_change_live_stacking_opts,
            fch_path_sensitive:        can_change_live_stacking_opts,
            l_no_tracks_visible,
        },
        quality: CamQualityState {
            bx_sensitive:                cam_active,
            spb_max_fwhm_sensitive:      quality_use_max_fwhm,
            spb_max_oval_sensitive:      quality_use_max_ovality,
            spb_max_temp_diff_sensitive: quality_check_ccd_temp,
        },
        actions: CamActionsState {
            take_shot:              exposure_supported && !single_shot && waiting,
            stop_shot:              single_shot,
            start_save_raw_frames:  exposure_supported && !saving_frames && can_change_mode,
            stop_save_raw_frames:   saving_frames,
            continue_save_raw:      saving_frames_paused && can_change_mode,
            start_live_stacking:    exposure_supported && !live_active && can_change_mode && frame_mode_is_lights,
            stop_live_stacking:     live_active,
            continue_live_stacking: livestacking_paused && can_change_mode,
            load_image:             waiting,
        },
        info,
    }
}

// ---------------------------------------------------------------------------
// Main

/// Progress bar data (mirrors `core::events::Progress`, serializable).
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct ProgressState {
    pub cur:   usize,
    pub total: usize,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct MainActionsState {
    pub stop:      bool,
    pub continue_: bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct MainPanelState {
    pub actions:            MainActionsState,
    pub cur_action_caption: String,
    pub progress:           Option<ProgressState>,
}

pub fn main_panel_state(engine: &Engine) -> MainPanelState {
    let modes = engine.modes();
    let can_be_continued = modes.aborted
        .as_ref()
        .map(|m| m.can_be_continued_after_stop())
        .unwrap_or(false);
    let is_mode_running = modes.active.kind() != ModeKind::Waiting;
    let cur_action_caption = match (&modes.finished, is_mode_running) {
        (Some(finished), false) => format!("{} (finished)", finished.progress_string()),
        _ => {
            let mut caption = modes.active.progress_string();
            if let Some(aborted) = &modes.aborted {
                caption += " + ";
                caption += &aborted.progress_string();
                caption += " (aborted)";
            }
            caption
        }
    };
    // Abort sends no Progress event; active preferred over finished for previous-mode restore
    let progress = if is_mode_running {
        modes.active.progress()
    } else {
        modes.finished.as_ref()
            .and_then(|m| m.progress())
            .or_else(|| modes.aborted.as_ref().and_then(|m| m.progress()))
    };
    MainPanelState {
        actions: MainActionsState {
            stop:      modes.active.can_be_stopped(),
            continue_: can_be_continued,
        },
        cur_action_caption,
        progress: progress.map(|p| ProgressState { cur: p.cur, total: p.total }),
    }
}

// ---------------------------------------------------------------------------
// Mount

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct MountPanelState {
    pub module_panel_visible:   bool,
    pub bx_widgets_sensitive:   bool,
    pub chb_tracking_sensitive: bool,
    pub cb_speed_sensitive:     bool,
    pub chb_inv_ns_sensitive:   bool,
    pub chb_inv_we_sensitive:   bool,
    pub nav_buttons_sensitive:  bool,
    pub chb_tracking_active:    bool,
    pub chb_parked_active:      bool,
    // NOTE: cheap local HAL query; keep it here
    pub mount_list:             Vec<IdLabel>,
    // NOTE: HAL property query, recomputed on every state build; consider a
    // separate on-demand struct (only the ctrl panel uses it)
    pub slew_speed_list:        Vec<IdLabel>,
}

pub fn mount_panel_state(engine: &Engine) -> MountPanelState {
    let telescope = engine.cur_devices.telescope();

    let mount_list = device_id_labels(engine, DeviceType::TELESCOPE);
    let slew_speed_list = slew_speed_labels(engine, telescope.as_deref());
    let mnt_active = telescope.as_ref()
        .and_then(|t| t.is_active().ok())
        .unwrap_or(false);
    let parked = telescope.as_ref()
        .and_then(|t| t.is_parked().ok())
        .unwrap_or(false);
    let tracking = telescope.as_ref()
        .and_then(|t| t.is_tracking().ok())
        .unwrap_or(false);

    let mode_kind = {
        let modes = engine.modes();
        modes.active.kind()
    };
    let waiting = mode_kind == ModeKind::Waiting;
    let live_view = mode_kind == ModeKind::LiveView;
    let single_shot = mode_kind == ModeKind::SingleShot;

    let mount_ctrl_sensitive = mnt_active && (waiting || single_shot || live_view);
    let move_enabled = !parked && mount_ctrl_sensitive;

    MountPanelState {
        module_panel_visible:   mnt_active,
        bx_widgets_sensitive:   mount_ctrl_sensitive,
        chb_tracking_sensitive: move_enabled,
        cb_speed_sensitive:     move_enabled,
        chb_inv_ns_sensitive:   move_enabled,
        chb_inv_we_sensitive:   move_enabled,
        nav_buttons_sensitive:  move_enabled,
        chb_tracking_active:    tracking,
        chb_parked_active:      parked,
        mount_list,
        slew_speed_list,
    }
}

/// Color role for the mount state label; the GTK UI resolves roles to theme
/// colors and wraps text in Pango markup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum LabelColor { Ok, Warn, Err }

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct MountInfoState {
    /// Bold `l_state` text; None = no telescope selected (label unchanged, as today).
    pub state_text:  Option<String>,
    pub state_color: Option<LabelColor>,
    /// Formatted "RA Dec"; None = `eq_coord()` failed (label unchanged, as today);
    /// `Some("---")` when no telescope is selected.
    pub pos_text:    Option<String>,
}

/// `pushed` = state from `HalEvent::TelescopeStateChanged` (preferred over a
/// re-query to avoid racing a driver mid-transition); None = query
/// `telescope.state()` (full rebuild / web API path).
pub fn mount_info_state(engine: &Engine, pushed: Option<TelescopeState>) -> MountInfoState {
    let Some(telescope) = engine.cur_devices.telescope() else {
        // No telescope selected: pos shows "---", state label left unchanged
        return MountInfoState {
            pos_text: Some("---".to_string()),
            ..Default::default()
        };
    };

    // NOTE: deliberate deviation from `hal_or_report`: this getter runs on every
    // TelescopeStateChanged event; transient state() errors during transitions
    // are normal and would spam Event::ErrorMessage. Fall back to Error silently.
    let state = pushed
        .or_else(|| telescope.state().ok())
        .unwrap_or(TelescopeState::Error);
    let (state_text, state_color) = telescope_state_label(state);

    let pos_text = telescope.eq_coord().ok()
        .map(|(ra, dec)| format!("{} {}", hour_to_str(ra), degree_to_str(dec)));

    MountInfoState {
        state_text:  Some(state_text),
        state_color,
        pos_text,
    }
}

/// Pure mapping, unit-testable without devices.
fn telescope_state_label(s: TelescopeState) -> (String, Option<LabelColor>) {
    match s {
        TelescopeState::Stopped    => ("Stopped".to_string(), Some(LabelColor::Warn)),
        TelescopeState::Parked     => ("Parked".to_string(), None),
        TelescopeState::Tracking   => ("Tracking".to_string(), Some(LabelColor::Ok)),
        TelescopeState::Slewing    => ("Slewing".to_string(), Some(LabelColor::Warn)),
        TelescopeState::Error      => ("Error".to_string(), Some(LabelColor::Err)),
        TelescopeState::Correction => ("Correction".to_string(), Some(LabelColor::Warn)),
        TelescopeState::Moved      => ("Moved".to_string(), Some(LabelColor::Warn)),
    }
}

// ---------------------------------------------------------------------------
// Filter wheel

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct FltWheelPanelState {
    pub cb_filter_sensitive: bool,
    pub cb_device_sensitive: bool,
    pub cb_device_active_id: Option<String>,
    // NOTE: cheap local HAL query; keep it here
    pub flt_wheel_list:     Vec<IdLabel>,
    // NOTE: HAL property query, recomputed on every state build; consider a
    // separate on-demand struct (only the filter panel uses it).
    // Empty list + `None` active means "no answer from the wheel"
    pub filters:            Vec<String>,
    pub active_filter:      Option<usize>,
}

pub fn flt_wheel_panel_state(engine: &Engine) -> FltWheelPanelState {
    let filter_wheel = engine.cur_devices.filter_wheel();
    let cb_filter_sensitive = filter_wheel.as_ref()
        .and_then(|fw| fw.is_active().ok())
        .unwrap_or(false);

    let flt_wheel_list = device_id_labels(engine, DeviceType::FLT_WHEEL);

    let cur_device = engine.options.read().unwrap().filter_wheel.device.clone();
    let cb_device_active_id = if cur_device.is_empty() { None } else { Some(cur_device) };
    let cb_device_sensitive = !flt_wheel_list.is_empty();

    let (filters, active_filter) = filter_wheel.as_ref()
        .and_then(|fw| hal_or_report(engine, "Filter wheel list", || fw.list_and_active()))
        .map(|(list, active)| (list, Some(active)))
        .unwrap_or_default();

    FltWheelPanelState {
        cb_filter_sensitive,
        cb_device_sensitive,
        cb_device_active_id,
        flt_wheel_list,
        filters,
        active_filter,
    }
}

// ---------------------------------------------------------------------------
// Plate solving

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PlateSolvePanelState {
    pub grd_sensitive: bool,
    pub spb_exp_range: Option<SpinRange>,
}

pub fn plate_solve_panel_state(engine: &Engine) -> PlateSolvePanelState {
    let camera = engine.cur_devices.camera();
    let mount = engine.cur_devices.telescope();

    let cam_active = camera.as_ref()
        .and_then(|cam| cam.is_active().ok())
        .unwrap_or(false);
    let mnt_active = mount.and_then(|m| m.is_active().ok())
        .unwrap_or(false);

    let mode_kind = {
        let modes = engine.modes();
        modes.active.kind()
    };
    let waiting = mode_kind == ModeKind::Waiting;
    let live_view = mode_kind == ModeKind::LiveView;
    let single_shot = mode_kind == ModeKind::SingleShot;

    let grd_sensitive = mnt_active && cam_active && (waiting || single_shot || live_view);

    let spb_exp_range = aux_exp_spin_range(camera.as_deref());

    PlateSolvePanelState { grd_sensitive, spb_exp_range }
}

// ---------------------------------------------------------------------------
// Polar alignment

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PolarAlignActionsState {
    pub start_polar_alignment:   bool,
    pub restart_polar_alignment: bool,
    pub stop_polar_alignment:    bool,
    pub pa_manual_refresh:       bool,
}

/// Alignment-error readout (`l_step` + error strings + direction arrows).
/// NOTE: `Default` renders `'\0'` arrows — placeholder only; never render
/// `PolarAlignErrorState::default()`.
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PolarAlignErrorState {
    pub step:      usize,
    pub alt_err:   String,
    pub az_err:    String,
    pub total_err: String,
    pub alt_arrow: char,
    pub az_arrow:  char,
    pub alt_scale: u32,
    pub az_scale:  u32,
}

/// Font-size tier for an arrow label from |error| in arc-minutes:
/// >60' -> 5, >2' -> 3, else 1 (GTK applies it as `pango::AttrSize`).
fn pa_err_scale_tier(err: f64) -> u32 {
    let minutes = f64::abs(radian_to_degree(err) * 60.0);
    if minutes > 60.0 {
        5
    } else if minutes > 2.0 {
        3
    } else {
        1
    }
}

/// Builds the error-readout state from a raw measurement; formatting, arrows
/// and scale tiers moved verbatim from the GTK panel.
fn pa_error_state(horiz: &HorizCoord, total: f64, step: usize) -> PolarAlignErrorState {
    PolarAlignErrorState {
        step,
        alt_err:   degree_to_str_short(radian_to_degree(horiz.alt)),
        az_err:    degree_to_str_short(radian_to_degree(horiz.az)),
        total_err: degree_to_str_short(radian_to_degree(total)),
        alt_arrow: if horiz.alt < 0.0 { '↑' } else { '↓' },
        az_arrow:  if horiz.az < 0.0 { '→' } else { '←' },
        alt_scale: pa_err_scale_tier(horiz.alt),
        az_scale:  pa_err_scale_tier(horiz.az),
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PolarAlignPanelState {
    pub chb_auto_refresh_sensitive: bool,
    pub actions:                    PolarAlignActionsState,
    // NOTE: HAL property query, recomputed on every state build; consider a
    // separate on-demand struct (only the speed combobox uses it)
    pub slew_speed_list:            Vec<IdLabel>,
    /// `None` = no measurement to show (mode inactive / not yet measured)
    /// -> the panel renders its `"---"`/`""` defaults.
    pub last_error:                 Option<PolarAlignErrorState>,
}

pub fn polar_align_panel_state(engine: &Arc<Engine>) -> PolarAlignPanelState {
    let camera = engine.cur_devices.camera();
    let mount = engine.cur_devices.telescope();
    let cam_active = camera.as_ref().and_then(|c| c.is_active().ok()).unwrap_or(false);
    let mnt_active = mount.as_ref().and_then(|c| c.is_active().ok()).unwrap_or(false);

    let mode_kind = {
        let modes = engine.modes();
        modes.active.kind()
    };
    let waiting = mode_kind == ModeKind::Waiting;
    let live_view = mode_kind == ModeKind::LiveView;
    let single_shot = mode_kind == ModeKind::SingleShot;
    let polar_align = mode_kind == ModeKind::PolarAlignment;

    let polar_alignment_can_be_started =
        !polar_align && mnt_active && cam_active && (waiting || single_shot || live_view);

    let auto_refresh = engine.options.read().unwrap().polar_align.auto_refresh;

    let slew_speed_list = slew_speed_labels(engine, mount.as_deref());

    // `exec_mode_command` takes `modes.write()` internally, so the modes guard
    // must be dropped before the call (see the `mode_kind` block above).
    let mut allow_refresh = false;
    if polar_align
        && let Ok(ModeCommandReply::PolarAlignState(state)) =
            engine.exec_mode_command(ModeCommand::PolarAlign(PolarAlignCommand::GetState))
    {
        allow_refresh = matches!(state, PolarAlignState::WaitForManualRefresh);
    }

    // Engine-side cache: readable even when the mode is inactive, so the
    // readout survives Stop until the next start/restart. No modes/options
    // guard is held here; the cache is a leaf lock.
    let last_error = match engine.pa_last_error.read().unwrap().as_ref() {
        Some(PolarAlignmentEvent::Error { horiz, total, step }) =>
            Some(pa_error_state(horiz, *total, *step)),
        _ => None,
    };

    PolarAlignPanelState {
        chb_auto_refresh_sensitive: !polar_align,
        actions:                    PolarAlignActionsState {
            start_polar_alignment:   polar_alignment_can_be_started,
            restart_polar_alignment: polar_align,
            stop_polar_alignment:    polar_align,
            pa_manual_refresh:       allow_refresh && !auto_refresh,
        },
        slew_speed_list,
        last_error,
    }
}

// ---------------------------------------------------------------------------
// Focuser

/// NOTE: deliberate deviation from the `HalConnState` precedent: this enum mixes
/// the three real `hal::FocuserState` variants with two pseudo-states — `Hidden`
/// (device presence; also the panel presence gate) and `Disabled` (state() query
/// failure) — so the mapping is inline in the builder and no `From` impl exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize)]
pub enum FocuserDevState {
    #[default]
    Hidden,    // no focuser in cur_devices: label cleared
    Disabled,  // device present, state() failed
    Stopped,
    Moving,    // warn color
    Error,     // err color
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct FocuserActionsState {
    pub manual_focus:      bool,
    pub stop_manual_focus: bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct FocuserPanelState {
    pub module_panel_visible:   bool,
    pub grd_sensitive:          bool,
    pub spb_temp_sensitive:     bool,
    pub cb_fwhm_sensitive:      bool,
    pub cb_period_sensitive:    bool,
    pub spb_val_sensitive:      bool,
    pub cb_list_sensitive:      bool,
    pub bx_ctrl_btns_sensitive: bool,
    pub spb_exp_range:          Option<SpinRange>,
    pub cb_list_active_id:      Option<String>,
    pub abs_position:           Option<f64>,
    pub spb_val_range:          Option<SpinRange>,
    pub temperature:            Option<f64>,
    pub info_state:             FocuserDevState,
    pub actions:                FocuserActionsState,
    // NOTE: cheap local HAL query; keep it here
    pub focuser_list:           Vec<IdLabel>,
}

pub fn focuser_panel_state(engine: &Engine) -> FocuserPanelState {
    let mode_kind = {
        let modes = engine.modes();
        modes.active.kind()
    };
    let waiting = mode_kind == ModeKind::Waiting;
    let live_view = mode_kind == ModeKind::LiveView;
    let single_shot = mode_kind == ModeKind::SingleShot;
    let focusing = mode_kind == ModeKind::Focusing;
    let can_change_mode = waiting || live_view || single_shot;

    let focuser = engine.cur_devices.focuser();
    let device_enabled = focuser.as_ref()
        .and_then(|f| f.is_active().ok())
        .unwrap_or(false);

    let (on_temp_change, on_fwhm_change, periodically, focuser_device) = {
        let options = engine.options.read().unwrap();
        (
            options.focuser.on_temp_change,
            options.focuser.on_fwhm_change,
            options.focuser.periodically,
            options.focuser.device.clone(),
        )
    };
    let cb_list_active_id =
        if focuser_device.is_empty() { None } else { Some(focuser_device) };

    let spb_exp_range = aux_exp_spin_range(engine.cur_devices.camera().as_deref());

    let focuser_list = device_id_labels(engine, DeviceType::FOCUSER);

    // NOTE: silent `.ok()` (not `hal_or_report`) to preserve today's behavior:
    // these per-event cached getters are never error-reported.
    let abs_position = focuser.as_ref().and_then(|f| f.abs_position().ok());
    let temperature = focuser.as_ref().and_then(|f| f.temperature().ok());
    let spb_val_range = focuser.as_ref()
        .and_then(|f| f.abs_position_range().ok())
        .map(|range| {
            let len = range.end() - range.start();
            let step = if len >= 100_000.0 { 100.0 } else if len >= 10_000.0 { 10.0 } else { 1.0 };
            SpinRange::from_range(range, 0, Some(step))
        });
    let info_state = match &focuser {
        None => FocuserDevState::Hidden,
        Some(f) => match f.state().ok() {
            None => FocuserDevState::Disabled,
            Some(crate::hal::FocuserState::Stopped) => FocuserDevState::Stopped,
            Some(crate::hal::FocuserState::Moving)  => FocuserDevState::Moving,
            Some(crate::hal::FocuserState::Error)   => FocuserDevState::Error,
        },
    };

    FocuserPanelState {
        module_panel_visible:   device_enabled,
        grd_sensitive:          device_enabled,
        spb_temp_sensitive:     on_temp_change,
        cb_fwhm_sensitive:      on_fwhm_change,
        cb_period_sensitive:    periodically,
        spb_val_sensitive:      !focusing,
        cb_list_sensitive:      !focusing,
        bx_ctrl_btns_sensitive: !focusing,
        spb_exp_range,
        cb_list_active_id,
        abs_position,
        spb_val_range,
        temperature,
        info_state,
        focuser_list,
        actions: FocuserActionsState {
            manual_focus:      !focusing && can_change_mode,
            stop_manual_focus: focusing,
        },
    }
}

// ---------------------------------------------------------------------------
// Guiding

/// Info-panel label color severity; theme-dependent hexes stay in GTK
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub enum ExtGuiderSeverity {
    #[default]
    Neutral,
    Ok,
    Warn,
    Err,
}

/// Serializable mirror of the external guider (PHD2) status
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub enum ExtGuiderStatus {
    #[default]
    Disconnected,
    Stopped,
    Calibrating,
    Guiding,
    Paused,
    Looping,
    Other,
    Error(String),
}

impl From<ExtGuiderState> for ExtGuiderStatus {
    fn from(s: ExtGuiderState) -> Self {
        match s {
            ExtGuiderState::Stopped     => Self::Stopped,
            ExtGuiderState::Calibrating => Self::Calibrating,
            ExtGuiderState::Guiding     => Self::Guiding,
            ExtGuiderState::Paused      => Self::Paused,
            ExtGuiderState::Looping     => Self::Looping,
            ExtGuiderState::Other       => Self::Other,
        }
    }
}

impl ExtGuiderStatus {
    /// Info-panel label text
    pub fn status_label(&self) -> String {
        match self {
            Self::Disconnected => "Disconnected".into(),
            Self::Stopped      => "Stopped".into(),
            Self::Calibrating  => "Calibrating".into(),
            Self::Guiding      => "Guiding".into(),
            Self::Paused       => "Paused".into(),
            Self::Looping      => "Looping".into(),
            Self::Other        => "Other".into(),
            Self::Error(text)  => text.clone(),
        }
    }

    pub fn severity(&self) -> ExtGuiderSeverity {
        match self {
            Self::Disconnected | Self::Error(_) => ExtGuiderSeverity::Err,
            Self::Guiding                       => ExtGuiderSeverity::Ok,
            Self::Stopped | Self::Looping       => ExtGuiderSeverity::Warn,
            Self::Calibrating | Self::Paused | Self::Other => ExtGuiderSeverity::Neutral,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct GuidingActionsState {
    pub start_dither_calibr: bool,
    pub stop_dither_calibr:  bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct GuidingPanelState {
    pub grd_sensitive:                 bool,
    pub rbtn_no_guiding_sensitive:     bool,
    pub rbtn_guide_main_cam_sensitive: bool,
    pub rbtn_guide_ext_sensitive:      bool,
    pub cb_dith_period_sensitive:      bool,
    pub spb_dith_dist_sensitive:       bool,
    pub spb_guid_max_err_sensitive:    bool,
    pub spb_mnt_cal_exp_sensitive:     bool,
    pub spb_ext_dith_dist_sensitive:   bool,
    pub module_panel_visible:          bool,
    pub ext_guider_status:             ExtGuiderStatus,
    pub spb_mnt_cal_exp_range:         Option<SpinRange>,
    pub actions:                       GuidingActionsState,
}

pub fn guiding_panel_state(engine: &Engine) -> GuidingPanelState {
    let mode_kind = {
        let modes = engine.modes();
        modes.active.kind()
    };
    let can_change_mode =
        mode_kind == ModeKind::Waiting ||
        mode_kind == ModeKind::SingleShot ||
        mode_kind == ModeKind::LiveView;
    let dither_calibr = mode_kind == ModeKind::DitherCalibr;

    let guiding_mode = engine.options.read().unwrap().guiding.mode.clone();
    let disabled = guiding_mode == GuidingMode::Disabled;
    let by_main_cam = guiding_mode == GuidingMode::MainCamera;
    let by_ext = guiding_mode == GuidingMode::External;

    let spb_mnt_cal_exp_range = aux_exp_spin_range(engine.cur_devices.camera().as_deref());

    // is_connected() is the live predicate; state() is a cache that keeps
    // e.g. Guiding after a PHD2 socket crash
    let ext_guider_status = if !engine.ext_guider.is_connected() {
        ExtGuiderStatus::Disconnected
    } else if let Some(err) = engine.ext_guider.last_err() {
        ExtGuiderStatus::Error(err)
    } else {
        // Safe fallback: a concurrent disconnect can race the two lock acquisitions
        match engine.ext_guider.state() {
            Some(s) => ExtGuiderStatus::from(s),
            None    => ExtGuiderStatus::Disconnected,
        }
    };

    GuidingPanelState {
        grd_sensitive:                 true,
        rbtn_no_guiding_sensitive:     can_change_mode,
        rbtn_guide_main_cam_sensitive: can_change_mode,
        rbtn_guide_ext_sensitive:      can_change_mode,
        cb_dith_period_sensitive:      !disabled && can_change_mode,
        spb_dith_dist_sensitive:       by_main_cam && can_change_mode,
        spb_guid_max_err_sensitive:    by_main_cam && can_change_mode,
        spb_mnt_cal_exp_sensitive:     by_main_cam && can_change_mode,
        spb_ext_dith_dist_sensitive:   by_ext && can_change_mode,
        module_panel_visible:          by_ext,
        ext_guider_status,
        spb_mnt_cal_exp_range,
        actions: GuidingActionsState {
            start_dither_calibr: !dither_calibr && by_main_cam && can_change_mode,
            stop_dither_calibr:  dither_calibr,
        },
    }
}

// ---------------------------------------------------------------------------
// Preview

/// Top overlay warning. Authoritative web-contract source; the GTK panel keeps
/// its own event fast path and does NOT apply this to the label.
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PreviewOverlayState {
    pub text: String,
}

/// Image info section — which box is shown and its raw numbers. The panel
/// formats numbers into display strings (units stay client-side).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum PreviewInfoState {
    Light(PreviewLightInfo),
    Flat(PreviewFlatInfo),
    Raw(PreviewRawInfo),
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PreviewLightInfo {
    pub exposure_s:         f64,
    pub fwhm:               Option<f32>,
    pub fwhm_angular:       Option<f32>,
    pub hfd:                Option<f32>,
    pub ovality:            Option<f32>,
    pub stars_count:        usize,
    pub overexp_count:      usize,
    pub background_percent: f64,
    pub noise_percent:      f64,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PreviewFlatInfo {
    pub max_value: u16,
    pub r:         Option<PreviewFlatChan>,
    pub g:         Option<PreviewFlatChan>,
    pub b:         Option<PreviewFlatChan>,
    pub l:         Option<PreviewFlatChan>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PreviewFlatChan {
    pub avg: f32,
    pub p95: u16,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PreviewRawInfo {
    pub max_value: u16,
    pub avg:       f32,
    pub median:    Option<u16>,
    pub std_dev:   f32,
}

/// Per-channel histogram stats. Raw numbers + `max` for client-side percent
/// formatting; the percent/absolute choice stays in the panel.
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PreviewHistStatsState {
    pub max: u16,
    pub r:   Option<PreviewHistChanStat>,
    pub g:   Option<PreviewHistChanStat>,
    pub b:   Option<PreviewHistChanStat>,
    pub l:   Option<PreviewHistChanStat>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PreviewHistChanStat {
    pub mean:    f32,
    pub median:  Option<u16>,
    pub std_dev: f32,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct PreviewPanelState {
    pub cb_color_sensitive:      bool,
    pub chb_wb_auto_sensitive:   bool,
    pub l_dark_sensitive:        bool,
    pub scl_dark_sensitive:      bool,
    pub l_highlight_sensitive:   bool,
    pub scl_highlight_sensitive: bool,
    pub l_wb_red_sensitive:      bool,
    pub scl_wb_red_sensitive:    bool,
    pub l_wb_green_sensitive:    bool,
    pub scl_wb_green_sensitive:  bool,
    pub l_wb_blue_sensitive:     bool,
    pub scl_wb_blue_sensitive:   bool,
    // stale-keep via Option: `None` leaves the widget text untouched
    pub wb_sensor_label:             Option<String>,
    pub image_res_text:              Option<String>,
    pub scl_gamma_ready_mark_visible: bool,
    // `None` = all three info boxes hidden
    pub info:       Option<PreviewInfoState>,
    pub hist_stats: PreviewHistStatsState,
    // web-only; not applied to GTK labels
    pub overlay_top: Option<PreviewOverlayState>,
}

pub fn preview_panel_state(engine: &Engine) -> PreviewPanelState {
    let (source, wb_auto) = {
        let options = engine.options.read().unwrap();
        (options.preview.source, options.preview.wb_auto)
    };

    // Image-derived readouts. Stale-keep via Option: `None` when there is no
    // image (width or height == 0) so the panel leaves the widgets untouched.
    // Every lock is short-scoped; this builder takes the options lock itself,
    // so callers must hold no live guards.
    let (is_color, levels_locked, wb_sensor_label, image_res_text) = {
        let image = match source {
            PreviewSource::OrigFrame    => engine.preview.image.read().unwrap(),
            PreviewSource::LiveStacking => engine.live_stacking.image.read().unwrap(),
        };
        let (width, height) = (image.width(), image.height());
        let has_image = width > 0 && height > 0;

        let wb_sensor_label = has_image.then(|| {
            let camera = image.raw_info
                .as_ref()
                .map(|info| info.camera.clone())
                .unwrap_or_default();
            let sensor_name = get_cam_info(&camera)
                .map(|cam_info| cam_info.sensor.to_string())
                .unwrap_or_default();
            if sensor_name.is_empty() {
                String::new()
            } else {
                format!("({})", sensor_name)
            }
        });
        let image_res_text = has_image.then(|| format!("{} x {}", width, height));

        (image.is_color(), image.levels_locked(), wb_sensor_label, image_res_text)
    };

    // Image info section from the source-selected info store
    let info = match source {
        PreviewSource::OrigFrame => {
            let info = engine.preview.info.read().unwrap();
            match &*info {
                ResultImageInfo::LightInfo(info) =>
                    Some(PreviewInfoState::Light(preview_light_info(&info.stars, &info.image))),
                ResultImageInfo::FlatInfo(info) =>
                    Some(PreviewInfoState::Flat(PreviewFlatInfo {
                        max_value: info.max_value,
                        r:         info.r.as_ref().map(preview_flat_chan),
                        g:         info.g.as_ref().map(preview_flat_chan),
                        b:         info.b.as_ref().map(preview_flat_chan),
                        l:         info.l.as_ref().map(preview_flat_chan),
                    })),
                ResultImageInfo::RawInfo(info) =>
                    Some(PreviewInfoState::Raw(PreviewRawInfo {
                        max_value: info.max_value,
                        avg:       info.avg,
                        median:    info.median,
                        std_dev:   info.std_dev,
                    })),
                ResultImageInfo::None => None,
            }
        }
        PreviewSource::LiveStacking => {
            let info = engine.live_stacking.info.read().unwrap();
            info.as_ref()
                .map(|info| PreviewInfoState::Light(preview_light_info(&info.stars, &info.image)))
        }
    };

    // Histogram stats from the source-selected histogram
    let hist_stats = {
        let hist = match source {
            PreviewSource::OrigFrame    => engine.preview.raw_hist.read().unwrap(),
            PreviewSource::LiveStacking => engine.live_stacking.hist.read().unwrap(),
        };
        PreviewHistStatsState {
            max: hist.max,
            r:   hist.r.as_ref().map(preview_hist_chan_stat),
            g:   hist.g.as_ref().map(preview_hist_chan_stat),
            b:   hist.b.as_ref().map(preview_hist_chan_stat),
            l:   hist.l.as_ref().map(preview_hist_chan_stat),
        }
    };

    // Authoritative overlay source for the web contract
    let overlay_top = engine
        .events
        .overlay_message()
        .map(|text| PreviewOverlayState { text: (*text).clone() });

    // Display-referred images have fixed display levels and WB
    let levels_unlocked = !levels_locked;
    let rgb_enabled = !wb_auto && is_color && levels_unlocked;

    PreviewPanelState {
        cb_color_sensitive:      is_color,
        chb_wb_auto_sensitive:   is_color && levels_unlocked,
        l_dark_sensitive:        levels_unlocked,
        scl_dark_sensitive:      levels_unlocked,
        l_highlight_sensitive:   levels_unlocked,
        scl_highlight_sensitive: levels_unlocked,
        l_wb_red_sensitive:      rgb_enabled,
        scl_wb_red_sensitive:    rgb_enabled,
        l_wb_green_sensitive:    rgb_enabled,
        scl_wb_green_sensitive:  rgb_enabled,
        l_wb_blue_sensitive:     rgb_enabled,
        scl_wb_blue_sensitive:   rgb_enabled,
        wb_sensor_label,
        image_res_text,
        scl_gamma_ready_mark_visible: levels_locked,
        info,
        hist_stats,
        overlay_top,
    }
}

fn preview_light_info(stars: &Stars, image: &LightFrameInfo) -> PreviewLightInfo {
    PreviewLightInfo {
        exposure_s:         image.exposure,
        fwhm:               stars.info.fwhm,
        fwhm_angular:       stars.info.fwhm_angular,
        hfd:                stars.info.hfd,
        ovality:            stars.info.ovality,
        stars_count:        stars.items.len(),
        overexp_count:      stars.items.iter().filter(|s| s.overexposed).count(),
        background_percent: 100_f64 * image.background as f64 / image.max_value as f64,
        noise_percent:      100_f64 * image.noise as f64 / image.max_value as f64,
    }
}

fn preview_flat_chan(chan: &FlatInfoChan) -> PreviewFlatChan {
    PreviewFlatChan { avg: chan.avg, p95: chan.p95 }
}

fn preview_hist_chan_stat(chan: &HistogramChan) -> PreviewHistChanStat {
    PreviewHistChanStat {
        mean:    chan.mean,
        median:  chan.median(),
        std_dev: chan.std_dev,
    }
}

// ---------------------------------------------------------------------------
// Hardware

/// Serializable mirror of `crate::hal::HalState` for the web contract
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub enum HalConnState {
    ImplNotDefined,
    Connecting,
    Connected,
    Disconnecting,
    #[default]
    Disconnected,
    Error(String),
}

impl From<HalState> for HalConnState {
    fn from(s: HalState) -> Self {
        match s {
            HalState::ImplNotDefined => Self::ImplNotDefined,
            HalState::Connecting     => Self::Connecting,
            HalState::Connected      => Self::Connected,
            HalState::Disconnecting  => Self::Disconnecting,
            HalState::Disconnected   => Self::Disconnected,
            HalState::Error(text)    => Self::Error(text),
        }
    }
}

impl HalConnState {
    /// Status text for the connection labels and the window title
    pub fn status_label(&self, short: bool) -> String {
        match self {
            Self::Disconnected | Self::ImplNotDefined => "Disconnected".into(),
            Self::Connecting    => "Connecting...".into(),
            Self::Connected     => "Connected".into(),
            Self::Disconnecting => "Disconnecting...".into(),
            Self::Error(text)   =>
                if short { "Connection error".into() }
                else { format!("Error: {}", text) },
        }
    }

    fn can_connect(&self) -> bool {
        matches!(self, Self::Disconnected | Self::ImplNotDefined | Self::Error(_))
    }

    /// Not connected and with no connection attempt in progress
    pub fn is_inactive(&self) -> bool {
        matches!(self, Self::Disconnected | Self::ImplNotDefined)
    }
}

// INDI driver catalog group names (group attribute in /usr/share/indi manifests)
pub const DRV_GROUP_TELESCOPES:    &str = "Telescopes";
pub const DRV_GROUP_CCDS:          &str = "CCDs";
pub const DRV_GROUP_FOCUSERS:      &str = "Focusers";
pub const DRV_GROUP_FILTER_WHEELS: &str = "Filter Wheels";
pub const DRV_GROUP_AUXILIARY:     &str = "Auxiliary";

/// One INDI driver combo entry
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct DriverItemState {
    pub device:       String,
    pub manufacturer: String,
}

/// INDI drivers of one device class ("Telescopes", "CCDs", ...)
#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct DriverGroupState {
    pub name:  String,
    pub items: Vec<DriverItemState>,
}

/// The full INDI driver catalog (hundreds of entries), loaded once at HAL
/// creation. Kept out of the fast-changing panel state: the web client fetches
/// it once per session (GTK uses it once in `fill_devices_name`); the panel
/// state carries only per-group availability flags.
pub fn indi_driver_groups(engine: &Engine) -> Vec<DriverGroupState> {
    engine.hal.indi_impl().drivers()
        .groups.iter()
        .map(|g| DriverGroupState {
            name:  g.name.clone(),
            items: g.items.iter()
                .map(|i| DriverItemState {
                    device:       i.device.clone(),
                    manufacturer: i.manufacturer.clone(),
                })
                .collect(),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct IndiDrvPanelState {
    pub chb_remote_sensitive:          bool,
    pub e_remote_addr_sensitive:       bool,
    pub l_mount_drivers_sensitive:     bool,
    pub cb_mount_drivers_sensitive:    bool,
    pub l_camera_drivers_sensitive:    bool,
    pub cb_camera_drivers_sensitive:   bool,
    pub l_guid_cam_drivers_sensitive:  bool,
    pub cb_guid_cam_drivers_sensitive: bool,
    pub l_focuser_drivers_sensitive:   bool,
    pub cb_focuser_drivers_sensitive:  bool,
    pub l_flt_wheel_drivers_sensitive: bool,
    pub cb_flt_wheel_drivers_sensitive: bool,
    pub l_aux1_drivers_sensitive:      bool,
    pub cb_aux1_drivers_sensitive:     bool,
    pub l_aux2_drivers_sensitive:      bool,
    pub cb_aux2_drivers_sensitive:     bool,
    pub btn_conn_label:                String,
    pub btn_disconn_label:             String,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct HardwareActionsState {
    pub conn_indi:         bool,
    pub disconn_indi:      bool,
    pub conn_phd2:         bool,
    pub disconn_phd2:      bool,
    #[cfg(windows)]
    pub conn_aa:           bool,
    #[cfg(windows)]
    pub disconn_aa:        bool,
    pub enable_all_devs:   bool,
    pub disable_all_devs:  bool,
    pub save_devs_options: bool,
    pub load_devs_options: bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize)]
pub struct HardwarePanelState {
    pub indi:                   IndiDrvPanelState,
    pub indi_state:             HalConnState,
    /// Conn status panel `lbl_indi` text
    pub indi_conn_status_label: String,
    pub phd2_working:           bool,
    #[cfg(windows)]
    pub aa_state:               HalConnState,
    pub actions:                HardwareActionsState,
}

/// `indi.remote` comes in as a caller's snapshot: this function must not lock
/// options itself (callers often hold the options guard themselves, and the
/// std RwLock is write-preferring: a nested read attempt deadlocks against a
/// queued writer)
pub fn hardware_panel_state(engine: &Engine, remote: bool) -> HardwarePanelState {
    let indi_state = HalConnState::from(engine.hal.indi_impl().state());
    let indi_can_connect = indi_state.can_connect();
    let indi_connected = indi_state == HalConnState::Connected;
    // Driver selection stays editable in the error state so the user can retry
    let indi_reconfigurable = matches!(indi_state, HalConnState::Disconnected | HalConnState::Error(_));

    // Existence-only checks: the catalog is large, its contents travel in
    // `indi_driver_groups()` instead. NOTE: the GTK driver combos are filled
    // once at UI init and may lag behind this live snapshot
    let drivers = &engine.hal.indi_impl().drivers().groups;
    let drivers_known = !drivers.is_empty();
    // Mirrors the old `!is_combobox_empty()` condition: a group that exists
    // in the driver list yields a non-empty combo
    let group_available = |name: &str| drivers.iter().any(|g| g.name == name);
    let drv_sensitive = |name: &str| !remote && indi_reconfigurable && group_available(name);

    let phd2_working = engine.ext_guider.phd2_conn().is_working();

    #[cfg(windows)]
    let aa_state = HalConnState::from(engine.hal.ascom_alpaca_impl().state());

    HardwarePanelState {
        indi: IndiDrvPanelState {
            chb_remote_sensitive:          drivers_known && indi_reconfigurable,
            e_remote_addr_sensitive:       remote && indi_reconfigurable,
            l_mount_drivers_sensitive:     drv_sensitive(DRV_GROUP_TELESCOPES),
            cb_mount_drivers_sensitive:    drv_sensitive(DRV_GROUP_TELESCOPES),
            l_camera_drivers_sensitive:    drv_sensitive(DRV_GROUP_CCDS),
            cb_camera_drivers_sensitive:   drv_sensitive(DRV_GROUP_CCDS),
            l_guid_cam_drivers_sensitive:  drv_sensitive(DRV_GROUP_CCDS),
            cb_guid_cam_drivers_sensitive: drv_sensitive(DRV_GROUP_CCDS),
            l_focuser_drivers_sensitive:   drv_sensitive(DRV_GROUP_FOCUSERS),
            cb_focuser_drivers_sensitive:  drv_sensitive(DRV_GROUP_FOCUSERS),
            l_flt_wheel_drivers_sensitive: drv_sensitive(DRV_GROUP_FILTER_WHEELS),
            cb_flt_wheel_drivers_sensitive: drv_sensitive(DRV_GROUP_FILTER_WHEELS),
            l_aux1_drivers_sensitive:      drv_sensitive(DRV_GROUP_AUXILIARY),
            cb_aux1_drivers_sensitive:     drv_sensitive(DRV_GROUP_AUXILIARY),
            l_aux2_drivers_sensitive:      drv_sensitive(DRV_GROUP_AUXILIARY),
            cb_aux2_drivers_sensitive:     drv_sensitive(DRV_GROUP_AUXILIARY),
            btn_conn_label:    if remote { "Connect INDI".into() } else { "Start INDI".into() },
            btn_disconn_label: if remote { "Disconnect INDI".into() } else { "Stop INDI".into() },
        },
        indi_conn_status_label: indi_state.status_label(false),
        indi_state,
        phd2_working,
        #[cfg(windows)]
        aa_state,
        actions: HardwareActionsState {
            conn_indi:         indi_can_connect,
            disconn_indi:      indi_connected,
            conn_phd2:         !phd2_working,
            disconn_phd2:      phd2_working,
            #[cfg(windows)]
            conn_aa:           aa_state.can_connect(),
            #[cfg(windows)]
            disconn_aa:        aa_state == HalConnState::Connected,
            enable_all_devs:   indi_connected && remote,
            disable_all_devs:  indi_connected && remote,
            save_devs_options: indi_connected,
            load_devs_options: indi_connected,
        },
    }
}

// ---------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;

    // `Engine::new()` needs no hardware.
    // NOTE: device-enumeration lists (cam_list, flt_wheel_list, mount_list,
    // focuser_list) are environment-dependent: on Windows they list registered
    // ASCOM drivers even without any connection, so they are excluded below.

    #[test]
    fn panel_states_without_devices_are_inert() {
        let engine = Engine::new();

        let cam = camera_panel_state(&engine);
        // Device selection stays usable without a connected camera (mode Waiting)
        assert!(cam.common.cb_cam_list_sensitive);
        assert!(cam.common.l_cam_list_sensitive);
        assert!(!cam.common.bx_take_shot_sensitive);
        assert!(cam.common.cb_cam_list_active_id.is_none());
        assert!(!cam.module_panel_visible);
        assert_eq!(cam.ctrl, CamCtrlState::default());
        assert_eq!(cam.frame, CamFrameState::default());
        // Warn-label props follow the options (hot_pixels defaults to true)
        assert!(cam.calibr.l_hot_px_warn_visible);
        assert!(cam.calibr.l_hot_px_warn_sensitive);
        assert_eq!(
            CamCalibrState { l_hot_px_warn_visible: false, l_hot_px_warn_sensitive: false, ..cam.calibr },
            CamCalibrState::default()
        );
        // `total_raw_time_text` is options-derived, so exclude it from the check
        assert_eq!(
            CamRawState { total_raw_time_text: String::new(), ..cam.raw },
            CamRawState::default()
        );
        assert!(!cam.live_st.l_no_tracks_visible);
        assert_eq!(cam.live_st, CamLiveStState::default());
        assert_eq!(cam.quality, CamQualityState::default());
        assert_eq!(cam.actions, CamActionsState::default());
        assert_eq!(cam.info, CamInfoState::default());
        assert!(cam.ctrl.heater_list.is_empty());
        assert!(cam.ctrl.conv_gain_list.is_empty());
        assert!(cam.frame.bin_list.is_empty());

        let flt = flt_wheel_panel_state(&engine);
        // `cb_device_sensitive` depends on HAL device enumeration, same caveat as `flt_wheel_list`
        assert!(flt.cb_device_active_id.is_none());
        assert_eq!(
            FltWheelPanelState { flt_wheel_list: Vec::new(), cb_device_sensitive: false, ..flt },
            FltWheelPanelState::default()
        );

        let mount = mount_panel_state(&engine);
        assert_eq!(
            MountPanelState { mount_list: Vec::new(), ..mount },
            MountPanelState::default()
        );

        // No telescope: pos shows "---", state label untouched; the pushed
        // payload is ignored while no telescope is selected
        let no_telescope = MountInfoState {
            pos_text: Some("---".to_string()),
            ..Default::default()
        };
        assert_eq!(mount_info_state(&engine, None), no_telescope);
        assert_eq!(mount_info_state(&engine, Some(TelescopeState::Slewing)), no_telescope);

        assert_eq!(plate_solve_panel_state(&engine), PlateSolvePanelState::default());

        let focuser = focuser_panel_state(&engine);
        assert!(!focuser.module_panel_visible);
        assert!(focuser.spb_exp_range.is_none());
        assert!(focuser.cb_list_active_id.is_none());
        assert!(focuser.abs_position.is_none());
        assert!(focuser.spb_val_range.is_none());
        assert!(focuser.temperature.is_none());
        assert_eq!(focuser.info_state, FocuserDevState::Hidden);

        let guiding = guiding_panel_state(&engine);
        assert!(!guiding.module_panel_visible);
        assert!(!guiding.actions.start_dither_calibr);
        assert_eq!(guiding.ext_guider_status, ExtGuiderStatus::Disconnected);

        let polar = polar_align_panel_state(&engine);
        assert!(polar.slew_speed_list.is_empty());
        assert!(!polar.actions.start_polar_alignment);
        assert!(!polar.actions.restart_polar_alignment);
        assert!(!polar.actions.stop_polar_alignment);
        assert!(!polar.actions.pa_manual_refresh);
        assert!(polar.last_error.is_none());

        let preview = preview_panel_state(&engine);
        assert!(!preview.cb_color_sensitive);
        assert!(!preview.scl_wb_red_sensitive);
        // No image: stale-keep readouts are None, gamma mark hidden, and the
        // info/hist/overlay sections are empty
        assert!(preview.wb_sensor_label.is_none());
        assert!(preview.image_res_text.is_none());
        assert!(!preview.scl_gamma_ready_mark_visible);
        assert!(preview.info.is_none());
        assert!(preview.hist_stats.r.is_none());
        assert!(preview.hist_stats.g.is_none());
        assert!(preview.hist_stats.b.is_none());
        assert!(preview.hist_stats.l.is_none());
        assert!(preview.overlay_top.is_none());
    }

    #[test]
    fn camera_panel_state_cam_list_active_id_follows_option() {
        let engine = Engine::new();
        engine.options.write().unwrap().cam.device_id = "dev1".into();
        let state = camera_panel_state(&engine);
        assert_eq!(state.common.cb_cam_list_active_id, Some("dev1".to_string()));
    }

    #[test]
    fn camera_panel_state_warn_labels_follow_options() {
        let engine = Engine::new();
        {
            let mut options = engine.options.write().unwrap();
            options.calibr.hot_pixels = false;
            options.live.remove_tracks = true;
        }
        let state = camera_panel_state(&engine);
        assert!(!state.calibr.l_hot_px_warn_visible);
        assert!(!state.calibr.l_hot_px_warn_sensitive);
        assert!(state.live_st.l_no_tracks_visible);
    }

    #[test]
    fn camera_panel_state_total_raw_time_follows_options() {
        let engine = Engine::new();
        let exposure = {
            let mut options = engine.options.write().unwrap();
            options.cam.frame.set_exposure(3.5);
            options.raw_frames.frame_cnt = 7;
            options.cam.frame.exposure()
        };
        let state = camera_panel_state(&engine);
        let expected = format!(
            "{:.1}s x {} ~ {}",
            exposure,
            7,
            seconds_to_total_time_str(exposure * 7.0, false)
        );
        assert_eq!(state.raw.total_raw_time_text, expected);
    }

    #[test]
    fn pa_error_state_formats_readout() {
        use crate::sky_math::math::degree_to_radian;
        let arcmin = |m: f64| degree_to_radian(m / 60.0);

        // Sign -> arrow: alt <0 -> '↑', >=0 -> '↓'; az <0 -> '→', >=0 -> '←'
        let s = pa_error_state(&HorizCoord { alt: arcmin(-5.0), az: arcmin(-5.0) }, arcmin(5.0), 3);
        assert_eq!(s.step, 3);
        assert_eq!(s.alt_arrow, '↑');
        assert_eq!(s.az_arrow, '→');

        let s = pa_error_state(&HorizCoord { alt: arcmin(5.0), az: arcmin(5.0) }, arcmin(5.0), 0);
        assert_eq!(s.alt_arrow, '↓');
        assert_eq!(s.az_arrow, '←');

        // Zero is not negative -> same branch as positive
        let s = pa_error_state(&HorizCoord { alt: 0.0, az: 0.0 }, 0.0, 0);
        assert_eq!(s.alt_arrow, '↓');
        assert_eq!(s.az_arrow, '←');

        // Scale tiers: <=2' -> 1, (2', 60'] -> 3, >60' -> 5 (boundaries are strict >)
        let s = pa_error_state(&HorizCoord { alt: arcmin(1.9), az: arcmin(1.9) }, 0.0, 0);
        assert_eq!((s.alt_scale, s.az_scale), (1, 1));
        let s = pa_error_state(&HorizCoord { alt: arcmin(2.1), az: arcmin(2.1) }, 0.0, 0);
        assert_eq!((s.alt_scale, s.az_scale), (3, 3));
        let s = pa_error_state(&HorizCoord { alt: arcmin(59.9), az: arcmin(59.9) }, 0.0, 0);
        assert_eq!((s.alt_scale, s.az_scale), (3, 3));
        let s = pa_error_state(&HorizCoord { alt: arcmin(60.1), az: arcmin(60.1) }, 0.0, 0);
        assert_eq!((s.alt_scale, s.az_scale), (5, 5));

        // Text equality against the same formatting the GTK panel used to do
        let horiz = HorizCoord { alt: arcmin(7.5), az: arcmin(-3.25) };
        let total = arcmin(12.0);
        let s = pa_error_state(&horiz, total, 4);
        assert_eq!(s.alt_err, degree_to_str_short(radian_to_degree(horiz.alt)));
        assert_eq!(s.az_err, degree_to_str_short(radian_to_degree(horiz.az)));
        assert_eq!(s.total_err, degree_to_str_short(radian_to_degree(total)));
    }

    #[test]
    fn polar_align_panel_state_exposes_cached_last_error() {
        use crate::sky_math::math::degree_to_radian;
        let engine = Engine::new();
        let horiz = HorizCoord { alt: degree_to_radian(0.5), az: degree_to_radian(-0.25) };
        *engine.pa_last_error.write().unwrap() = Some(PolarAlignmentEvent::Error {
            horiz, total: degree_to_radian(1.0), step: 7,
        });

        let state = polar_align_panel_state(&engine);
        let e = state.last_error.as_ref().expect("a cached error must be exposed");
        assert_eq!(e.step, 7);
        assert_eq!(e.alt_err, degree_to_str_short(radian_to_degree(horiz.alt)));
        assert_eq!(e.az_err, degree_to_str_short(radian_to_degree(horiz.az)));
    }

    #[test]
    fn main_panel_state_waiting_mode() {
        let engine = Engine::new();
        let state = main_panel_state(&engine);
        assert_eq!(state.actions, MainActionsState::default());
        assert_eq!(state.cur_action_caption, "Waiting...");
        assert!(state.progress.is_none());
    }

    #[test]
    fn main_panel_state_is_deterministic() {
        let engine = Engine::new();
        assert_eq!(main_panel_state(&engine), main_panel_state(&engine));
    }

    #[test]
    fn guiding_panel_state_follows_options_mode() {
        let engine = Engine::new();

        engine.options.write().unwrap().guiding.mode = GuidingMode::MainCamera;
        let state = guiding_panel_state(&engine);
        assert!(state.spb_dith_dist_sensitive);
        assert!(state.actions.start_dither_calibr);
        assert!(!state.module_panel_visible);

        engine.options.write().unwrap().guiding.mode = GuidingMode::External;
        let state = guiding_panel_state(&engine);
        assert!(!state.spb_dith_dist_sensitive);
        assert!(state.spb_ext_dith_dist_sensitive);
        assert!(state.module_panel_visible);
    }

    #[test]
    fn ext_guider_status_labels_and_severity() {
        assert_eq!(ExtGuiderStatus::Guiding.status_label(), "Guiding");
        assert_eq!(ExtGuiderStatus::Guiding.severity(), ExtGuiderSeverity::Ok);
        assert_eq!(ExtGuiderStatus::Stopped.severity(), ExtGuiderSeverity::Warn);
        assert_eq!(ExtGuiderStatus::Looping.severity(), ExtGuiderSeverity::Warn);
        let err = ExtGuiderStatus::Error("boom".into());
        assert_eq!(err.status_label(), "boom");
        assert_eq!(err.severity(), ExtGuiderSeverity::Err);
        assert_eq!(ExtGuiderStatus::Disconnected.status_label(), "Disconnected");
        assert_eq!(ExtGuiderStatus::Disconnected.severity(), ExtGuiderSeverity::Err);
        assert_eq!(ExtGuiderStatus::from(ExtGuiderState::Paused), ExtGuiderStatus::Paused);
        assert_eq!(
            ExtGuiderStatus::from(ExtGuiderState::Paused).severity(),
            ExtGuiderSeverity::Neutral
        );
    }

    #[test]
    fn guiding_panel_state_ext_guider_status() {
        let engine = Engine::new();
        // Unit tests cannot connect PHD2 (no hardware): only the disconnected case
        assert_eq!(guiding_panel_state(&engine).ext_guider_status, ExtGuiderStatus::Disconnected);

        engine.options.write().unwrap().guiding.mode = GuidingMode::External;
        assert!(guiding_panel_state(&engine).module_panel_visible);
        assert_eq!(guiding_panel_state(&engine).ext_guider_status, ExtGuiderStatus::Disconnected);
    }

    #[test]
    fn flt_wheel_panel_state_follows_device_option() {
        let engine = Engine::new();
        engine.options.write().unwrap().filter_wheel.device = "dev1".into();
        let state = flt_wheel_panel_state(&engine);
        assert_eq!(state.cb_device_active_id, Some("dev1".to_string()));
        assert_eq!(state.cb_device_sensitive, !state.flt_wheel_list.is_empty());
    }

    #[test]
    fn focuser_panel_state_follows_options() {
        let engine = Engine::new();
        {
            let mut options = engine.options.write().unwrap();
            options.focuser.on_temp_change = true;
            options.focuser.periodically = true;
            options.focuser.device = "dev1".into();
        }
        let state = focuser_panel_state(&engine);
        assert!(state.spb_temp_sensitive);
        assert!(!state.cb_fwhm_sensitive);
        assert!(state.cb_period_sensitive);
        assert_eq!(state.cb_list_active_id, Some("dev1".to_string()));
    }

    #[test]
    fn preview_panel_state_follows_wb_auto_option() {
        let engine = Engine::new();
        engine.options.write().unwrap().preview.wb_auto = true;
        // No image loaded: not color, so WB controls stay insensitive
        let state = preview_panel_state(&engine);
        assert!(!state.scl_wb_red_sensitive);
    }

    #[test]
    fn preview_info_state_follows_variant() {
        use crate::image::info::{FlatImageInfo, RawImageStat};

        let engine = Engine::new();
        // Default source is OrigFrame; no info yet
        assert!(preview_panel_state(&engine).info.is_none());

        *engine.preview.info.write().unwrap() =
            ResultImageInfo::FlatInfo(FlatImageInfo::default());
        assert!(matches!(
            preview_panel_state(&engine).info,
            Some(PreviewInfoState::Flat(_))
        ));

        *engine.preview.info.write().unwrap() =
            ResultImageInfo::RawInfo(RawImageStat {
                max_value: 1000,
                avg:       500.0,
                median:    Some(500),
                std_dev:   10.0,
            });
        match preview_panel_state(&engine).info {
            Some(PreviewInfoState::Raw(raw)) => {
                assert_eq!(raw.max_value, 1000);
                assert_eq!(raw.median, Some(500));
            }
            _ => panic!("expected the Raw variant"),
        }

        // LiveStacking with nothing stacked yet => no info section
        engine.options.write().unwrap().preview.source = PreviewSource::LiveStacking;
        assert!(preview_panel_state(&engine).info.is_none());
    }

    #[test]
    fn preview_hist_stats_follows_source() {
        use crate::image::histogram::HistogramChan;

        let engine = Engine::new();
        // freq [0, 3, 5] with count 8: the median (8/2 = 4th sample) lands in bin 2
        let chan = || HistogramChan { mean: 1.5, std_dev: 0.5, count: 8, freq: vec![0, 3, 5] };

        // OrigFrame source: reads preview.raw_hist
        {
            let mut hist = engine.preview.raw_hist.write().unwrap();
            hist.max = 1000;
            hist.l = Some(chan());
        }
        let state = preview_panel_state(&engine);
        assert_eq!(state.hist_stats.max, 1000);
        let l = state.hist_stats.l.as_ref().expect("the l channel must be exposed");
        assert_eq!(l.mean, 1.5);
        assert_eq!(l.std_dev, 0.5);
        assert_eq!(l.median, Some(2));
        assert!(state.hist_stats.r.is_none());
        assert!(state.hist_stats.g.is_none());
        assert!(state.hist_stats.b.is_none());

        // LiveStacking source: reads live_stacking.hist instead
        {
            let mut hist = engine.live_stacking.hist.write().unwrap();
            hist.max = 2000;
            hist.l = Some(chan());
        }
        engine.options.write().unwrap().preview.source = PreviewSource::LiveStacking;
        let state = preview_panel_state(&engine);
        assert_eq!(state.hist_stats.max, 2000);
        assert_eq!(state.hist_stats.l.as_ref().expect("the l channel").median, Some(2));
    }

    #[test]
    fn overlay_state_follows_event() {
        use crate::core::events::OverlayMessagePos;

        let engine = Engine::new();
        assert!(preview_panel_state(&engine).overlay_top.is_none());

        engine.events.send(Event::OverlayMessage {
            pos:      OverlayMessagePos::Top,
            text:     Arc::new("8-bit sampling mode".to_string()),
            time_out: None,
        });
        let overlay = preview_panel_state(&engine).overlay_top;
        assert_eq!(overlay.map(|o| o.text), Some("8-bit sampling mode".to_string()));

        // An empty message clears the cache
        engine.events.send(Event::OverlayMessage {
            pos:      OverlayMessagePos::Top,
            text:     Arc::new(String::new()),
            time_out: None,
        });
        assert!(preview_panel_state(&engine).overlay_top.is_none());
    }

    #[test]
    fn overlay_expiry_check() {
        use std::time::{Duration, Instant};
        use crate::core::events::overlay_entry_expired;

        let text = Arc::new("warn".to_string());

        // No expiry: never expires
        assert!(!overlay_entry_expired(&Some((Arc::clone(&text), None)), Instant::now()));

        // Future expiry: not yet expired
        let now = Instant::now();
        let future = Some((Arc::clone(&text), Some(now + Duration::from_secs(10))));
        assert!(!overlay_entry_expired(&future, now));

        // Elapsed expiry: expired
        let deadline = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        assert!(overlay_entry_expired(&Some((text, Some(deadline))), Instant::now()));
    }

    #[test]
    fn plate_solve_panel_state_ignores_solver_options() {
        use crate::options::{Gain, PlateSolverType};

        let engine = Engine::new();
        {
            let mut o = engine.options.write().unwrap();
            o.plate_solver.solver        = PlateSolverType::Astrometry;
            o.plate_solver.exposure      = 12.5;
            o.plate_solver.gain          = Gain::Max;
            o.plate_solver.bin           = Binning::Bin2;
            o.plate_solver.timeout       = 77;
            o.plate_solver.blind_timeout = 88;
        }
        assert_eq!(plate_solve_panel_state(&engine), PlateSolvePanelState::default());
    }

    #[test]
    fn hardware_panel_state_without_connections() {
        let engine = Engine::new();
        let state = hardware_panel_state(&engine, false);

        assert_eq!(state.indi_state, HalConnState::Disconnected);
        assert_eq!(state.indi_conn_status_label, "Disconnected");
        assert!(state.actions.conn_indi);
        assert!(!state.actions.disconn_indi);
        assert!(state.actions.conn_phd2);
        assert!(!state.actions.disconn_phd2);
        assert!(!state.phd2_working);
        assert!(!state.actions.enable_all_devs);
        assert!(!state.actions.save_devs_options);
        // The local INDI driver DB is environment-dependent (empty on Windows),
        // so check the flag invariants instead of exact group contents
        let driver_groups = indi_driver_groups(&engine);
        let has_telescopes = driver_groups.iter().any(|g| g.name == "Telescopes");
        assert_eq!(state.indi.cb_mount_drivers_sensitive, has_telescopes);
        assert_eq!(state.indi.l_mount_drivers_sensitive, has_telescopes);
        assert_eq!(state.indi.chb_remote_sensitive, !driver_groups.is_empty());
        assert!(!state.indi.e_remote_addr_sensitive);
        assert_eq!(state.indi.btn_conn_label, "Start INDI");
        assert_eq!(state.indi.btn_disconn_label, "Stop INDI");
    }

    #[test]
    fn hal_conn_state_labels() {
        assert_eq!(HalConnState::Disconnected.status_label(false), "Disconnected");
        assert_eq!(HalConnState::Connecting.status_label(false), "Connecting...");
        assert_eq!(HalConnState::Connected.status_label(true), "Connected");
        assert_eq!(HalConnState::Error("boom".into()).status_label(false), "Error: boom");
        assert_eq!(HalConnState::Error("boom".into()).status_label(true), "Connection error");
        assert_eq!(HalConnState::from(HalState::Error("x".into())), HalConnState::Error("x".into()));
        assert_eq!(HalConnState::from(HalState::Connecting), HalConnState::Connecting);
    }

    #[test]
    fn telescope_state_label_mapping() {
        assert_eq!(telescope_state_label(TelescopeState::Stopped), ("Stopped".to_string(), Some(LabelColor::Warn)));
        assert_eq!(telescope_state_label(TelescopeState::Parked), ("Parked".to_string(), None));
        assert_eq!(telescope_state_label(TelescopeState::Tracking), ("Tracking".to_string(), Some(LabelColor::Ok)));
        assert_eq!(telescope_state_label(TelescopeState::Slewing), ("Slewing".to_string(), Some(LabelColor::Warn)));
        assert_eq!(telescope_state_label(TelescopeState::Error), ("Error".to_string(), Some(LabelColor::Err)));
        assert_eq!(telescope_state_label(TelescopeState::Correction), ("Correction".to_string(), Some(LabelColor::Warn)));
        assert_eq!(telescope_state_label(TelescopeState::Moved), ("Moved".to_string(), Some(LabelColor::Warn)));
    }

    #[test]
    fn hardware_panel_state_follows_remote_option() {
        let engine = Engine::new();
        engine.options.write().unwrap().indi.remote = true;
        let state = hardware_panel_state(&engine, true);
        // Disconnected: the remote address is editable, the driver combos are not
        assert!(state.indi.e_remote_addr_sensitive);
        assert!(!state.indi.cb_camera_drivers_sensitive);
        assert_eq!(state.indi.btn_conn_label, "Connect INDI");
        assert_eq!(state.indi.btn_disconn_label, "Disconnect INDI");
    }
}
