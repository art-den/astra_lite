#![allow(dead_code)]

use core::panic;
use std::{path::{Path, PathBuf}, process::Command, rc::Rc};
use gtk::{prelude::*, gio, glib, glib::clone, gdk};

pub fn set_dialog_default_button<T: IsA<gtk::Dialog>>(dialog: &T) {
    use gtk::ResponseType::*;
    for resp in [Ok, Yes, Accept, Apply] {
        if let Some(btn) = dialog.widget_for_response(resp) {
            btn.grab_default();
            btn.style_context().add_class("suggested-action");
            break;
        }
    }
}

pub fn add_ok_and_cancel_buttons(
    dialog:      &gtk::Dialog,
    ok_cap:      &str,
    ok_type:     gtk::ResponseType,
    cancel_cap:  &str,
    cancel_type: gtk::ResponseType,
) {
    if cfg!(target_os = "windows") {
        dialog.add_buttons(&[(ok_cap, ok_type), (cancel_cap, cancel_type)]);
    } else {
        dialog.add_buttons(&[(cancel_cap, cancel_type), (ok_cap, ok_type)]);
    }
}

pub fn add_ok_cancel_and_apply_buttons(
    dialog:      &gtk::Dialog,
    ok_cap:      &str,
    ok_type:     gtk::ResponseType,
    cancel_cap:  &str,
    cancel_type: gtk::ResponseType,
    apply_cap:   &str,
    apply_type:  gtk::ResponseType,
) {
    if cfg!(target_os = "windows") {
        dialog.add_buttons(&[
            (ok_cap,     ok_type),
            (cancel_cap, cancel_type),
            (apply_cap,  apply_type),
        ]);
    } else {
        dialog.add_buttons(&[
            (apply_cap,  apply_type),
            (cancel_cap, cancel_type),
            (ok_cap,     ok_type)
        ]);
    }
}

pub fn disable_scroll_for_common_widgets(widget: &gtk::Widget) {
    if let Some(spin) = widget.downcast_ref::<gtk::SpinButton>() {
        spin.connect_scroll_event(|_, _| {
            glib::Propagation::Stop
        });
    }
    if let Some(cb) = widget.downcast_ref::<gtk::ComboBox>() {
        cb.connect_scroll_event(|_, _| {
            glib::Propagation::Stop
        });
    }
    if let Some(scale) = widget.downcast_ref::<gtk::Scale>() {
        scale.connect_scroll_event(|_, _| {
            glib::Propagation::Stop
        });
    }
    if let Some(btn) = widget.downcast_ref::<gtk::FileChooserButton>() {
        btn.connect_scroll_event(|_, _| {
            glib::Propagation::Stop
        });
    }
    if let Some(bin) = widget.downcast_ref::<gtk::Bin>() {
        if let Some(child) = bin.child() {
            disable_scroll_for_common_widgets(&child);
        }
    } else if let Some(container) = widget.downcast_ref::<gtk::Container>() {
        let children = container.children();
        for child in children {
            disable_scroll_for_common_widgets(&child);
        }
    }
}

pub fn connect_action_rc<Fun, T>(
    action_map: &impl IsA<gio::ActionMap>,
    data:       &Rc<T>,
    act_name:   &str,
    fun:        Fun
) where
    Fun: Fn(&Rc<T>) + 'static,
    T: 'static,
{
    let action = gio::SimpleAction::new(act_name, None);
    action.connect_activate(clone!(@weak data => move |_, _|
        fun(&data);
    ));
    action_map.add_action(&action);
}

pub fn connect_action<Fun, T>(
    action_map: &impl IsA<gio::ActionMap>,
    data:       &Rc<T>,
    act_name:   &str,
    fun:        Fun
) where
    Fun: Fn(&T) + 'static,
    T: 'static,
{
    let action = gio::SimpleAction::new(act_name, None);
    action.connect_activate(clone!(@weak data => move |_, _|
        fun(&data);
    ));
    action_map.add_action(&action);
}

pub fn enable_action(
    action_map: &impl IsA<gio::ActionMap>,
    action:     &str,
    enabled:    bool,
) {
    if let Some(action) = action_map.lookup_action(action) {
        let sa = action
            .downcast::<gio::SimpleAction>()
            .expect("Not a gio::SimpleAction");
        if sa.is_enabled() != enabled {
            sa.set_enabled(enabled);
        }
    } else {
        panic!("Action {} not found", action);
    }
}

pub fn enable_actions(
    window: &gtk::ApplicationWindow,
    items:  &[(&str, bool)]
) {
    for &(action, enabled) in items {
        enable_action(window, action, enabled);
    }
}

