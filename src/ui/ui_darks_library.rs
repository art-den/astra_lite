use std::{cell::RefCell, rc::Rc, sync::Arc};
use gtk::{glib::{self, clone}, prelude::*};
use itertools::Itertools;
use macros::FromBuilder;
use serde::{Deserialize, Serialize};
use crate::{
    core::{cam_ctrl::{binning_capabilities, log_binning_fallback}, commands::{Command, ModeStart}, engine::*, events::*, mode_darks_lib::*}, image::info::seconds_to_total_time_str, options::*, utils::io_utils::*
};

use super::{gtk_utils::*, module::*, utils::ExclusiveCaller};

pub fn init_ui(
    window: &gtk::ApplicationWindow,
    engine:   &Arc<Engine>,
) -> Rc<dyn UiModule> {
    let builder = gtk::Builder::from_string(include_str!(r"resources/darks_lib.ui"));

    let widgets = Widgets {
        common: CommonWidgets::from_builder(&builder),
        dp:     DefPixelsWidgets::from_builder(&builder),
        darks:  DarksWidgets::from_builder(&builder),
        biases: BiasesWidgets::from_builder(&builder),
    };

    let obj = Rc::new(DarksLibraryUI {
        widgets,
        window:     window.clone(),
        engine:     Arc::clone(engine),
        excl:       ExclusiveCaller::new(),
        ui_options: RefCell::new(UiOptions::default()),
    });

    obj.init_widgets();
    obj.load_options();
    obj.connect_widgets_events();
    obj.connect_core_events();
    obj.correct_widgets_enable_state();

    obj
}


fn parse_values(text: &str) -> Vec<f64> {
    text.split(" ")
        .map(|t| t.parse::<f64>())
        .filter_map(|v| v.ok())
        .collect()
}

fn get_values(chb: &gtk::CheckButton, entry: &gtk::Entry) -> ValuesItem {
    ValuesItem {
        used:   chb.is_active(),
        values: parse_values(&entry.text()),
    }
}

// Exposure must be positive; temperature/gain/offset may legitimately be <= 0
fn get_positive_values(chb: &gtk::CheckButton, entry: &gtk::Entry) -> ValuesItem {
    ValuesItem {
        used:   chb.is_active(),
        values: parse_values(&entry.text())
            .into_iter()
            .filter(|v| is_valid_exposure(*v))
            .collect(),
    }
}

#[derive(FromBuilder)]
struct CommonWidgets {
    bx:               gtk::Box,
    // FileChooserButton (not FileChooser): needed for connect_file_set
    fch_dark_library: gtk::FileChooserButton,
    nb_modes:         gtk::Notebook,
}

#[derive(FromBuilder)]
struct DefPixelsWidgets {
    grd_def:              gtk::Grid,
    rbtn_def_frames_cnt:  gtk::RadioButton,
    spb_def_cnt:          gtk::SpinButton,
    rbtn_def_integr_time: gtk::RadioButton,
    spb_def_integr:       gtk::SpinButton,
    chb_def_temp:         gtk::CheckButton,
    spb_def_temp:         gtk::SpinButton,
    chb_def_exp:          gtk::CheckButton,
    spb_def_exp:          gtk::SpinButton,
    chb_def_gain:         gtk::CheckButton,
    spb_def_gain:         gtk::SpinButton,
    chb_def_offs:         gtk::CheckButton,
    spb_def_offs:         gtk::SpinButton,
    bx_def_bin:           gtk::Box,
    chb_def_bin:          gtk::CheckButton,
    chb_def_bin1x1:       gtk::CheckButton,
    chb_def_bin2x2:       gtk::CheckButton,
    chb_def_bin4x4:       gtk::CheckButton,
    grd_def_crop:         gtk::Grid,
    chb_def_crop:         gtk::CheckButton,
    chb_def_crop100:      gtk::CheckButton,
    chb_def_crop75:       gtk::CheckButton,
    chb_def_crop50:       gtk::CheckButton,
    chb_def_crop33:       gtk::CheckButton,
    chb_def_crop25:       gtk::CheckButton,
    l_def_info:           gtk::Label,
    prb_def:              gtk::ProgressBar,
}

#[derive(FromBuilder)]
struct DarksWidgets {
    grd_dark:              gtk::Grid,
    rbtn_dark_frames_cnt:  gtk::RadioButton,
    spb_dark_cnt:          gtk::SpinButton,
    rbtn_dark_integr_time: gtk::RadioButton,
    spb_dark_integr:       gtk::SpinButton,
    chb_dark_temp:         gtk::CheckButton,
    e_dark_temp:           gtk::Entry,
    chb_dark_exp:          gtk::CheckButton,
    e_dark_exp:            gtk::Entry,
    chb_dark_gain:         gtk::CheckButton,
    e_dark_gain:           gtk::Entry,
    chb_dark_offset:       gtk::CheckButton,
    e_dark_offset:         gtk::Entry,
    bx_dark_bin:           gtk::Box,
    chb_dark_bin:          gtk::CheckButton,
    chb_dark_bin1x1:       gtk::CheckButton,
    chb_dark_bin2x2:       gtk::CheckButton,
    chb_dark_bin4x4:       gtk::CheckButton,
    grd_dark_crop:         gtk::Grid,
    chb_dark_crop:         gtk::CheckButton,
    chb_dark_crop100:      gtk::CheckButton,
    chb_dark_crop75:       gtk::CheckButton,
    chb_dark_crop50:       gtk::CheckButton,
    chb_dark_crop33:       gtk::CheckButton,
    chb_dark_crop25:       gtk::CheckButton,
    chb_min_count:         gtk::CheckButton,
    spb_min_count:         gtk::SpinButton,
    l_dark_info:           gtk::Label,
    prb_dark:              gtk::ProgressBar,
}

