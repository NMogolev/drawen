//! Perspective and orthographic cameras with an orbit-friendly constructor.

use crate::math::{Mat4, Vec2, Vec3};
use crate::ray::Ray;

const DEFAULT_VERTICAL_FOV: f32 = core::f32::consts::PI / 3.0;
const DEFAULT_NEAR: f32 = 0.1;
const DEFAULT_FAR: f32 = 1_000.0;

/// How a [`Camera`] projects 3D view space onto the viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Projection {
    /// Perspective projection with a vertical field of view in radians.
    Perspective {
        /// Vertical field of view in radians, in `(0, pi)`.
        vertical_fov: f32,
    },
    /// Orthographic projection with a constant vertical span in world units.
    ///
    /// Horizontal span scales with the viewport aspect ratio, so shapes keep
    /// their proportions without perspective foreshortening.
    Orthographic {
        /// Full height of the view volume in world units.
        vertical_size: f32,
    },
}

/// A right-handed perspective or orthographic camera.
///
/// The camera looks from `position` toward `target` with `up` as the preferred
/// vertical axis. The default projection is perspective with a 60-degree
/// vertical field of view and clip range `0.1..=1000`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    position: Vec3,
    target: Vec3,
    up: Vec3,
    projection: Projection,
    near: f32,
    far: f32,
}

impl Camera {
    /// Creates a perspective camera at `position` looking at `target`.
    #[must_use]
    pub const fn new(position: Vec3, target: Vec3) -> Self {
        Self {
            position,
            target,
            up: Vec3::Y,
            projection: Projection::Perspective {
                vertical_fov: DEFAULT_VERTICAL_FOV,
            },
            near: DEFAULT_NEAR,
            far: DEFAULT_FAR,
        }
    }

    /// Creates an orthographic camera at `position` looking at `target`.
    ///
    /// `vertical_size` is the full height of the view volume in world units;
    /// the horizontal span is `vertical_size * aspect`.
    ///
    /// # Panics
    ///
    /// Panics when `vertical_size` is not finite and positive.
    #[must_use]
    pub fn orthographic(position: Vec3, target: Vec3, vertical_size: f32) -> Self {
        Self::new(position, target).with_orthographic(vertical_size)
    }

    /// Creates a camera orbiting `target` at `distance`.
    ///
    /// `yaw` rotates around the Y axis and `pitch` moves the camera above or
    /// below the target. Both angles are in radians. A pitch of zero places the
    /// camera on the positive Z axis.
    ///
    /// # Panics
    ///
    /// Panics when `distance` is not finite and positive, or when either angle
    /// is not finite.
    #[must_use]
    pub fn orbiting(target: Vec3, distance: f32, yaw: f32, pitch: f32) -> Self {
        assert!(
            distance.is_finite() && distance > 0.0,
            "orbit distance must be finite and positive"
        );
        assert!(
            yaw.is_finite() && pitch.is_finite(),
            "orbit angles must be finite"
        );
        let horizontal = pitch.cos();
        let offset = Vec3::new(horizontal * yaw.sin(), pitch.sin(), horizontal * yaw.cos());
        Self::new(target + offset * distance, target)
    }

    /// Returns this camera with a different up axis.
    #[must_use]
    pub const fn with_up(mut self, up: Vec3) -> Self {
        self.up = up;
        self
    }

    /// Returns this camera at a different position.
    #[must_use]
    pub const fn with_position(mut self, position: Vec3) -> Self {
        self.position = position;
        self
    }

    /// Returns this camera looking at a different target.
    #[must_use]
    pub const fn with_target(mut self, target: Vec3) -> Self {
        self.target = target;
        self
    }

    /// Returns this camera with a perspective vertical field of view in radians.
    ///
    /// # Panics
    ///
    /// Panics when `radians` is not finite or not in `(0, pi)`.
    #[must_use]
    pub fn with_vertical_fov(mut self, radians: f32) -> Self {
        assert!(
            radians.is_finite() && radians > 0.0 && radians < core::f32::consts::PI,
            "camera field of view must be finite and between zero and pi"
        );
        self.projection = Projection::Perspective {
            vertical_fov: radians,
        };
        self
    }

    /// Returns this camera with a perspective vertical field of view in degrees.
    ///
    /// # Panics
    ///
    /// Panics when `degrees` is not finite or not in `(0, 180)`.
    #[must_use]
    pub fn with_vertical_fov_degrees(self, degrees: f32) -> Self {
        self.with_vertical_fov(degrees.to_radians())
    }

