// Widget for controlling properties of INDI devices

use std::{collections::HashMap, sync::Arc, time::Duration, cell::RefCell, rc::Rc};
use gtk::{prelude::*, glib, glib::clone};
use itertools::{Itertools, izip};
use ::indi;

pub struct IndiPanelWidget {
    indi:      Arc<indi::Connection>,
    indi_conn: indi::EventHandlerId,
    data:      Rc<RefCell<UiIndiGuiData>>,
    layout:    gtk::Box,
    stack:     gtk::Stack,
}

impl Drop for IndiPanelWidget {
    fn drop(&mut self) {
        self.indi.disconnect_event_handler(self.indi_conn);
        log::info!("IndiPanelWidget dropped");
    }
}

impl IndiPanelWidget {
    const CSS: &'static [u8] = b"
        .indi_on_btn {
            text-decoration: underline;
            font-weight: bold;
            background: rgba(0, 180, 255, .3);
        }
        ";

    pub fn new(indi: &Arc<indi::Connection>) -> Self {
        let css_provider = gtk::CssProvider::new();
        css_provider.load_from_data(Self::CSS).unwrap();
        gtk::StyleContext::add_provider_for_screen(
            &gtk::gdk::Screen::default().expect("Could not connect to a display."),
            &css_provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );

        let (sender, receiver) = async_channel::unbounded();

        let indi_conn = indi.connect_event_handler(move |evt| {
            _ = sender.send_blocking(evt);
        });

        let stack = gtk::Stack::builder()
            .visible(true)
            .expand(true)
            .build();

        let stack_sidebar = gtk::StackSidebar::builder()
            .visible(true)
            .stack(&stack)
            .build();

        let layout = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .visible(true)
            .spacing(5)
            .build();

        layout.add(&stack_sidebar);
        layout.add(&stack);

        let data = Rc::new(RefCell::new(UiIndiGuiData {
            enabled:        true,
            devices:        Vec::new(),
            prop_changed:   true,
            list_changed:   true,
            last_change_id: 0,
            filter_text_lc: String::new(),
        }));

        // Upgrade the weak ref inside the loop body (not via clone!@weak before
        // `async move`): otherwise the strong ref obtained at the first poll would
        // be kept alive across every await and pin `data` forever.

        let weak_data = Rc::downgrade(&data);
        glib::spawn_future_local(async move {
            while let Ok(event) = receiver.recv().await {
                let Some(data) = weak_data.upgrade() else { break; };
                let mut data = data.borrow_mut();
                match event {
                    indi::Event::ConnChange(_) |
                    indi::Event::DeviceDelete(_) =>
                        data.list_changed = true,
                    indi::Event::PropChange(pch) =>
                        match pch.change {
                            indi::PropChange::New{..} |
                            indi::PropChange::Delete{..} =>
                                data.list_changed = true,
                            indi::PropChange::Change{..} =>
                                data.prop_changed = true,
                        },
                    _ =>
                        {},
                };
            }
        });

        let stack_for_handler = stack.clone();
        glib::timeout_add_local(
            Duration::from_millis(200),
            clone!(@weak data, @weak indi => @default-return glib::ControlFlow::Break,
            move || {
                let mut data = data.borrow_mut();
                if data.enabled && (data.prop_changed || data.list_changed) {
                    let list_changed = data.list_changed;
                    data.prop_changed = false;
                    data.list_changed = false;
                    Self::show_all_props(&indi, &stack_for_handler, &mut data, list_changed);
                }
                glib::ControlFlow::Continue
            })
        );

        Self {
            data, indi_conn,
            indi: Arc::clone(indi),
            layout,
            stack,
        }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.layout.upcast_ref()
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut data = self.data.borrow_mut();
        data.enabled = enabled;
        if enabled {
            let list_changed = data.list_changed;
            data.list_changed = false;
            data.prop_changed = false;
            Self::show_all_props(&self.indi, &self.stack, &mut data, list_changed);
        }
    }

    pub fn set_filter_text(&self, text: &str) {
        let mut data = self.data.borrow_mut();
        if data.filter_text_lc == text { return; }
        data.filter_text_lc = text.to_string();
        drop(data);
        self.update_props_visibility();
    }

    fn update_props_visibility(&self) {
        let data = self.data.borrow();
        for device in &data.devices {
            for group in &device.groups {
                let mut group_visible = false;
                for prop in &group.props {
                    let visible = prop.test_filter(&data.filter_text_lc);
                    prop.set_visible(visible);
                    group_visible |= visible;
                }
                group.scrollwin.set_visible(group_visible);
            }
        }
    }

