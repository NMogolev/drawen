//! Raycasting and triangle-accurate mesh picking.

use crate::math::Vec3;
use crate::mesh::Bounds;
use crate::scene::InstanceId;

const EPSILON: f32 = 1.0e-6;

/// A ray in 3D space with an origin and a unit direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    /// Starting point of the ray.
    pub origin: Vec3,
    /// Unit direction vector of the ray.
    pub direction: Vec3,
}

impl Ray {
    /// Creates a ray from `origin` along `direction` (normalized).
    #[must_use]
    pub fn new(origin: Vec3, direction: Vec3) -> Self {
        Self {
            origin,
            direction: direction.normalize_or_zero(),
        }
    }

    /// Returns the point along the ray at `distance` world units from
    /// [`Self::origin`].
    #[must_use]
    pub fn point_at(self, distance: f32) -> Vec3 {
        self.origin + self.direction * distance
    }

    /// Tests intersection with an axis-aligned [`Bounds`] box using the slab
    /// method.
    ///
    /// Returns the nearest non-negative distance along the ray (returning `0.0`
    /// when the ray starts inside the box), or `None` when the ray misses.
    #[must_use]
    pub fn intersect_bounds(self, bounds: Bounds) -> Option<f32> {
        let mut t_min = 0.0_f32;
        let mut t_max = f32::INFINITY;

        for (origin, dir, min, max) in [
            (self.origin.x, self.direction.x, bounds.min.x, bounds.max.x),
            (self.origin.y, self.direction.y, bounds.min.y, bounds.max.y),
            (self.origin.z, self.direction.z, bounds.min.z, bounds.max.z),
        ] {
            if dir.abs() <= EPSILON {
                if origin < min || origin > max {
                    return None;
                }
            } else {
                let inv = 1.0 / dir;
                let mut t1 = (min - origin) * inv;
                let mut t2 = (max - origin) * inv;
                if t1 > t2 {
                    core::mem::swap(&mut t1, &mut t2);
                }
                t_min = t_min.max(t1);
                t_max = t_max.min(t2);
                if t_min > t_max {
                    return None;
                }
            }
        }

        if t_max < 0.0 {
            return None;
        }
        Some(t_min)
    }

    /// Tests intersection with a triangle `(v0, v1, v2)` using the
    /// Möller–Trumbore algorithm.
    ///
    /// Back faces are ignored unless `double_sided` is `true`. Returns the
    /// non-negative ray parameter `t` on hit, or `None` on miss.
    #[must_use]
    pub fn intersect_triangle(
        self,
        v0: Vec3,
        v1: Vec3,
        v2: Vec3,
        double_sided: bool,
    ) -> Option<f32> {
        let edge1 = v1 - v0;
        let edge2 = v2 - v0;
        let p_vec = self.direction.cross(edge2);
        let det = edge1.dot(p_vec);
        if double_sided {
            if det.abs() <= EPSILON {
                return None;
            }
        } else if det <= EPSILON {
            return None;
        }
        let inv_det = 1.0 / det;
        let t_vec = self.origin - v0;
        let bary_u = t_vec.dot(p_vec) * inv_det;
        if !(0.0..=1.0).contains(&bary_u) {
            return None;
        }
        let q_vec = t_vec.cross(edge1);
        let bary_v = self.direction.dot(q_vec) * inv_det;
        if bary_v < 0.0 || bary_u + bary_v > 1.0 {
            return None;
        }
        let distance = edge2.dot(q_vec) * inv_det;
        if distance >= 0.0 && distance.is_finite() {
            Some(distance)
        } else {
            None
        }
    }
}