    /// Switches this camera to orthographic projection with `vertical_size`
    /// world units visible from bottom to top.
    ///
    /// # Panics
    ///
    /// Panics when `vertical_size` is not finite and positive.
    #[must_use]
    pub fn with_orthographic(mut self, vertical_size: f32) -> Self {
        assert!(
            vertical_size.is_finite() && vertical_size > 0.0,
            "orthographic vertical size must be finite and positive"
        );
        self.projection = Projection::Orthographic { vertical_size };
        self
    }

    /// Switches this camera to perspective projection with `vertical_fov` in
    /// radians.
    ///
    /// # Panics
    ///
    /// Panics when `vertical_fov` is not finite or not in `(0, pi)`.
    #[must_use]
    pub fn with_perspective(self, vertical_fov: f32) -> Self {
        self.with_vertical_fov(vertical_fov)
    }

    /// Returns this camera with a new [`Projection`].
    ///
    /// # Panics
    ///
    /// Panics when the projection parameters are invalid.
    #[must_use]
    pub fn with_projection(self, projection: Projection) -> Self {
        match projection {
            Projection::Perspective { vertical_fov } => self.with_vertical_fov(vertical_fov),
            Projection::Orthographic { vertical_size } => self.with_orthographic(vertical_size),
        }
    }

    /// Returns this camera with new clip planes.
    ///
    /// Perspective cameras require `0 < near < far`; orthographic cameras
    /// require finite `near < far`.
    ///
    /// # Panics
    ///
    /// Panics when the planes are not finite or violate the ordering rules.
    #[must_use]
    pub fn with_clip_planes(mut self, near: f32, far: f32) -> Self {
        assert!(
            near.is_finite() && far.is_finite() && far > near,
            "camera clip planes must be finite and satisfy near < far"
        );
        if matches!(self.projection, Projection::Perspective { .. }) {
            assert!(near > 0.0, "perspective camera near plane must be positive");
        }
        self.near = near;
        self.far = far;
        self
    }

    /// Returns the camera position.
    #[must_use]
    pub const fn position(self) -> Vec3 {
        self.position
    }

    /// Returns the point the camera looks at.
    #[must_use]
    pub const fn target(self) -> Vec3 {
        self.target
    }

    /// Returns the preferred up axis.
    #[must_use]
    pub const fn up(self) -> Vec3 {
        self.up
    }

    /// Returns the active [`Projection`].
    #[must_use]
    pub const fn projection(self) -> Projection {
        self.projection
    }

    /// Returns whether this camera uses orthographic projection.
    #[must_use]
    pub const fn is_orthographic(self) -> bool {
        matches!(self.projection, Projection::Orthographic { .. })
    }

    /// Returns the orthographic vertical span, or `None` for perspective
    /// cameras.
    #[must_use]
    pub const fn orthographic_size(self) -> Option<f32> {
        match self.projection {
            Projection::Orthographic { vertical_size } => Some(vertical_size),
            Projection::Perspective { .. } => None,
        }
    }

    /// Returns the vertical field of view in radians.
    ///
    /// For orthographic cameras this returns the default perspective FOV.
    #[must_use]
    pub const fn vertical_fov(self) -> f32 {
        match self.projection {
            Projection::Perspective { vertical_fov } => vertical_fov,
            Projection::Orthographic { .. } => DEFAULT_VERTICAL_FOV,
        }
    }

    /// Returns the near clip distance.
    #[must_use]
    pub const fn near(self) -> f32 {
        self.near
    }

    /// Returns the far clip distance.
    #[must_use]
    pub const fn far(self) -> f32 {
        self.far
    }

    /// Returns the distance from the camera to its target.
    #[must_use]
    pub fn distance(self) -> f32 {
        self.position.distance(self.target)
    }

    /// Returns the view matrix.
    #[must_use]
    pub fn view_matrix(self) -> Mat4 {
        Mat4::look_at(self.position, self.target, self.up)
    }

    /// Returns the projection matrix for `aspect`.
    ///
    /// # Panics
    ///
    /// Panics when `aspect` is not finite and positive.
    #[must_use]
    pub fn projection_matrix(self, aspect: f32) -> Mat4 {
        assert!(
            aspect.is_finite() && aspect > 0.0,
            "camera aspect ratio must be finite and positive"
        );
        match self.projection {
            Projection::Perspective { vertical_fov } => {
                Mat4::perspective(vertical_fov, aspect, self.near, self.far)
            }
            Projection::Orthographic { vertical_size } => {
                let half_height = vertical_size * 0.5;
                let half_width = half_height * aspect;
                Mat4::orthographic(
                    -half_width,
                    half_width,
                    -half_height,
                    half_height,
                    self.near,
                    self.far,
                )
            }
        }
    }