    /// Refreshes the device list and the property widgets.
    /// When `update_list` is set, `data.devices` and the `stack` child order are
    /// synced to the model order produced by `cmp_devices`.
    /// The opened page is kept if that device still exists.
    fn show_all_props(
        indi:        &Arc<indi::Connection>,
        stack:       &gtk::Stack,
        data:        &mut UiIndiGuiData,
        update_list: bool
    ) {
        let (mut indi_devices, indi_props) = indi.get_properties_list(
            if update_list { None } else { Some(data.last_change_id) }
        );

        if update_list {
            let get_device_sort_prio = |interface: indi::DriverInterface| -> usize {
                let interfaces = [
                    indi::DriverInterface::CCD,
                    indi::DriverInterface::GUIDER,
                    indi::DriverInterface::TELESCOPE,
                    indi::DriverInterface::FOCUSER,
                    indi::DriverInterface::FILTER,
                    indi::DriverInterface::ROTATOR
                ];
                for (index, flag) in interfaces.iter().enumerate() {
                    if interface.contains(*flag) {
                        return index;
                    }
                }
                100
            };

            // Sort key: interface prio, then CCD sensor size (biggest first), then
            // name. The name tiebreaker makes the order total (so the model and UI
            // sorts always agree) and keeps the sidebar stable across reconnects.
            let get_device_sort_key = |name: &str, interface: indi::DriverInterface| -> (usize, f64) {
                let prio = get_device_sort_prio(interface);
                if !interface.contains(indi::DriverInterface::CCD) {
                    return (prio, 0.0);
                }
                let (psx, psy) = indi.camera_get_pixel_size_um(name, indi::CamCcd::Main).unwrap_or_default();
                let (fsx, fsy) = indi.camera_get_max_frame_size(name, indi::CamCcd::Main).unwrap_or_default();
                (prio, f64::max(psx * fsx as f64, psy * fsy as f64))
            };

            let unknown_key = (get_device_sort_prio(indi::DriverInterface::empty()), 0.0);

            let sort_keys: HashMap<String, (usize, f64)> = indi_devices.iter()
                .map(|d| (d.name.to_string(), get_device_sort_key(&d.name, d.interface)))
                .collect();

            let cmp_devices = |name1: &str, name2: &str| -> std::cmp::Ordering {
                // A name is always known after `retain`; `unknown_key` is only a safe fallback
                let key1 = sort_keys.get(name1).copied().unwrap_or(unknown_key);
                let key2 = sort_keys.get(name2).copied().unwrap_or(unknown_key);
                let ord = usize::cmp(&key1.0, &key2.0);
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
                let ord = f64::total_cmp(&key2.1, &key1.1); // biggest sensor first
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
                str::cmp(name1, name2)
            };

            indi_devices.sort_by(|d1, d2| cmp_devices(&d1.name, &d2.name));

            let mut devices_list_changed = false;

            if indi_devices.len() != data.devices.len() {
                devices_list_changed = true;
            } else {
                // Device order changed? Both lists are sorted with the same total
                // comparator, so a positional name compare is enough
                for (indi_device, ui_device) in izip!(&indi_devices, &data.devices) {
                    if *indi_device.name != ui_device.name {
                        devices_list_changed = true;
                    }
                }
            }

            // Add new devices
            let devices_count_before_add = data.devices.len();
            for indi_device in &indi_devices {
                if !data.devices.iter().any(|d| d.name == *indi_device.name) {
                    let vert_box = gtk::Box::builder()
                        .orientation(gtk::Orientation::Vertical)
                        .visible(true)
                        .expand(true)
                        .spacing(10)
                        .build();
                    let caption_label = gtk::Label::builder()
                        .visible(true)
                        .use_markup(true)
                        .halign(gtk::Align::Start)
                        .label(format!("<span size=\"large\">    <b>{}</b> control panel</span>", *indi_device.name))
                        .build();
                    let notebook = gtk::Notebook::builder()
                        .visible(true)
                        .tab_pos(gtk::PositionType::Left)
                        .vexpand_set(true)
                        .vexpand(true)
                        .build();
                    vert_box.add(&caption_label);
                    vert_box.add(&notebook);
                    data.devices.push(UiIndiDevice {
                        name:      indi_device.name.to_string(),
                        groups:    Vec::new(),
                        layout:    vert_box,
                        notebook,
                    });
                }
            }
            devices_list_changed |= devices_count_before_add != data.devices.len();

            // remove devices
            let devices_count_before_remove = data.devices.len();
            data.devices.retain(|existing|
                indi_devices.iter().any(|d|
                    *d.name == existing.name
                )
            );
            devices_list_changed |= devices_count_before_remove != data.devices.len();

            if devices_list_changed {
                // GtkStack falls back to the first child once the visible one is removed
                let visible_name = stack.visible_child_name().map(|n| n.to_string());

                data.devices.sort_by(|d1, d2| cmp_devices(&d1.name, &d2.name));
                let children = stack.children();
                for child in children {
                    stack.remove(&child);
                }
                for device in &data.devices {
                    stack.add_titled(&device.layout, &device.name, &device.name);
                }

                // No restore if the opened device disappeared: the first page is fine then
                if let Some(name) = visible_name.filter(|n| data.devices.iter().any(|d| &d.name == n)) {
                    stack.set_visible_child_name(&name);
                }
            }
        }

        // build device UI
        for ui_device in &mut data.devices {
            Self::show_device_props(indi, ui_device, &indi_props, update_list);
        }

        let max_change_id = indi_props
            .iter()
            .map(|p| p.change_id)
            .max();
        if let Some(max_change_id) = max_change_id {
            data.last_change_id = max_change_id;
        }
    }