#[derive(FromBuilder)]
struct BiasesWidgets {
    grd_bias:         gtk::Grid,
    spb_bias_cnt:     gtk::SpinButton,
    chb_bias_temp:    gtk::CheckButton,
    e_bias_temp:      gtk::Entry,
    spb_bias_exp:     gtk::SpinButton,
    chb_bias_gain:    gtk::CheckButton,
    e_bias_gain:      gtk::Entry,
    chb_bias_offset:  gtk::CheckButton,
    e_bias_offset:    gtk::Entry,
    chb_bias_bin:     gtk::CheckButton,
    bx_bias_bin:      gtk::Box,
    chb_bias_bin1x1:  gtk::CheckButton,
    chb_bias_bin2x2:  gtk::CheckButton,
    chb_bias_bin4x4:  gtk::CheckButton,
    chb_bias_crop:    gtk::CheckButton,
    grd_bias_crop:    gtk::Grid,
    chb_bias_crop100: gtk::CheckButton,
    chb_bias_crop75:  gtk::CheckButton,
    chb_bias_crop50:  gtk::CheckButton,
    chb_bias_crop33:  gtk::CheckButton,
    chb_bias_crop25:  gtk::CheckButton,
    l_bias_info:      gtk::Label,
    prb_bias:         gtk::ProgressBar,
}

struct Widgets {
    common: CommonWidgets,
    dp:     DefPixelsWidgets,
    darks:  DarksWidgets,
    biases: BiasesWidgets,
}

#[derive(Serialize, Deserialize, Debug, Default)]
#[serde(default)]
struct UiOptions {
    expanded: bool,
}

pub struct DarksLibraryUI {
    widgets:    Widgets,
    window:     gtk::ApplicationWindow,
    engine:     Arc<Engine>,
    // Suppresses the ChangeOptions patches sent by reentrant widget signals
    // during the programmatic population in `show_options`
    excl:       ExclusiveCaller,
    ui_options: RefCell<UiOptions>,
}

impl Drop for DarksLibraryUI {
    fn drop(&mut self) {
        log::info!("DarksLibraryUI dropped");
    }
}

impl UiModule for DarksLibraryUI {
    fn show_options(&self, options: &Options) {
        self.widgets.common.fch_dark_library.set_filename(&options.calibr.dark_library_path);

        self.excl.exec(|| {
            self.apply_options_to_widgets(&options.darks_library);
        });

        // The caller already holds the options read lock: pass it in to avoid
        // a recursive `read()` (deadlock when a writer is waiting)
        self.show_info_impl(options);
        self.correct_widgets_enable_state();
    }

    fn get_options(&self, options: &mut Options) {
        // An empty chooser (GTK set_filename is a no-op for a missing folder) must not wipe the saved path
        if let Some(path) = self.widgets.common.fch_dark_library.filename() {
            options.calibr.dark_library_path = path;
        }
        self.get_library_options(&mut options.darks_library);
    }

    fn panels(&self) -> Vec<Panel> {
        vec![
            Panel {
                str_id: "darks_lib",
                name:   "Darks library".to_string(),
                widget: self.widgets.common.bx.clone().upcast(),
                pos:    PanelPosition::Left,
                tab:    TabPage::Main,
                flags:  PanelFlags::empty(),
            },
        ]
    }

    fn on_app_closing(&self) {
        let ui_options = self.ui_options.borrow();
        _ = save_json_to_config::<UiOptions>(&ui_options, Self::CONF_FN);
        drop(ui_options);
    }
}

impl DarksLibraryUI {
    const CONF_FN: &str = "ui_darks_lib";

