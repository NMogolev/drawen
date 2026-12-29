//! Triangle meshes, vertices, bounds, and validation.

use core::fmt;

use crate::math::{Transform, Vec2, Vec3};
use crate::scene::Color;

/// A single mesh vertex.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vertex {
    /// Position in the mesh's local space.
    pub position: Vec3,
    /// Unit normal in the mesh's local space.
    pub normal: Vec3,
    /// Texture coordinate.
    pub uv: Vec2,
    /// Linear RGBA vertex color multiplied with the material base color and
    /// sampled texture. Defaults to opaque white (`Color::WHITE`).
    pub color: Color,
    /// Texture array layer index for materials backed by a
    /// [`crate::TextureArray`]. Ignored for single 2D textures. Defaults to `0`.
    pub texture_layer: u32,
}

impl Default for Vertex {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            normal: Vec3::ZERO,
            uv: Vec2::ZERO,
            color: Color::WHITE,
            texture_layer: 0,
        }
    }
}

impl Vertex {
    /// Creates a vertex with a position and normal, zero texture coordinate,
    /// opaque white vertex color, and texture layer `0`.
    #[must_use]
    pub const fn new(position: Vec3, normal: Vec3) -> Self {
        Self {
            position,
            normal,
            uv: Vec2::ZERO,
            color: Color::WHITE,
            texture_layer: 0,
        }
    }

    /// Returns this vertex with a texture coordinate.
    #[must_use]
    pub const fn with_uv(mut self, uv: Vec2) -> Self {
        self.uv = uv;
        self
    }

    /// Returns this vertex with a linear RGBA vertex color.
    #[must_use]
    pub const fn with_color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    /// Returns this vertex with a texture array layer index.
    #[must_use]
    pub const fn with_texture_layer(mut self, layer: u32) -> Self {
        self.texture_layer = layer;
        self
    }

    /// Returns whether every floating-point attribute is finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.position.is_finite()
            && self.normal.is_finite()
            && self.uv.is_finite()
            && self.color.is_finite()
    }

    /// Packs this vertex into a 24-byte [`CompactVertex`].
    #[must_use]
    pub fn to_compact(self) -> CompactVertex {
        CompactVertex::from_vertex(self)
    }
}

/// A compact 24-byte mesh vertex (less than half the 52-byte [`Vertex`]),
/// designed for large voxel worlds and dense chunk meshes.
///
/// Memory layout (`#[repr(C)]`, 24 bytes, 4-byte aligned):
/// - `position: [f32; 3]` (12 bytes) — full float precision in local space
/// - `uv_f16: [u16; 2]` (4 bytes) — IEEE-754 binary16 texture coordinates
/// - `color_srgb8: [u8; 4]` (4 bytes) — sRGB8 RGB + linear 8-bit alpha
/// - `normal_and_layer: u32` (4 bytes) — low 16 bits: octahedral-encoded unit
///   normal (`i8` x in bits `0..8`, `i8` y in bits `8..16`; exact for all 6
///   cardinal voxel axes; `(-128, -128)` encodes `Vec3::ZERO`); high 16 bits:
///   `texture_layer` (`u16`, `0..=65535`)
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactVertex {
    /// Position in the mesh's local space.
    pub position: [f32; 3],
    /// Texture coordinates encoded as IEEE-754 binary16 (`f16`).
    pub uv_f16: [u16; 2],
    /// Unpremultiplied 8-bit sRGB RGB + linear alpha (matching [`Color::to_srgb8`]).
    pub color_srgb8: [u8; 4],
    /// Low 16 bits: octahedral `i8x2` normal; high 16 bits: `u16` texture array layer.
    pub normal_and_layer: u32,
}

impl Default for CompactVertex {
    fn default() -> Self {
        Self::new(Vec3::ZERO, Vec3::ZERO)
    }
}