    fn show_device_props(
        indi:        &Arc<indi::Connection>,
        ui_device:   &mut UiIndiDevice,
        indi_props:  &[indi::Property],
        update_list: bool
    ) {
        let empty_group = Arc::new(String::new());
        let indi_groups: Vec<_> = indi_props.iter()
            .filter(|p| *p.device == ui_device.name)
            .map(|p| p.group.as_deref().unwrap_or(&empty_group))
            .unique()
            .collect();

        if update_list {
            // add property groups into notebook
            for indi_group in indi_groups.iter().copied() {
                if !ui_device.groups.iter().any(|g| g.name == *indi_group) {
                    let tab_label = gtk::Label::builder().label(indi_group).build();
                    let scrollwin = gtk::ScrolledWindow::builder()
                        .visible(true)
                        .overlay_scrolling(false)
                        .build();
                    let grid = gtk::Grid::builder()
                        .expand(false)
                        .visible(true)
                        .column_spacing(5)
                        .row_spacing(8)
                        .margin(8)
                        .build();
                    scrollwin.add(&grid);

                    let insert_pos = Self::get_group_insert_index(indi_group, ui_device);
                    ui_device.notebook.insert_page(&scrollwin, Some(&tab_label), Some(insert_pos));
                    let new_ui_props_group = UiIndiPropsGroup {
                        name: indi_group.to_string(),
                        props: Vec::new(),
                        grid,
                        scrollwin,
                        next_row: 0,
                    };
                    ui_device.groups.insert(insert_pos as _, new_ui_props_group);
                }
            }

            // remove property groups from notebook
            for ui_group in &ui_device.groups {
                if !indi_groups.iter().any(|g| **g == ui_group.name) {
                    let Some(page_num) = ui_device.notebook.page_num(&ui_group.scrollwin) else {
                        continue;
                    };
                    ui_device.notebook.remove_page(Some(page_num));
                }
            }
            ui_device.groups.retain(|existing|
                indi_groups.iter().any(|g|
                    **g == existing.name
                )
            );
        }

        // Build device property groups UI
        for indi_group in indi_groups {
            let Some(ui_group) = ui_device.groups.iter_mut().find(|g| g.name == *indi_group) else {
                continue;
            };
            Self::show_device_prop_group(indi, &ui_device.name, ui_group, indi_props, update_list);
        }
    }

    fn get_group_insert_index(name: &str, ui_device: &UiIndiDevice) -> u32 {
        if name == "Main Control" {
            return 0;
        }

        let lower_list = [
            "Connection",
            "Simulation",
            "Simulator Settings",
            "Simulator Config",
            "General Info",
        ];

        let first_in_lower_list_pos = ui_device.groups
            .iter()
            .position(|v| lower_list.contains(&v.name.as_str()));

        if let Some(first_in_lower_list_pos) = first_in_lower_list_pos {
            return first_in_lower_list_pos as _;
        }

        ui_device.groups.len() as _
    }

