use std::{
    rc::Rc,
    cell::Cell,
    collections::HashMap,
    io::{prelude::*, BufWriter},
    fs::File,
    sync::Arc,
};
use gtk::{prelude::*, gdk, glib, glib::clone};
use itertools::Itertools;
use chrono::prelude::*;
use macros::FromBuilder;
use crate::{
    api::ui_state::{
        DRV_GROUP_AUXILIARY, DRV_GROUP_CCDS, DRV_GROUP_FILTER_WHEELS, DRV_GROUP_FOCUSERS,
        DRV_GROUP_TELESCOPES, DriverGroupState, HardwarePanelState,
    },
    core::{commands::Command, engine::Engine, events::Event}, guiding::{external_guider::ExtGuiderType, phd2}, hal::{DeviceType, HalState, events::HalEvent}, options::*,
};
use ::indi::{self, sexagesimal_to_value, value_to_sexagesimal};
use super::{gtk_utils::*, indi_panel_widget::*, module::*, ui_main::*};

pub fn init_ui(
    window:  &gtk::ApplicationWindow,
    main_ui: &Rc<MainUi>,
    engine:  &Arc<Engine>,
) -> Rc<dyn UiModule> {
    let indi_hal = engine.hal.indi_impl();
    let drivers = indi_hal.drivers();

    if drivers.groups.is_empty() {
        let mut options = engine.options.write().unwrap();
        options.indi.remote = true; // force remote mode if no devices info
    }

    let indi_widget = IndiPanelWidget::new(indi_hal.indi());

    let widgets = Widgets {
        telescope: TelescopeWidgets     ::from_builder_str(include_str!(r"resources/hw_telescope.ui")),
        site:      SiteWidgets          ::from_builder_str(include_str!(r"resources/hw_site.ui")),
        indi_drv:  IndiDrvWidgets       ::from_builder_str(include_str!(r"resources/hw_indi_drivers.ui")),
        indi_ctrl: IndiCtrlWidgets      ::from_builder_str(include_str!(r"resources/hw_indi_ctrl.ui")),
        aa_drv:    AscomAlpacaDrvWidgets::from_builder_str(include_str!(r"resources/hw_ascom_alpaca_conn.ui")),
        ext_soft:  ExtSoftwareWidgets   ::from_builder_str(include_str!(r"resources/hw_ext_soft.ui")),
        conn_stat: ConnStatusWidgets    ::from_builder_str(include_str!(r"resources/hw_conn_stat.ui")),
    };

    widgets.indi_ctrl.bx_devices_ctrl.add(indi_widget.widget());

    let obj = Rc::new(HardwareUi {
        engine:         Arc::clone(engine),
        is_remote:      Cell::new(false),
        in_widget_sync: Cell::new(false),
        main_ui:        Rc::clone(main_ui),
        window:         window.clone(),
        widgets,
        indi_widget,
    });

    obj.init_widgets();
    obj.fill_devices_name();

    obj.connect_widgets_events();
    obj.connect_guider_events();
    obj.correct_widgets_by_cur_state();
    obj.connect_indi_events();

    obj
}

enum HardwareEvent {
    Phd2(phd2::Event),
}

#[derive(FromBuilder)]
struct TelescopeWidgets {
    grd:              gtk::Grid,
    spb_foc_len:      gtk::SpinButton,
    spb_barlow:       gtk::SpinButton,
    spb_guid_foc_len: gtk::SpinButton,
    chb_corr_foc_len: gtk::CheckButton,
}

#[derive(FromBuilder)]
struct SiteWidgets {
    grd:          gtk::Grid,
    e_lat:        gtk::Entry,
    e_long:       gtk::Entry,
    btn_get_site: gtk::Button,
}

#[derive(FromBuilder)]
struct IndiDrvWidgets {
    bx:                   gtk::Box,
    l_mount_drivers:      gtk::Label,
    cb_mount_drivers:     gtk::ComboBox,
    l_camera_drivers:     gtk::Label,
    cb_camera_drivers:    gtk::ComboBox,
    l_guid_cam_drivers:   gtk::Label,
    cb_guid_cam_drivers:  gtk::ComboBox,
    l_focuser_drivers:    gtk::Label,
    cb_focuser_drivers:   gtk::ComboBox,
    l_flt_wheel_drivers:  gtk::Label,
    cb_flt_wheel_drivers: gtk::ComboBox,
    l_aux1_drivers:       gtk::Label,
    cb_aux1_drivers:      gtk::ComboBox,
    l_aux2_drivers:       gtk::Label,
    cb_aux2_drivers:      gtk::ComboBox,
    chb_remote:           gtk::CheckButton,
    e_remote_addr:        gtk::Entry,
    btn_conn_indi:        gtk::Button,
    btn_disconn_indi:     gtk::Button,
}

#[derive(FromBuilder)]
struct IndiCtrlWidgets {
    bx:              gtk::Box,
    se_prop_name:    gtk::SearchEntry,
    bx_devices_ctrl: gtk::Box,
    tv_hw_log:       gtk::TreeView,
}

#[derive(FromBuilder)]
struct AscomAlpacaDrvWidgets {
    bx:     gtk::Box,
    e_addr: gtk::Entry,
}

#[derive(FromBuilder)]
struct ExtSoftwareWidgets {
    bx: gtk::Box,
}

#[derive(FromBuilder)]
struct ConnStatusWidgets {
    grd:      gtk::Grid,
    lbl_indi: gtk::Label,
    lbl_phd2: gtk::Label,
}

struct Widgets {
    telescope: TelescopeWidgets,
    site:      SiteWidgets,
    indi_drv:  IndiDrvWidgets,
    indi_ctrl: IndiCtrlWidgets,
    aa_drv:    AscomAlpacaDrvWidgets,
    ext_soft:  ExtSoftwareWidgets,
    conn_stat: ConnStatusWidgets,
}

