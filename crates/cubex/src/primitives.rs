//! Built-in meshes: cube, plane, sphere, cylinder, cone, torus, capsule, and grid.

use core::f32::consts::{FRAC_PI_2, PI, TAU};

use crate::math::{Vec2, Vec3};
use crate::mesh::{Mesh, Vertex};

/// Creates an axis-aligned cube centered at the origin.
///
/// The cube has separate vertices per face, so its normals stay flat.
///
/// # Panics
///
/// Panics when `size` is not finite and positive.
#[must_use]
pub fn cube(size: f32) -> Mesh {
    assert!(
        size.is_finite() && size > 0.0,
        "cube size must be finite and positive"
    );
    let half = size * 0.5;
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);
    let faces = [
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
        (Vec3::X, Vec3::NEG_Z, Vec3::Y),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Y, Vec3::X, Vec3::NEG_Z),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
    ];
    for (normal, right, up) in faces {
        let center = normal * half;
        push_quad(
            &mut vertices,
            &mut indices,
            [
                center - right * half - up * half,
                center + right * half - up * half,
                center + right * half + up * half,
                center - right * half + up * half,
            ],
            normal,
        );
    }
    Mesh::new(vertices, indices).expect("cube indices are generated in bounds")
}

/// Creates a square plane on the XZ axis facing positive Y.
///
/// # Panics
///
/// Panics when `size` is not finite and positive.
#[must_use]
pub fn plane(size: f32) -> Mesh {
    assert!(
        size.is_finite() && size > 0.0,
        "plane size must be finite and positive"
    );
    let half = size * 0.5;
    let mut vertices = Vec::with_capacity(4);
    let mut indices = Vec::with_capacity(6);
    push_quad(
        &mut vertices,
        &mut indices,
        [
            Vec3::new(-half, 0.0, half),
            Vec3::new(half, 0.0, half),
            Vec3::new(half, 0.0, -half),
            Vec3::new(-half, 0.0, -half),
        ],
        Vec3::Y,
    );
    Mesh::new(vertices, indices).expect("plane indices are generated in bounds")
}

/// Creates a UV sphere centered at the origin.
///
/// `segments` is the number of divisions around the Y axis and `rings` is the
/// number of divisions from pole to pole.
///
/// # Panics
///
/// Panics when `radius` is not finite and positive, when `segments` is less
/// than three, or when `rings` is less than two.
#[must_use]
pub fn sphere(radius: f32, segments: u32, rings: u32) -> Mesh {
    assert!(
        radius.is_finite() && radius > 0.0,
        "sphere radius must be finite and positive"
    );
    assert!(segments >= 3, "a sphere needs at least three segments");
    assert!(rings >= 2, "a sphere needs at least two rings");

    let row = segments + 1;
    let mut vertices = Vec::with_capacity(
        usize::try_from((rings + 1) * row).expect("sphere vertex count fits in memory"),
    );
    for ring in 0..=rings {
        #[allow(clippy::cast_precision_loss)]
        let vertical = ring as f32 / rings as f32;
        let theta = vertical * PI;
        let (sin_theta, cos_theta) = theta.sin_cos();
        for segment in 0..=segments {
            #[allow(clippy::cast_precision_loss)]
            let horizontal = segment as f32 / segments as f32;
            let phi = horizontal * TAU;
            let (sin_phi, cos_phi) = phi.sin_cos();
            let normal = Vec3::new(sin_theta * cos_phi, cos_theta, sin_theta * sin_phi);
            vertices.push(
                Vertex::new(normal * radius, normal).with_uv(Vec2::new(horizontal, vertical)),
            );
        }
    }

    let mut indices = Vec::with_capacity(
        usize::try_from(rings * segments * 6).expect("sphere index count fits in memory"),
    );
    for ring in 0..rings {
        for segment in 0..segments {
            let top_left = ring * row + segment;
            let top_right = top_left + 1;
            let bottom_left = top_left + row;
            let bottom_right = bottom_left + 1;
            if ring != 0 {
                indices.extend_from_slice(&[top_left, top_right, bottom_left]);
            }
            if ring + 1 != rings {
                indices.extend_from_slice(&[top_right, bottom_right, bottom_left]);
            }
        }
    }

    Mesh::new(vertices, indices).expect("sphere indices are generated in bounds")
}