    fn init_widgets(&self) {
        let init_spinbutton = |spb: &gtk::SpinButton, min, max, digits, inc, inc_page| {
            spb.set_range(min, max);
            spb.set_digits(digits);
            spb.set_increments(inc, inc_page);
        };

        let widgets = &self.widgets;

        init_spinbutton(&widgets.dp.spb_def_cnt, 5.0, 1_000_000.0, 0, 5.0, 30.0);
        init_spinbutton(&widgets.dp.spb_def_integr, 5.0, 240.0, 0, 5.0, 15.0);
        init_spinbutton(&widgets.dp.spb_def_temp, -50.0, 50.0, 0, 1.0, 10.0);
        init_spinbutton(&widgets.dp.spb_def_exp, 1.0, 1000.0, 0, 1.0, 10.0);
        init_spinbutton(&widgets.dp.spb_def_gain, 0.0, 100_000.0, 0, 10.0, 100.0);
        init_spinbutton(&widgets.dp.spb_def_offs, 0.0, 10_000.0, 0, 10.0, 100.0);

        init_spinbutton(&widgets.darks.spb_dark_cnt, 5.0, 1_000_000.0, 0, 5.0, 30.0);
        init_spinbutton(&widgets.darks.spb_dark_integr, 5.0, 240.0, 0, 5.0, 15.0);
        init_spinbutton(&widgets.darks.spb_min_count, 5.0, 1_000_000.0, 0, 5.0, 20.0);

        init_spinbutton(&widgets.biases.spb_bias_cnt, 5.0, 1_000_000.0, 0, 5.0, 30.0);
        init_spinbutton(&widgets.biases.spb_bias_exp, 0.0001, 0.1, 5, 0.001, 0.01);

        widgets.dp.spb_def_cnt.set_snap_to_ticks(true);
        widgets.darks.spb_dark_cnt.set_snap_to_ticks(true);
        widgets.darks.spb_min_count.set_snap_to_ticks(true);
        widgets.biases.spb_bias_cnt.set_snap_to_ticks(true);
    }

    fn load_options(&self) {
        let mut ui_options = self.ui_options.borrow_mut();
        exec_and_show_error(Some(&self.window), || {
            load_json_from_config_file(&mut *ui_options, Self::CONF_FN)?;
            Ok(())
        });
    }

    fn apply_options_to_widgets(&self, o: &DarksLibraryOptions) {
        let widgets = &self.widgets;

        let show_values = |chb: &gtk::CheckButton, entry: &gtk::Entry, item: &ValuesItem| {
            chb.set_active(item.used);
            let text = item.values
                .iter()
                .map(|v| v.to_string())
                .join(" ");
            entry.set_text(&text);
        };

        widgets.common.nb_modes.set_page(o.cur_tab_page);

        // Defect pixels

        let dp_w = &widgets.dp;
        let dp_o = &o.defect_pixels;

        dp_w.rbtn_def_frames_cnt.set_active(dp_o.frm_cnt_mode == FramesCountMode::Count);
        dp_w.rbtn_def_integr_time.set_active(dp_o.frm_cnt_mode == FramesCountMode::Time);
        dp_w.spb_def_cnt.set_value(dp_o.frames_count as f64);
        dp_w.spb_def_integr.set_value(dp_o.integr_time);
        dp_w.chb_def_temp.set_active(dp_o.temperature_used);
        dp_w.spb_def_temp.set_value(dp_o.temperature);
        dp_w.chb_def_exp.set_active(dp_o.exposure_used);
        dp_w.spb_def_exp.set_value(dp_o.exposure);
        dp_w.chb_def_gain.set_active(dp_o.gain_used);
        dp_w.spb_def_gain.set_value(dp_o.gain);
        dp_w.chb_def_offs.set_active(dp_o.offset_used);
        dp_w.spb_def_offs.set_value(dp_o.offset);

        dp_w.chb_def_bin.set_active(dp_o.binning.used);
        dp_w.chb_def_bin1x1.set_active(dp_o.binning.bin1x1);
        dp_w.chb_def_bin2x2.set_active(dp_o.binning.bin2x2);
        dp_w.chb_def_bin4x4.set_active(dp_o.binning.bin4x4);
        dp_w.chb_def_crop.set_active(dp_o.crop.used);
        dp_w.chb_def_crop100.set_active(dp_o.crop.crop100);
        dp_w.chb_def_crop75.set_active(dp_o.crop.crop75);
        dp_w.chb_def_crop50.set_active(dp_o.crop.crop50);
        dp_w.chb_def_crop33.set_active(dp_o.crop.crop33);
        dp_w.chb_def_crop25.set_active(dp_o.crop.crop25);

        // Dark library

        let dark_w = &widgets.darks;
        let dark_o = &o.master_darks;

        show_values(&dark_w.chb_dark_temp, &dark_w.e_dark_temp, &dark_o.temperature);
        show_values(&dark_w.chb_dark_exp, &dark_w.e_dark_exp, &dark_o.exposure);
        show_values(&dark_w.chb_dark_gain, &dark_w.e_dark_gain, &dark_o.gain);
        show_values(&dark_w.chb_dark_offset, &dark_w.e_dark_offset, &dark_o.offset);

        dark_w.rbtn_dark_frames_cnt.set_active(dark_o.frm_cnt_mode == FramesCountMode::Count);
        dark_w.rbtn_dark_integr_time.set_active(dark_o.frm_cnt_mode == FramesCountMode::Time);
        dark_w.spb_dark_cnt.set_value(dark_o.frames_count as f64);
        dark_w.spb_dark_integr.set_value(dark_o.integr_time);
        dark_w.chb_dark_bin.set_active(dark_o.binning.used);
        dark_w.chb_dark_bin1x1.set_active(dark_o.binning.bin1x1);
        dark_w.chb_dark_bin2x2.set_active(dark_o.binning.bin2x2);
        dark_w.chb_dark_bin4x4.set_active(dark_o.binning.bin4x4);
        dark_w.chb_dark_crop.set_active(dark_o.crop.used);
        dark_w.chb_dark_crop100.set_active(dark_o.crop.crop100);
        dark_w.chb_dark_crop75.set_active(dark_o.crop.crop75);
        dark_w.chb_dark_crop50.set_active(dark_o.crop.crop50);
        dark_w.chb_dark_crop33.set_active(dark_o.crop.crop33);
        dark_w.chb_dark_crop25.set_active(dark_o.crop.crop25);
        dark_w.chb_min_count.set_active(dark_o.min_count_en);
        dark_w.spb_min_count.set_value(dark_o.min_count as f64);

        // Biases library

        let bias_w = &widgets.biases;
        let bias_o = &o.master_biases;

        show_values(&bias_w.chb_bias_temp, &bias_w.e_bias_temp, &bias_o.temperature);
        show_values(&bias_w.chb_bias_gain, &bias_w.e_bias_gain, &bias_o.gain);
        show_values(&bias_w.chb_bias_offset, &bias_w.e_bias_offset, &bias_o.offset);

        bias_w.spb_bias_cnt.set_value(bias_o.frames_count as f64);
        bias_w.spb_bias_exp.set_value(bias_o.exposure);
        bias_w.chb_bias_bin.set_active(bias_o.binning.used);
        bias_w.chb_bias_bin1x1.set_active(bias_o.binning.bin1x1);
        bias_w.chb_bias_bin2x2.set_active(bias_o.binning.bin2x2);
        bias_w.chb_bias_bin4x4.set_active(bias_o.binning.bin4x4);
        bias_w.chb_bias_crop.set_active(bias_o.crop.used);
        bias_w.chb_bias_crop100.set_active(bias_o.crop.crop100);
        bias_w.chb_bias_crop75.set_active(bias_o.crop.crop75);
        bias_w.chb_bias_crop50.set_active(bias_o.crop.crop50);
        bias_w.chb_bias_crop33.set_active(bias_o.crop.crop33);
        bias_w.chb_bias_crop25.set_active(bias_o.crop.crop25);
    }