    fn show_device_prop_group(
        indi:        &Arc<indi::Connection>,
        device_name: &str,
        ui_group:    &mut UiIndiPropsGroup,
        indi_props:  &[indi::Property],
        update_list: bool
    ) {
        let empty_group = String::new();
        let indi_group_props: Vec<_> = indi_props.iter()
            .filter(|p|
                *p.device == device_name &&
                p.group.as_deref().unwrap_or(&empty_group) == &ui_group.name
            )
            .collect();

        if update_list {
            // new props
            for &indi_prop in &indi_group_props {
                if !ui_group.props.iter().any(|p| p.name == *indi_prop.name) {
                    let mut widgets = Vec::<gtk::Widget>::new();
                    let caption = indi_prop.label.as_deref().unwrap_or(&indi_prop.name);
                    let prop_label = gtk::Label::builder()
                        .use_markup(true)
                        .label(format!("<b>{}</b>", caption))
                        .visible(true)
                        .halign(gtk::Align::End)
                        .tooltip_text(&*indi_prop.name)
                        .build();
                    ui_group.grid.attach(&prop_label, 0, ui_group.next_row, 1, 1);
                    widgets.push(prop_label.into());
                    let prop_ui_elements = Self::create_property_ui(
                        indi,
                        indi_prop,
                        &ui_group.grid,
                        &mut widgets,
                        &mut ui_group.next_row,
                    );
                    let separator = gtk::Separator::builder()
                        .visible(true)
                        .orientation(gtk::Orientation::Horizontal)
                        .build();
                    ui_group.grid.attach(&separator, 0, ui_group.next_row, 6, 1);
                    widgets.push(separator.into());
                    ui_group.props.push(UiIndiProp {
                        name:      indi_prop.name.to_string(),
                        label_lc:  caption.to_lowercase(),
                        elements:  prop_ui_elements,
                        widgets,
                        sep_row:   ui_group.next_row,
                        change_id: 0,
                    });
                    ui_group.next_row += 1;
                }
            }

            // deleted props
            let mut grid_rows_to_delete = Vec::new();
            for ui_prop in &ui_group.props {
                if !indi_group_props.iter().any(|p| *p.name == ui_prop.name) {
                    grid_rows_to_delete.push(ui_prop.sep_row);
                    for ui_elem in &ui_prop.elements {
                        grid_rows_to_delete.push(ui_elem.row);
                    }
                }
            }
            if !grid_rows_to_delete.is_empty() {
                let unique_rows = grid_rows_to_delete
                    .into_iter()
                    .sorted_by_key(|&v| -v)
                    .unique();
                for row in unique_rows {
                    for ui_prop in &mut ui_group.props {
                        if ui_prop.sep_row > row { ui_prop.sep_row -= 1; }
                        for ui_elem in &mut ui_prop.elements {
                            if ui_elem.row > row { ui_elem.row -= 1; }
                        }
                    }
                    ui_group.grid.remove_row(row);
                }
            }
            ui_group.props.retain(|existing|
                indi_group_props.iter().any(|p|
                    *p.name == existing.name
                )
            );
        }

        // Update property values
        for indi_prop in indi_group_props {
            let Some(ui_prop) = ui_group.props.iter_mut().find(|p| p.name == *indi_prop.name) else {
                continue;
            };
            if indi_prop.change_id != ui_prop.change_id {
                ui_prop.change_id = indi_prop.change_id;
                Self::show_property_values(ui_prop, indi_prop);
            }
        }
    }

    fn create_property_ui(
        indi:      &Arc<indi::Connection>,
        prop:      &indi::Property,
        grid:      &gtk::Grid,
        widgets:   &mut Vec<gtk::Widget>,
        next_row:  &mut i32,
    ) -> Vec<UiIndiPropElem> {
        match &prop.type_ {
            indi::PropType::Text =>
                Self::create_text_property_ui(
                    indi,
                    prop,
                    widgets,
                    grid,
                    next_row
                ),
            indi::PropType::Num =>
                Self::create_num_property_ui(
                    indi,
                    prop,
                    widgets,
                    grid,
                    next_row
                ),
            indi::PropType::Switch(rule) =>
                Self::create_switch_property_ui(
                    indi,
                    prop,
                    rule,
                    widgets,
                    grid,
                    next_row
                ),
            indi::PropType::Blob =>
                Self::create_blob_property_ui(
                    indi,
                    prop,
                    widgets,
                    grid,
                    next_row
                ),
            indi::PropType::Light =>
                Self::create_light_property_ui(
                    indi,
                    prop,
                    widgets,
                    grid,
                    next_row
                ),
        }
    }

    fn create_text_property_ui(
        indi:     &Arc<indi::Connection>,
        property: &indi::Property,
        widgets:  &mut Vec<gtk::Widget>,
        grid:     &gtk::Grid,
        next_row: &mut i32,
    ) -> Vec<UiIndiPropElem> {
        let mut result = Vec::new();
        let start_row = *next_row;
        let mut btn_click_data = Vec::new();
        for elem in &property.elements {
            let label_text = elem.label.as_deref().unwrap_or(&elem.name);
            let elem_label = gtk::Label::builder()
                .label(label_text)
                .visible(true)
                .halign(gtk::Align::End)
                .tooltip_text(format!("{}.{}", *property.name, elem.name))
                .build();
            grid.attach(&elem_label, 1, *next_row, 1, 1);
            widgets.push(elem_label.into());

            let ro = property.permission == indi::PropPermission::RO;
            let entry = gtk::Entry::builder()
                .editable(!ro)
                .visible(true)
                .can_focus(!ro)
                .build();
            grid.attach(&entry, 2, *next_row, 2, 1);
            btn_click_data.push((
                elem.name.clone(),
                entry.clone(),
            ));

            let data = UiIndiPropElemData::Text(UiIndiPropTextElem {
                entry: entry.clone(),
            });
            widgets.push(entry.into());
            result.push(UiIndiPropElem{
                data,
                name: Arc::clone(&elem.name),
                label_lc: label_text.to_lowercase(),
                row: *next_row,
            });
            *next_row += 1;
        }
        if property.permission != indi::PropPermission::RO {
            let set_button = gtk::Button::builder()
                .visible(true)
                .label("Set")
                .build();
            grid.attach(&set_button, 4, start_row, 1, property.elements.len() as i32);

            let indi = Arc::clone(indi);
            let device_string = property.device.to_string();
            let prop_name_string = property.name.to_string();
            set_button.connect_clicked(move |_| {
                let elements_tmp: Vec<_> = btn_click_data
                    .iter()
                    .map(|(name, entry)| (name.as_str(), entry.text().to_string()))
                    .collect();
                let elements: Vec<_> = elements_tmp
                    .iter()
                    .map(|(elem, value)| (*elem, value.as_str()))
                    .collect();
                _ = indi.command_set_text_property(
                    &device_string,
                    &prop_name_string,
                    &elements
                );
            });
            widgets.push(set_button.into());
        }
        result
    }