/// Creates a capped cylinder centered at the origin along the Y axis.
///
/// The side wall uses smooth radial normals while the top and bottom caps use
/// separate vertices with flat `+Y` and `-Y` normals.
///
/// # Panics
///
/// Panics when `radius` or `height` is not finite and positive, or when
/// `segments` is less than three.
#[must_use]
pub fn cylinder(radius: f32, height: f32, segments: u32) -> Mesh {
    assert!(
        radius.is_finite() && radius > 0.0,
        "cylinder radius must be finite and positive"
    );
    assert!(
        height.is_finite() && height > 0.0,
        "cylinder height must be finite and positive"
    );
    assert!(segments >= 3, "a cylinder needs at least three segments");

    let half_height = height * 0.5;
    let side_verts = (segments + 1) * 2;
    let cap_verts = (segments + 2) * 2;
    let mut vertices = Vec::with_capacity(
        usize::try_from(side_verts + cap_verts).expect("cylinder vertex count fits in memory"),
    );
    let mut indices = Vec::with_capacity(
        usize::try_from(segments * 12).expect("cylinder index count fits in memory"),
    );

    // Side wall
    for segment in 0..=segments {
        #[allow(clippy::cast_precision_loss)]
        let u = segment as f32 / segments as f32;
        let (sin_phi, cos_phi) = (u * TAU).sin_cos();
        let normal = Vec3::new(cos_phi, 0.0, sin_phi);
        vertices.push(
            Vertex::new(
                Vec3::new(radius * cos_phi, half_height, radius * sin_phi),
                normal,
            )
            .with_uv(Vec2::new(u, 0.0)),
        );
        vertices.push(
            Vertex::new(
                Vec3::new(radius * cos_phi, -half_height, radius * sin_phi),
                normal,
            )
            .with_uv(Vec2::new(u, 1.0)),
        );
    }
    for segment in 0..segments {
        let top_left = segment * 2;
        let bottom_left = top_left + 1;
        let top_right = top_left + 2;
        let bottom_right = top_left + 3;
        indices.extend_from_slice(&[
            top_left,
            top_right,
            bottom_left,
            top_right,
            bottom_right,
            bottom_left,
        ]);
    }

    // Top cap (+Y)
    let top_center = u32::try_from(vertices.len()).expect("cylinder vertex count fits in u32");
    vertices.push(Vertex::new(Vec3::new(0.0, half_height, 0.0), Vec3::Y).with_uv(Vec2::splat(0.5)));
    let top_ring = top_center + 1;
    for segment in 0..=segments {
        #[allow(clippy::cast_precision_loss)]
        let u = segment as f32 / segments as f32;
        let (sin_phi, cos_phi) = (u * TAU).sin_cos();
        vertices.push(
            Vertex::new(
                Vec3::new(radius * cos_phi, half_height, radius * sin_phi),
                Vec3::Y,
            )
            .with_uv(Vec2::new(cos_phi * 0.5 + 0.5, sin_phi * 0.5 + 0.5)),
        );
    }
    for segment in 0..segments {
        indices.extend_from_slice(&[top_center, top_ring + segment + 1, top_ring + segment]);
    }

    // Bottom cap (-Y)
    let bottom_center = u32::try_from(vertices.len()).expect("cylinder vertex count fits in u32");
    vertices.push(
        Vertex::new(Vec3::new(0.0, -half_height, 0.0), Vec3::NEG_Y).with_uv(Vec2::splat(0.5)),
    );
    let bottom_ring = bottom_center + 1;
    for segment in 0..=segments {
        #[allow(clippy::cast_precision_loss)]
        let u = segment as f32 / segments as f32;
        let (sin_phi, cos_phi) = (u * TAU).sin_cos();
        vertices.push(
            Vertex::new(
                Vec3::new(radius * cos_phi, -half_height, radius * sin_phi),
                Vec3::NEG_Y,
            )
            .with_uv(Vec2::new(cos_phi * 0.5 + 0.5, 0.5 - sin_phi * 0.5)),
        );
    }
    for segment in 0..segments {
        indices.extend_from_slice(&[
            bottom_center,
            bottom_ring + segment,
            bottom_ring + segment + 1,
        ]);
    }

    Mesh::new(vertices, indices).expect("cylinder indices are generated in bounds")
}