    fn get_library_options(&self, o: &mut DarksLibraryOptions) {
        o.defect_pixels = self.collect_defect_pixels();
        o.master_darks  = self.collect_master_darks();
        o.master_biases = self.collect_master_biases();
        o.cur_tab_page  = self.widgets.common.nb_modes.page();
    }

    fn collect_options(&self) -> DarksLibraryOptions {
        let mut o = DarksLibraryOptions::default();
        self.get_library_options(&mut o);
        o
    }

    fn collect_defect_pixels(&self) -> DefectPixelsOptions {
        let w = &self.widgets.dp;

        DefectPixelsOptions {
            frm_cnt_mode:
                if w.rbtn_def_frames_cnt.is_active() {
                    FramesCountMode::Count
                } else if w.rbtn_def_integr_time.is_active() {
                    FramesCountMode::Time
                } else {
                    unreachable!();
                },
            frames_count: multiple_of_5(w.spb_def_cnt.value() as usize),
            integr_time: w.spb_def_integr.value(),
            temperature_used: w.chb_def_temp.is_active(),
            temperature: w.spb_def_temp.value(),
            exposure_used: w.chb_def_exp.is_active(),
            exposure: w.spb_def_exp.value(),
            gain_used: w.chb_def_gain.is_active(),
            gain: w.spb_def_gain.value(),
            offset_used: w.chb_def_offs.is_active(),
            offset: w.spb_def_offs.value(),
            binning: BinningOptions {
                used: w.chb_def_bin.is_active(),
                bin1x1: w.chb_def_bin1x1.is_active(),
                bin2x2: w.chb_def_bin2x2.is_active(),
                bin4x4: w.chb_def_bin4x4.is_active(),
            },
            crop: CropOptions {
                used: w.chb_def_crop.is_active(),
                crop100: w.chb_def_crop100.is_active(),
                crop75: w.chb_def_crop75.is_active(),
                crop50: w.chb_def_crop50.is_active(),
                crop33: w.chb_def_crop33.is_active(),
                crop25: w.chb_def_crop25.is_active(),
            },
        }
    }

