use std::sync::{Arc, Mutex, RwLock};
use crate::{hal::{events::HalEvent, *}, options::Options, utils::log_utils::log_if_error};
use super::events::*;


#[derive(Default)]
struct CurDevicesData {
    camera:       Option<Arc<dyn Camera + Send + Sync>>,
    telescope:    Option<Arc<dyn Telescope + Send + Sync>>,
    focuser:      Option<Arc<dyn Focuser + Send + Sync>>,
    filter_wheel: Option<Arc<dyn FilterWheel + Send + Sync>>,
}

/// Last CCD temperature / cooler power pushed by HAL events for the selected
/// camera; cached server-side so panel state can render the info readouts
/// without waiting for the next event. Reset on camera device change.
#[derive(Default)]
struct CamReadouts {
    ccd_temp:   Option<f64>,
    cooler_pwr: Option<f64>,
}

pub struct CurDevices {
    data:         Mutex<CurDevicesData>,
    hal:          Arc<Hal>,
    options:      Arc<RwLock<Options>>,
    events:       Arc<EventHandlers>,
    cam_readouts: RwLock<CamReadouts>,
}

impl CurDevices {
    pub fn new(
        options: &Arc<RwLock<Options>>,
        hal:     &Arc<Hal>,
        events:  &Arc<EventHandlers>
    ) -> Arc::<Self> {
        let result = Arc::new(Self {
            data:         Mutex::new(CurDevicesData::default()),
            hal:          Arc::clone(hal),
            options:      Arc::clone(options),
            events:       Arc::clone(events),
            cam_readouts: RwLock::new(CamReadouts::default()),
        });

        let self_ = Arc::downgrade(&result);
        hal.connect_event_handler(move |event| {
            let Some(self_) = self_.upgrade() else { return; };
            self_.hal_event_handler(event);
        });

        result
    }

    // Lookup errors must not skip the remaining device types, so each lookup is isolated: on error it is logged and the stale registry entry is invalidated
    fn hal_event_handler(&self, event: HalEvent) {
        match event {
            HalEvent::DeviceConnected(info) => {
                // Copy the matching flags and drop the options guard before any HAL
                // call: `activate()` may block and sends events synchronously
                let (want_camera, want_mount, want_focuser, want_flt_wheel) = {
                    let options = self.options.read().unwrap();
                    (
                        info.type_.contains(DeviceType::CAMERA)    && options.cam.device_id == info.id,
                        info.type_.contains(DeviceType::TELESCOPE) && options.mount.device == info.id,
                        info.type_.contains(DeviceType::FOCUSER)   && options.focuser.device == info.id,
                        info.type_.contains(DeviceType::FLT_WHEEL) && options.filter_wheel.device == info.id,
                    )
                };

                if want_camera {
                    let cam_res = self.hal.camera(&info.id);
                    log_if_error(&cam_res, "Get camera from HAL");
                    if let Ok(camera) = &cam_res {
                        // Activate outside `data.lock()`; `activate()` is idempotent
                        log_if_error(&camera.activate(), "Activate camera on DeviceConnected");
                    }

                    let mut data = self.data.lock().unwrap();
                    data.camera = cam_res.ok();
                }
                if want_mount {
                    let telescope_res = self.hal.telescope(&info.id);
                    log_if_error(&telescope_res, "Get telescope from HAL");
                    if let Ok(telescope) = &telescope_res {
                        log_if_error(&telescope.activate(), "Activate telescope on DeviceConnected");
                    }

                    let mut data = self.data.lock().unwrap();
                    data.telescope = telescope_res.ok();
                }
                if want_focuser {
                    let focuser_res = self.hal.focuser(&info.id);
                    log_if_error(&focuser_res, "Get focuser from HAL");
                    if let Ok(focuser) = &focuser_res {
                        log_if_error(&focuser.activate(), "Activate focuser on DeviceConnected");
                    }

                    let mut data = self.data.lock().unwrap();
                    data.focuser = focuser_res.ok();
                }
                if want_flt_wheel {
                    let filter_wheel_res = self.hal.filter_wheel(&info.id);
                    log_if_error(&filter_wheel_res, "Get filter wheel from HAL");
                    if let Ok(filter_wheel) = &filter_wheel_res {
                        log_if_error(&filter_wheel.activate(), "Activate filter wheel on DeviceConnected");
                    }

                    let mut data = self.data.lock().unwrap();
                    data.filter_wheel = filter_wheel_res.ok();
                }
            }
            HalEvent::DeviceDisconnected(info) => {
                let options = self.options.read().unwrap();
                if info.type_.contains(DeviceType::CAMERA) && options.cam.device_id == info.id {
                    let mut data = self.data.lock().unwrap();
                    data.camera = None;
                }
                if info.type_.contains(DeviceType::TELESCOPE) && options.mount.device == info.id {
                    let mut data = self.data.lock().unwrap();
                    data.telescope = None;
                }
                if info.type_.contains(DeviceType::FOCUSER) && options.focuser.device == info.id {
                    let mut data = self.data.lock().unwrap();
                    data.focuser = None;
                }
                if info.type_.contains(DeviceType::FLT_WHEEL) && options.filter_wheel.device == info.id {
                    let mut data = self.data.lock().unwrap();
                    data.filter_wheel = None;
                }
            }
            _ => {}
        }
    }