/// Creates a capped cone centered at the origin along the Y axis, with its
/// apex at `+height / 2` and its base at `-height / 2`.
///
/// # Panics
///
/// Panics when `radius` or `height` is not finite and positive, or when
/// `segments` is less than three.
#[must_use]
pub fn cone(radius: f32, height: f32, segments: u32) -> Mesh {
    assert!(
        radius.is_finite() && radius > 0.0,
        "cone radius must be finite and positive"
    );
    assert!(
        height.is_finite() && height > 0.0,
        "cone height must be finite and positive"
    );
    assert!(segments >= 3, "a cone needs at least three segments");

    let half_height = height * 0.5;
    let mut vertices = Vec::with_capacity(
        usize::try_from(segments * 3 + segments + 2).expect("cone vertex count fits in memory"),
    );
    let mut indices =
        Vec::with_capacity(usize::try_from(segments * 6).expect("cone index count fits in memory"));

    // Side wall: one apex vertex per segment so normals match the slant angle
    // cleanly around the tip.
    let base_start = segments;
    for segment in 0..segments {
        #[allow(clippy::cast_precision_loss)]
        let mid_u = (segment as f32 + 0.5) / segments as f32;
        let (sin_phi, cos_phi) = (mid_u * TAU).sin_cos();
        let normal = Vec3::new(height * cos_phi, radius, height * sin_phi).normalize_or_zero();
        vertices.push(
            Vertex::new(Vec3::new(0.0, half_height, 0.0), normal).with_uv(Vec2::new(mid_u, 0.0)),
        );
    }
    for segment in 0..=segments {
        #[allow(clippy::cast_precision_loss)]
        let u = segment as f32 / segments as f32;
        let (sin_phi, cos_phi) = (u * TAU).sin_cos();
        let normal = Vec3::new(height * cos_phi, radius, height * sin_phi).normalize_or_zero();
        vertices.push(
            Vertex::new(
                Vec3::new(radius * cos_phi, -half_height, radius * sin_phi),
                normal,
            )
            .with_uv(Vec2::new(u, 1.0)),
        );
    }
    for segment in 0..segments {
        indices.extend_from_slice(&[segment, base_start + segment + 1, base_start + segment]);
    }

    // Bottom cap (-Y)
    let bottom_center = u32::try_from(vertices.len()).expect("cone vertex count fits in u32");
    vertices.push(
        Vertex::new(Vec3::new(0.0, -half_height, 0.0), Vec3::NEG_Y).with_uv(Vec2::splat(0.5)),
    );
    let bottom_ring = bottom_center + 1;
    for segment in 0..=segments {
        #[allow(clippy::cast_precision_loss)]
        let u = segment as f32 / segments as f32;
        let (sin_phi, cos_phi) = (u * TAU).sin_cos();
        vertices.push(
            Vertex::new(
                Vec3::new(radius * cos_phi, -half_height, radius * sin_phi),
                Vec3::NEG_Y,
            )
            .with_uv(Vec2::new(cos_phi * 0.5 + 0.5, 0.5 - sin_phi * 0.5)),
        );
    }
    for segment in 0..segments {
        indices.extend_from_slice(&[
            bottom_center,
            bottom_ring + segment,
            bottom_ring + segment + 1,
        ]);
    }

    Mesh::new(vertices, indices).expect("cone indices are generated in bounds")
}

