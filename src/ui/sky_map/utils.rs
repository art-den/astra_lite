use std::f64::consts::PI;
use gtk::prelude::*;
use crate::{ui::gtk_utils::*, utils::math::linear_solve2, sky_math::math::*};
use super::consts::{MAX_ALT, MIN_ALT, MIN_VIEWPOINT_Z};

const SCREEN_PROJECTION_EPS: f64 = 1e-12;

pub struct Screen {
    pub rect:      Rect,
    pub tolerance: Rect,
    pub main_size: f64,
    pub center_x:  f64,
    pub center_y:  f64,
    // Used for both axes; monitor pixels are assumed square
    pub dpmm_x:    f64,
    pub font_size: f64,
}

impl Screen {
    pub fn new(da: &gtk::DrawingArea) -> Self {
        let da_size = da.allocation();
        let width = da_size.width() as f64;
        let height = da_size.height() as f64;
        let main_size = 0.5 * f64::max(width, height);

        let dpmm = get_widget_dpmm(da);

        let tolerance = Rect {
            left: -20.0 * dpmm.x,
            top: -20.0 * dpmm.y,
            right: width + 20.0 * dpmm.x,
            bottom: height + 20.0 * dpmm.y,
        };
        let rect = Rect {
            left: 0.0,
            top: 0.0,
            right: width,
            bottom: height,
        };
        Self {
            rect,
            tolerance,
            main_size,
            center_x: 0.5 * width,
            center_y: 0.5 * height,
            dpmm_x: dpmm.x,
            font_size: da.style_context().font(gtk::StateFlags::NORMAL).size() as _,
        }
    }

    pub fn rect(&self) -> &Rect {
        &self.rect
    }

    pub fn tolerance(&self) -> &Rect {
        &self.tolerance
    }

    pub fn dpmm_x(&self) -> f64 {
        self.dpmm_x
    }

    pub fn font_size(&self) -> f64 {
        self.font_size
    }

    pub fn sphere_to_screen(
        &self,
        pt:         &Point3D,
        mag_factor: f64
    ) -> Point2D {
        let pt = Point3D { x: pt.y, y: pt.x, z: pt.z };
        let mul = mag_factor * self.main_size / (pt.z + 1.0);
        let x = mul * pt.x + self.center_x;
        let y = -mul * pt.y + self.center_y;
        Point2D { x, y }
    }

    pub fn screen_to_sphere(
        &self,
        pt:         &Point2D,
        mag_factor: f64
    ) -> Option<Point3D> {
        if !f64::is_finite(self.main_size) || self.main_size <= 0.0 ||
            !f64::is_finite(mag_factor) || mag_factor <= 0.0 {
            return None;
        }
        let div = mag_factor * self.main_size;
        if !f64::is_finite(div) || div <= 0.0 {
            return None;
        }

        let x = (pt.x - self.center_x) / div;
        let y = (-pt.y + self.center_y) / div;
        if !f64::is_finite(x) || !f64::is_finite(y) {
            return None;
        }

        let r2 = x * x + y * y;
        let denom = 1.0 + r2;
        if !f64::is_finite(r2) || !f64::is_finite(denom) {
            return None;
        }

        let mut result = Point3D {
            x: 2.0 * y / denom,
            y: 2.0 * x / denom,
            z: (1.0 - r2) / denom,
        };
        if !f64::is_finite(result.x) ||
            !f64::is_finite(result.y) ||
            !f64::is_finite(result.z) {
            return None;
        }
        result = result.normalized()?;

        if result.z < MIN_VIEWPOINT_Z - SCREEN_PROJECTION_EPS {
            return None;
        }
        if result.z < MIN_VIEWPOINT_Z {
            result.z = MIN_VIEWPOINT_Z;
        }
        if result.z < 0.0 && result.z >= -SCREEN_PROJECTION_EPS {
            result.z = 0.0;
        }
        Some(result)
    }
}