    fn create_num_property_ui(
        indi:     &Arc<indi::Connection>,
        property: &indi::Property,
        widgets:  &mut Vec<gtk::Widget>,
        grid:     &gtk::Grid,
        next_row: &mut i32,
    ) -> Vec<UiIndiPropElem> {
        let mut result = Vec::new();
        let start_row = *next_row;
        let mut btn_click_data = Vec::new();
        for elem in &property.elements {
            let indi::PropValue::Num(indi::NumPropValue {
                value,
                min,
                max,
                format,
                ..
            }) = &elem.value else {
                continue;
            };
            let label_text = elem.label.as_deref().unwrap_or(&elem.name);
            let elem_label = gtk::Label::builder()
                .label(label_text)
                .visible(true)
                .halign(gtk::Align::End)
                .tooltip_text(format!("{}.{}", *property.name, *elem.name))
                .build();
            grid.attach(&elem_label, 1, *next_row, 1, 1);
            widgets.push(elem_label.into());
            let cur_value = if property.permission != indi::PropPermission::WO {
                let entry = gtk::Entry::builder()
                    .editable(false)
                    .can_focus(false)
                    .visible(true)
                    .width_chars(16)
                    .build();
                grid.attach(&entry, 2, *next_row, 1, 1);
                widgets.push(entry.clone().into());
                Some(entry)
            } else {
                None
            };
            let spin = if property.permission != indi::PropPermission::RO {
                let spin = gtk::SpinButton::builder()
                    .visible(true)
                    .build();
                spin.set_range(*min, *max);
                spin.set_value(*value);
                spin.set_width_chars(10);
                let num_format = indi::NumFormat::new_from_indi_format(format);
                match num_format {
                    indi::NumFormat::Float { prec, .. } => {
                        spin.set_numeric(true);
                        spin.set_digits(prec as _);
                        spin.set_increments(1.0, 10.0);
                    },
                    indi::NumFormat::Sexagesimal { frac, .. } => {
                        spin.set_numeric(false);
                        match frac {
                            3|5 => spin.set_increments(1.0/60.0, 1.0),
                            _   => spin.set_increments(1.0/3600.0, 1.0/60.0),
                        };
                        spin.connect_input(move |spin| {
                            let text = spin.text();
                            let result = indi::sexagesimal_to_value(&text).ok_or(());
                            Some(result)
                        });
                        let num_format = num_format.clone();
                        spin.connect_output(move |spin| {
                            let value = spin.adjustment().value();
                            let text = num_format.value_to_string(value);
                            spin.set_text(&text);
                            glib::Propagation::Stop
                        });
                    },
                    _ => {
                        spin.set_numeric(true);
                        spin.set_digits(2);
                        spin.set_increments(1.0, 10.0);
                    },
                }
                grid.attach(&spin, 3, *next_row, 1, 1);
                btn_click_data.push((
                    elem.name.clone(),
                    spin.clone(),
                ));
                widgets.push(spin.clone().into());
                Some(spin)
            } else {
                None
            };
            let data = UiIndiPropElemData::Num(UiIndiPropNumElem {
                cur_value,
                spin,
            });
            result.push(UiIndiPropElem{
                name: elem.name.clone(),
                label_lc: label_text.to_lowercase(),
                data,
                row: *next_row,
            });
            *next_row += 1;
        }
        if property.permission != indi::PropPermission::RO {
            let set_button = gtk::Button::builder()
                .visible(true)
                .label("Set")
                .build();
            grid.attach(&set_button, 4, start_row, 1, property.elements.len() as i32);
            let indi = Arc::clone(indi);
            let device_string = property.device.to_string();
            let prop_name_string = property.name.to_string();
            set_button.connect_clicked(move |_| {
                let elements: Vec<_> = btn_click_data
                    .iter()
                    .map(|(name, spin)| (name.as_str(), spin.value()))
                    .collect();
                _ = indi.command_set_num_property(
                    &device_string,
                    &prop_name_string,
                    &elements
                );
            });
            widgets.push(set_button.into());
        }
        result
    }