/// Creates a torus centered at the origin in the XZ plane with its hole along
/// the Y axis.
///
/// `major_radius` is the distance from the origin to the center of the tube,
/// and `minor_radius` is the radius of the tube itself.
///
/// # Panics
///
/// Panics when either radius is not finite and positive, or when either
/// segment count is less than three.
#[must_use]
pub fn torus(
    major_radius: f32,
    minor_radius: f32,
    major_segments: u32,
    minor_segments: u32,
) -> Mesh {
    assert!(
        major_radius.is_finite() && major_radius > 0.0,
        "torus major radius must be finite and positive"
    );
    assert!(
        minor_radius.is_finite() && minor_radius > 0.0,
        "torus minor radius must be finite and positive"
    );
    assert!(
        major_segments >= 3,
        "a torus needs at least three major segments"
    );
    assert!(
        minor_segments >= 3,
        "a torus needs at least three minor segments"
    );

    let ring_stride = minor_segments + 1;
    let mut vertices = Vec::with_capacity(
        usize::try_from((major_segments + 1) * ring_stride)
            .expect("torus vertex count fits in memory"),
    );
    let mut indices = Vec::with_capacity(
        usize::try_from(major_segments * minor_segments * 6)
            .expect("torus index count fits in memory"),
    );

    for major in 0..=major_segments {
        #[allow(clippy::cast_precision_loss)]
        let u = major as f32 / major_segments as f32;
        let (sin_phi, cos_phi) = (u * TAU).sin_cos();
        let radial = Vec3::new(cos_phi, 0.0, sin_phi);
        for minor in 0..=minor_segments {
            #[allow(clippy::cast_precision_loss)]
            let v = minor as f32 / minor_segments as f32;
            let (sin_theta, cos_theta) = (v * TAU).sin_cos();
            let normal = radial * cos_theta + Vec3::Y * sin_theta;
            let position = radial * (major_radius + minor_radius * cos_theta)
                + Vec3::Y * (minor_radius * sin_theta);
            vertices.push(Vertex::new(position, normal).with_uv(Vec2::new(u, v)));
        }
    }

    for major in 0..major_segments {
        for minor in 0..minor_segments {
            let p00 = major * ring_stride + minor;
            let p01 = p00 + 1;
            let p10 = p00 + ring_stride;
            let p11 = p10 + 1;
            indices.extend_from_slice(&[p00, p01, p11, p00, p11, p10]);
        }
    }

    Mesh::new(vertices, indices).expect("torus indices are generated in bounds")
}