impl CompactVertex {
    /// Creates a compact vertex with a position and normal, zero UV, opaque
    /// white color, and texture layer `0`.
    #[must_use]
    pub fn new(position: Vec3, normal: Vec3) -> Self {
        Self {
            position: [position.x, position.y, position.z],
            uv_f16: [0, 0],
            color_srgb8: [255, 255, 255, 255],
            normal_and_layer: encode_normal_and_layer(normal, 0),
        }
    }

    /// Packs a full [`Vertex`] into a 24-byte [`CompactVertex`].
    #[must_use]
    pub fn from_vertex(vertex: Vertex) -> Self {
        Self {
            position: [vertex.position.x, vertex.position.y, vertex.position.z],
            uv_f16: [f32_to_f16(vertex.uv.x), f32_to_f16(vertex.uv.y)],
            color_srgb8: vertex.color.to_srgb8(),
            normal_and_layer: encode_normal_and_layer(vertex.normal, vertex.texture_layer),
        }
    }

    /// Returns this compact vertex with a texture coordinate.
    #[must_use]
    pub fn with_uv(mut self, uv: Vec2) -> Self {
        self.uv_f16 = [f32_to_f16(uv.x), f32_to_f16(uv.y)];
        self
    }

    /// Returns this compact vertex with a linear RGBA vertex color (stored as
    /// sRGB8 for perceptual precision in dark baked lighting).
    #[must_use]
    pub fn with_color(mut self, color: Color) -> Self {
        self.color_srgb8 = color.to_srgb8();
        self
    }

    /// Returns this compact vertex with an already-encoded sRGB8 color
    /// `[r, g, b, a]`, avoiding a linear round-trip.
    #[must_use]
    pub const fn with_color_srgb8(mut self, color_srgb8: [u8; 4]) -> Self {
        self.color_srgb8 = color_srgb8;
        self
    }

    /// Returns this compact vertex with a texture array layer index (clamped
    /// to `u16::MAX`).
    #[must_use]
    pub fn with_texture_layer(mut self, layer: u32) -> Self {
        let clamped = u32::from(u16::try_from(layer).unwrap_or(u16::MAX));
        self.normal_and_layer = (self.normal_and_layer & 0xFFFF) | (clamped << 16);
        self
    }

    /// Returns the local-space position as a [`Vec3`].
    #[must_use]
    pub const fn position(self) -> Vec3 {
        Vec3::new(self.position[0], self.position[1], self.position[2])
    }

    /// Unpacks this compact vertex into a full [`Vertex`].
    #[must_use]
    pub fn to_vertex(self) -> Vertex {
        let (normal, texture_layer) = decode_normal_and_layer(self.normal_and_layer);
        Vertex {
            position: self.position(),
            normal,
            uv: Vec2::new(f16_to_f32(self.uv_f16[0]), f16_to_f32(self.uv_f16[1])),
            color: Color::from_srgb8(
                self.color_srgb8[0],
                self.color_srgb8[1],
                self.color_srgb8[2],
                self.color_srgb8[3],
            ),
            texture_layer,
        }
    }

    /// Returns whether every floating-point attribute (position and f16 UV) is
    /// finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        self.position().is_finite()
            && (self.uv_f16[0] & 0x7C00) != 0x7C00
            && (self.uv_f16[1] & 0x7C00) != 0x7C00
    }
}

impl From<Vertex> for CompactVertex {
    fn from(vertex: Vertex) -> Self {
        Self::from_vertex(vertex)
    }
}

impl From<CompactVertex> for Vertex {
    fn from(vertex: CompactVertex) -> Self {
        vertex.to_vertex()
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF).cast_signed();
    let mantissa = bits & 0x007F_FFFF;

    if exp == 0xFF {
        return if mantissa != 0 {
            sign | 0x7E00
        } else {
            sign | 0x7C00
        };
    }