    fn create_switch_property_ui(
        indi:     &Arc<indi::Connection>,
        property: &indi::Property,
        rule:     &indi::SwitchRule,
        widgets:  &mut Vec<gtk::Widget>,
        grid:     &gtk::Grid,
        next_row: &mut i32,
    ) -> Vec<UiIndiPropElem> {
        let mut result = Vec::new();
        // Box for few elems (tight row, no wrap); FlowBox for many (wraps when narrow)
        let bx: gtk::Container =
            if property.elements.len() <= 4 {
                gtk::Box::builder()
                    .visible(true)
                    .orientation(gtk::Orientation::Horizontal)
                    .spacing(5)
                    .build()
                    .upcast()
            } else {
                gtk::FlowBox::builder()
                    .visible(true)
                    .column_spacing(5)
                    .row_spacing(5)
                    .build()
                    .upcast()
            };
        grid.attach(&bx, 1, *next_row, 5, 1);
        let writable = property.permission != indi::PropPermission::RO;
        let all_elem_names: Vec<Arc<String>> =
            property.elements.iter().map(|elem| Arc::clone(&elem.name)).collect();
        for elem in &property.elements {
            let indi = Arc::clone(indi);
            let device_string = property.device.to_string();
            let prop_name_string = property.name.to_string();
            let elem_name = elem.name.clone();
            let label_text = elem.label.as_deref().unwrap_or(&elem.name);
            let data = match *rule {
                indi::SwitchRule::OneOfMany => {
                let button = gtk::ToggleButton::builder()
                    .label(label_text)
                    .visible(true)
                    .sensitive(writable)
                    .build();
                bx.add(&button);
                let one_btn = property.elements.len() == 1;
                button.connect_clicked(move |btn| {
                    if !btn.is_sensitive() { return; }
                    _ = indi.command_set_switch_property(
                        &device_string,
                        &prop_name_string,
                        &[(&elem_name, true)]
                    );
                    if one_btn {
                        // GTK3: set_active() re-emits `clicked`, re-entering this closure;
                        // the bracket makes that re-entry hit the `is_sensitive` guard above.
                        btn.set_sensitive(false);
                        btn.set_active(false);
                        btn.set_sensitive(writable);
                    } else {
                        // Stays insensitive until the server echo re-enables the
                        // button in `show_switch_property_values()`.
                        btn.set_sensitive(false);
                    }
                });
                UiIndiPropElemData::Switch(UiIndiPropSwitchElem::Button(button))
                }
                indi::SwitchRule::AtMostOne => {
                    let button = gtk::ToggleButton::builder()
                        .label(label_text)
                        .visible(true)
                        .sensitive(writable)
                        .build();
                    bx.add(&button);
                    let all_names = all_elem_names.clone();
                    button.connect_active_notify(move |btn| {
                        if !btn.is_sensitive() { return; }
                        let is_active = btn.is_active();
                        // Send the full vector: the driver is not required to
                        // turn the previously active element off.
                        let values: Vec<(&str, bool)> = all_names.iter()
                            .map(|name| (name.as_str(), name.as_str() == elem_name.as_str() && is_active))
                            .collect();
                        _ = indi.command_set_switch_property(
                            &device_string,
                            &prop_name_string,
                            &values
                        );
                    });
                    UiIndiPropElemData::Switch(UiIndiPropSwitchElem::Button(button))
                }
                indi::SwitchRule::AnyOfMany => {
                    let button = gtk::CheckButton::builder()
                        .label(label_text)
                        .visible(true)
                        .sensitive(writable)
                        .build();
                    bx.add(&button);
                    button.connect_active_notify(move |btn| {
                        if !btn.is_sensitive() { return; }
                        _ = indi.command_set_switch_property(
                            &device_string,
                            &prop_name_string,
                            &[(&elem_name, btn.is_active())]
                        );
                    });
                    UiIndiPropElemData::Switch(UiIndiPropSwitchElem::Check(button))
                }
            };
            result.push(UiIndiPropElem{
                name: elem.name.clone(),
                label_lc: label_text.to_lowercase(),
                data,
                row: *next_row,
            });
        }
        widgets.push(bx.into());
        *next_row += 1;
        result
    }