#[derive(Default)]
pub struct SphereToScreenCvt {
    vp_rot_y: RotMatrix,
    vp_rot_x: RotMatrix,
    n_vp_rot_y: RotMatrix,
    n_vp_rot_x: RotMatrix,
}

impl SphereToScreenCvt {
    pub fn new(vp_crd: &HorizCoord) -> Self {
        let vp_rot_y   = RotMatrix::new(-vp_crd.alt);
        let vp_rot_x   = RotMatrix::new(-vp_crd.az);
        let n_vp_rot_y = RotMatrix::new(vp_crd.alt);
        let n_vp_rot_x = RotMatrix::new(vp_crd.az);

        Self { vp_rot_y, vp_rot_x, n_vp_rot_y, n_vp_rot_x }
    }

    pub fn apply_viewpoint(&self, pt: &Point3D) -> Point3D {
        let mut result = pt.clone();
        result.rotate_over_x_mat(&self.vp_rot_x);
        result.rotate_over_y_mat(&self.vp_rot_y);
        result
    }

    pub fn remove_viewpoint(&self, pt: &Point3D) -> Point3D {
        let mut pt = pt.clone();
        pt.rotate_over_y_mat(&self.n_vp_rot_y);
        pt.rotate_over_x_mat(&self.n_vp_rot_x);
        pt
    }
}

const DRAG_EPS: f64 = 1e-10;

fn normalize_angle(angle: f64) -> f64 {
    f64::atan2(f64::sin(angle), f64::cos(angle))
}

fn drag_points_equal(a: &Point3D, b: &Point3D) -> bool {
    f64::abs(a.x - b.x) <= DRAG_EPS &&
        f64::abs(a.y - b.y) <= DRAG_EPS &&
        f64::abs(a.z - b.z) <= DRAG_EPS
}

/// Solves the no-roll viewpoint that keeps `grabbed_pt` under the cursor.
/// Returns `None` for invalid vectors or when no exact solution exists within the altitude limits.
pub fn solve_drag_viewpoint(
    reference: &HorizCoord,
    grabbed_pt: &Point3D,
    target_pt: &Point3D,
) -> Option<HorizCoord> {
    let grabbed = grabbed_pt.normalized()?;
    let target = target_pt.normalized()?;
    let yz_radius = f64::hypot(grabbed.y, grabbed.z);
    let azimuths = if yz_radius == 0.0 {
        if f64::abs(target.y) > DRAG_EPS {
            return None;
        }
        [reference.az, reference.az]
    } else {
        let sin_beta = target.y / yz_radius;
        if f64::abs(sin_beta) > 1.0 + DRAG_EPS {
            return None;
        }
        let beta = f64::asin(f64::clamp(sin_beta, -1.0, 1.0));
        let phi = f64::atan2(grabbed.y, grabbed.z);
        [phi - beta, phi - (PI - beta)]
    };

    let mut best: Option<(f64, HorizCoord)> = None;
    for az in azimuths {
        let mut after_x = grabbed.clone();
        after_x.rotate_over_x_mat(&RotMatrix::new(-az));

        let xz_radius = f64::hypot(after_x.x, after_x.z);
        let target_xz_radius = f64::hypot(target.x, target.z);
        let alt = if xz_radius == 0.0 && target_xz_radius == 0.0 {
            reference.alt
        } else if xz_radius == 0.0 || target_xz_radius == 0.0 {
            continue;
        } else {
            f64::atan2(
                after_x.x * target.z - after_x.z * target.x,
                after_x.x * target.x + after_x.z * target.z,
            )
        };
        if alt < MIN_ALT - DRAG_EPS || alt > MAX_ALT + DRAG_EPS {
            continue;
        }

        let candidate = HorizCoord {
            az: normalize_angle(az),
            alt: f64::clamp(alt, MIN_ALT, MAX_ALT),
        };
        let projected = SphereToScreenCvt::new(&candidate).apply_viewpoint(&grabbed);
        if !drag_points_equal(&projected, &target) {
            continue;
        }

        let da = normalize_angle(candidate.az - reference.az);
        let dh = candidate.alt - reference.alt;
        let score = da * da + dh * dh;
        let replace = match &best {
            Some((best_score, _)) => score < *best_score,
            None => true,
        };
        if replace {
            best = Some((score, candidate));
        }
    }
    best.map(|(_, crd)| crd)
}