struct HardwareUi {
    widgets:      Widgets,
    main_ui:      Rc<MainUi>,
    engine:       Arc<Engine>,
    window:       gtk::ApplicationWindow,
    indi_widget:  IndiPanelWidget,
    is_remote:    Cell<bool>,
    // True while widgets are set programmatically from options (show_options
    // runs under the options read guard: reentrant notify handlers must not
    // take any engine locks there, see show_connection_options)
    in_widget_sync: Cell<bool>,
}

impl Drop for HardwareUi {
    fn drop(&mut self) {
        log::info!("HardwareUi dropped");
    }
}

impl UiModule for HardwareUi {
    fn show_options(&self, options: &Options) {
        self.show_connection_options(options);
        self.show_telescope_options(options);
        self.show_site_options(options);
    }

    fn get_options(&self, options: &mut Options) {
        self.get_conn_options(options);
        self.get_telescope_options(options);
        self.get_site_options(options);
    }

    fn panels(&self) -> Vec<Panel> {
        let aa_drv_panel_flags = if cfg!(windows) {
            PanelFlags::empty()
        } else {
            PanelFlags::INVISIBLE
        };
        vec![
            Panel {
                str_id: "telescope",
                name:   "Telescope".to_string(),
                widget: self.widgets.telescope.grd.clone().upcast(),
                pos:    PanelPosition::Left,
                tab:    TabPage::Hardware,
                flags:  PanelFlags::NO_EXPANDER,
            },
            Panel {
                str_id: "site",
                name:   "Site".to_string(),
                widget: self.widgets.site.grd.clone().upcast(),
                pos:    PanelPosition::Left,
                tab:    TabPage::Hardware,
                flags:  PanelFlags::NO_EXPANDER,
            },
            Panel {
                str_id: "indi",
                name:   "INDI Drivers".to_string(),
                widget: self.widgets.indi_drv.bx.clone().upcast(),
                pos:    PanelPosition::Left,
                tab:    TabPage::Hardware,
                flags:  PanelFlags::EXPANDED,
            },
            Panel {
                str_id: "ascom_alpaca",
                name:   "ASCOM Alpaca".to_string(),
                widget: self.widgets.aa_drv.bx.clone().upcast(),
                pos:    PanelPosition::Left,
                tab:    TabPage::Hardware,
                flags:  aa_drv_panel_flags,
            },
            Panel {
                str_id: "ext_soft",
                name:   "External software".to_string(),
                widget: self.widgets.ext_soft.bx.clone().upcast(),
                pos:    PanelPosition::Left,
                tab:    TabPage::Hardware,
                flags:  PanelFlags::NO_EXPANDER,
            },
            Panel {
                str_id: "conn_status",
                name:   "Connection status".to_string(),
                widget: self.widgets.conn_stat.grd.clone().upcast(),
                pos:    PanelPosition::Left,
                tab:    TabPage::Hardware,
                flags:  PanelFlags::NO_EXPANDER,
            },
            Panel {
                str_id: "indi_ctrl",
                name:   "INDI devices control".to_string(),
                widget: self.widgets.indi_ctrl.bx.clone().upcast(),
                pos:    PanelPosition::Center,
                tab:    TabPage::Hardware,
                flags:  PanelFlags::NO_EXPANDER,
            },
        ]
    }

    fn on_show_options_first_time(&self) {
        self.correct_widgets_by_cur_state();
    }

    fn on_app_closing(&self) {
        if !self.is_remote.get() {
            let indi = self.engine.hal.indi_impl().indi();
            _ = indi.command_enable_all_devices(false, true, Some(2000));
        }

        log::info!("Stop connection to PHD2...");
        _ = self.engine.ext_guider.phd2_conn().stop();
        log::info!("Done!");

        self.engine.ext_guider.phd2_conn().disconnect_all_event_handlers();
    }

    fn on_tab_changed(&self, from: TabPage, to: TabPage) {
        self.indi_widget.set_enabled(to == TabPage::Hardware);
        if from == TabPage::Hardware {
            let mut options = self.engine.options.write().unwrap();
            self.get_telescope_options(&mut options);
            self.get_site_options(&mut options);
        }
    }


    fn on_event(&self, event: &Event) {
        match event {
            // Ignore the event if the option already moved on (a newer user
            // change won); hold the guard across the widget sync (AGENTS.md)
            Event::TelescopeFocalLenChanged(focal_len) => {
                let options = self.engine.options.read().unwrap();
                if f64::abs(options.telescope.focal_len - focal_len) >= 0.1 { return; }
                if f64::abs(self.widgets.telescope.spb_foc_len.value() - focal_len) < 0.1 { return; }
                self.widgets.telescope.spb_foc_len.set_value(*focal_len);
            }
            Event::GuiderFocalLenChanged(focal_len) => {
                let options = self.engine.options.read().unwrap();
                if f64::abs(options.guiding.foc_len - focal_len) >= 0.1 { return; }
                if f64::abs(self.widgets.telescope.spb_guid_foc_len.value() - focal_len) < 0.1 { return; }
                self.widgets.telescope.spb_guid_foc_len.set_value(*focal_len);
            }
            // Panel state derives from options (e.g. indi.remote), so re-apply
            // after any patch applied by the command thread
            Event::NeedRefreshOptionsView => {
                self.correct_widgets_by_cur_state();
            }
            _ => {},
        }
    }

    fn on_hal_event(&self, event: &HalEvent) {
        match event {
            HalEvent::StateChanged(state) => {
                if let HalState::Error(err) = &state {
                    self.add_log_record(&Some(Utc::now()), "", err)
                }
                self.correct_widgets_by_cur_state();
            }
            _ => {}
        }
    }
}