    let unbiased = exp - 127;
    if unbiased > 15 {
        // Clamp finite overflow to max finite f16 (65504.0).
        return sign | 0x7BFF;
    }
    if unbiased >= -14 {
        let half_exp = ((unbiased + 15) as u32) << 10;
        let half_mantissa = mantissa >> 13;
        let round_bit = (mantissa >> 12) & 1;
        let sticky = u32::from((mantissa & 0x0FFF) != 0);
        let inc = u32::from(round_bit != 0 && (sticky != 0 || (half_mantissa & 1) != 0));
        let result = (half_exp | half_mantissa) + inc;
        if (result >> 10) >= 31 {
            return sign | 0x7BFF;
        }
        return sign | (result as u16);
    }
    if unbiased >= -24 {
        let shift = (-14 - unbiased) as u32;
        let sig = mantissa | 0x0080_0000;
        let half_mantissa = sig >> (shift + 13);
        let round_bit = (sig >> (shift + 12)) & 1;
        let mask = (1_u32 << (shift + 12)) - 1;
        let sticky = u32::from((sig & mask) != 0);
        let inc = u32::from(round_bit != 0 && (sticky != 0 || (half_mantissa & 1) != 0));
        return sign | ((half_mantissa + inc) as u16);
    }
    sign
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1F);
    let mantissa = u32::from(bits & 0x03FF);

    if exp == 0 {
        if mantissa == 0 {
            return f32::from_bits(sign);
        }
        let mut m = mantissa;
        let mut e = 127 - 14;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03FF;
        return f32::from_bits(sign | (e << 23) | (m << 13));
    }
    if exp == 31 {
        return f32::from_bits(sign | 0x7F80_0000 | (mantissa << 13));
    }
    let f32_exp = (exp + (127 - 15)) << 23;
    f32::from_bits(sign | f32_exp | (mantissa << 13))
}

fn encode_normal_and_layer(normal: Vec3, texture_layer: u32) -> u32 {
    let layer = u32::from(u16::try_from(texture_layer).unwrap_or(u16::MAX));
    let n = normal.normalize_or_zero();
    let (qx, qy) = if n.length_squared() <= 1.0e-12 {
        (-128_i8, -128_i8)
    } else {
        let inv_l1 = 1.0 / (n.x.abs() + n.y.abs() + n.z.abs());
        let mut ox = n.x * inv_l1;
        let mut oy = n.y * inv_l1;
        if n.z < 0.0 {
            let old_x = ox;
            ox = (1.0 - oy.abs()) * if old_x >= 0.0 { 1.0 } else { -1.0 };
            oy = (1.0 - old_x.abs()) * if oy >= 0.0 { 1.0 } else { -1.0 };
        }
        #[allow(clippy::cast_possible_truncation)]
        let qx = (ox * 127.0).round().clamp(-127.0, 127.0) as i8;
        #[allow(clippy::cast_possible_truncation)]
        let qy = (oy * 127.0).round().clamp(-127.0, 127.0) as i8;
        (qx, qy)
    };
    let x_bits = u32::from(qx.to_ne_bytes()[0]);
    let y_bits = u32::from(qy.to_ne_bytes()[0]);
    x_bits | (y_bits << 8) | (layer << 16)
}

#[allow(clippy::cast_possible_truncation)]
fn decode_normal_and_layer(packed: u32) -> (Vec3, u32) {
    let qx = i8::from_ne_bytes([(packed & 0xFF) as u8]);
    let qy = i8::from_ne_bytes([((packed >> 8) & 0xFF) as u8]);
    let layer = packed >> 16;
    if qx == -128 && qy == -128 {
        return (Vec3::ZERO, layer);
    }
    let ox = (f32::from(qx) / 127.0).clamp(-1.0, 1.0);
    let oy = (f32::from(qy) / 127.0).clamp(-1.0, 1.0);
    let oz = 1.0 - ox.abs() - oy.abs();
    let (x, y) = if oz < 0.0 {
        (
            (1.0 - oy.abs()) * if ox >= 0.0 { 1.0 } else { -1.0 },
            (1.0 - ox.abs()) * if oy >= 0.0 { 1.0 } else { -1.0 },
        )
    } else {
        (ox, oy)
    };
    (Vec3::new(x, y, oz).normalize_or_zero(), layer)
}