    fn create_blob_property_ui(
        _indi:    &Arc<indi::Connection>,
        property: &indi::Property,
        widgets:  &mut Vec<gtk::Widget>,
        grid:     &gtk::Grid,
        next_row: &mut i32,
    ) -> Vec<UiIndiPropElem> {
        let mut result = Vec::new();
        for elem in &property.elements {
            let label_text = elem.label.as_deref().unwrap_or(&elem.name);
            let elem_label = gtk::Label::builder()
                .label(label_text)
                .visible(true)
                .halign(gtk::Align::End)
                .tooltip_text(format!("{}.{}", *property.name, *elem.name))
                .build();
            grid.attach(&elem_label, 1, *next_row, 1, 1);
            widgets.push(elem_label.into());
            let entry = gtk::Entry::builder()
                .editable(false)
                .visible(true)
                .can_focus(false)
                .build();
            grid.attach(&entry, 2, *next_row, 2, 1);
            widgets.push(entry.clone().into());
            let data = UiIndiPropElemData::Blob(UiIndiPropBlobElem {
                entry
            });
            result.push(UiIndiPropElem{
                name: elem.name.clone(),
                label_lc: label_text.to_lowercase(),
                data,
                row: *next_row,
            });
            *next_row += 1;
        }
        result
    }

    fn create_light_property_ui(
        _indi:    &Arc<indi::Connection>,
        property: &indi::Property,
        widgets:  &mut Vec<gtk::Widget>,
        grid:     &gtk::Grid,
        next_row: &mut i32,
    ) -> Vec<UiIndiPropElem> {
        let mut result = Vec::new();
        let bx = gtk::Box::builder()
            .visible(true)
            .spacing(5)
            .orientation(gtk::Orientation::Horizontal)
            .build();
        grid.attach(&bx, 2, *next_row, 1, 1);
        for elem in &property.elements {
            let label_text = elem.label.as_deref().unwrap_or(&elem.name);
            let elem_label = gtk::Label::builder()
                .visible(true)
                .label(label_text)
                .halign(gtk::Align::End)
                .tooltip_text(format!("{}.{}", *property.name, *elem.name))
                .build();
            bx.add(&elem_label);
            let data = UiIndiPropElemData::Light(UiIndiPropLightElem {
                text: label_text.to_string(),
                label: elem_label,
            });
            result.push(UiIndiPropElem{
                name: elem.name.clone(),
                label_lc: label_text.to_lowercase(),
                data,
                row: *next_row,
            });
        }
        widgets.push(bx.into());
        *next_row += 1;
        result
    }

    fn show_property_values(
        ui_prop:   &UiIndiProp,
        indi_prop: &indi::Property,
    ) {
        match &indi_prop.type_ {
            indi::PropType::Text =>
                if indi_prop.permission != indi::PropPermission::WO {
                    Self::show_text_property_values(ui_prop, indi_prop)
                },
            indi::PropType::Num =>
                if indi_prop.permission != indi::PropPermission::WO {
                    Self::show_num_property_values(ui_prop, indi_prop)
                },
            indi::PropType::Switch(_) =>
                Self::show_switch_property_values(ui_prop, indi_prop),
            indi::PropType::Blob =>
                Self::show_blob_property_values(ui_prop, indi_prop),
            indi::PropType::Light =>
                Self::show_light_property_values(ui_prop, indi_prop),
        }
    }

    fn show_text_property_values(
        ui_prop:   &UiIndiProp,
        indi_prop: &indi::Property,
    ) {
        for ui_elem in &ui_prop.elements {
            let indi_elem = indi_prop.elements.iter().find(|p| p.name == ui_elem.name);
            let Some(indi_elem) = indi_elem else { continue; };
            let UiIndiPropElemData::Text(text_data) = &ui_elem.data else { continue; };
            let indi::PropValue::Text(value) = &indi_elem.value else { continue; };
            text_data.entry.set_text(value);
        }
    }

    fn show_num_property_values(
        ui_prop:    &UiIndiProp,
        indi_prop:  &indi::Property
    ) {
        // Freeze all spins of the vector while the user edits any of its elements,
        // so a pending multi-field edit (Tab between spins before Set) survives server updates.
        // Accepted limitation: pending edits lose protection once focus leaves the vector
        let any_focused = ui_prop.elements.iter().any(|ui_elem| {
            let UiIndiPropElemData::Num(num_data) = &ui_elem.data else { return false; };
            num_data.spin.as_ref().is_some_and(|spin| spin.has_focus())
        });
        for ui_elem in &ui_prop.elements {
            let indi_elem = indi_prop.elements.iter().find(|p| p.name == ui_elem.name);
            let Some(indi_elem) = indi_elem else { continue; };
            let UiIndiPropElemData::Num(num_data) = &ui_elem.data else { continue; };
            let indi::PropValue::Num(num_value) = &indi_elem.value else { continue; };
            if let Some(cur_value) = &num_data.cur_value {
                let num_format = indi::NumFormat::new_from_indi_format(&num_value.format);
                cur_value.set_text(&num_format.value_to_string(num_value.value));
            }
            if let Some(spin) = &num_data.spin
                && !any_focused
                && spin.value() != num_value.value
            {
                spin.set_value(num_value.value);
            }
        }
    }