    /// Returns the combined projection and view matrix.
    ///
    /// # Panics
    ///
    /// Panics when `aspect` is not finite and positive.
    #[must_use]
    pub fn view_projection(self, aspect: f32) -> Mat4 {
        self.projection_matrix(aspect) * self.view_matrix()
    }

    /// Extracts the six view-frustum clip planes for `aspect`.
    ///
    /// # Panics
    ///
    /// Panics when `aspect` is not finite and positive.
    #[must_use]
    pub fn frustum(self, aspect: f32) -> Frustum {
        Frustum::from_view_projection(self.view_projection(aspect))
    }

    /// Returns a world-space [`Ray`] passing through normalized viewport
    /// coordinates `uv` (`(0, 0)` top-left, `(1, 1)` bottom-right) for a
    /// viewport with `aspect = width / height`.
    ///
    /// Works for both perspective and orthographic projections.
    ///
    /// # Panics
    ///
    /// Panics when `aspect` is not finite and positive.
    #[must_use]
    pub fn ray_from_viewport(self, uv: Vec2, aspect: f32) -> Ray {
        assert!(
            aspect.is_finite() && aspect > 0.0,
            "camera aspect ratio must be finite and positive"
        );
        let ndc_x = uv.x * 2.0 - 1.0;
        let ndc_y = 1.0 - uv.y * 2.0;
        let forward = (self.target - self.position)
            .try_normalize()
            .unwrap_or(Vec3::NEG_Z);
        let right = forward.cross(self.up).try_normalize().unwrap_or(Vec3::X);
        let cam_up = right.cross(forward);

        match self.projection {
            Projection::Perspective { vertical_fov } => {
                let tan_half = (vertical_fov * 0.5).tan();
                let direction =
                    forward + right * (ndc_x * aspect * tan_half) + cam_up * (ndc_y * tan_half);
                Ray::new(self.position, direction)
            }
            Projection::Orthographic { vertical_size } => {
                let half_height = vertical_size * 0.5;
                let half_width = half_height * aspect;
                let origin =
                    self.position + right * (ndc_x * half_width) + cam_up * (ndc_y * half_height);
                Ray::new(origin, forward)
            }
        }
    }

    /// Returns whether every camera parameter is finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.position.is_finite() && self.target.is_finite() && self.up.is_finite()
    }
}

impl Default for Camera {
    fn default() -> Self {
        Self::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO)
    }
}

/// A six-plane view frustum in world space, used for bounds culling.
///
/// Each plane is stored as `(nx, ny, nz, d)` where points inside the frustum
/// satisfy `nx * x + ny * y + nz * z + d >= 0`. Planes follow `CubeX` / `wgpu`
/// clip depth (`0.0 <= z_clip <= w_clip`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frustum {
    planes: [crate::math::Vec4; 6],
}

impl Frustum {
    /// Extracts the six frustum planes (left, right, bottom, top, near, far)
    /// from a combined view-projection matrix.
    #[must_use]
    pub fn from_view_projection(vp: Mat4) -> Self {
        let row = |r: usize| -> crate::math::Vec4 {
            let c0 = vp.col(0);
            let c1 = vp.col(1);
            let c2 = vp.col(2);
            let c3 = vp.col(3);
            match r {
                0 => crate::math::Vec4::new(c0.x, c1.x, c2.x, c3.x),
                1 => crate::math::Vec4::new(c0.y, c1.y, c2.y, c3.y),
                2 => crate::math::Vec4::new(c0.z, c1.z, c2.z, c3.z),
                _ => crate::math::Vec4::new(c0.w, c1.w, c2.w, c3.w),
            }
        };
        let r0 = row(0);
        let r1 = row(1);
        let r2 = row(2);
        let r3 = row(3);

        let normalize = |p: crate::math::Vec4| -> crate::math::Vec4 {
            let len = (p.x * p.x + p.y * p.y + p.z * p.z).sqrt();
            if len > 1.0e-8 {
                crate::math::Vec4::new(p.x / len, p.y / len, p.z / len, p.w / len)
            } else {
                p
            }
        };

        Self {
            planes: [
                normalize(r3 + r0), // left:   x >= -w
                normalize(r3 - r0), // right:  x <=  w
                normalize(r3 + r1), // bottom: y >= -w
                normalize(r3 - r1), // top:    y <=  w
                normalize(r2),      // near:   z >=  0 (wgpu 0..1 depth)
                normalize(r3 - r2), // far:    z <=  w
            ],
        }
    }