/// An axis-aligned bounding box in local space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    /// Minimum corner.
    pub min: Vec3,
    /// Maximum corner.
    pub max: Vec3,
}

impl Bounds {
    /// Creates bounds from two corners.
    #[must_use]
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    /// Returns the center of the box.
    #[must_use]
    pub fn center(self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    /// Returns the size of the box on each axis.
    #[must_use]
    pub fn size(self) -> Vec3 {
        self.max - self.min
    }

    /// Returns whether `point` is inside the box.
    #[must_use]
    pub fn contains(self, point: Vec3) -> bool {
        point.x >= self.min.x
            && point.y >= self.min.y
            && point.z >= self.min.z
            && point.x <= self.max.x
            && point.y <= self.max.y
            && point.z <= self.max.z
    }
}

/// Why constructing a [`Mesh`] failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MeshError {
    /// The mesh has no vertices.
    Empty,
    /// The index buffer is not a whole number of triangles.
    IndexCountNotMultipleOfThree {
        /// Number of supplied indices.
        count: usize,
    },
    /// An index points past the end of the vertex buffer.
    IndexOutOfBounds {
        /// The invalid index.
        index: u32,
        /// Number of vertices in the mesh.
        vertex_count: usize,
    },
    /// A vertex attribute is not finite.
    NonFiniteVertex {
        /// Index of the invalid vertex.
        index: usize,
    },
}

impl fmt::Display for MeshError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("a mesh needs at least one vertex"),
            Self::IndexCountNotMultipleOfThree { count } => {
                write!(
                    formatter,
                    "mesh index count {count} is not a multiple of three"
                )
            }
            Self::IndexOutOfBounds {
                index,
                vertex_count,
            } => write!(
                formatter,
                "mesh index {index} is outside the {vertex_count} vertices"
            ),
            Self::NonFiniteVertex { index } => {
                write!(
                    formatter,
                    "mesh vertex {index} contains a non-finite attribute"
                )
            }
        }
    }
}

impl std::error::Error for MeshError {}

#[derive(Clone, Debug, PartialEq)]
enum VertexStorage {
    Standard(Vec<Vertex>),
    Compact(Vec<CompactVertex>),
}

/// An indexed triangle mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
    vertices: VertexStorage,
    indices: Vec<u32>,
}

impl Mesh {
    /// Creates a mesh from standard [`Vertex`] values and triangle indices.
    ///
    /// Every index must refer to a vertex, the index count must be a multiple
    /// of three, and every vertex attribute must be finite.
    ///
    /// # Errors
    ///
    /// Returns [`MeshError`] when the buffers violate those invariants.
    pub fn new(vertices: Vec<Vertex>, indices: Vec<u32>) -> Result<Self, MeshError> {
        if vertices.is_empty() {
            return Err(MeshError::Empty);
        }
        if !indices.len().is_multiple_of(3) {
            return Err(MeshError::IndexCountNotMultipleOfThree {
                count: indices.len(),
            });
        }
        let vertex_count = vertices.len();
        for (index, vertex) in vertices.iter().enumerate() {
            if !vertex.is_finite() {
                return Err(MeshError::NonFiniteVertex { index });
            }
        }
        for &index in &indices {
            let in_bounds = usize::try_from(index).is_ok_and(|index| index < vertex_count);
            if !in_bounds {
                return Err(MeshError::IndexOutOfBounds {
                    index,
                    vertex_count,
                });
            }
        }
        Ok(Self {
            vertices: VertexStorage::Standard(vertices),
            indices,
        })
    }

