use std::{collections::VecDeque, sync::{Arc, Mutex}};

use serde::{Serialize, Deserialize};

use crate::{
    core::{cam_ctrl::binning_capabilities, mode_camera::{CameraMode, TakingPicturesMode}, mode_waiting::WaitingMode, raw_calibration::RawCalibration}, hal::Camera, options::*
};

use super::{engine::*, events::Progress};

const WAIT_TEMPERATURE_TIME: usize = 20; // seconds

enum State {
    Undefined,
    WaitingForTemperature(f64),
    WaitingForDarkCreation,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub enum DarkLibMode {
    DefectPixels,
    MasterDark,
    MasterBias,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct MasterFileCreationProgramItem {
    pub count:       usize,
    pub temperature: Option<f64>,
    pub exposure:    f64,
    pub gain:        f64,
    pub offset:      i32,
    pub binning:     Binning,
    pub crop:        Crop,
}

// saturating_add guards against overflow when the frame count is huge (e.g. tiny exposure)
pub fn multiple_of_5(v: usize) -> usize {
    v.saturating_add(4) / 5 * 5
}

pub fn is_valid_exposure(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

/// Requested binnings clamped to the camera, duplicates collapsed
/// (e.g. Bin2 and Bin4 both falling back to Orig become one entry)
fn effective_binnings(binnings: Vec<Binning>, camera: &Arc<dyn Camera + Send + Sync>) -> eyre::Result<Vec<Binning>> {
    let (supported, max_bin) = binning_capabilities(camera)?;
    Ok(clamp_binnings(binnings, supported, max_bin))
}

/// Pure clamp + dedup of requested binnings (see `effective_binnings`)
fn clamp_binnings(binnings: Vec<Binning>, supported: bool, max_bin: usize) -> Vec<Binning> {
    let mut result = Vec::new();
    for binning in binnings {
        let effective = binning.effective(supported, max_bin);
        if !result.contains(&effective) {
            result.push(effective);
        }
    }
    result
}

impl DefectPixelsOptions {
    pub fn create_program(
        &self,
        cam_opts: &CamOptions,
        camera:   &Arc<dyn Camera + Send + Sync>,
    ) -> eyre::Result<Vec<MasterFileCreationProgramItem>> {
        let mut result = Vec::new();

        let mut binnings = self.binning.get_binnings();
        if binnings.is_empty() { binnings.push( cam_opts.frame.binning); }
        let binnings = effective_binnings(binnings, camera)?;
        let mut crops = self.crop.get_crops();
        if crops.is_empty() { crops.push(cam_opts.frame.crop); }

        let temperature = if camera.is_cooler_supported()? {
            if self.temperature_used {
                Some(self.temperature)
            } else if cam_opts.ctrl.enable_cooler {
                Some(cam_opts.ctrl.temperature)
            } else {
                None
            }
        } else {
            None
        };

        let exposure = if self.exposure_used { self.exposure } else { cam_opts.frame.exp_main };
        if !is_valid_exposure(exposure) {
            eyre::bail!("Defect pixels exposure must be positive and finite: {exposure}");
        }

        let gain = if self.gain_used { self.gain } else {  cam_opts.frame.gain };
        let offset = if self.offset_used { self.offset as i32 } else {  cam_opts.frame.offset };

        for bin in &binnings {
            for crop in &crops {
                let frame_count = match self.frm_cnt_mode {
                    FramesCountMode::Count => self.frames_count,
                    FramesCountMode::Time => {
                        let cnt = (60.0 * self.integr_time / exposure) as usize;
                        multiple_of_5(cnt)
                    }
                };
                if frame_count == 0 { continue; }
                let item = MasterFileCreationProgramItem {
                    count:      frame_count,
                    binning:    *bin,
                    crop:       *crop,
                    temperature,
                    exposure,
                    gain,
                    offset,
                };
                result.push(item);
            }
        }

        Ok(result)
    }
}

impl MasterDarksOptions {
    pub fn create_program(
        &self,
        cam_opts: &CamOptions,
        camera:   &Arc<dyn Camera + Send + Sync>,
    ) -> eyre::Result<Vec<MasterFileCreationProgramItem>> {
        let mut result = Vec::new();

        let mut temperatures = Vec::new();
        if camera.is_cooler_supported()? {
            if self.temperature.used && !self.temperature.values.is_empty() {
                for t in &self.temperature.values {
                    temperatures.push(Some(*t));
                }
            } else if cam_opts.ctrl.enable_cooler {
                temperatures.push(Some(cam_opts.ctrl.temperature));
            }
        }
        if temperatures.is_empty() {
            temperatures.push(None);
        }

        let get = |item: &ValuesItem, default: f64| -> Vec<f64> {
            let mut values = Vec::new();
            if item.used && !item.values.is_empty() {
                values.extend_from_slice(&item.values);
            } else {
                values.push(default);
            }
            values
        };

        let exposures = get(&self.exposure, cam_opts.frame.exp_main);
        if exposures.iter().any(|e| !is_valid_exposure(*e)) {
            eyre::bail!("Master darks exposure must be positive and finite");
        }

        let gains = get(&self.gain, cam_opts.frame.gain);
        let offsets = get(&self.offset, cam_opts.frame.offset as f64);
        let mut binnings = self.binning.get_binnings();
        if binnings.is_empty() { binnings.push( cam_opts.frame.binning); }
        let binnings = effective_binnings(binnings, camera)?;
        let mut crops = self.crop.get_crops();
        if crops.is_empty() { crops.push(cam_opts.frame.crop); }

        for t in &temperatures {
            for bin in &binnings {
                for crop in &crops {
                    for exp in &exposures {
                        for gain in &gains {
                            for offset in &offsets {
                                let mut frame_count = match self.frm_cnt_mode {
                                    FramesCountMode::Count =>
                                        self.frames_count,
                                    FramesCountMode::Time =>
                                        (60.0 * self.integr_time / *exp) as usize,
                                };
                                if frame_count == 0 { continue; }

                                if self.frm_cnt_mode == FramesCountMode::Time
                                && self.min_count_en
                                && frame_count < self.min_count {
                                    frame_count = self.min_count;
                                }

                                let item = MasterFileCreationProgramItem {
                                    count:       multiple_of_5(frame_count),
                                    temperature: *t,
                                    exposure:    *exp,
                                    gain:        *gain,
                                    offset:      *offset as i32,
                                    binning:     *bin,
                                    crop:        *crop,
                                };
                                result.push(item);
                            }
                        }
                    }
                }
            }
        }

        Ok(result)
    }
}

impl MasterBiasesOptions {
    pub fn create_program(
        &self,
        cam_opts: &CamOptions,
        camera:   &Arc<dyn Camera + Send + Sync>,
    ) -> eyre::Result<Vec<MasterFileCreationProgramItem>> {
        let mut result = Vec::new();

        let mut temperatures = Vec::new();
        if camera.is_cooler_supported()? {
            if self.temperature.used && !self.temperature.values.is_empty() {
                for t in &self.temperature.values {
                    temperatures.push(Some(*t));
                }
            } else if cam_opts.ctrl.enable_cooler {
                temperatures.push(Some(cam_opts.ctrl.temperature));
            }
        }

        if temperatures.is_empty() {
            temperatures.push(None);
        }

        let get = |item: &ValuesItem, default: f64| -> Vec<f64> {
            let mut values = Vec::new();
            if item.used && !item.values.is_empty() {
                values.extend_from_slice(&item.values);
            } else {
                values.push(default);
            }
            values
        };

        let gains = get(&self.gain, cam_opts.frame.gain);
        let offsets = get(&self.offset, cam_opts.frame.offset as f64);
        let mut binnings = self.binning.get_binnings();
        if binnings.is_empty() { binnings.push( cam_opts.frame.binning); }
        let binnings = effective_binnings(binnings, camera)?;
        let mut crops = self.crop.get_crops();
        if crops.is_empty() { crops.push(cam_opts.frame.crop); }

        for t in &temperatures {
            for bin in &binnings {
                for crop in &crops {
                    for gain in &gains {
                        for offset in &offsets {
                            let item = MasterFileCreationProgramItem {
                                count:       self.frames_count,
                                temperature: *t,
                                exposure:    self.exposure,
                                gain:        *gain,
                                offset:      *offset as i32,
                                binning:     *bin,
                                crop:        *crop,
                            };
                            result.push(item);
                        }
                    }
                }
            }
        }

        Ok(result)
    }
}

pub struct DarkCreationMode {
    camera:      Arc<dyn Camera + Send + Sync>,
    mode:        DarkLibMode,
    calibr_data: Arc<Mutex<RawCalibration>>,
    program:     Vec<MasterFileCreationProgramItem>,
    index:       usize,
    state:       State,
    temperature: VecDeque<f64>,
}

impl DarkCreationMode {
    pub fn new(
        engine:      &Engine,
        mode:        DarkLibMode,
        raw_calibr:  &Arc<Mutex<RawCalibration>>,
        program:     &[MasterFileCreationProgramItem]
    ) -> eyre::Result<Self> {
        let camera = engine.cur_devices.camera_or_err()?;
        Ok(Self {
            camera,
            mode,
            calibr_data: Arc::clone(raw_calibr),
            program:     program.to_vec(),
            index:       0,
            state:       State::Undefined,
            temperature: VecDeque::new(),
        })
    }

    fn clear_calibr_data(&self) {
        let mut calibr_data = self.calibr_data.lock().unwrap();
        calibr_data.clear();
    }

    pub fn create_notify_result_for_starting_mode(
        program_item: MasterFileCreationProgramItem,
        cam_mode:     CameraMode,
    ) -> NotifyResult {
        let start_focusing_fun = move |engine: &Arc<Engine>, mode: &mut EngineModes| -> eyre::Result<()> {
            mode.active.abort()?;
            let prev_mode = std::mem::replace(&mut mode.active, Box::new(WaitingMode));
            let mut new_mode = TakingPicturesMode::new(cam_mode, engine)?;
            new_mode.set_dark_creation_program_item(&program_item);
            new_mode.set_next_mode(Some(prev_mode));
            new_mode.start()?;
            mode.active = Box::new(new_mode);
            Ok(())
        };
        NotifyResult::Exec(Box::new(start_focusing_fun))
    }

}

impl Mode for DarkCreationMode {
    fn kind(&self) -> ModeKind {
        match self.mode {
            DarkLibMode::DefectPixels =>
                ModeKind::CreatingDefectPixels,
            DarkLibMode::MasterDark =>
                ModeKind::CreatingMasterDarks,
            DarkLibMode::MasterBias =>
                ModeKind::CreatingMasterBiases,
        }
    }

    fn progress_string(&self) -> String {
        match (&self.state, &self.mode) {
            (State::WaitingForTemperature(value), _) =>
                format!("Waiting for temperature ({:.1}°C) to stabilize...", value),
            (_, DarkLibMode::DefectPixels) =>
                "Creating defect pixel files...".to_string(),
            (_, DarkLibMode::MasterDark) =>
                "Creating master dark files...".to_string(),
            (_, DarkLibMode::MasterBias) =>
                "Creating master bias files...".to_string(),
        }
    }

    fn can_be_stopped(&self) -> bool {
        true
    }

    fn progress(&self) -> Option<Progress> {
        Some(Progress {
            cur: self.index,
            total: self.program.len(),
        })
    }

    fn start(&mut self) -> eyre::Result<()> {
        self.state = State::Undefined;
        self.clear_calibr_data();
        Ok(())
    }

    fn timer_tick(&mut self, timer_period_ms: usize) -> eyre::Result<NotifyResult> {
        let mut result = NotifyResult::Empty;
        let mut have_to_start = false;
        match self.state {
            State::Undefined => {
                let Some(item) = self.program.get(self.index) else {
                    return Ok(NotifyResult::Finished { next_mode: None });
                };

                if let Some(temperature) = item.temperature {
                    self.temperature.clear();
                    self.camera.set_temperature(Some(temperature))?;
                    self.state = State::WaitingForTemperature(temperature);
                    result = NotifyResult::ProgressChanges;
                } else {
                    have_to_start = true;
                }
            }

            State::WaitingForTemperature(desired_temperature) => {
                let temperature = self.camera.temperature()?;

                self.temperature.push_back(temperature);
                if self.temperature.len() * timer_period_ms > WAIT_TEMPERATURE_TIME * 1000 {
                    self.temperature.pop_front();

                    let min_temperature = self.temperature.iter()
                        .copied()
                        .min_by(f64::total_cmp)
                        .unwrap_or_default();
                    let max_temperature = self.temperature.iter()
                        .copied()
                        .max_by(f64::total_cmp)
                        .unwrap_or_default();

                    let average_temperature = self.temperature.iter().sum::<f64>() / self.temperature.len() as f64;

                    let temperature_drift = max_temperature - min_temperature;

                    if temperature_drift < 2.0
                    && f64::abs(average_temperature - desired_temperature) < 1.0 {
                        have_to_start = true;
                    }
                }
            }

            State::WaitingForDarkCreation => {
                self.index += 1;
                self.state = State::Undefined;
                result = NotifyResult::ProgressChanges;
            }
        }

        if have_to_start {
            self.state = State::WaitingForDarkCreation;
            let program_item = self.program[self.index].clone();

            result = match self.mode {
                DarkLibMode::DefectPixels =>
                    Self::create_notify_result_for_starting_mode(
                        program_item,
                        CameraMode::DefectPixels
                    ),
                DarkLibMode::MasterDark =>
                    Self::create_notify_result_for_starting_mode(
                        program_item,
                        CameraMode::MasterDark
                    ),
                DarkLibMode::MasterBias =>
                    Self::create_notify_result_for_starting_mode(
                        program_item,
                        CameraMode::MasterBias
                    ),
            };
        }

        Ok(result)
    }

}

#[cfg(test)]
mod tests {
    use super::{clamp_binnings, multiple_of_5, Binning};

    #[test]
    fn clamp_binnings_deduplicates_collapsed_binnings() {
        // Unsupported binning: everything collapses to a single Orig entry
        assert_eq!(
            clamp_binnings(vec![Binning::Orig, Binning::Bin2, Binning::Bin4], false, 4),
            vec![Binning::Orig]
        );
        // Bin4 clamps to Bin2, duplicating the explicit Bin2 entry; order kept
        assert_eq!(
            clamp_binnings(vec![Binning::Bin2, Binning::Bin4, Binning::Orig], true, 2),
            vec![Binning::Bin2, Binning::Orig]
        );
        assert_eq!(
            clamp_binnings(vec![Binning::Bin4], true, 4),
            vec![Binning::Bin4]
        );
    }

    #[test]
    fn multiple_of_5_rounds_up_and_saturates() {
        assert_eq!(multiple_of_5(0), 0);
        assert_eq!(multiple_of_5(1), 5);
        assert_eq!(multiple_of_5(4), 5);
        assert_eq!(multiple_of_5(5), 5);
        assert_eq!(multiple_of_5(6), 10);
        // usize::MAX is divisible by 5 on 32- and 64-bit targets
        assert_eq!(multiple_of_5(usize::MAX), usize::MAX);
    }
}