    /// Returns whether the world-space axis-aligned bounding box `bounds`
    /// intersects or lies inside the frustum.
    #[must_use]
    pub fn intersects_bounds(self, bounds: crate::mesh::Bounds) -> bool {
        for plane in self.planes {
            let px = if plane.x >= 0.0 {
                bounds.max.x
            } else {
                bounds.min.x
            };
            let py = if plane.y >= 0.0 {
                bounds.max.y
            } else {
                bounds.min.y
            };
            let pz = if plane.z >= 0.0 {
                bounds.max.z
            } else {
                bounds.min.z
            };
            if plane.x * px + plane.y * py + plane.z * pz + plane.w < 0.0 {
                return false;
            }
        }
        true
    }

    /// Returns whether a local-space `bounds` transformed by `transform`
    /// intersects or lies inside the frustum.
    #[must_use]
    pub fn intersects_transformed_bounds(
        self,
        bounds: crate::mesh::Bounds,
        transform: crate::math::Transform,
    ) -> bool {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for x in [bounds.min.x, bounds.max.x] {
            for y in [bounds.min.y, bounds.max.y] {
                for z in [bounds.min.z, bounds.max.z] {
                    let corner = transform.transform_point(Vec3::new(x, y, z));
                    min = min.min(corner);
                    max = max.max(corner);
                }
            }
        }
        if !min.is_finite() || !max.is_finite() {
            return true;
        }
        self.intersects_bounds(crate::mesh::Bounds::new(min, max))
    }
}

#[cfg(test)]
mod tests {
    use super::Camera;
    use crate::math::Vec3;
    use core::f32::consts::FRAC_PI_2;

    #[test]
    fn orbit_constructor_keeps_the_requested_distance() {
        let camera = Camera::orbiting(Vec3::ZERO, 5.0, 0.0, 0.0);
        assert!((camera.position().z - 5.0).abs() <= 1.0e-5);
        assert!((camera.distance() - 5.0).abs() <= 1.0e-5);
    }

    #[test]
    fn view_matrix_places_the_target_ahead_of_the_camera() {
        let camera = Camera::new(Vec3::new(2.0, 3.0, 4.0), Vec3::ZERO);
        let target = camera.view_matrix().transform_point(Vec3::ZERO);
        assert!(target.z < 0.0);
        assert!(target.x.abs() <= 1.0e-5);
        assert!(target.y.abs() <= 1.0e-5);
    }

    #[test]
    fn pitch_moves_the_camera_above_the_target() {
        let camera = Camera::orbiting(Vec3::ZERO, 5.0, 0.0, FRAC_PI_2);
        assert!((camera.position().y - 5.0).abs() <= 1.0e-5);
        assert!(camera.position().z.abs() <= 1.0e-5);
    }

    #[test]
    fn field_of_view_degrees_are_converted() {
        let camera = Camera::default().with_vertical_fov_degrees(90.0);
        assert!((camera.vertical_fov() - FRAC_PI_2).abs() <= 1.0e-5);
    }

    #[test]
    fn orthographic_projection_preserves_size_across_depth() {
        use super::Projection;
        let camera = Camera::orthographic(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, 4.0);
        assert!(camera.is_orthographic());
        assert_eq!(camera.orthographic_size(), Some(4.0));
        assert_eq!(
            camera.projection(),
            Projection::Orthographic { vertical_size: 4.0 }
        );
        let vp = camera.view_projection(2.0);
        let near_point = vp.transform_point(Vec3::new(2.0, 1.0, 5.0));
        let far_point = vp.transform_point(Vec3::new(2.0, 1.0, -5.0));
        assert!((near_point.x / near_point.w - 0.5).abs() <= 1.0e-5);
        assert!((far_point.x / far_point.w - 0.5).abs() <= 1.0e-5);
        assert!((near_point.y / near_point.w - 0.5).abs() <= 1.0e-5);
        assert!((far_point.y / far_point.w - 0.5).abs() <= 1.0e-5);
        assert!(far_point.z > near_point.z);
    }
}