    /// Creates a mesh from 24-byte [`CompactVertex`] values and triangle
    /// indices.
    ///
    /// Compact meshes use less than half the CPU RAM and GPU VRAM of standard
    /// meshes and upload directly to the GPU without unpacking.
    ///
    /// # Errors
    ///
    /// Returns [`MeshError`] when the buffers violate mesh invariants.
    pub fn from_compact(
        vertices: Vec<CompactVertex>,
        indices: Vec<u32>,
    ) -> Result<Self, MeshError> {
        if vertices.is_empty() {
            return Err(MeshError::Empty);
        }
        if !indices.len().is_multiple_of(3) {
            return Err(MeshError::IndexCountNotMultipleOfThree {
                count: indices.len(),
            });
        }
        let vertex_count = vertices.len();
        for (index, vertex) in vertices.iter().enumerate() {
            if !vertex.is_finite() {
                return Err(MeshError::NonFiniteVertex { index });
            }
        }
        for &index in &indices {
            let in_bounds = usize::try_from(index).is_ok_and(|index| index < vertex_count);
            if !in_bounds {
                return Err(MeshError::IndexOutOfBounds {
                    index,
                    vertex_count,
                });
            }
        }
        Ok(Self {
            vertices: VertexStorage::Compact(vertices),
            indices,
        })
    }

    /// Returns a copy of this mesh using 24-byte [`CompactVertex`] storage.
    ///
    /// If the mesh is already compact, returns a clone directly.
    #[must_use]
    pub fn to_compact(&self) -> Self {
        match &self.vertices {
            VertexStorage::Standard(vertices) => Self {
                vertices: VertexStorage::Compact(
                    vertices
                        .iter()
                        .copied()
                        .map(CompactVertex::from_vertex)
                        .collect(),
                ),
                indices: self.indices.clone(),
            },
            VertexStorage::Compact(_) => self.clone(),
        }
    }

    /// Returns whether this mesh stores 24-byte [`CompactVertex`] values.
    #[must_use]
    pub const fn is_compact(&self) -> bool {
        matches!(self.vertices, VertexStorage::Compact(_))
    }

    /// Returns the standard vertices slice, or an empty slice if this mesh uses
    /// [`CompactVertex`] storage (use [`Self::compact_vertices`] or
    /// [`Self::vertex`] in that case).
    #[must_use]
    pub fn vertices(&self) -> &[Vertex] {
        match &self.vertices {
            VertexStorage::Standard(vertices) => vertices,
            VertexStorage::Compact(_) => &[],
        }
    }

    /// Returns the compact vertices slice when this mesh uses
    /// [`CompactVertex`] storage.
    #[must_use]
    pub fn compact_vertices(&self) -> Option<&[CompactVertex]> {
        match &self.vertices {
            VertexStorage::Standard(_) => None,
            VertexStorage::Compact(vertices) => Some(vertices),
        }
    }

    /// Returns the vertex at `index` unpacked as a [`Vertex`], working for both
    /// standard and compact meshes.
    #[must_use]
    pub fn vertex(&self, index: usize) -> Option<Vertex> {
        match &self.vertices {
            VertexStorage::Standard(vertices) => vertices.get(index).copied(),
            VertexStorage::Compact(vertices) => {
                vertices.get(index).copied().map(CompactVertex::to_vertex)
            }
        }
    }

    /// Returns the triangle indices.
    #[must_use]
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    /// Returns the number of triangles.
    #[must_use]
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Returns the number of vertices.
    #[must_use]
    pub fn vertex_count(&self) -> usize {
        match &self.vertices {
            VertexStorage::Standard(vertices) => vertices.len(),
            VertexStorage::Compact(vertices) => vertices.len(),
        }
    }

    /// Returns the byte size of the vertex buffer storage.
    #[must_use]
    pub fn vertex_bytes(&self) -> usize {
        match &self.vertices {
            VertexStorage::Standard(vertices) => vertices.len() * core::mem::size_of::<Vertex>(),
            VertexStorage::Compact(vertices) => {
                vertices.len() * core::mem::size_of::<CompactVertex>()
            }
        }
    }