/// Creates a capsule centered at the origin along the Y axis.
///
/// `height` is the length of the cylindrical shaft between the two hemisphere
/// centers, so the total height of the capsule is `height + 2 * radius`.
/// `segments` is the number of divisions around the Y axis and `rings` is the
/// number of latitude divisions per hemisphere.
///
/// # Panics
///
/// Panics when `radius` is not finite and positive, when `height` is not
/// finite and non-negative, when `segments` is less than three, or when
/// `rings` is less than two.
#[must_use]
pub fn capsule(radius: f32, height: f32, segments: u32, rings: u32) -> Mesh {
    assert!(
        radius.is_finite() && radius > 0.0,
        "capsule radius must be finite and positive"
    );
    assert!(
        height.is_finite() && height >= 0.0,
        "capsule shaft height must be finite and non-negative"
    );
    assert!(segments >= 3, "a capsule needs at least three segments");
    assert!(rings >= 2, "a capsule needs at least two rings per cap");

    let half_shaft = height * 0.5;
    let total_height = height + 2.0 * radius;
    let row_stride = segments + 1;
    let total_rows = (rings + 1) * 2;
    let mut vertices = Vec::with_capacity(
        usize::try_from(total_rows * row_stride).expect("capsule vertex count fits in memory"),
    );

    let push_ring = |vertices: &mut Vec<Vertex>, theta: f32, y_offset: f32| {
        let (sin_theta, cos_theta) = theta.sin_cos();
        let y = y_offset + radius * cos_theta;
        let v = (0.5 - y / total_height).clamp(0.0, 1.0);
        for segment in 0..=segments {
            #[allow(clippy::cast_precision_loss)]
            let u = segment as f32 / segments as f32;
            let (sin_phi, cos_phi) = (u * TAU).sin_cos();
            let normal = Vec3::new(sin_theta * cos_phi, cos_theta, sin_theta * sin_phi);
            let position = Vec3::new(normal.x * radius, y, normal.z * radius);
            vertices.push(Vertex::new(position, normal).with_uv(Vec2::new(u, v)));
        }
    };

    // Top hemisphere: theta from 0 (north pole) to pi / 2 (top equator).
    for ring in 0..=rings {
        #[allow(clippy::cast_precision_loss)]
        let theta = (ring as f32 / rings as f32) * FRAC_PI_2;
        push_ring(&mut vertices, theta, half_shaft);
    }
    // Bottom hemisphere: theta from pi / 2 (bottom equator) to pi (south pole).
    for ring in 0..=rings {
        #[allow(clippy::cast_precision_loss)]
        let theta = FRAC_PI_2 + (ring as f32 / rings as f32) * FRAC_PI_2;
        push_ring(&mut vertices, theta, -half_shaft);
    }

    let last_strip = total_rows - 2;
    let mut indices = Vec::with_capacity(
        usize::try_from((total_rows - 1) * segments * 6)
            .expect("capsule index count fits in memory"),
    );
    for row in 0..=last_strip {
        for segment in 0..segments {
            let top_left = row * row_stride + segment;
            let top_right = top_left + 1;
            let bottom_left = top_left + row_stride;
            let bottom_right = bottom_left + 1;
            if row != 0 {
                indices.extend_from_slice(&[top_left, top_right, bottom_left]);
            }
            if row != last_strip {
                indices.extend_from_slice(&[top_right, bottom_right, bottom_left]);
            }
        }
    }

    Mesh::new(vertices, indices).expect("capsule indices are generated in bounds")
}

/// Creates a subdivided square plane on the XZ axis facing positive Y.
///
/// The grid has `divisions` cells along each axis (`divisions * divisions * 2`
/// triangles) and spans `-size / 2..=size / 2` on X and Z.
///
/// # Panics
///
/// Panics when `size` is not finite and positive or when `divisions` is zero.
#[must_use]
pub fn grid(size: f32, divisions: u32) -> Mesh {
    assert!(
        size.is_finite() && size > 0.0,
        "grid size must be finite and positive"
    );
    assert!(divisions >= 1, "a grid needs at least one division");

    let half = size * 0.5;
    let row_stride = divisions + 1;
    let mut vertices = Vec::with_capacity(
        usize::try_from(row_stride * row_stride).expect("grid vertex count fits in memory"),
    );
    let mut indices = Vec::with_capacity(
        usize::try_from(divisions * divisions * 6).expect("grid index count fits in memory"),
    );

    for row in 0..=divisions {
        #[allow(clippy::cast_precision_loss)]
        let v = row as f32 / divisions as f32;
        let z = half - v * size;
        for col in 0..=divisions {
            #[allow(clippy::cast_precision_loss)]
            let u = col as f32 / divisions as f32;
            let x = -half + u * size;
            vertices.push(Vertex::new(Vec3::new(x, 0.0, z), Vec3::Y).with_uv(Vec2::new(u, v)));
        }
    }

    for row in 0..divisions {
        for col in 0..divisions {
            let p00 = row * row_stride + col;
            let p10 = p00 + 1;
            let p01 = p00 + row_stride;
            let p11 = p01 + 1;
            indices.extend_from_slice(&[p00, p10, p11, p00, p11, p01]);
        }
    }

    Mesh::new(vertices, indices).expect("grid indices are generated in bounds")
}