impl HardwareUi {
    fn init_widgets(&self) {
        self.widgets.telescope.spb_foc_len.set_range(10.0, 10_000.0);
        self.widgets.telescope.spb_foc_len.set_digits(0);
        self.widgets.telescope.spb_foc_len.set_increments(1.0, 10.0);

        self.widgets.telescope.spb_barlow.set_range(0.1, 10.0);
        self.widgets.telescope.spb_barlow.set_digits(2);
        self.widgets.telescope.spb_barlow.set_increments(0.01, 0.1);

        self.widgets.telescope.spb_guid_foc_len.set_range(0.0, 1000.0);
        self.widgets.telescope.spb_guid_foc_len.set_digits(0);
        self.widgets.telescope.spb_guid_foc_len.set_increments(1.0, 10.0);
    }

    fn connect_indi_events(self: &Rc<Self>) {
        let (main_thread_sender, main_thread_receiver) = async_channel::unbounded();

        let sender = main_thread_sender.clone();
        self.engine.hal.indi_impl().indi().connect_event_handler(move |event| {
            _ = sender.send_blocking(event);
        });

        // Upgrade the weak ref inside the loop body (not via clone!@weak before
        // `async move`): otherwise the strong ref obtained at the first poll would
        // be kept alive across every await and pin this module forever.

        let weak_self = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(event) = main_thread_receiver.recv().await {
                let Some(self_) = weak_self.upgrade() else { break; };
                self_.process_indi_event(&event);
            }
        });
    }

    fn connect_widgets_events(self: &Rc<Self>) {
        connect_action   (&self.window, self, "help_save_indi",        HardwareUi::handler_action_help_save_indi);
        connect_action   (&self.window, self, "conn_indi",             HardwareUi::handler_action_conn_indi);
        connect_action   (&self.window, self, "disconn_indi",          HardwareUi::handler_action_disconn_indi);
        connect_action   (&self.window, self, "conn_phd2",             HardwareUi::handler_action_conn_phd2);
        connect_action   (&self.window, self, "disconn_phd2",          HardwareUi::handler_action_disconn_phd2);
        connect_action   (&self.window, self, "clear_hw_log",          HardwareUi::handler_action_clear_hw_log);
        connect_action   (&self.window, self, "enable_all_devs",       HardwareUi::handler_action_enable_all_devices);
        connect_action   (&self.window, self, "disable_all_devs",      HardwareUi::handler_action_disable_all_devices);
        connect_action   (&self.window, self, "save_devs_options",     HardwareUi::handler_action_save_devices_options);
        connect_action   (&self.window, self, "load_devs_options",     HardwareUi::handler_action_load_devices_options);
        connect_action_rc(&self.window, self, "get_site_from_devices", HardwareUi::handler_action_get_site_from_devices);
        #[cfg(windows)] {
            connect_action(&self.window, self, "conn_aa",    HardwareUi::handler_action_conn_aa);
            connect_action(&self.window, self, "disconn_aa", HardwareUi::handler_action_disconn_aa);
        }

        self.widgets.indi_drv.chb_remote.connect_active_notify(
            clone!(@weak self as self_ => move |_| {
                // Skip reentrant calls from show_connection_options: they run
                // under the options read guard and would nest a read -> deadlock.
                // The recompute here uses the still-stale options.indi.remote
                // (the patch is applied asynchronously); the final flags arrive
                // via Event::NeedRefreshOptionsView - a brief transient by design
                if self_.in_widget_sync.get() {
                    return;
                }
                self_.correct_widgets_by_cur_state();
            })
        );

        self.widgets.indi_ctrl.se_prop_name.connect_search_changed(
            clone!(@weak self as self_ => move |se| {
                let text_lc = se.text().to_lowercase();
                self_.indi_widget.set_filter_text(&text_lc);
            })
        );

        self.widgets.telescope.spb_foc_len.connect_value_changed(
            clone!(@weak self as self_ => move |sb| {
                let value = sb.value();
                let Ok(options) = self_.engine.options.try_read() else { return; };
                if f64::abs(options.telescope.focal_len - value) < 0.1 { return; }
                drop(options);
                let patch = OptionPatch::Telescope(TelescopeOptionPatch {
                    focal_len: Some(value),
                    ..Default::default()
                });
                self_.engine.exec_command(Command::ChangeOptions(patch));
            })
        );

        self.widgets.telescope.spb_barlow.connect_value_changed(
            clone!(@weak self as self_ => move |sb| {
                let patch = OptionPatch::Telescope(TelescopeOptionPatch {
                    barlow: Some(sb.value()),
                    ..Default::default()
                });
                self_.engine.exec_command(Command::ChangeOptions(patch));
            })
        );

        self.widgets.telescope.spb_guid_foc_len.connect_value_changed(
            clone!(@weak self as self_ => move |sb| {
                let value = sb.value();
                let Ok(options) = self_.engine.options.try_read() else { return; };
                if f64::abs(options.guiding.foc_len - value) < 0.1 { return; }
                drop(options);
                let patch = OptionPatch::Guiding(GuidingOptionPatch {
                    foc_len: Some(value),
                    ..Default::default()
                });
                self_.engine.exec_command(Command::ChangeOptions(patch));
            })
        );

        self.widgets.indi_drv.chb_remote.connect_active_notify(
            clone!(@weak self as self_ => move |chb| {
                let patch = OptionPatch::Indi(IndiOptionPatch {
                    remote: Some(chb.is_active()),
                    ..Default::default()
                });
                self_.engine.exec_command(Command::ChangeOptions(patch));
            })
        );

        self.widgets.indi_drv.e_remote_addr.connect_changed(
            clone!(@weak self as self_ => move |e| {
                let patch = OptionPatch::Indi(IndiOptionPatch {
                    address: Some(e.text().into()),
                    ..Default::default()
                });
                self_.engine.exec_command(Command::ChangeOptions(patch));
            })
        );

        self.widgets.aa_drv.e_addr.connect_changed(
            clone!(@weak self as self_ => move |e| {
                let patch = OptionPatch::AscomAlpaca(AscomAlpacaOptionPatch {
                    address: Some(e.text().into()),
                });
                self_.engine.exec_command(Command::ChangeOptions(patch));
            })
        );

        self.widgets.indi_drv.cb_mount_drivers.connect_active_id_notify(
            clone!(@weak self as self_ => move |cb| {
                let Ok(mut options) = self_.engine.options.try_write() else { return; };
                options.indi.mount = cb.active_id().map(|id| id.to_string());
            })
        );

        self.widgets.indi_drv.cb_camera_drivers.connect_active_id_notify(
            clone!(@weak self as self_ => move |cb| {
                let Ok(mut options) = self_.engine.options.try_write() else { return; };
                options.indi.camera = cb.active_id().map(|id| id.to_string());
            })
        );

        self.widgets.indi_drv.cb_guid_cam_drivers.connect_active_id_notify(
            clone!(@weak self as self_ => move |cb| {
                let Ok(mut options) = self_.engine.options.try_write() else { return; };
                options.indi.guid_cam = cb.active_id().map(|id| id.to_string());
            })
        );

        self.widgets.indi_drv.cb_focuser_drivers.connect_active_id_notify(
            clone!(@weak self as self_ => move |cb| {
                let Ok(mut options) = self_.engine.options.try_write() else { return; };
                options.indi.focuser = cb.active_id().map(|id| id.to_string());
            })
        );

        self.widgets.indi_drv.cb_flt_wheel_drivers.connect_active_id_notify(
            clone!(@weak self as self_ => move |cb| {
                let Ok(mut options) = self_.engine.options.try_write() else { return; };
                options.indi.flt_wheel = cb.active_id().map(|id| id.to_string());
            })
        );

        self.widgets.indi_drv.cb_aux1_drivers.connect_active_id_notify(
            clone!(@weak self as self_ => move |cb| {
                let Ok(mut options) = self_.engine.options.try_write() else { return; };
                options.indi.aux1 = cb.active_id().map(|id| id.to_string());
            })
        );

        self.widgets.indi_drv.cb_aux2_drivers.connect_active_id_notify(
            clone!(@weak self as self_ => move |cb| {
                let Ok(mut options) = self_.engine.options.try_write() else { return; };
                options.indi.aux2 = cb.active_id().map(|id| id.to_string());
            })
        );

        self.widgets.telescope.chb_corr_foc_len.connect_active_notify(
            clone!(@weak self as self_ => move |chb| {
                let patch = OptionPatch::Telescope(TelescopeOptionPatch {
                    from_platesolve: Some(chb.is_active()),
                    ..Default::default()
                });
                self_.engine.exec_command(Command::ChangeOptions(patch));
            })
        );

        self.widgets.site.e_lat.connect_changed(
            clone!(@weak self as self_ => move |e| {
                if let Some(latitude) = sexagesimal_to_value(&e.text()) {
                    let patch = OptionPatch::Site(SiteOptionPatch {
                        latitude: Some(latitude),
                        ..Default::default()
                    });
                    self_.engine.exec_command(Command::ChangeOptions(patch));
                }
            })
        );

        self.widgets.site.e_long.connect_changed(
            clone!(@weak self as self_ => move |e| {
                if let Some(longitude) = sexagesimal_to_value(&e.text()) {
                    let patch = OptionPatch::Site(SiteOptionPatch {
                        longitude: Some(longitude),
                        ..Default::default()
                    });
                    self_.engine.exec_command(Command::ChangeOptions(patch));
                }
            })
        );

        self.window.add_events(gdk::EventMask::KEY_PRESS_MASK);
        self.window.connect_key_press_event(
            clone!(@weak self as self_ => @default-return glib::Propagation::Proceed,
            move |_, event| {
                if self_.main_ui.current_tab_page() == TabPage::Hardware
                && event.state().contains(gdk::ModifierType::CONTROL_MASK)
                && matches!(event.keyval(), gdk::keys::constants::F|gdk::keys::constants::f) {
                        self_.widgets.indi_ctrl.se_prop_name.grab_focus();
                        return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
    }

    fn connect_guider_events(self: &Rc<Self>) {
        let (sender, receiver) = async_channel::unbounded();

        // Connect PHD2 events
        let sender_clone = sender.clone();
        self.engine.ext_guider.phd2_conn().connect_event_handler(move |event| {
            // The receiver side may already be gone (module dropped on window close),
            // so a failed send is simply dropped instead of panicking
            _ = sender_clone.send_blocking(HardwareEvent::Phd2(event));
        });

        // Process incoming events in main thread
        // (weak ref is upgraded per event, see connect_indi_events)

        let weak_self = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(event) = receiver.recv().await {
                let Some(self_) = weak_self.upgrade() else { break; };
                match event {
                    HardwareEvent::Phd2(event) =>
                        self_.process_phd2_event(event),
                };
            }
        });
    }

    fn show_connection_options(&self, options: &Options) {
        // set_active fires active_notify synchronously while this runs under
        // the caller's options read guard: mark it and let the handler skip
        self.in_widget_sync.set(true);
        self.widgets.indi_drv.chb_remote.set_active(options.indi.remote);
        self.in_widget_sync.set(false);

        self.widgets.indi_drv.e_remote_addr.set_text(&options.indi.address);
        self.widgets.aa_drv.e_addr.set_text(&options.ascom_alpaca.address);
    }

    fn show_telescope_options(&self, options: &Options) {
        self.widgets.telescope.spb_foc_len.set_value(options.telescope.focal_len);
        self.widgets.telescope.spb_barlow.set_value(options.telescope.barlow);
        self.widgets.telescope.spb_guid_foc_len.set_value(options.guiding.foc_len);
        self.widgets.telescope.chb_corr_foc_len.set_active(options.telescope.from_platesolve);
    }

    fn show_site_options(&self, options: &Options) {
        self.widgets.site.e_lat.set_text(&value_to_sexagesimal(options.site.latitude, true, 6));
        self.widgets.site.e_long.set_text(&value_to_sexagesimal(options.site.longitude, true, 6));
    }

    fn get_conn_options(&self, options: &mut Options) {
        options.indi.mount           = self.widgets.indi_drv.cb_mount_drivers.active_id().map(|s| s.to_string());
        options.indi.camera          = self.widgets.indi_drv.cb_camera_drivers.active_id().map(|s| s.to_string());
        options.indi.guid_cam        = self.widgets.indi_drv.cb_guid_cam_drivers.active_id().map(|s| s.to_string());
        options.indi.focuser         = self.widgets.indi_drv.cb_focuser_drivers.active_id().map(|s| s.to_string());
        options.indi.flt_wheel       = self.widgets.indi_drv.cb_flt_wheel_drivers.active_id().map(|s| s.to_string());
        options.indi.aux1            = self.widgets.indi_drv.cb_aux1_drivers.active_id().map(|s| s.to_string());
        options.indi.aux2            = self.widgets.indi_drv.cb_aux2_drivers.active_id().map(|s| s.to_string());
        options.indi.remote          = self.widgets.indi_drv.chb_remote.is_active();
        options.indi.address         = self.widgets.indi_drv.e_remote_addr.text().into();
        options.ascom_alpaca.address = self.widgets.aa_drv.e_addr.text().into();
    }

    fn get_telescope_options(&self, options: &mut Options) {
        options.telescope.focal_len       = self.widgets.telescope.spb_foc_len.value();
        options.telescope.barlow          = self.widgets.telescope.spb_barlow.value();
        options.guiding.foc_len           = self.widgets.telescope.spb_guid_foc_len.value();
        options.telescope.from_platesolve = self.widgets.telescope.chb_corr_foc_len.is_active();
    }

    fn get_site_options(&self, options: &mut Options) {
        let lat_string = self.widgets.site.e_lat.text();
        if let Some(latitude) = sexagesimal_to_value(&lat_string) {
            options.site.latitude = latitude;
        }
        let long_str = self.widgets.site.e_long.text();
        if let Some(longitude) = sexagesimal_to_value(&long_str) {
            options.site.longitude = longitude;
        }
    }

    fn process_indi_event(&self, event: &indi::Event) {
        match event {
            indi::Event::ConnectionLost => {
                show_error_message(Some(&self.window), "INDI server", "Lost connection to INDI server ;-(");
            },
            indi::Event::PropChange(event) => {
                match &event.change {
                    indi::PropChange::New {prop_name, elem_name, value, state} => {
                        if log::log_enabled!(log::Level::Debug) {
                            let prop_name_string = format!(
                                "(+) {:20}.{:27}.{:27}",
                                event.device_name,
                                prop_name,
                                elem_name,
                            );
                            log::debug!(
                                "{} = {} ({:?})",
                                prop_name_string,
                                value.to_string_for_logging(),
                                state
                            );
                        }
                    },
                    indi::PropChange::Change{ prop_name, elem_name, value, prev_state, new_state } => {
                        if log::log_enabled!(log::Level::Debug) {
                            let prop_name_string = format!(
                                "(*) {:20}.{:27}.{:27}",
                                event.device_name,
                                prop_name,
                                elem_name,
                            );
                            if prev_state == new_state {
                                log::debug!(
                                    "{} = {}",
                                    prop_name_string,
                                    value.to_string_for_logging()
                                );
                            } else {
                                log::debug!(
                                    "{} = {} ({:?} -> {:?})",
                                    prop_name_string,
                                    value.to_string_for_logging(),
                                    prev_state,
                                    new_state
                                );
                            }
                        }
                    },
                    indi::PropChange::Delete { prop_name } => {
                        log::debug!(
                            "(-) {:20}.{:27}",
                            event.device_name,
                            prop_name
                        );
                    },
                };
            }
            indi::Event::DeviceDelete(event) => {
                log::debug!("(-) {:20}", event.device_name);
            }
            indi::Event::Message(message) => {
                log::debug!("indi: device={}, text={}", message.device_name, message.text);
                self.add_log_record(
                    &message.timestamp,
                    &message.device_name,
                    &message.text
                );
            }
            indi::Event::BlobStart(_) => {
                log::debug!("indi: blob start");
            }
            indi::Event::DeviceConnected(dev) => {
                log::debug!(
                    "indi: device {} {}",
                    dev.device_name,
                    if dev.connected { "connected" } else { "disconnected" }
                );
            }
            _ => {}
        }
    }

    fn process_phd2_event(&self, event: phd2::Event) {
        let status_text = match event {
            phd2::Event::Started|
            phd2::Event::Disconnected =>
                "Connecting...",
            phd2::Event::Connected =>
                "Connected",
            phd2::Event::Stopped =>
                "---",
            _ =>
                return,
        };

        self.widgets.conn_stat.lbl_phd2.set_label(status_text);
    }

    fn correct_widgets_by_cur_state(&self) {
        // Snapshot options and drop the guard before any HAL/ext_guider query
        // (lock order discipline, cf. engine.rs)
        let (remote, dev_names) = {
            let options = self.engine.options.read().unwrap();
            (
                options.indi.remote,
                [
                    options.indi.mount.clone(),
                    options.indi.camera.clone(),
                    options.indi.guid_cam.clone(),
                    options.indi.focuser.clone(),
                    options.indi.flt_wheel.clone(),
                ],
            )
        };
        let state = crate::api::ui_state::hardware_panel_state(&self.engine, remote);
        self.apply_widgets_state(&state);
        self.update_window_title(&state, &dev_names);
    }

    fn apply_widgets_state(&self, state: &HardwarePanelState) {
        enable_actions(&self.window, &[
            ("conn_indi",         state.actions.conn_indi),
            ("disconn_indi",      state.actions.disconn_indi),
            ("conn_phd2",         state.actions.conn_phd2),
            ("disconn_phd2",      state.actions.disconn_phd2),
            ("enable_all_devs",   state.actions.enable_all_devs),
            ("disable_all_devs",  state.actions.disable_all_devs),
            ("save_devs_options", state.actions.save_devs_options),
            ("load_devs_options", state.actions.load_devs_options),
        ]);

        #[cfg(windows)] {
            enable_actions(&self.window, &[
                ("conn_aa",    state.actions.conn_aa),
                ("disconn_aa", state.actions.disconn_aa),
            ]);
        }

        self.widgets.conn_stat.lbl_indi.set_label(&state.indi_conn_status_label);
        self.widgets.indi_drv.btn_conn_indi.set_label(&state.indi.btn_conn_label);
        self.widgets.indi_drv.btn_disconn_indi.set_label(&state.indi.btn_disconn_label);

        self.widgets.indi_drv.chb_remote.set_sensitive(state.indi.chb_remote_sensitive);
        self.widgets.indi_drv.e_remote_addr.set_sensitive(state.indi.e_remote_addr_sensitive);
        self.widgets.indi_drv.l_mount_drivers.set_sensitive(state.indi.l_mount_drivers_sensitive);
        self.widgets.indi_drv.cb_mount_drivers.set_sensitive(state.indi.cb_mount_drivers_sensitive);
        self.widgets.indi_drv.l_camera_drivers.set_sensitive(state.indi.l_camera_drivers_sensitive);
        self.widgets.indi_drv.cb_camera_drivers.set_sensitive(state.indi.cb_camera_drivers_sensitive);
        self.widgets.indi_drv.l_guid_cam_drivers.set_sensitive(state.indi.l_guid_cam_drivers_sensitive);
        self.widgets.indi_drv.cb_guid_cam_drivers.set_sensitive(state.indi.cb_guid_cam_drivers_sensitive);
        self.widgets.indi_drv.l_focuser_drivers.set_sensitive(state.indi.l_focuser_drivers_sensitive);
        self.widgets.indi_drv.cb_focuser_drivers.set_sensitive(state.indi.cb_focuser_drivers_sensitive);
        self.widgets.indi_drv.l_flt_wheel_drivers.set_sensitive(state.indi.l_flt_wheel_drivers_sensitive);
        self.widgets.indi_drv.cb_flt_wheel_drivers.set_sensitive(state.indi.cb_flt_wheel_drivers_sensitive);
        self.widgets.indi_drv.l_aux1_drivers.set_sensitive(state.indi.l_aux1_drivers_sensitive);
        self.widgets.indi_drv.cb_aux1_drivers.set_sensitive(state.indi.cb_aux1_drivers_sensitive);
        self.widgets.indi_drv.l_aux2_drivers.set_sensitive(state.indi.l_aux2_drivers_sensitive);
        self.widgets.indi_drv.cb_aux2_drivers.set_sensitive(state.indi.cb_aux2_drivers_sensitive);
    }

    fn handler_action_conn_indi(&self) {
        self.sync_options_from_widgets();
        exec_and_show_error(Some(&self.window), || {
            let indi_hal = self.engine.hal.indi_impl();
            let options = self.engine.options.read().unwrap();
            indi_hal.connect(
                options.indi.remote,
                &options.indi.address,
                &options.indi.mount,
                &options.indi.camera,
                &options.indi.guid_cam,
                &options.indi.focuser,
                &options.indi.flt_wheel,
                &options.indi.aux1,
                &options.indi.aux2,
            )?;
            self.is_remote.set(options.indi.remote);
            Ok(())
        });
    }

    fn handler_action_disconn_indi(&self) {
        exec_and_show_error(Some(&self.window), || {
            let indi = self.engine.hal.indi_impl().indi();
            if !self.is_remote.get() {
                log::info!("Disabling all INDI devices before disconnect...");
                indi.command_enable_all_devices(false, true, Some(2000))?;
                log::info!("Done");
            }
            log::info!("Disconnecting INDI...");
            indi.disconnect_and_wait()?;
            log::info!("Done");
            Ok(())
        });
    }

    #[cfg(windows)]
    fn handler_action_conn_aa(&self) {
        self.sync_options_from_widgets();
        exec_and_show_error(Some(&self.window), || {
            let aa_hal = self.engine.hal.ascom_alpaca_impl();
            let options = self.engine.options.read().unwrap();
            aa_hal.connect(&options.ascom_alpaca.address)?;
            Ok(())
        });
    }

    #[cfg(windows)]
    fn handler_action_disconn_aa(&self) {
        use crate::hal::HalImpl;
        exec_and_show_error(Some(&self.window), || {
            let aa_hal = self.engine.hal.ascom_alpaca_impl();
            aa_hal.disconnect()?;
            Ok(())
        });
    }

    fn handler_action_conn_phd2(&self) {
        exec_and_show_error(Some(&self.window), || {
            self.sync_options_from_widgets();
            self.engine.ext_guider.create_and_connect(ExtGuiderType::Phd2)?;
            self.correct_widgets_by_cur_state();
            Ok(())
        });
    }

    fn handler_action_disconn_phd2(&self) {
        exec_and_show_error(Some(&self.window), || {
            self.engine.ext_guider.disconnect()?;
            self.correct_widgets_by_cur_state();
            Ok(())
        });
    }

    fn fill_devices_name(&self) {
        fn fill_cb_list(
            cb:     &gtk::ComboBox,
            group:  Option<&DriverGroupState>,
            active: &Option<String>
        ) {
            let Some(group) = group else { return; };
            let model = gtk::TreeStore::new(&[String::static_type(), String::static_type()]);
            let mut manufacturer_nodes = HashMap::<&str, gtk::TreeIter>::new();
            model.insert_with_values(None, None, &[(0, &""), (1, &"--")]);
            let mut active_iter = None;
            for item in &group.items {
                if !manufacturer_nodes.contains_key(item.manufacturer.as_str()) {
                    let iter = model.insert_with_values(None, None, &[
                        (0, &""),
                        (1, &item.manufacturer)
                    ]);
                    manufacturer_nodes.insert(item.manufacturer.as_str(), iter);
                }
                let parent = manufacturer_nodes.get(item.manufacturer.as_str());
                let item_iter = model.insert_with_values(parent, None, &[
                    (0, &item.device),
                    (1, &item.device)
                ]);
                if Some(&item.device) == active.as_ref() {
                    active_iter = Some(item_iter);
                }
            }
            cb.set_model(Some(&model));
            let cell = gtk::CellRendererText::new();
            cb.pack_start(&cell, true);
            cb.add_attribute(&cell, "text", 1);
            cb.set_id_column(0);
            cb.set_entry_text_column(1);
            cb.set_active_iter(active_iter.as_ref());
        }

        // Computed before the options read guard is taken (lock order discipline)
        let driver_groups = crate::api::ui_state::indi_driver_groups(&self.engine);
        let group = |name: &str| driver_groups.iter().find(|g| g.name == name);

        let options = self.engine.options.read().unwrap();
        fill_cb_list(&self.widgets.indi_drv.cb_mount_drivers,     group(DRV_GROUP_TELESCOPES),    &options.indi.mount);
        fill_cb_list(&self.widgets.indi_drv.cb_camera_drivers,    group(DRV_GROUP_CCDS),          &options.indi.camera);
        fill_cb_list(&self.widgets.indi_drv.cb_guid_cam_drivers,  group(DRV_GROUP_CCDS),          &options.indi.guid_cam);
        fill_cb_list(&self.widgets.indi_drv.cb_focuser_drivers,   group(DRV_GROUP_FOCUSERS),      &options.indi.focuser);
        fill_cb_list(&self.widgets.indi_drv.cb_flt_wheel_drivers, group(DRV_GROUP_FILTER_WHEELS), &options.indi.flt_wheel);
        fill_cb_list(&self.widgets.indi_drv.cb_aux1_drivers,      group(DRV_GROUP_AUXILIARY),     &options.indi.aux1);
        fill_cb_list(&self.widgets.indi_drv.cb_aux2_drivers,      group(DRV_GROUP_AUXILIARY),     &options.indi.aux2);
    }

    fn sync_options_from_widgets(&self) {
        let mut options = self.engine.options.write().unwrap();
        self.get_options(&mut options);
    }

    fn add_log_record(
        &self,
        timestamp:   &Option<DateTime<Utc>>,
        device_name: &str,
        text:        &str,
    ) {
        let model = match self.widgets.indi_ctrl.tv_hw_log.model() {
            Some(model) => {
                model.downcast::<gtk::ListStore>().unwrap()
            },
            None => {
                let model = gtk::ListStore::new(&[
                    String::static_type(),
                    String::static_type(),
                    String::static_type(),
                ]);
                let columns = [
                    /* 0 */ "Time",
                    /* 1 */ "Device",
                    /* 2 */ "Text",
                ];
                for (idx, col_name) in columns.into_iter().enumerate() {
                    let cell_text = gtk::CellRendererText::new();
                    let col = gtk::TreeViewColumn::builder()
                        .title(col_name)
                        .resizable(true)
                        .clickable(true)
                        .visible(true)
                        .build();
                    TreeViewColumnExt::pack_start(&col, &cell_text, true);
                    TreeViewColumnExt::add_attribute(&col, &cell_text, "text", idx as i32);
                    self.widgets.indi_ctrl.tv_hw_log.append_column(&col);
                }
                self.widgets.indi_ctrl.tv_hw_log.set_model(Some(&model));
                model
            },
        };
        let models_row_cnt = get_model_row_count(model.upcast_ref());
        let last_is_selected =
            get_list_view_selected_row(&self.widgets.indi_ctrl.tv_hw_log).map(|v| v+1) ==
            Some(models_row_cnt as i32);

        let local_time_str = if let Some(timestamp) = timestamp {
            let local_time: DateTime<Local> = DateTime::from(*timestamp);
            local_time.format("%H:%M:%S").to_string()
        } else {
            String::new()
        };
        let last = model.insert_with_values(
            None, &[
            (0, &local_time_str),
            (1, &device_name),
            (2, &text),
        ]);
        if last_is_selected || models_row_cnt == 0 {
            self.widgets.indi_ctrl.tv_hw_log.selection().select_iter(&last);
            if let [path] = self.widgets.indi_ctrl.tv_hw_log.selection().selected_rows().0.as_slice() {
                self.widgets.indi_ctrl.tv_hw_log.set_cursor(
                    path,
                    Option::<&gtk::TreeViewColumn>::None,
                    false
                );
            }
        }
    }

    fn handler_action_clear_hw_log(&self) {
        let Some(model) = self.widgets.indi_ctrl.tv_hw_log.model() else { return; };
        let model = model.downcast::<gtk::ListStore>().unwrap();
        model.clear();
    }

    fn handler_action_help_save_indi(&self) {
        let ff = gtk::FileFilter::new();
            ff.set_name(Some("Text files"));
            ff.add_pattern("*.txt");
        let fc = gtk::FileChooserDialog::builder()
            .action(gtk::FileChooserAction::Save)
            .title("Enter file name to save properties")
            .filter(&ff)
            .modal(true)
            .transient_for(&self.window)
            .build();
        add_ok_and_cancel_buttons(
            fc.upcast_ref::<gtk::Dialog>(),
            "_Cancel", gtk::ResponseType::Cancel,
            "_Save",   gtk::ResponseType::Accept
        );
        let resp = fc.run();
        fc.close();
        if resp == gtk::ResponseType::Accept {
            exec_and_show_error(Some(&self.window), || {
                let indi = self.engine.hal.indi_impl().indi();
                let (_, all_props) = indi.get_properties_list(None);
                let file_name = fc.file().expect("File name").path().unwrap().with_extension("txt");
                let mut file = BufWriter::new(File::create(file_name)?);
                for prop in all_props {
                    for elem in prop.elements {
                        write!(
                            &mut file, "{:20}.{:27}.{:27} = ",
                            prop.device, prop.name, elem.name,
                        )?;
                        if let indi::PropValue::Blob(blob) = elem.value {
                            writeln!(&mut file, "[BLOB len={}]", blob.data.len())?;
                        } else {
                            writeln!(&mut file, "{:?}", elem.value)?;
                        }
                    }
                }
                Ok(())
            });
        }
    }

    fn update_window_title(&self, state: &HardwarePanelState, dev_names: &[Option<String>; 5]) {
        #[cfg(windows)]
        let aa_active = !state.aa_state.is_inactive();
        #[cfg(not(windows))]
        let aa_active = false;

        if !state.indi_state.is_inactive() {
            let dev_list = [
                ("mnt",     &dev_names[0]),
                ("cam.",    &dev_names[1]),
                ("guid.",   &dev_names[2]),
                ("focus.",  &dev_names[3]),
                ("f.wheel", &dev_names[4]),
            ].iter()
                .filter_map(|(str, v)| v.as_deref().map(|v| (str, v))) // skip None at v
                .filter(|(_, v)| !v.is_empty()) // skip empty driver name
                .map(|(str, v)| format!("{}: {}", str, v))
                .join(", ");

            self.main_ui.set_dev_list_and_conn_status(
                dev_list,
                state.indi_state.status_label(true)
            );
        } else if aa_active {
            #[cfg(windows)]
            let aa_status = state.aa_state.status_label(true);
            #[cfg(not(windows))]
            let aa_status = String::new();
            self.main_ui.set_dev_list_and_conn_status(
                "ASCOM Alpaca".to_string(),
                aa_status
            );
        } else {
            self.main_ui.set_dev_list_and_conn_status(
                String::new(),
                "Disconnected".to_string()
            );
        }
    }

    fn handler_action_enable_all_devices(&self) {
        self.set_switch_property_for_all_device("CONNECTION", "CONNECT");
    }

    fn handler_action_disable_all_devices(&self) {
        self.set_switch_property_for_all_device("CONNECTION", "DISCONNECT");
    }

    fn handler_action_save_devices_options(&self) {
        self.set_switch_property_for_all_device("CONFIG_PROCESS", "CONFIG_SAVE");
    }

    fn handler_action_load_devices_options(&self) {
        self.set_switch_property_for_all_device("CONFIG_PROCESS", "CONFIG_LOAD");
    }

    fn set_switch_property_for_all_device(&self, prop_name: &str, elem_name: &str) {
        exec_and_show_error(Some(&self.window), || {
            let indi = self.engine.hal.indi_impl().indi();
            let devices = indi.get_devices_list();
            for device in devices {
                indi.command_set_switch_property(
                    &device.name,
                    prop_name,
                    &[(elem_name, true)]
                )?;
            }
            Ok(())
        });
    }

    fn handler_action_get_site_from_devices(self: &Rc<Self>) {
        exec_and_show_error(Some(&self.window), || {
            let devices = self.engine.hal.devices(DeviceType::TELESCOPE)?;

            let result: Vec<_> = devices
                .iter()
                .filter_map(|dev| {
                    let telescope = self.engine.hal.telescope(&dev.id).ok()?;
                    let site = telescope.site().ok()?;
                    Some((telescope, site))
                })
                .filter(|(_, site)| site.latitude != 0.0 && site.longitude != 0.0)
                .collect();

            if result.is_empty() {
                eyre::bail!("No geographic data found in connected devices!");
            }

            if result.len() == 1 {
                let (_, first_site) = &result[0];
                self.widgets.site.e_lat.set_text(&indi::value_to_sexagesimal(first_site.latitude, true, 6));
                self.widgets.site.e_long.set_text(&indi::value_to_sexagesimal(first_site.longitude, true, 6));
            } else {
                let menu = gtk::Menu::new();
                for (telescope, site) in result {
                    let mi_text = format!(
                        "{} {} ({})",
                        indi::value_to_sexagesimal(site.latitude, true, 6),
                        indi::value_to_sexagesimal(site.longitude, true, 6),
                        telescope.name()
                    );
                    let menu_item = gtk::MenuItem::builder().label(mi_text).build();
                    menu.append(&menu_item);
                    menu_item.connect_activate(
                        clone!(@weak self as self_ => move |_| {
                            self_.widgets.site.e_lat.set_text(&indi::value_to_sexagesimal(site.latitude, true, 6));
                            self_.widgets.site.e_long.set_text(&indi::value_to_sexagesimal(site.longitude, true, 6));
                        })
                    );
                }
                menu.set_attach_widget(Some(&self.widgets.site.btn_get_site));
                menu.show_all();
                menu.popup_easy(gtk::gdk::ffi::GDK_BUTTON_SECONDARY as u32, 0);
            }
            Ok(())
        });
    }
}