    /// Returns the local-space bounding box.
    ///
    /// The box is always valid because a mesh has at least one vertex.
    #[must_use]
    pub fn bounds(&self) -> Bounds {
        match &self.vertices {
            VertexStorage::Standard(vertices) => {
                let mut min = vertices[0].position;
                let mut max = min;
                for vertex in &vertices[1..] {
                    min = min.min(vertex.position);
                    max = max.max(vertex.position);
                }
                Bounds::new(min, max)
            }
            VertexStorage::Compact(vertices) => {
                let mut min = vertices[0].position();
                let mut max = min;
                for vertex in &vertices[1..] {
                    let pos = vertex.position();
                    min = min.min(pos);
                    max = max.max(pos);
                }
                Bounds::new(min, max)
            }
        }
    }

    /// Iterates over triangles, copying (and unpacking if compact) each vertex.
    #[must_use]
    pub fn triangles(&self) -> Triangles<'_> {
        Triangles {
            mesh: self,
            offset: 0,
        }
    }

    /// Returns a copy transformed by `transform`, preserving standard or
    /// compact vertex storage.
    ///
    /// Normals use the inverse transpose of the transform's upper-left matrix,
    /// so non-uniform scale stays correct.
    #[must_use]
    pub fn transformed(&self, transform: Transform) -> Self {
        let matrix = transform.matrix();
        let normal_matrix = matrix.normal_matrix();
        let vertices = match &self.vertices {
            VertexStorage::Standard(vertices) => VertexStorage::Standard(
                vertices
                    .iter()
                    .map(|vertex| Vertex {
                        position: matrix.transform_point(vertex.position).truncate(),
                        normal: normal_matrix
                            .transform_vector(vertex.normal)
                            .normalize_or_zero(),
                        uv: vertex.uv,
                        color: vertex.color,
                        texture_layer: vertex.texture_layer,
                    })
                    .collect(),
            ),
            VertexStorage::Compact(vertices) => VertexStorage::Compact(
                vertices
                    .iter()
                    .map(|vertex| {
                        let (normal, layer) = decode_normal_and_layer(vertex.normal_and_layer);
                        let pos = matrix.transform_point(vertex.position()).truncate();
                        let new_normal = normal_matrix.transform_vector(normal).normalize_or_zero();
                        CompactVertex {
                            position: [pos.x, pos.y, pos.z],
                            uv_f16: vertex.uv_f16,
                            color_srgb8: vertex.color_srgb8,
                            normal_and_layer: encode_normal_and_layer(new_normal, layer),
                        }
                    })
                    .collect(),
            ),
        };
        Self {
            vertices,
            indices: self.indices.clone(),
        }
    }

    /// Replaces every normal with the area-weighted average of its adjacent
    /// triangle normals.
    ///
    /// Degenerate triangles contribute no normal. Vertices that end up without
    /// a usable normal keep a zero normal, which the renderer treats as
    /// unlit-only.
    pub fn compute_normals(&mut self) {
        let vertex_count = self.vertex_count();
        let mut accum = vec![Vec3::ZERO; vertex_count];
        for offset in (0..self.indices.len()).step_by(3) {
            let (Some(&i0), Some(&i1), Some(&i2)) = (
                self.indices.get(offset),
                self.indices.get(offset + 1),
                self.indices.get(offset + 2),
            ) else {
                break;
            };
            let (Ok(i0), Ok(i1), Ok(i2)) = (
                usize::try_from(i0),
                usize::try_from(i1),
                usize::try_from(i2),
            ) else {
                continue;
            };
            let (Some(p0), Some(p1), Some(p2)) = (
                self.vertex_position(i0),
                self.vertex_position(i1),
                self.vertex_position(i2),
            ) else {
                continue;
            };
            let normal = (p1 - p0).cross(p2 - p0);
            if normal.length_squared() <= f32::EPSILON {
                continue;
            }
            for index in [i0, i1, i2] {
                if let Some(slot) = accum.get_mut(index) {
                    *slot += normal;
                }
            }
        }
        match &mut self.vertices {
            VertexStorage::Standard(vertices) => {
                for (vertex, normal) in vertices.iter_mut().zip(accum) {
                    vertex.normal = normal.normalize_or_zero();
                }
            }
            VertexStorage::Compact(vertices) => {
                for (vertex, normal) in vertices.iter_mut().zip(accum) {
                    let layer = vertex.normal_and_layer >> 16;
                    vertex.normal_and_layer =
                        encode_normal_and_layer(normal.normalize_or_zero(), layer);
                }
            }
        }
    }

    fn vertex_position(&self, index: usize) -> Option<Vec3> {
        match &self.vertices {
            VertexStorage::Standard(vertices) => vertices.get(index).map(|v| v.position),
            VertexStorage::Compact(vertices) => vertices.get(index).map(|v| v.position()),
        }
    }
}