    /// Activates the new device outside of any locks (COM drivers may block;
    /// HAL events run synchronously on this thread). Returns `None` and reports
    /// `StateChanged(Error)` when activation fails.
    fn activated<D>(hal: &Arc<Hal>, device: Option<Arc<D>>) -> Option<Arc<D>>
    where
        D: Device + Send + Sync + ?Sized,
    {
        let device = device?;
        match device.activate() {
            Ok(_) => Some(device),
            Err(err) => {
                log::error!("Device {} activation failed: {err}", device.id());
                hal.send_event(HalEvent::StateChanged(HalState::Error(err.to_string())));
                None
            }
        }
    }

    /// Deactivates the replaced device (no-op for implementations where
    /// selection always means connection). Must run BEFORE the replacement is
    /// activated: while disconnecting, the old driver may also disconnect the
    /// new device's underlying driver (hub drivers).
    /// Skipped when the very same device is applied again, otherwise
    /// `apply_*()` would deactivate what it activated.
    fn deactivate_prev<D>(prev: &Option<Arc<D>>, new_id: &str, context: &str)
    where
        D: Device + Send + Sync + ?Sized,
    {
        if let Some(prev) = prev && prev.id() != new_id {
            log_if_error(&prev.deactivate(), context);
        }
    }

    pub fn camera(&self) -> Option<Arc<dyn Camera + Send + Sync>> {
        let data = self.data.lock().unwrap();
        data.camera.as_ref().map(Arc::clone)
    }

    pub fn camera_or_err(&self) -> eyre::Result<Arc<dyn Camera + Send + Sync>> {
        let data = self.data.lock().unwrap();
        let Some(camera) = data.camera.as_ref() else {
            eyre::bail!("Camera object is None");
        };
        Ok(Arc::clone(camera))
    }

    /// Cache the CCD temperature from a HAL event; events from cameras that
    /// are not selected are ignored
    pub fn cache_cam_ccd_temp(&self, device_id: &str, temperature: f64) {
        // The guard spans check and write: a camera switch (which resets the
        // cache) must not interleave between them
        let options = self.options.read().unwrap();
        if options.cam.device_id == device_id {
            self.cam_readouts.write().unwrap().ccd_temp = Some(temperature);
        }
    }

    /// Cache the cooler power from a HAL event; events from cameras that
    /// are not selected are ignored
    pub fn cache_cam_cooler_pwr(&self, device_id: &str, power: f64) {
        let options = self.options.read().unwrap();
        if options.cam.device_id == device_id {
            self.cam_readouts.write().unwrap().cooler_pwr = Some(power);
        }
    }

