use std::f64::consts::PI;

/// Maximum altitude of the view centre, in radians (+90°, zenith)
pub const MAX_ALT: f64 = PI / 2.0;

/// Minimum altitude of the view centre, in radians (-90°, nadir)
pub const MIN_ALT: f64 = -PI / 2.0;

/// Minimum viewpoint-space z retained by the renderer (120° from the view centre)
pub const MIN_VIEWPOINT_Z: f64 = -0.5;

/// Maximum magnification factor (zoom-in limit, mapped to mag 20.0 in `max_painted_star_mag`)
pub const MAX_MAG_FACTOR: f64 = 1000.0;

/// Minimum magnification factor (slightly below the default 1.0, mapped to mag 4.0 in `max_painted_star_mag`)
pub const MIN_MAG_FACTOR: f64 = 0.95;

/// Multiplicative magnification step per scroll notch (up: multiply, down: divide)
pub const MAG_FACTOR_STEP: f64 = 1.15;