    fn collect_master_darks(&self) -> MasterDarksOptions {
        let w = &self.widgets.darks;

        MasterDarksOptions {
            frm_cnt_mode:
                if w.rbtn_dark_frames_cnt.is_active() {
                    FramesCountMode::Count
                } else if w.rbtn_dark_integr_time.is_active() {
                    FramesCountMode::Time
                } else {
                    unreachable!();
                },
            frames_count: multiple_of_5(w.spb_dark_cnt.value() as usize),
            integr_time: w.spb_dark_integr.value(),
            temperature: get_values(&w.chb_dark_temp, &w.e_dark_temp),
            exposure: get_positive_values(&w.chb_dark_exp, &w.e_dark_exp),
            gain: get_values(&w.chb_dark_gain, &w.e_dark_gain),
            offset: get_values(&w.chb_dark_offset, &w.e_dark_offset),
            binning: BinningOptions {
                used: w.chb_dark_bin.is_active(),
                bin1x1: w.chb_dark_bin1x1.is_active(),
                bin2x2: w.chb_dark_bin2x2.is_active(),
                bin4x4: w.chb_dark_bin4x4.is_active(),
            },
            crop: CropOptions {
                used: w.chb_dark_crop.is_active(),
                crop100: w.chb_dark_crop100.is_active(),
                crop75: w.chb_dark_crop75.is_active(),
                crop50: w.chb_dark_crop50.is_active(),
                crop33: w.chb_dark_crop33.is_active(),
                crop25: w.chb_dark_crop25.is_active(),
            },
            min_count_en: w.chb_min_count.is_active(),
            min_count: multiple_of_5(w.spb_min_count.value().max(1.0).round() as usize),
        }
    }

    fn collect_master_biases(&self) -> MasterBiasesOptions {
        let w = &self.widgets.biases;

        MasterBiasesOptions {
            frames_count: multiple_of_5(w.spb_bias_cnt.value() as usize),
            temperature: get_values(&w.chb_bias_temp, &w.e_bias_temp),
            exposure: w.spb_bias_exp.value(),
            gain: get_values(&w.chb_bias_gain, &w.e_bias_gain),
            offset: get_values(&w.chb_bias_offset, &w.e_bias_offset),
            binning: BinningOptions {
                used: w.chb_bias_bin.is_active(),
                bin1x1: w.chb_bias_bin1x1.is_active(),
                bin2x2: w.chb_bias_bin2x2.is_active(),
                bin4x4: w.chb_bias_bin4x4.is_active(),
            },
            crop: CropOptions {
                used: w.chb_bias_crop.is_active(),
                crop100: w.chb_bias_crop100.is_active(),
                crop75: w.chb_bias_crop75.is_active(),
                crop50: w.chb_bias_crop50.is_active(),
                crop33: w.chb_bias_crop33.is_active(),
                crop25: w.chb_bias_crop25.is_active(),
            },
        }
    }