    pub fn cam_ccd_temp(&self) -> Option<f64> {
        self.cam_readouts.read().unwrap().ccd_temp
    }

    pub fn cam_cooler_pwr(&self) -> Option<f64> {
        self.cam_readouts.read().unwrap().cooler_pwr
    }

    pub fn change_camera(self: &Arc<Self>, new_camera_id: &str) {
        self.change_camera_impl(new_camera_id, false);
    }

    /// Applies and activates the camera even when `options` already stores this
    /// id. Startup autoconnect does not go through here (the HAL activates the
    /// saved driver itself); this is the force path for explicit re-activation.
    pub fn apply_camera(self: &Arc<Self>, new_camera_id: &str) {
        self.change_camera_impl(new_camera_id, true);
    }

    fn change_camera_impl(self: &Arc<Self>, new_camera_id: &str, force: bool) {
        let mut options = self.options.write().unwrap();
        let prev_camera_id = options.cam.device_id.clone();
        // Same id is a no-op only if a live handle is cached: DeviceDisconnected clears data, not options
        let handle_present = self.data.lock().unwrap().camera.is_some();
        {
            if !force && prev_camera_id == new_camera_id && handle_present { return; }
            let options = &mut *options; // To pacify borrow checker

            // Store previous camera options
            Self::store_separated_options_for_specific_camera(options, &prev_camera_id);

            // Restore options for new camera

            if let Some(sep_options) = options.sep_cam.get(new_camera_id) {
                options.cam.frame = sep_options.frame.clone();
                options.cam.ctrl = sep_options.ctrl.clone();
                options.calibr = sep_options.calibr.clone();
            }
            if let Some(sep_options) = options.sep_focuser.get(new_camera_id) {
                options.focuser.exposure = sep_options.exposure;
                options.focuser.gain = sep_options.gain;
            }
            if let Some(sep_options) = options.sep_guiding.get(new_camera_id) {
                options.guiding.main_cam.calibr_exposure = sep_options.exposure;
                options.guiding.main_cam.calibr_gain = sep_options.gain;
            }
            if let Some(sep_options) = options.sep_ps.get(new_camera_id) {
                options.plate_solver.exposure = sep_options.exposure;
                options.plate_solver.gain = sep_options.gain;
                options.plate_solver.bin = sep_options.bin;
            }
        }

        options.cam.device_id = new_camera_id.to_string();
        drop(options);

        // The readouts belong to the previous camera
        *self.cam_readouts.write().unwrap() = CamReadouts::default();

        // Take the previous handle so it can be deactivated without any locks held
        let prev_camera = self.data.lock().unwrap().camera.take();

        let cam_res = self.hal.camera(new_camera_id);
        log_if_error(&cam_res, "Get camera from HAL");

        // Deactivate the previous device before activating the new one: while
        // disconnecting, a hub driver (e.g. JustAHub) may also disconnect the
        // underlying driver of the other camera, which would leave the just
        // activated device connected only on paper.
        Self::deactivate_prev(&prev_camera, new_camera_id, "Deactivate previous camera");

        // Activate before storing and before the changed-event: its handler
        // queries device capabilities, so the device must already be active
        let new_camera = Self::activated(&self.hal, cam_res.ok());

        {
            let mut data = self.data.lock().unwrap();
            data.camera = new_camera;
        }

        self.events.send(Event::CameraDeviceChanged(
            new_camera_id.to_string()
        ));
    }