/// Shows a message dialog without blocking the caller; `window` only sets its transient parent when Some.
pub fn show_message(
    window:   Option<&impl IsA<gtk::Window>>,
    title:    &str,
    text:     &str,
    msg_type: gtk::MessageType,
) {
    let dialog = gtk::MessageDialog::builder()
        .title(title)
        .text(text)
        .modal(true)
        .message_type(msg_type)
        .buttons(gtk::ButtonsType::Close)
        .build();
    dialog.set_transient_for(window);
    dialog.connect_response(move |dlg, _| {
        dlg.close();
    });
    dialog.show();
}

pub fn show_error_message(
    window:  Option<&impl IsA<gtk::Window>>,
    title:   &str,
    message: &str,
) {
    show_message(window, title, message, gtk::MessageType::Error);
}

/// Runs `fun`; on error logs it and shows a non-blocking error dialog (see `show_message`). Returns true iff `fun` succeeded.
pub fn exec_and_show_error(
    window: Option<&impl IsA<gtk::Window>>,
    fun:    impl FnOnce() -> eyre::Result<()>
) -> bool {
    let exec_res = fun();
    if let Err(err) = exec_res {
        let message = crate::utils::log_utils::error_to_user_string(&err);
        log::error!("Error in exec_and_show_error: {:?}", err);
        show_error_message(window, "Error", &message);
        return false;
    }
    true
}

pub fn show_message_if_result_is_error<T>(
    window: Option<&impl IsA<gtk::Window>>,
    result: &eyre::Result<T>
) {
    if let Err(err) = result {
        show_error_message(window, "Error", &err.to_string());
    }
}

pub fn open_folder_in_file_manager(
    folder: &Path,
    parent: Option<&impl IsA<gtk::Window>>,
) -> eyre::Result<()> {
    if cfg!(target_os = "windows") {
        Command::new("explorer")
            .args([folder])
            .spawn()?;
    } else {
        let uri = glib::filename_to_uri(folder, None)?;
        gtk::show_uri_on_window(parent, &uri, 0)?;
    }
    Ok(())
}

pub fn get_model_row_count(model: &gtk::TreeModel) -> usize {
    let Some(iter) = model.iter_first() else {
        return 0;
    };
    let mut result = 1;
    while model.iter_next(&iter) {
        result += 1;
    }
    result
}

pub fn get_list_view_selected_row(tree: &gtk::TreeView) -> Option<i32> {
    if let [before_selection] =
    tree.selection().selected_rows().0.as_slice() {
        if let &[row] = before_selection.indices().as_slice() {
            Some(row)
        } else {
            None
        }
    } else {
        None
    }
}

pub fn combobox_items_count<T: IsA<gtk::ComboBox>>(cb: &T) -> usize {
    let model = cb.model().unwrap();
    get_model_row_count(&model)
}

/// Save-file chooser. Returns `None` on cancel or when the selected file has no local
/// path (e.g. a remote GVfs URI entered via Ctrl+L).
pub fn select_file_name_to_save(
    parent:        &impl IsA<gtk::Window>,
    title:         &str,
    filter_name:   &str,
    filter_ext:    &str,
    ext:           &str,
    def_file_name: &str,
) -> Option<PathBuf> {
    let ff = gtk::FileFilter::new();
    ff.set_name(Some(filter_name));
    ff.add_pattern(filter_ext);
    let fc = gtk::FileChooserDialog::builder()
        .action(gtk::FileChooserAction::Save)
        .title(title)
        .filter(&ff)
        .modal(true)
        .transient_for(parent)
        .build();
    fc.set_current_name(def_file_name);
    add_ok_and_cancel_buttons(
        fc.upcast_ref::<gtk::Dialog>(),
        "_Save",   gtk::ResponseType::Accept,
        "_Cancel", gtk::ResponseType::Cancel,
    );
    let resp = fc.run();
    fc.close();
    if resp != gtk::ResponseType::Accept {
        None
    } else {
        Some(fc.file()?
        .path()?
        .with_extension(ext))
    }
}

// 3.8 dpmm ~= 96 dpi
const DEFAULT_DPMM: f64 = 3.8;

/// Monitor pixel density (dots per mm) per axis; an axis with unknown size gets `Dpmm::DEFAULT`
pub struct Dpmm {
    pub x: f64,
    pub y: f64,
}

impl Dpmm {
    pub const DEFAULT: Self = Self { x: DEFAULT_DPMM, y: DEFAULT_DPMM };
}