    fn connect_widgets_events(self: &Rc<Self>) {
        type CollectPatch = fn(&DarksLibraryUI) -> OptionPatch;

        let collect_dp = |ui: &DarksLibraryUI| OptionPatch::DarksLibrary(DarksLibraryOptionPatch {
            defect_pixels: Some(ui.collect_defect_pixels()),
            ..Default::default()
        });
        let collect_dark = |ui: &DarksLibraryUI| OptionPatch::DarksLibrary(DarksLibraryOptionPatch {
            master_darks: Some(ui.collect_master_darks()),
            ..Default::default()
        });
        let collect_bias = |ui: &DarksLibraryUI| OptionPatch::DarksLibrary(DarksLibraryOptionPatch {
            master_biases: Some(ui.collect_master_biases()),
            ..Default::default()
        });

        let connect_checkbtn = |checkbox: &gtk::CheckButton, collect: CollectPatch| {
            checkbox.connect_active_notify(clone!(@weak self as self_ => move |_| {
                self_.excl.exec(|| {
                    let patch = collect(&self_);
                    self_.engine.exec_command(Command::ChangeOptions(patch));
                    self_.show_info();
                    self_.correct_widgets_enable_state();
                });
            }));
        };

        let connect_spinbtn = |spb: &gtk::SpinButton, collect: CollectPatch| {
            spb.connect_value_changed(clone!(@weak self as self_ => move |_| {
                self_.excl.exec(|| {
                    let patch = collect(&self_);
                    self_.engine.exec_command(Command::ChangeOptions(patch));
                    self_.show_info();
                });
            }));
        };

        let connect_radiobtn = |rb: &gtk::RadioButton, collect: CollectPatch| {
            rb.connect_active_notify(clone!(@weak self as self_ => move |rb| {
                if rb.is_active() {
                    self_.excl.exec(|| {
                        let patch = collect(&self_);
                        self_.engine.exec_command(Command::ChangeOptions(patch));
                        self_.show_info();
                        self_.correct_widgets_enable_state();
                    });
                }
            }));
        };

        let connect_entry = |e: &gtk::Entry, collect: CollectPatch| {
            e.connect_text_notify(clone!(@weak self as self_ => move |_| {
                self_.excl.exec(|| {
                    let patch = collect(&self_);
                    self_.engine.exec_command(Command::ChangeOptions(patch));
                    self_.show_info();
                });
            }));
        };

        let def = &self.widgets.dp;
        connect_radiobtn(&def.rbtn_def_frames_cnt, collect_dp);
        connect_radiobtn(&def.rbtn_def_integr_time, collect_dp);
        connect_spinbtn (&def.spb_def_cnt, collect_dp);
        connect_spinbtn (&def.spb_def_integr, collect_dp);
        connect_checkbtn(&def.chb_def_temp, collect_dp);
        connect_spinbtn (&def.spb_def_temp, collect_dp);
        connect_checkbtn(&def.chb_def_exp, collect_dp);
        connect_spinbtn (&def.spb_def_exp, collect_dp);
        connect_checkbtn(&def.chb_def_gain, collect_dp);
        connect_spinbtn (&def.spb_def_gain, collect_dp);
        connect_checkbtn(&def.chb_def_offs, collect_dp);
        connect_spinbtn (&def.spb_def_offs, collect_dp);
        connect_checkbtn(&def.chb_def_bin, collect_dp);
        connect_checkbtn(&def.chb_def_bin1x1, collect_dp);
        connect_checkbtn(&def.chb_def_bin2x2, collect_dp);
        connect_checkbtn(&def.chb_def_bin4x4, collect_dp);
        connect_checkbtn(&def.chb_def_crop, collect_dp);
        connect_checkbtn(&def.chb_def_crop100, collect_dp);
        connect_checkbtn(&def.chb_def_crop75, collect_dp);
        connect_checkbtn(&def.chb_def_crop50, collect_dp);
        connect_checkbtn(&def.chb_def_crop33, collect_dp);
        connect_checkbtn(&def.chb_def_crop25, collect_dp);

        let dark = &self.widgets.darks;
        connect_radiobtn(&dark.rbtn_dark_frames_cnt, collect_dark);
        connect_radiobtn(&dark.rbtn_dark_integr_time, collect_dark);
        connect_spinbtn (&dark.spb_dark_cnt, collect_dark);
        connect_spinbtn (&dark.spb_dark_integr, collect_dark);
        connect_checkbtn(&dark.chb_dark_temp, collect_dark);
        connect_entry   (&dark.e_dark_temp, collect_dark);
        connect_checkbtn(&dark.chb_dark_exp, collect_dark);
        connect_entry   (&dark.e_dark_exp, collect_dark);
        connect_checkbtn(&dark.chb_dark_gain, collect_dark);
        connect_entry   (&dark.e_dark_gain, collect_dark);
        connect_checkbtn(&dark.chb_dark_offset, collect_dark);
        connect_entry   (&dark.e_dark_offset, collect_dark);
        connect_checkbtn(&dark.chb_dark_bin, collect_dark);
        connect_checkbtn(&dark.chb_dark_bin1x1, collect_dark);
        connect_checkbtn(&dark.chb_dark_bin2x2, collect_dark);
        connect_checkbtn(&dark.chb_dark_bin4x4, collect_dark);
        connect_checkbtn(&dark.chb_dark_crop, collect_dark);
        connect_checkbtn(&dark.chb_dark_crop100, collect_dark);
        connect_checkbtn(&dark.chb_dark_crop75, collect_dark);
        connect_checkbtn(&dark.chb_dark_crop50, collect_dark);
        connect_checkbtn(&dark.chb_dark_crop33, collect_dark);
        connect_checkbtn(&dark.chb_dark_crop25, collect_dark);
        connect_checkbtn(&dark.chb_min_count, collect_dark);
        connect_spinbtn (&dark.spb_min_count, collect_dark);

        let bias = &self.widgets.biases;
        connect_checkbtn(&bias.chb_bias_temp, collect_bias);
        connect_checkbtn(&bias.chb_bias_gain, collect_bias);
        connect_checkbtn(&bias.chb_bias_offset, collect_bias);
        connect_checkbtn(&bias.chb_bias_bin, collect_bias);
        connect_checkbtn(&bias.chb_bias_bin1x1, collect_bias);
        connect_checkbtn(&bias.chb_bias_bin2x2, collect_bias);
        connect_checkbtn(&bias.chb_bias_bin4x4, collect_bias);
        connect_checkbtn(&bias.chb_bias_crop, collect_bias);
        connect_checkbtn(&bias.chb_bias_crop100, collect_bias);
        connect_checkbtn(&bias.chb_bias_crop75, collect_bias);
        connect_checkbtn(&bias.chb_bias_crop50, collect_bias);
        connect_checkbtn(&bias.chb_bias_crop33, collect_bias);
        connect_checkbtn(&bias.chb_bias_crop25, collect_bias);

        self.widgets.common.fch_dark_library.connect_file_set(
            clone!(@weak self as self_ => move |fch| {
                let Some(path) = fch.filename() else { return; };
                let patch = OptionPatch::Calibr(CalibrOptionPatch {
                    dark_library_path: Some(path),
                    ..Default::default()
                });
                self_.engine.exec_command(Command::ChangeOptions(patch));
            })
        );

        connect_action(&self.window, self, "open_dark_lib_folder",             Self::handler_action_open_dark_lib_folder);
        connect_action(&self.window, self, "create_defect_pixel_files",        Self::handler_action_create_defect_pixels_files);
        connect_action(&self.window, self, "stop_creating_defect_pixel_files", Self::handler_action_stop_creating_defect_pixels_files);
        connect_action(&self.window, self, "create_dark_files",                Self::handler_action_create_dark_files);
        connect_action(&self.window, self, "stop_dark_files",                  Self::handler_action_stop_dark_files);
        connect_action(&self.window, self, "create_bias_files",                Self::handler_action_create_bias_files);
        connect_action(&self.window, self, "stop_bias_files",                  Self::handler_action_stop_bias_files);
    }