    fn show_switch_property_values(
        ui_prop:   &UiIndiProp,
        indi_prop: &indi::Property,
    ) {
        let writable = indi_prop.permission != indi::PropPermission::RO;
        for ui_elem in &ui_prop.elements {
            let indi_elem = indi_prop.elements.iter().find(|p| p.name == ui_elem.name);
            let Some(indi_elem) = indi_elem else { continue; };
            let UiIndiPropElemData::Switch(switch_data) = &ui_elem.data else { continue; };
            let indi::PropValue::Switch(value) = &indi_elem.value else { continue; };
            match &switch_data {
                UiIndiPropSwitchElem::Button(button) => {
                    if *value {
                        button.style_context().add_class("indi_on_btn");
                    } else {
                        button.style_context().remove_class("indi_on_btn");
                    }
                    if button.is_active() != *value {
                        button.set_sensitive(false);
                        button.set_active(*value);
                        button.set_sensitive(writable);
                    } else if button.is_sensitive() != writable {
                        button.set_sensitive(writable);
                    }
                }
                UiIndiPropSwitchElem::Check(check) => {
                    check.set_sensitive(false);
                    check.set_active(*value);
                    check.set_sensitive(writable);
                },
            }
        }
    }

    fn show_blob_property_values(
        ui_prop:   &UiIndiProp,
        indi_prop: &indi::Property,
    ) {
        for ui_elem in &ui_prop.elements {
            let indi_elem = indi_prop.elements.iter().find(|p| p.name == ui_elem.name);
            let Some(indi_elem) = indi_elem else { continue; };
            let UiIndiPropElemData::Blob(blob_data) = &ui_elem.data else { continue; };
            let indi::PropValue::Blob(value) = &indi_elem.value else { continue; };
            let blob_text = if value.data.is_empty() {
                "[Empty]".to_string()
            } else {
                format!("[Blob len={}]", value.data.len())
            };
            blob_data.entry.set_text(&blob_text);
        }
    }

    fn show_light_property_values(
        ui_prop:   &UiIndiProp,
        indi_prop: &indi::Property,
    ) {
        for ui_elem in &ui_prop.elements {
            let indi_elem = indi_prop.elements.iter().find(|p| p.name == ui_elem.name);
            let Some(indi_elem) = indi_elem else { continue; };
            let UiIndiPropElemData::Light(light_data) = &ui_elem.data else { continue; };
            let indi::PropValue::Light(value) = &indi_elem.value else { continue; };
            light_data.label.set_text(&format!("{}={}", light_data.text, value));
        }
    }
}

struct UiIndiDevice {
    name:      String,
    groups:    Vec<UiIndiPropsGroup>,
    notebook:  gtk::Notebook,
    layout:    gtk::Box,
}

struct UiIndiPropsGroup {
    name:      String,
    props:     Vec<UiIndiProp>,
    scrollwin: gtk::ScrolledWindow,
    grid:      gtk::Grid,
    next_row:  i32,
}

struct UiIndiProp {
    name:       String,
    label_lc:   String,
    elements:   Vec<UiIndiPropElem>,
    widgets:    Vec<gtk::Widget>,
    sep_row:    i32,
    change_id: u64,
}

impl UiIndiProp {
    fn set_visible(&self, value: bool) {
        for widget in &self.widgets {
            widget.set_visible(value);
        }
    }

    fn test_filter(&self, filter_text_lc: &str) -> bool {
        if self.label_lc.contains(filter_text_lc) {
            return true;
        }
        for elem in &self.elements {
            if elem.test_filter(filter_text_lc) {
                return true;
            }
        }
        false
    }
}

struct UiIndiPropElem {
    name:     Arc<String>,
    label_lc: String,
    data:     UiIndiPropElemData,
    row:      i32,
}

impl UiIndiPropElem {
    fn test_filter(&self, filter_text_lc: &str) -> bool {
        self.label_lc.contains(filter_text_lc)
    }
}

enum UiIndiPropElemData {
    Text(UiIndiPropTextElem),
    Num(UiIndiPropNumElem),
    Switch(UiIndiPropSwitchElem),
    Blob(UiIndiPropBlobElem),
    Light(UiIndiPropLightElem),
}

struct UiIndiPropTextElem {
    entry: gtk::Entry,
}

struct UiIndiPropNumElem {
    cur_value: Option<gtk::Entry>,
    spin:      Option<gtk::SpinButton>,
}

enum UiIndiPropSwitchElem {
    Button(gtk::ToggleButton),
    Check(gtk::CheckButton),
}

struct UiIndiPropBlobElem {
    entry: gtk::Entry,
}

struct UiIndiPropLightElem {
    text: String,
    label: gtk::Label,
}

struct UiIndiGuiData {
    enabled:        bool,
    devices:        Vec<UiIndiDevice>,
    prop_changed:   bool,
    list_changed:   bool,
    last_change_id: u64,
    filter_text_lc: String,
}
