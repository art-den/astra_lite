use serde::{Serialize, Deserialize};

use super::{Binning, Crop};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
pub enum FramesCountMode {
    Count,
    #[default]
    Time,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct BinningOptions {
    pub used:   bool,
    pub bin1x1: bool,
    pub bin2x2: bool,
    pub bin4x4: bool,
}

impl Default for BinningOptions {
    fn default() -> Self {
        Self {
            used:   false,
            bin1x1: true,
            bin2x2: false,
            bin4x4: false
        }
    }
}

impl BinningOptions {
    pub fn get_binnings(&self) -> Vec<Binning> {
        let mut result = Vec::new();
        if self.used {
            if self.bin1x1 { result.push(Binning::Orig); }
            if self.bin2x2 { result.push(Binning::Bin2); }
            if self.bin4x4 { result.push(Binning::Bin4); }
        }
        result
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct CropOptions {
    pub used:    bool,
    pub crop100: bool,
    pub crop75:  bool,
    pub crop50:  bool,
    pub crop33:  bool,
    pub crop25:  bool,
}

impl Default for CropOptions {
    fn default() -> Self {
        Self {
            used:    false,
            crop100: true,
            crop75:  false,
            crop50:  false,
            crop33:  false,
            crop25:  false
        }
    }
}

impl CropOptions {
    pub fn get_crops(&self) -> Vec<Crop> {
        let mut result = Vec::new();
        if self.used {
            if self.crop100 { result.push(Crop::None); }
            if self.crop75 { result.push(Crop::P75); }
            if self.crop50 { result.push(Crop::P50); }
            if self.crop33 { result.push(Crop::P33); }
            if self.crop25 { result.push(Crop::P25); }
        }
        result
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct ValuesItem {
    pub used:   bool,
    pub values: Vec<f64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct DefectPixelsOptions {
    pub frm_cnt_mode:     FramesCountMode,
    pub frames_count:     usize,
    pub integr_time:      f64, // minutes
    pub temperature_used: bool,
    pub temperature:      f64,
    pub exposure_used:    bool,
    pub exposure:         f64,
    pub gain_used:        bool,
    pub gain:             f64,
    pub offset_used:      bool,
    pub offset:           f64,
    pub binning:          BinningOptions,
    pub crop:             CropOptions,
}

impl Default for DefectPixelsOptions {
    fn default() -> Self {
        Self {
            frm_cnt_mode:     FramesCountMode::default(),
            frames_count:     18,
            integr_time:      15.0,
            temperature_used: false,
            temperature:      5.0,
            exposure_used:    false,
            exposure:         30.0,
            gain_used:        false,
            gain:             100.0,
            offset_used:      false,
            offset:           100.0,
            binning:          BinningOptions::default(),
            crop:             CropOptions::default(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MasterDarksOptions {
    pub frm_cnt_mode: FramesCountMode,
    pub frames_count: usize,
    pub integr_time:  f64, // minutes
    pub temperature:  ValuesItem,
    pub exposure:     ValuesItem,
    pub gain:         ValuesItem,
    pub offset:       ValuesItem,
    pub binning:      BinningOptions,
    pub crop:         CropOptions,
    pub min_count_en: bool,
    pub min_count:    usize,
}

impl Default for MasterDarksOptions {
    fn default() -> Self {
        Self {
            frm_cnt_mode: FramesCountMode::default(),
            frames_count: 30,
            integr_time:  60.0,
            temperature:  ValuesItem::default(),
            exposure:     ValuesItem::default(),
            gain:         ValuesItem::default(),
            offset:       ValuesItem::default(),
            binning:      BinningOptions::default(),
            crop:         CropOptions::default(),
            min_count_en: true,
            min_count:    60,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(default)]
pub struct MasterBiasesOptions {
    pub frames_count: usize,
    pub temperature:  ValuesItem,
    pub exposure:     f64,
    pub gain:         ValuesItem,
    pub offset:       ValuesItem,
    pub binning:      BinningOptions,
    pub crop:         CropOptions,
}

impl Default for MasterBiasesOptions {
    fn default() -> Self {
        Self {
            frames_count: 60,
            temperature:  ValuesItem::default(),
            exposure:     0.0001,
            gain:         ValuesItem::default(),
            offset:       ValuesItem::default(),
            binning:      BinningOptions::default(),
            crop:         CropOptions::default(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct DarksLibraryOptions {
    pub defect_pixels: DefectPixelsOptions,
    pub master_darks:  MasterDarksOptions,
    pub master_biases: MasterBiasesOptions,
    pub cur_tab_page:  i32,
}