    pub fn store_separated_options_for_specific_camera(options: &mut Options, camera_id: &str) {
        if camera_id.is_empty() {
            return;
        }

        let cam_options = options.sep_cam.entry(camera_id.to_string()).or_default();
        cam_options.frame = options.cam.frame.clone();
        cam_options.ctrl = options.cam.ctrl.clone();
        cam_options.calibr = options.calibr.clone();

        let foc_options = options.sep_focuser.entry(camera_id.to_string()).or_default();
        foc_options.exposure = options.focuser.exposure;
        foc_options.gain = options.focuser.gain;

        let guid_options = options.sep_guiding.entry(camera_id.to_string()).or_default();
        guid_options.exposure = options.guiding.main_cam.calibr_exposure;
        guid_options.gain = options.guiding.main_cam.calibr_gain;

        let ps_options = options.sep_ps.entry(camera_id.to_string()).or_default();
        ps_options.exposure = options.plate_solver.exposure;
        ps_options.gain = options.plate_solver.gain;
        ps_options.bin = options.plate_solver.bin;
    }

    pub fn telescope(&self) -> Option<Arc<dyn Telescope + Send + Sync>> {
        let data = self.data.lock().unwrap();
        data.telescope.as_ref().map(Arc::clone)
    }

    pub fn telescope_or_err(&self) -> eyre::Result<Arc<dyn Telescope + Send + Sync>> {
        let data = self.data.lock().unwrap();
        let Some(telescope) = data.telescope.as_ref() else {
            eyre::bail!("Telescope object is None");
        };
        Ok(Arc::clone(telescope))
    }

    pub fn change_telescope(&self, new_telescope_id: &str) {
        self.change_telescope_impl(new_telescope_id, false);
    }

    /// See `apply_camera()`
    pub fn apply_telescope(&self, new_telescope_id: &str) {
        self.change_telescope_impl(new_telescope_id, true);
    }

    fn change_telescope_impl(&self, new_telescope_id: &str, force: bool) {
        let mut options = self.options.write().unwrap();
        // Same id is a no-op only if a live handle is cached: DeviceDisconnected clears data, not options
        let handle_present = self.data.lock().unwrap().telescope.is_some();
        if !force && options.mount.device == new_telescope_id && handle_present { return; }
        options.mount.device = new_telescope_id.to_string();
        drop(options);

        let prev_telescope = self.data.lock().unwrap().telescope.take();

        let telescope_res = self.hal.telescope(new_telescope_id);
        log_if_error(&telescope_res, "Get telescope from HAL");

        // Deactivate before activating: see `change_camera_impl()`
        Self::deactivate_prev(&prev_telescope, new_telescope_id, "Deactivate previous telescope");

        let new_telescope = Self::activated(&self.hal, telescope_res.ok());

        {
            let mut data = self.data.lock().unwrap();
            data.telescope = new_telescope;
        }

        self.events.send(
            Event::MountDeviceChanged(new_telescope_id.to_string())
        );
    }

    pub fn focuser(&self) -> Option<Arc<dyn Focuser + Send + Sync>> {
        let data = self.data.lock().unwrap();
        data.focuser.as_ref().map(Arc::clone)
    }

    pub fn focuser_or_err(&self) -> eyre::Result<Arc<dyn Focuser + Send + Sync>> {
        let data = self.data.lock().unwrap();
        let Some(focuser) = data.focuser.as_ref() else {
            eyre::bail!("Focuser object is None");
        };
        Ok(Arc::clone(focuser))
    }

    pub fn change_focuser(&self, new_focuser_id: &str) {
        self.change_focuser_impl(new_focuser_id, false);
    }

    /// See `apply_camera()`
    pub fn apply_focuser(&self, new_focuser_id: &str) {
        self.change_focuser_impl(new_focuser_id, true);
    }