/// Returns the monitor density for the widget's window; each unknown axis falls back to
/// `Dpmm::DEFAULT` on its own. Density counts application pixels, so it is not corrected
/// for `scale_factor`.
pub fn get_widget_dpmm(widget: &impl IsA<gtk::Widget>) -> Dpmm {
    // mm <= 0 means the physical size is unknown (no EDID); dividing would give inf/NaN
    let axis_dpmm = |px: i32, mm: i32|
        if mm <= 0 { DEFAULT_DPMM } else { px as f64 / mm as f64 };
    widget.window()
        .and_then(|window|
            widget.display().monitor_at_window(&window)
        )
        .map_or(Dpmm::DEFAULT, |monitor| {
            let g = monitor.geometry();
            Dpmm {
                x: axis_dpmm(g.width(),  monitor.width_mm()),
                y: axis_dpmm(g.height(), monitor.height_mm()),
            }
        })
}

pub enum FontSize {
    Pt(f64)
}

pub fn font_size_to_pixels(size: FontSize, dpmm_y: f64) -> f64 {
    match size {
        FontSize::Pt(pt) => 25.4 * dpmm_y * pt / 72.272
    }
}

pub fn init_list_store_model_for_treeview(
    tv:      &gtk::TreeView,
    columns: &[(&str, glib::types::Type, &str)]
) -> gtk::ListStore {
    let types = columns.iter().map(|(_, tp, _)| *tp).collect::<Vec<_>>();
    let model = gtk::ListStore::new(&types);
    for (idx, (col_name, _, attr)) in columns.iter().enumerate() {
        let cell_text = gtk::CellRendererText::new();
        let col = gtk::TreeViewColumn::builder()
            .title(*col_name)
            .resizable(true)
            .clickable(true)
            .visible(true)
            .build();
        TreeViewColumnExt::pack_start(&col, &cell_text, true);
        TreeViewColumnExt::add_attribute(&col, &cell_text, attr, idx as i32);
        tv.append_column(&col);
    }
    tv.set_model(Some(&model));
    model
}

pub fn limit_pixbuf_by_longest_size(
    pixbuf: gdk::gdk_pixbuf::Pixbuf,
    max_size: i32,
) -> gdk::gdk_pixbuf::Pixbuf {
    let (new_width, new_height) = crate::utils::math::scaled_dims(
        pixbuf.width() as usize,
        pixbuf.height() as usize,
        max_size as usize,
    );
    if new_width == pixbuf.width() as usize && new_height == pixbuf.height() as usize {
        return pixbuf;
    }
    pixbuf.scale_simple(
        new_width as _,
        new_height as _,
        gtk::gdk_pixbuf::InterpType::Tiles,
    ).unwrap()
}

pub fn clear_container(container: &impl IsA<gtk::Container>) {
    let children = container.children();
    for child in children.iter().rev() {
        if let Some(child) = child.downcast_ref::<gtk::Widget>() {
            container.remove(child);
        }
    }
}

// ISSUE: https://gitlab.gnome.org/GNOME/gtk/-/issues/5510
pub fn fix_gtk_expander_bug(widget: &gtk::Widget) {
    if let Some(expander) = widget.downcast_ref::<gtk::Expander>() {
        let expander_widget = expander.child();
        if !expander.is_expanded() {
            expander.remove(expander_widget.as_ref().unwrap());
        }
        expander.connect_expanded_notify(move |exp| {
            if exp.is_expanded() {
                exp.set_child(expander_widget.as_ref());
            } else {
                exp.remove(expander_widget.as_ref().unwrap());
            }
        });
    }
    if let Some(bin) = widget.downcast_ref::<gtk::Bin>() {
        if let Some(child) = bin.child() {
            fix_gtk_expander_bug(&child);
        }
    } else if let Some(container) = widget.downcast_ref::<gtk::Container>() {
        let children = container.children();
        for child in children {
            fix_gtk_expander_bug(&child);
        }
    }
}

pub fn is_dark_theme() -> bool {
    let context = gtk::StyleContext::new();
    let bg_color = context
        .lookup_color("theme_base_color")
        .unwrap_or(gdk::RGBA::new(0.5, 0.5, 0.5, 1.0));
    let fg_color = context
        .lookup_color("theme_fg_color")
        .unwrap_or(gdk::RGBA::new(0.5, 0.5, 0.5, 1.0));

    let bg_luminance =
        0.2126 * bg_color.red() +
        0.7152 * bg_color.green() +
        0.0722 * bg_color.blue();
    let fg_luminance =
        0.2126 * fg_color.red() +
        0.7152 * fg_color.green() +
        0.0722 * fg_color.blue();
    bg_luminance < fg_luminance
}

pub fn get_ok_color_str() -> &'static str {
    if is_dark_theme() {
        "#00FF00"
    } else {
        "#008000"
    }
}

pub fn get_err_color_str() -> &'static str {
    if is_dark_theme() {
        "#FF4040"
    } else {
        "#FF0000"
    }
}

pub fn get_warn_color_str() -> &'static str {
    if is_dark_theme() {
        "#FFFF00"
    } else {
        "#808000"
    }
}