/// The closest intersection returned by [`crate::Scene::raycast`] or
/// [`crate::Scene::pick`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// Index of the hit [`crate::Instance`] in [`crate::Scene::instances`].
    pub instance_index: usize,
    /// Stable [`InstanceId`] of the hit instance, if one was assigned.
    pub instance_id: Option<InstanceId>,
    /// World-space distance from the ray origin to the hit point.
    pub distance: f32,
    /// World-space intersection point.
    pub point: Vec3,
    /// World-space unit geometric normal of the hit triangle (flipped toward
    /// the ray for double-sided hits).
    pub normal: Vec3,
    /// Zero-based triangle index within the hit mesh.
    pub triangle_index: usize,
}

#[cfg(test)]
mod tests {
    use super::Ray;
    use crate::camera::Camera;
    use crate::math::{Transform, Vec2, Vec3};
    use crate::mesh::Bounds;
    use crate::primitives;
    use crate::scene::{Color, Instance, InstanceId, Material, Scene};

    #[test]
    fn ray_intersects_bounds_and_misses_outside() {
        let bounds = Bounds::new(Vec3::splat(-1.0), Vec3::splat(1.0));
        let hit = Ray::new(Vec3::new(0.0, 0.0, 5.0), Vec3::NEG_Z).intersect_bounds(bounds);
        assert!((hit.expect("hits box") - 4.0).abs() <= 1.0e-5);
        assert!(
            Ray::new(Vec3::new(3.0, 0.0, 5.0), Vec3::NEG_Z)
                .intersect_bounds(bounds)
                .is_none()
        );
        // Ray starting inside returns 0.
        assert_eq!(
            Ray::new(Vec3::ZERO, Vec3::NEG_Z).intersect_bounds(bounds),
            Some(0.0)
        );
    }

    #[test]
    fn ray_triangle_intersection_respects_winding_and_double_sided() {
        let v0 = Vec3::new(-1.0, -1.0, 0.0);
        let v1 = Vec3::new(1.0, -1.0, 0.0);
        let v2 = Vec3::new(0.0, 1.0, 0.0);
        let front = Ray::new(Vec3::new(0.0, 0.0, 3.0), Vec3::NEG_Z);
        let back = Ray::new(Vec3::new(0.0, 0.0, -3.0), Vec3::Z);

        assert!(
            (front
                .intersect_triangle(v0, v1, v2, false)
                .expect("front hit")
                - 3.0)
                .abs()
                <= 1.0e-5
        );
        assert!(back.intersect_triangle(v0, v1, v2, false).is_none());
        assert!(
            (back
                .intersect_triangle(v0, v1, v2, true)
                .expect("double-sided hit")
                - 3.0)
                .abs()
                <= 1.0e-5
        );
    }

    #[test]
    fn scene_pick_returns_nearest_instance_id_for_perspective_and_ortho() {
        let mut scene = Scene::new();
        scene.add_instance(
            Instance::new(primitives::cube(1.0), Material::new(Color::WHITE))
                .with_id(InstanceId::new(1))
                .with_transform(Transform::from_translation(Vec3::new(0.0, 0.0, 1.0))),
        );
        scene.add_instance(
            Instance::new(primitives::cube(1.0), Material::new(Color::WHITE))
                .with_id(InstanceId::new(2))
                .with_transform(Transform::from_translation(Vec3::new(0.0, 0.0, -2.0))),
        );

        let persp = Camera::new(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO);
        let hit = scene
            .pick(&persp, Vec2::new(0.5, 0.5), 16.0 / 9.0)
            .expect("center hits near cube");
        assert_eq!(hit.instance_id, Some(InstanceId::new(1)));
        assert!((hit.distance - 3.5).abs() <= 1.0e-4);

        let ortho = Camera::orthographic(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, 4.0);
        let ortho_hit = scene
            .pick(&ortho, Vec2::new(0.5, 0.5), 1.0)
            .expect("ortho center hits near cube");
        assert_eq!(ortho_hit.instance_id, Some(InstanceId::new(1)));
        assert!((ortho_hit.distance - 3.5).abs() <= 1.0e-4);

        // Corner misses both cubes.
        assert!(scene.pick(&persp, Vec2::new(0.02, 0.02), 1.0).is_none());
    }
}