    fn change_focuser_impl(&self, new_focuser_id: &str, force: bool) {
        let mut options = self.options.write().unwrap();
        // Same id is a no-op only if a live handle is cached: DeviceDisconnected clears data, not options
        let handle_present = self.data.lock().unwrap().focuser.is_some();
        if !force && options.focuser.device == new_focuser_id && handle_present { return; }
        options.focuser.device = new_focuser_id.to_string();
        drop(options);

        let prev_focuser = self.data.lock().unwrap().focuser.take();

        let focuser_res = self.hal.focuser(new_focuser_id);
        log_if_error(&focuser_res, "Get focuser from HAL");

        // Deactivate before activating: see `change_camera_impl()`
        Self::deactivate_prev(&prev_focuser, new_focuser_id, "Deactivate previous focuser");

        let new_focuser = Self::activated(&self.hal, focuser_res.ok());

        {
            let mut data = self.data.lock().unwrap();
            data.focuser = new_focuser;
        }

        self.events.send(
            Event::FocuserDeviceChanged(new_focuser_id.to_string())
        );
    }

    pub fn filter_wheel(&self) -> Option<Arc<dyn FilterWheel + Send + Sync>> {
        let data = self.data.lock().unwrap();
        data.filter_wheel.as_ref().map(Arc::clone)
    }

    pub fn filter_wheel_or_err(&self) -> eyre::Result<Arc<dyn FilterWheel + Send + Sync>> {
        let data = self.data.lock().unwrap();
        let Some(filter_wheel) = data.filter_wheel.as_ref() else {
            eyre::bail!("Filter wheel object is None");
        };
        Ok(Arc::clone(filter_wheel))
    }

    pub fn change_filter_wheel(&self, new_filter_wheel_id: &str) {
        self.change_filter_wheel_impl(new_filter_wheel_id, false);
    }

    /// See `apply_camera()`
    pub fn apply_filter_wheel(&self, new_filter_wheel_id: &str) {
        self.change_filter_wheel_impl(new_filter_wheel_id, true);
    }

    fn change_filter_wheel_impl(&self, new_filter_wheel_id: &str, force: bool) {
        let mut options = self.options.write().unwrap();
        // Same id is a no-op only if a live handle is cached: DeviceDisconnected clears data, not options
        let handle_present = self.data.lock().unwrap().filter_wheel.is_some();
        if !force && options.filter_wheel.device == new_filter_wheel_id && handle_present { return; }
        options.filter_wheel.device = new_filter_wheel_id.to_string();
        drop(options);

        let prev_filter_wheel = self.data.lock().unwrap().filter_wheel.take();

        let filter_wheel_res = self.hal.filter_wheel(new_filter_wheel_id);
        log_if_error(&filter_wheel_res, "Get filter wheel from HAL");

        // Deactivate before activating: see `change_camera_impl()`
        Self::deactivate_prev(&prev_filter_wheel, new_filter_wheel_id, "Deactivate previous filter wheel");

        let new_filter_wheel = Self::activated(&self.hal, filter_wheel_res.ok());

        {
            let mut data = self.data.lock().unwrap();
            data.filter_wheel = new_filter_wheel;
        }

        self.events.send(
            Event::FilterWheelDeviceChanged(new_filter_wheel_id.to_string())
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::core::engine::Engine;

    #[test]
    fn cam_readouts_cache_filters_and_resets_on_camera_change() {
        let engine = Engine::new();

        // Events from cameras that are not selected are ignored
        engine.cur_devices.cache_cam_ccd_temp("other", 10.0);
        engine.cur_devices.cache_cam_cooler_pwr("other", 99.0);
        assert!(engine.cur_devices.cam_ccd_temp().is_none());
        assert!(engine.cur_devices.cam_cooler_pwr().is_none());

        engine.options.write().unwrap().cam.device_id = "dev1".into();
        engine.cur_devices.cache_cam_ccd_temp("dev1", 20.0);
        engine.cur_devices.cache_cam_cooler_pwr("dev1", 55.0);
        assert_eq!(engine.cur_devices.cam_ccd_temp(), Some(20.0));
        assert_eq!(engine.cur_devices.cam_cooler_pwr(), Some(55.0));

        // Switching the camera resets the previous camera's readouts
        engine.cur_devices.change_camera("dev2");
        assert!(engine.cur_devices.cam_ccd_temp().is_none());
        assert!(engine.cur_devices.cam_cooler_pwr().is_none());
    }
}