pub struct Rect {
    pub left:   f64,
    pub top:    f64,
    pub right:  f64,
    pub bottom: f64,
}

impl Rect {
    pub fn top_line(&self) -> Line2D {
        Line2D {
            pt1: Point2D { x: self.left, y: self.top },
            pt2: Point2D { x: self.right, y: self.top }
        }
    }

    pub fn bottom_line(&self) -> Line2D {
        Line2D {
            pt1: Point2D { x: self.left, y: self.bottom },
            pt2: Point2D { x: self.right, y: self.bottom }
        }
    }

    pub fn left_line(&self) -> Line2D {
        Line2D {
            pt1: Point2D { x: self.left, y: self.top },
            pt2: Point2D { x: self.left, y: self.bottom }
        }
    }

    pub fn right_line(&self) -> Line2D {
        Line2D {
            pt1: Point2D { x: self.right, y: self.top },
            pt2: Point2D { x: self.right, y: self.bottom }
        }
    }
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub struct Point2D {
    pub x: f64,
    pub y: f64,
}

impl Point2D {
    pub fn distance(pt1: &Point2D, pt2: &Point2D) -> f64 {
        let diff_x = pt1.x - pt2.x;
        let diff_y = pt1.y - pt2.y;
        f64::sqrt(diff_x * diff_x + diff_y * diff_y)
    }
}

pub struct Line2D {
    pub pt1: Point2D,
    pub pt2: Point2D,
}

impl Line2D {
    pub fn intersection(line1: &Line2D, line2: &Line2D) -> Option<Point2D> {
        let ax1 = line1.pt1.x;
        let bx1 = line1.pt2.x - line1.pt1.x;
        let ay1 = line1.pt1.y;
        let by1 = line1.pt2.y - line1.pt1.y;
        let ax2 = line2.pt1.x;
        let bx2 = line2.pt2.x - line2.pt1.x;
        let ay2 = line2.pt1.y;
        let by2 = line2.pt2.y - line2.pt1.y;

        let (t1, t2) = linear_solve2(
            bx1, -bx2, ax2 - ax1,
            by1, -by2, ay2 - ay1
        )?;

        if t1 < 0.0 || t1 > 1.0 || t2 < 0.0 || t2 > 1.0 {
            return None;
        }

        Some(Point2D {
            x: ax1 + bx1 * t1,
            y: ay1 + by1 * t1,
        })
    }
}

#[test]
fn test_2d_lines_intersection() {
    assert_eq!(
        Line2D::intersection(
            &Line2D {
                pt1: Point2D { x: -1.0, y: 0.0 },
                pt2: Point2D { x:  1.0, y: 0.0 },
            },
            &Line2D {
                pt1: Point2D { x: 0.0, y: -1.0 },
                pt2: Point2D { x: 0.0, y:  1.0 },
            }
        ),
        Some(Point2D{x: 0.0, y: 0.0})
    );

    assert_eq!(
        Line2D::intersection(
            &Line2D {
                pt1: Point2D { x: -1.0, y:  8.0 },
                pt2: Point2D { x:  4.0, y: -2.0 },
            },
            &Line2D {
                pt1: Point2D { x:  4.0, y:  5.0 },
                pt2: Point2D { x: -2.0, y: -4.0 },
            }
        ),
        Some(Point2D{x: 2.0, y: 2.0})
    );

    assert_eq!(
        Line2D::intersection(
            &Line2D {
                pt1: Point2D { x: 0.0, y: 8.0 },
                pt2: Point2D { x: 2.0, y: 3.0 },
            },
            &Line2D {
                pt1: Point2D { x: 3.0, y: 1.0 },
                pt2: Point2D { x: 2.0, y: 3.0 },
            }
        ),
        Some(Point2D{x: 2.0, y: 3.0})
    );

    assert_eq!(
        Line2D::intersection(
            &Line2D {
                pt1: Point2D { x: 0.0, y: 8.0 },
                pt2: Point2D { x: 2.0, y: 3.0 },
            },
            &Line2D {
                pt1: Point2D { x: 3.0, y: 1.0 },
                pt2: Point2D { x: 1.0, y: 5.0 },
            }
        ),
        Some(Point2D{x: 2.0, y: 3.0})
    );

    assert_eq!(
        Line2D::intersection(
            &Line2D {
                pt1: Point2D { x: 0.0, y: 8.0 },
                pt2: Point2D { x: 2.0, y: 3.0 },
            },
            &Line2D {
                pt1: Point2D { x: 3.0, y: 1.0 },
                pt2: Point2D { x: 2.0, y: 5.0 },
            }
        ),
        None
    );
}

#[cfg(test)]
fn projection_screen() -> Screen {
    Screen {
        rect: Rect { left: 0.0, top: 0.0, right: 1280.0, bottom: 800.0 },
        tolerance: Rect { left: -20.0, top: -20.0, right: 1300.0, bottom: 820.0 },
        main_size: 640.0,
        center_x: 640.0,
        center_y: 400.0,
        dpmm_x: 1.0,
        font_size: 12.0,
    }
}

#[cfg(test)]
fn assert_screen_round_trip(pt: &Point3D) {
    let screen = projection_screen();
    let projected = screen.sphere_to_screen(pt, 1.0);
    let restored = screen.screen_to_sphere(&projected, 1.0).unwrap();
    assert!(
        f64::abs(restored.x - pt.x) < 1e-8 &&
        f64::abs(restored.y - pt.y) < 1e-8 &&
        f64::abs(restored.z - pt.z) < 1e-8
    );
}

#[test]
fn test_screen_projection_negative_z_round_trip() {
    assert_screen_round_trip(&Point3D {
        x: 0.4854368932,
        y: 0.8737864078,
        z: -0.0291262136,
    });
}

#[test]
fn test_screen_edge_drag() {
    let screen = projection_screen();
    let initial = HorizCoord { az: 0.0, alt: degree_to_radian(21.31) };
    let start = Point2D { x: 1216.000000026368, y: 80.0 };
    let start_pt = screen.screen_to_sphere(&start, 1.0).unwrap();
    let grabbed = SphereToScreenCvt::new(&initial).remove_viewpoint(&start_pt);
    let target = screen.screen_to_sphere(&Point2D { x: 1200.0, y: 100.0 }, 1.0).unwrap();
    assert_drag_projection(&initial, &grabbed, &target);
}

#[test]
fn test_screen_projection_horizon_round_trip() {
    assert_screen_round_trip(&Point3D { x: 0.28, y: 0.96, z: 0.0 });
}

#[test]
fn test_screen_projection_domain() {
    let screen = projection_screen();
    let boundary = Point3D {
        x: 0.0,
        y: f64::sqrt(0.75),
        z: MIN_VIEWPOINT_Z,
    };
    let projected = screen.sphere_to_screen(&boundary, 1.0);
    let restored = screen.screen_to_sphere(&projected, 1.0).unwrap();
    assert!(f64::abs(restored.z - MIN_VIEWPOINT_Z) < 1e-8);

    let outside = Point3D {
        x: 0.0,
        y: f64::sqrt(1.0 - 0.51 * 0.51),
        z: -0.51,
    };
    let projected = screen.sphere_to_screen(&outside, 1.0);
    assert!(screen.screen_to_sphere(&projected, 1.0).is_none());
}

#[test]
fn test_screen_projection_rejects_invalid_input() {
    let mut screen = projection_screen();
    assert!(screen.screen_to_sphere(&Point2D { x: f64::NAN, y: 0.0 }, 1.0).is_none());

    screen.main_size = 0.0;
    assert!(screen.screen_to_sphere(&Point2D { x: 640.0, y: 400.0 }, 1.0).is_none());

    screen.main_size = 640.0;
    assert!(screen.screen_to_sphere(&Point2D { x: 640.0, y: 400.0 }, 0.0).is_none());
}

#[cfg(test)]
fn screen_vector(u: f64, w: f64) -> Point3D {
    let s = u * u + w * w;
    Point3D {
        x: 2.0 * w / (1.0 + s),
        y: 2.0 * u / (1.0 + s),
        z: (1.0 - s) / (1.0 + s),
    }
}

#[cfg(test)]
fn assert_drag_projection(
    reference: &HorizCoord,
    grabbed_pt: &Point3D,
    target_pt: &Point3D,
) -> HorizCoord {
    let solved = solve_drag_viewpoint(reference, grabbed_pt, target_pt).unwrap();
    let projected = SphereToScreenCvt::new(&solved).apply_viewpoint(grabbed_pt);
    assert!(
        f64::abs(projected.x - target_pt.x) < 1e-8 &&
        f64::abs(projected.y - target_pt.y) < 1e-8 &&
        f64::abs(projected.z - target_pt.z) < 1e-8
    );
    solved
}

#[test]
fn test_drag_solver_centered_horizontal_at_altitude() {
    let initial = HorizCoord { az: 0.0, alt: degree_to_radian(40.0) };
    let grabbed = initial.to_sphere_pt();
    let target = screen_vector(0.1, 0.0);
    assert_drag_projection(&initial, &grabbed, &target);
}

#[test]
fn test_drag_solver_off_center_diagonal() {
    let initial = HorizCoord {
        az: degree_to_radian(40.11),
        alt: degree_to_radian(40.0),
    };
    let initial_view_pt = screen_vector(0.2, 0.1);
    let grabbed = SphereToScreenCvt::new(&initial).remove_viewpoint(&initial_view_pt);
    let target = screen_vector(0.3, 0.2);
    assert_drag_projection(&initial, &grabbed, &target);
}

#[test]
fn test_drag_solver_no_motion_preserves_view() {
    let initial = HorizCoord { az: PI - 0.01, alt: 0.3 };
    let view_pt = screen_vector(0.2, -0.1);
    let grabbed = SphereToScreenCvt::new(&initial).remove_viewpoint(&view_pt);
    let solved = assert_drag_projection(&initial, &grabbed, &view_pt);
    assert!(f64::abs(normalize_angle(solved.az - initial.az)) < 1e-8);
    assert!(f64::abs(solved.alt - initial.alt) < 1e-8);
}

#[test]
fn test_drag_solver_rejects_unreachable_target() {
    let reference = HorizCoord { az: 0.0, alt: 0.0 };
    let grabbed = Point3D { x: 1.0, y: 0.0, z: 0.0 };
    let target = Point3D { x: 0.0, y: 1.0, z: 0.0 };
    assert!(solve_drag_viewpoint(&reference, &grabbed, &target).is_none());
}

#[test]
fn test_drag_solver_rejects_altitude_outside_limits() {
    let initial = HorizCoord { az: 0.0, alt: degree_to_radian(40.0) };
    let grabbed = initial.to_sphere_pt();
    let target = screen_vector(0.0, -0.5);
    assert!(solve_drag_viewpoint(&initial, &grabbed, &target).is_none());
}

#[test]
fn test_drag_reanchor_allows_continuation() {
    let initial = HorizCoord { az: 0.0, alt: degree_to_radian(40.0) };
    let grabbed = initial.to_sphere_pt();
    let unreachable = screen_vector(0.0, -0.5);
    assert!(solve_drag_viewpoint(&initial, &grabbed, &unreachable).is_none());

    let reanchored = SphereToScreenCvt::new(&initial).remove_viewpoint(&unreachable);
    let solved = assert_drag_projection(&initial, &reanchored, &unreachable);
    assert!(f64::abs(normalize_angle(solved.az - initial.az)) < 1e-8);
    assert!(f64::abs(solved.alt - initial.alt) < 1e-8);

    let next_target = screen_vector(0.0, -0.4);
    assert_drag_projection(&solved, &reanchored, &next_target);
}