    fn connect_core_events(self: &Rc<Self>) {
        let (sender, receiver) = async_channel::unbounded();
        self.engine.events.connect(move |evt| {
            // The receiver side may already be gone (module dropped on window close),
            // so a failed send is simply dropped. `try_send` (not `send_blocking`):
            // events can be sent from the main thread inside a future poll, where
            // `send_blocking` must not be used; the channel is unbounded
            _ = sender.try_send(evt);
        });
        // Upgrade the weak ref inside the loop body (not via clone!@weak before
        // `async move`): otherwise the strong ref obtained at the first poll would
        // be kept alive across every await and pin this module forever.

        let weak_self = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(event) = receiver.recv().await {
                let Some(self_) = weak_self.upgrade() else { break; };
                self_.process_core_event(event);
            }
        });
    }

    fn correct_widgets_enable_state(&self) {
        let mode_kind = self.engine.modes().active.kind();
        let is_waiting = mode_kind == ModeKind::Waiting;
        let is_live_view = mode_kind == ModeKind::LiveView;
        let saving_defect_pixels =
            mode_kind == ModeKind::DefectPixels ||
            mode_kind == ModeKind::CreatingDefectPixels;
        let saving_master_darks =
            mode_kind == ModeKind::MasterDark ||
            mode_kind == ModeKind::CreatingMasterDarks;
        let saving_master_biases =
            mode_kind == ModeKind::MasterBias ||
            mode_kind == ModeKind::CreatingMasterBiases;

        //self.widgets.common.fch_dark_library.set_sensitive(true);

        let def = &self.widgets.dp;
        let dark = &self.widgets.darks;
        let bias = &self.widgets.biases;

        def.grd_def.set_sensitive(is_waiting || is_live_view);
        def.spb_def_temp.set_sensitive(def.chb_def_temp.is_active());
        def.spb_def_exp.set_sensitive(def.chb_def_exp.is_active());
        def.spb_def_gain.set_sensitive(def.chb_def_gain.is_active());
        def.spb_def_offs.set_sensitive(def.chb_def_offs.is_active());
        def.bx_def_bin.set_sensitive(def.chb_def_bin.is_active());
        def.grd_def_crop.set_sensitive(def.chb_def_crop.is_active());
        def.prb_def.set_sensitive(saving_defect_pixels);
        def.spb_def_cnt.set_sensitive(def.rbtn_def_frames_cnt.is_active());
        def.spb_def_integr.set_sensitive(def.rbtn_def_integr_time.is_active());

        dark.grd_dark.set_sensitive(is_waiting || is_live_view);
        dark.spb_dark_cnt.set_sensitive(dark.rbtn_dark_frames_cnt.is_active());
        dark.spb_dark_integr.set_sensitive(dark.rbtn_dark_integr_time.is_active());
        dark.e_dark_temp.set_sensitive(dark.chb_dark_temp.is_active());
        dark.e_dark_exp.set_sensitive(dark.chb_dark_exp.is_active());
        dark.e_dark_gain.set_sensitive(dark.chb_dark_gain.is_active());
        dark.e_dark_offset.set_sensitive(dark.chb_dark_offset.is_active());
        dark.bx_dark_bin.set_sensitive(dark.chb_dark_bin.is_active());
        dark.grd_dark_crop.set_sensitive(dark.chb_dark_crop.is_active());
        dark.chb_min_count.set_sensitive(dark.rbtn_dark_integr_time.is_active());
        dark.spb_min_count.set_sensitive(dark.chb_min_count.is_active() && dark.rbtn_dark_integr_time.is_active());
        dark.prb_dark.set_sensitive(saving_master_darks);

        bias.grd_bias.set_sensitive(is_waiting || is_live_view);
        bias.e_bias_temp.set_sensitive(bias.chb_bias_temp.is_active());
        bias.e_bias_gain.set_sensitive(bias.chb_bias_gain.is_active());
        bias.e_bias_offset.set_sensitive(bias.chb_bias_offset.is_active());
        bias.bx_bias_bin.set_sensitive(bias.chb_bias_bin.is_active());
        bias.grd_bias_crop.set_sensitive(bias.chb_bias_crop.is_active());
        bias.prb_bias.set_sensitive(saving_master_biases);

        enable_actions(&self.window, &[
            ("create_defect_pixel_files",        is_waiting || is_live_view),
            ("stop_creating_defect_pixel_files", saving_defect_pixels),
            ("create_dark_files",                is_waiting || is_live_view),
            ("stop_dark_files",                  saving_master_darks),
            ("create_bias_files",                is_waiting || is_live_view),
            ("stop_bias_files",                  saving_master_biases),
        ]);
    }

    fn show_info(&self) {
        let options = self.engine.options.read().unwrap();
        self.show_info_impl(&options);
    }

    fn show_info_impl(&self, options: &Options) {
        let snapshot = self.collect_options();
        let Some(camera) = self.engine.cur_devices.camera() else { return; };

        let defect_pixels_program = snapshot.defect_pixels.create_program(&options.cam, &camera);
        if let Ok(defect_pixels_program) = defect_pixels_program {
            self.show_program_info(&defect_pixels_program, &self.widgets.dp.l_def_info);
        };

        let dark_library_program = snapshot.master_darks.create_program(&options.cam, &camera);
        if let Ok(dark_library_program) = dark_library_program {
            self.show_program_info(&dark_library_program,  &self.widgets.darks.l_dark_info);
        }

        let bias_library_program = snapshot.master_biases.create_program(&options.cam, &camera);
        if let Ok(bias_library_program) = bias_library_program {
            self.show_program_info(&bias_library_program, &self.widgets.biases.l_bias_info);
        }
    }

    fn show_program_info(
        &self,
        program: &[MasterFileCreationProgramItem],
        label:   &gtk::Label
    ) {
        let duration: f64 = program.iter()
            .map(|item| item.count as f64 * item.exposure)
            .sum();

        let text = format!(
            "Sessions: {} (~ {})",
            program.len(),
            seconds_to_total_time_str(duration, false)
        );

        label.set_text(&text);
    }

    fn start(&self, mode: DarkLibMode) {
        exec_and_show_error(Some(&self.window), || {
            let camera = self.engine.cur_devices.camera_or_err()?;

            let options = self.engine.options.read().unwrap();
            let snapshot = self.collect_options();

            let program = match mode {
                DarkLibMode::DefectPixels =>
                    snapshot.defect_pixels.create_program(&options.cam, &camera)?,
                DarkLibMode::MasterDark =>
                    snapshot.master_darks.create_program(&options.cam, &camera)?,
                DarkLibMode::MasterBias =>
                    snapshot.master_biases.create_program(&options.cam, &camera)?,
            };

            // `create_program` already clamped (and deduped) the binnings, so
            // warn here, once per start, not in the preview path
            let mut requested = match mode {
                DarkLibMode::DefectPixels => snapshot.defect_pixels.binning.get_binnings(),
                DarkLibMode::MasterDark => snapshot.master_darks.binning.get_binnings(),
                DarkLibMode::MasterBias => snapshot.master_biases.binning.get_binnings(),
            };
            if requested.is_empty() { requested.push(options.cam.frame.binning); }
            let (supported, max_bin) = binning_capabilities(&camera)?;
            for requested_bin in requested {
                log_binning_fallback(requested_bin, requested_bin.effective(supported, max_bin));
            }
            drop(snapshot);
            drop(options);

            self.engine.exec_command(Command::StartMode(ModeStart::CreatingDarkLibrary {
                dark_lib_mode: mode,
                program,
            }));
            Ok(())
        });
    }

    fn process_core_event(&self, event: Event) {
        let show_progress = |prb: &gtk::ProgressBar, cur, total| {
            if total != 0 {
                prb.set_fraction(cur as f64 / total as f64);
                prb.set_text(Some(&format!("{} / {}", cur, total)));
            }
        };

        match event {
            Event::Progress(Some(progress), ModeKind::CreatingDefectPixels) => {
                show_progress(&self.widgets.dp.prb_def, progress.cur, progress.total);
                self.correct_widgets_enable_state();
            }

            Event::Progress(Some(progress), ModeKind::CreatingMasterDarks) => {
                show_progress(&self.widgets.darks.prb_dark, progress.cur, progress.total);
                self.correct_widgets_enable_state();
            }

            Event::Progress(Some(progress), ModeKind::CreatingMasterBiases) => {
                show_progress(&self.widgets.biases.prb_bias, progress.cur, progress.total);
                self.correct_widgets_enable_state();
            }

            Event::ModeChanged => {
                self.correct_widgets_enable_state();
            }

            _ => {},
        }
    }

    fn handler_action_open_dark_lib_folder(&self) {
        exec_and_show_error(Some(&self.window), || {
            let lib_path = {
                let options = self.engine.options.read().unwrap();
                options.calibr.dark_library_path.clone()
            };
            open_folder_in_file_manager(&lib_path, Some(&self.window))
        });
    }

    fn handler_action_create_defect_pixels_files(&self) {
        self.start(DarkLibMode::DefectPixels);
    }

    fn handler_action_stop_creating_defect_pixels_files(&self) {
        self.engine.exec_command(Command::AbortActiveMode);
    }

    fn handler_action_create_dark_files(&self) {
        self.start(DarkLibMode::MasterDark);
    }

    fn handler_action_stop_dark_files(&self) {
        self.engine.exec_command(Command::AbortActiveMode);
    }

    fn handler_action_create_bias_files(&self) {
        self.start(DarkLibMode::MasterBias);
    }

    fn handler_action_stop_bias_files(&self) {
        self.engine.exec_command(Command::AbortActiveMode);
    }
}