/// An iterator over copied mesh triangles.
#[derive(Clone, Debug)]
pub struct Triangles<'a> {
    mesh: &'a Mesh,
    offset: usize,
}

impl Iterator for Triangles<'_> {
    type Item = [Vertex; 3];

    fn next(&mut self) -> Option<Self::Item> {
        let indices = self.mesh.indices.get(self.offset..self.offset + 3)?;
        let mut vertices = [Vertex::default(); 3];
        for (slot, &index) in vertices.iter_mut().zip(indices) {
            *slot = self.mesh.vertex(usize::try_from(index).ok()?)?;
        }
        self.offset += 3;
        Some(vertices)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.mesh.triangle_count().saturating_sub(self.offset / 3);
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for Triangles<'_> {}

#[cfg(test)]
mod tests {
    use super::{Bounds, Mesh, MeshError, Vertex};
    use crate::math::{Quat, Transform, Vec2, Vec3};
    use core::f32::consts::FRAC_PI_2;

    fn triangle() -> Mesh {
        Mesh::new(
            vec![
                Vertex::new(Vec3::new(0.0, 0.0, 0.0), Vec3::Z),
                Vertex::new(Vec3::new(1.0, 0.0, 0.0), Vec3::Z),
                Vertex::new(Vec3::new(0.0, 1.0, 0.0), Vec3::Z),
            ],
            vec![0, 1, 2],
        )
        .expect("a valid triangle")
    }

    #[test]
    fn rejects_an_empty_mesh() {
        assert_eq!(Mesh::new(Vec::new(), Vec::new()), Err(MeshError::Empty));
    }

    #[test]
    fn rejects_incomplete_triangles_and_bad_indices() {
        let vertices = vec![Vertex::new(Vec3::ZERO, Vec3::Y)];
        assert_eq!(
            Mesh::new(vertices.clone(), vec![0, 0]),
            Err(MeshError::IndexCountNotMultipleOfThree { count: 2 })
        );
        assert_eq!(
            Mesh::new(vertices, vec![0, 1, 0]),
            Err(MeshError::IndexOutOfBounds {
                index: 1,
                vertex_count: 1,
            })
        );
    }

    #[test]
    fn rejects_non_finite_vertices() {
        let vertices = vec![Vertex::new(Vec3::new(f32::NAN, 0.0, 0.0), Vec3::Y)];
        assert_eq!(
            Mesh::new(vertices, vec![0, 0, 0]),
            Err(MeshError::NonFiniteVertex { index: 0 })
        );
    }

    #[test]
    fn iterates_triangles_in_index_order() {
        let mesh = triangle();
        let triangles: Vec<_> = mesh.triangles().collect();
        assert_eq!(triangles.len(), 1);
        assert_eq!(triangles[0][0].position, Vec3::ZERO);
        assert_eq!(triangles[0][1].position, Vec3::X);
        assert_eq!(triangles[0][2].position, Vec3::Y);
    }

    #[test]
    fn bounds_cover_every_vertex() {
        let mesh = triangle();
        assert_eq!(
            mesh.bounds(),
            Bounds::new(Vec3::ZERO, Vec3::new(1.0, 1.0, 0.0))
        );
        assert!(mesh.bounds().contains(Vec3::new(0.25, 0.25, 0.0)));
        assert!(!mesh.bounds().contains(Vec3::new(1.5, 0.0, 0.0)));
    }

    #[test]
    fn transforming_rotates_positions_and_normals() {
        let transformed = triangle().transformed(Transform::from_rotation(Quat::from_axis_angle(
            Vec3::Z,
            FRAC_PI_2,
        )));
        let first = transformed.vertices()[1].position;
        assert!((first.x - 0.0).abs() <= 1.0e-5);
        assert!((first.y - 1.0).abs() <= 1.0e-5);
        assert!((transformed.vertices()[0].normal.z - 1.0).abs() <= 1.0e-5);
    }

    #[test]
    fn computing_normals_rebuilds_a_flat_triangle() {
        let mut mesh = Mesh::new(
            vec![
                Vertex::new(Vec3::ZERO, Vec3::ZERO),
                Vertex::new(Vec3::X, Vec3::ZERO),
                Vertex::new(Vec3::Y, Vec3::ZERO),
            ],
            vec![0, 1, 2],
        )
        .expect("a valid triangle");
        mesh.compute_normals();
        for vertex in mesh.vertices() {
            assert_eq!(vertex.normal, Vec3::Z);
        }
    }

    #[test]
    fn texture_coordinates_survive_validation() {
        let mesh = Mesh::new(
            vec![Vertex::new(Vec3::ZERO, Vec3::Y).with_uv(Vec2::new(0.25, 0.75))],
            vec![],
        )
        .expect("a valid point mesh");
        assert_eq!(mesh.vertices()[0].uv, Vec2::new(0.25, 0.75));
        assert_eq!(mesh.triangle_count(), 0);
    }

    #[test]
    fn compact_vertex_is_24_bytes_and_round_trips_cardinal_normals_uvs_colors_and_layers() {
        use super::CompactVertex;
        use crate::scene::Color;

        assert_eq!(core::mem::size_of::<CompactVertex>(), 24);
        assert!(core::mem::size_of::<CompactVertex>() * 2 < core::mem::size_of::<Vertex>());

        for normal in [
            Vec3::X,
            -Vec3::X,
            Vec3::Y,
            -Vec3::Y,
            Vec3::Z,
            -Vec3::Z,
            Vec3::ZERO,
        ] {
            let v = Vertex::new(Vec3::new(12.5, 64.25, -3.75), normal)
                .with_uv(Vec2::new(16.0, 0.5))
                .with_color(Color::from_srgb8(180, 95, 42, 200))
                .with_texture_layer(321);
            let compact = CompactVertex::from_vertex(v);
            let unpacked = compact.to_vertex();
            assert_eq!(unpacked.position, v.position);
            assert!(
                (unpacked.normal - normal).length() <= 1.0e-6,
                "cardinal normal {normal:?} unpacked to {:?}",
                unpacked.normal
            );
            assert_eq!(unpacked.uv, Vec2::new(16.0, 0.5));
            assert_eq!(unpacked.color.to_srgb8(), [180, 95, 42, 200]);
            assert_eq!(unpacked.texture_layer, 321);
        }

        // Smooth arbitrary normal stays within 1 degree.
        let diag = Vec3::new(1.0, 2.0, -3.0).normalize_or_zero();
        let unpacked_diag = CompactVertex::new(Vec3::ZERO, diag).to_vertex().normal;
        assert!(unpacked_diag.dot(diag) > 0.999);

        let standard = triangle();
        let compact = standard.to_compact();
        assert!(compact.is_compact());
        assert_eq!(compact.vertex_count(), 3);
        assert_eq!(compact.vertex_bytes(), 3 * 24);
        assert_eq!(compact.bounds(), standard.bounds());
        assert_eq!(compact.triangles().count(), 1);
    }
}