fn push_quad(vertices: &mut Vec<Vertex>, indices: &mut Vec<u32>, corners: [Vec3; 4], normal: Vec3) {
    let base = u32::try_from(vertices.len()).expect("mesh vertex count fits in a u32");
    for (corner, uv) in corners.into_iter().zip([
        Vec2::new(0.0, 0.0),
        Vec2::new(1.0, 0.0),
        Vec2::new(1.0, 1.0),
        Vec2::new(0.0, 1.0),
    ]) {
        vertices.push(Vertex::new(corner, normal).with_uv(uv));
    }
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[cfg(test)]
mod tests {
    use super::{capsule, cone, cube, cylinder, grid, plane, sphere, torus};
    use crate::math::Vec3;

    #[test]
    fn cube_has_flat_faces_and_centered_bounds() {
        let mesh = cube(2.0);
        assert_eq!(mesh.vertex_count(), 24);
        assert_eq!(mesh.triangle_count(), 12);
        assert_eq!(
            mesh.bounds(),
            crate::mesh::Bounds::new(Vec3::splat(-1.0), Vec3::splat(1.0))
        );
    }

    #[test]
    fn cube_triangles_face_outward() {
        let mesh = cube(1.0);
        for triangle in mesh.triangles() {
            let face = (triangle[1].position - triangle[0].position)
                .cross(triangle[2].position - triangle[0].position);
            assert!(
                face.dot(triangle[0].normal) > 0.0,
                "a cube triangle wound inward"
            );
        }
    }

    #[test]
    fn plane_faces_positive_y() {
        let mesh = plane(4.0);
        assert_eq!(mesh.vertex_count(), 4);
        assert_eq!(mesh.triangle_count(), 2);
        for triangle in mesh.triangles() {
            let face = (triangle[1].position - triangle[0].position)
                .cross(triangle[2].position - triangle[0].position);
            assert!(face.dot(Vec3::Y) > 0.0);
        }
    }

    #[test]
    fn sphere_normals_are_unit_length() {
        let mesh = sphere(2.0, 12, 8);
        assert_eq!(mesh.triangle_count(), 12 * 8 * 2 - 12 * 2);
        for vertex in mesh.vertices() {
            assert!((vertex.normal.length() - 1.0).abs() <= 1.0e-5);
            assert!((vertex.position.length() - 2.0).abs() <= 1.0e-5);
        }
    }

    #[test]
    fn sphere_triangles_face_outward() {
        let mesh = sphere(1.0, 10, 6);
        for triangle in mesh.triangles() {
            let face = (triangle[1].position - triangle[0].position)
                .cross(triangle[2].position - triangle[0].position);
            let center = (triangle[0].position + triangle[1].position + triangle[2].position) / 3.0;
            assert!(face.dot(center) > 0.0, "a sphere triangle wound inward");
        }
    }

    #[test]
    fn cylinder_has_outward_faces_unit_normals_and_expected_bounds() {
        let mesh = cylinder(1.5, 4.0, 16);
        assert_eq!(mesh.triangle_count(), 16 * 4);
        let bounds = mesh.bounds();
        assert!((bounds.min.y + 2.0).abs() <= 1.0e-5);
        assert!((bounds.max.y - 2.0).abs() <= 1.0e-5);
        assert!((bounds.max.x - 1.5).abs() <= 1.0e-5);
        for vertex in mesh.vertices() {
            assert!((vertex.normal.length() - 1.0).abs() <= 1.0e-5);
        }
        for triangle in mesh.triangles() {
            let face = (triangle[1].position - triangle[0].position)
                .cross(triangle[2].position - triangle[0].position);
            let avg_normal = triangle[0].normal + triangle[1].normal + triangle[2].normal;
            assert!(
                face.dot(avg_normal) > 0.0,
                "a cylinder triangle wound inward"
            );
        }
    }

    #[test]
    fn cone_has_outward_faces_and_expected_bounds() {
        let mesh = cone(2.0, 3.0, 12);
        assert_eq!(mesh.triangle_count(), 12 * 2);
        let bounds = mesh.bounds();
        assert!((bounds.min.y + 1.5).abs() <= 1.0e-5);
        assert!((bounds.max.y - 1.5).abs() <= 1.0e-5);
        for vertex in mesh.vertices() {
            assert!((vertex.normal.length() - 1.0).abs() <= 1.0e-5);
        }
        for triangle in mesh.triangles() {
            let face = (triangle[1].position - triangle[0].position)
                .cross(triangle[2].position - triangle[0].position);
            let avg_normal = triangle[0].normal + triangle[1].normal + triangle[2].normal;
            assert!(face.dot(avg_normal) > 0.0, "a cone triangle wound inward");
        }
    }

    #[test]
    fn torus_has_outward_faces_unit_normals_and_expected_bounds() {
        let mesh = torus(3.0, 1.0, 16, 12);
        assert_eq!(mesh.triangle_count(), 16 * 12 * 2);
        let bounds = mesh.bounds();
        assert!((bounds.max.x - 4.0).abs() <= 1.0e-5);
        assert!((bounds.max.y - 1.0).abs() <= 1.0e-5);
        assert!((bounds.min.y + 1.0).abs() <= 1.0e-5);
        for vertex in mesh.vertices() {
            assert!((vertex.normal.length() - 1.0).abs() <= 1.0e-5);
        }
        for triangle in mesh.triangles() {
            let face = (triangle[1].position - triangle[0].position)
                .cross(triangle[2].position - triangle[0].position);
            let avg_normal = triangle[0].normal + triangle[1].normal + triangle[2].normal;
            assert!(face.dot(avg_normal) > 0.0, "a torus triangle wound inward");
        }
    }

    #[test]
    fn capsule_has_outward_faces_unit_normals_and_total_height() {
        let mesh = capsule(0.5, 2.0, 12, 4);
        let bounds = mesh.bounds();
        assert!((bounds.min.y + 1.5).abs() <= 1.0e-5);
        assert!((bounds.max.y - 1.5).abs() <= 1.0e-5);
        assert!((bounds.max.x - 0.5).abs() <= 1.0e-5);
        for vertex in mesh.vertices() {
            assert!((vertex.normal.length() - 1.0).abs() <= 1.0e-5);
        }
        for triangle in mesh.triangles() {
            let face = (triangle[1].position - triangle[0].position)
                .cross(triangle[2].position - triangle[0].position);
            if face.length_squared() <= 1.0e-10 {
                continue;
            }
            let avg_normal = triangle[0].normal + triangle[1].normal + triangle[2].normal;
            assert!(
                face.dot(avg_normal) > 0.0,
                "a capsule triangle wound inward"
            );
        }
    }

    #[test]
    fn grid_subdivides_plane_facing_positive_y() {
        let mesh = grid(6.0, 3);
        assert_eq!(mesh.vertex_count(), 16);
        assert_eq!(mesh.triangle_count(), 18);
        let bounds = mesh.bounds();
        assert_eq!(bounds.min, Vec3::new(-3.0, 0.0, -3.0));
        assert_eq!(bounds.max, Vec3::new(3.0, 0.0, 3.0));
        for triangle in mesh.triangles() {
            let face = (triangle[1].position - triangle[0].position)
                .cross(triangle[2].position - triangle[0].position);
            assert!(face.dot(Vec3::Y) > 0.0, "a grid triangle wound inward");
        }
    }
}
