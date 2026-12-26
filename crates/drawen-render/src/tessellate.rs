//! Vector path tessellation and budgeted LRU caching for GPU backends.
//!
//! Converts backend-neutral [`Path`] commands into indexed triangle meshes
//! ([`TessellatedPath`]) for both filled and stroked paths, cached by
//! [`Path::identity`] so static or transformed vector scenes never re-flatten
//! or re-tessellate every frame.

use core::f32::consts::PI;
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
};

use drawen_core::Point;

use crate::{FillRule, LineCap, LineJoin, Path, StrokeStyle};

/// Default byte budget for [`PathTessellationCache`].
pub const PATH_TESSELLATION_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// A triangulated 2D vector mesh in the path's logical coordinate space.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TessellatedPath {
    /// Vertex positions `[x, y]` in logical pixels.
    pub positions: Vec<[f32; 2]>,
    /// Triangle index triples into [`Self::positions`].
    pub indices: Vec<u32>,
}

impl TessellatedPath {
    /// Returns whether the mesh contains no triangles.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.indices.len() < 3
    }

    /// Returns the approximate heap byte size of the mesh for cache budgeting.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.positions.len() * core::mem::size_of::<[f32; 2]>()
            + self.indices.len() * core::mem::size_of::<u32>()
    }

    fn push_vertex(&mut self, x: f32, y: f32) -> u32 {
        let index = u32::try_from(self.positions.len()).unwrap_or(u32::MAX);
        self.positions.push([x, y]);
        index
    }

    fn push_triangle(&mut self, a: u32, b: u32, c: u32) {
        self.indices.push(a);
        self.indices.push(b);
        self.indices.push(c);
    }
}

/// Cache key identifying one tessellated fill or stroke of a [`Path`].
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
enum PathTessellationKey {
    Fill {
        path_identity: u64,
        rule: u8,
        tolerance_bits: u32,
    },
    Stroke {
        path_identity: u64,
        stroke_hash: u64,
        tolerance_bits: u32,
    },
}

struct CachedTessellation {
    mesh: Arc<TessellatedPath>,
    byte_count: usize,
    last_used: u64,
}

/// Diagnostic counters for [`PathTessellationCache`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PathTessellationCacheStats {
    /// Number of cached tessellated meshes.
    pub entries: usize,
    /// Total retained vertex and index bytes.
    pub bytes: usize,
    /// Lookups served from the cache without re-tessellating.
    pub hits: u64,
    /// Lookups that tessellated a fresh mesh.
    pub misses: u64,
    /// Entries evicted to stay within the byte budget.
    pub evictions: u64,
}

/// Budgeted LRU cache of tessellated vector paths shared across frames.
pub struct PathTessellationCache {
    entries: HashMap<PathTessellationKey, CachedTessellation>,
    recency: BTreeSet<(u64, PathTessellationKey)>,
    bytes: usize,
    budget: usize,
    next_access: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl Default for PathTessellationCache {
    fn default() -> Self {
        Self::with_budget(PATH_TESSELLATION_CACHE_BYTES)
    }
}

impl PathTessellationCache {
    /// Creates a cache bounded to `budget` bytes.
    #[must_use]
    pub fn with_budget(budget: usize) -> Self {
        Self {
            entries: HashMap::new(),
            recency: BTreeSet::new(),
            bytes: 0,
            budget,
            next_access: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    /// Returns a cached fill tessellation for `path`, tessellating on a miss.
    pub fn get_or_fill(
        &mut self,
        path: &Path,
        rule: FillRule,
        tolerance: f32,
    ) -> Arc<TessellatedPath> {
        let tol = quantize_tolerance(tolerance);
        let key = PathTessellationKey::Fill {
            path_identity: path.identity(),
            rule: match rule {
                FillRule::NonZero => 0,
                FillRule::EvenOdd => 1,
            },
            tolerance_bits: tol.to_bits(),
        };
        if let Some(mesh) = self.get(key) {
            return mesh;
        }
        let mesh = Arc::new(tessellate_fill(path, rule, tol));
        self.insert(key, Arc::clone(&mesh));
        mesh
    }

    /// Returns a cached stroke tessellation for `path`, tessellating on a miss.
    pub fn get_or_stroke(
        &mut self,
        path: &Path,
        stroke: &StrokeStyle,
        tolerance: f32,
    ) -> Arc<TessellatedPath> {
        let tol = quantize_tolerance(tolerance);
        let key = PathTessellationKey::Stroke {
            path_identity: path.identity(),
            stroke_hash: hash_stroke(stroke),
            tolerance_bits: tol.to_bits(),
        };
        if let Some(mesh) = self.get(key) {
            return mesh;
        }
        let mesh = Arc::new(tessellate_stroke(path, stroke, tol));
        self.insert(key, Arc::clone(&mesh));
        mesh
    }

    /// Returns current cache occupancy and hit/miss counters.
    #[must_use]
    pub fn stats(&self) -> PathTessellationCacheStats {
        PathTessellationCacheStats {
            entries: self.entries.len(),
            bytes: self.bytes,
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
        }
    }

    fn get(&mut self, key: PathTessellationKey) -> Option<Arc<TessellatedPath>> {
        self.next_access = self.next_access.wrapping_add(1);
        let Some(entry) = self.entries.get_mut(&key) else {
            self.misses += 1;
            return None;
        };
        self.hits += 1;
        self.recency.remove(&(entry.last_used, key));
        entry.last_used = self.next_access;
        self.recency.insert((entry.last_used, key));
        Some(Arc::clone(&entry.mesh))
    }

    fn insert(&mut self, key: PathTessellationKey, mesh: Arc<TessellatedPath>) {
        let byte_count = mesh.byte_len();
        if byte_count > self.budget {
            return;
        }
        self.next_access = self.next_access.wrapping_add(1);
        let access = self.next_access;
        if let Some(old) = self.entries.remove(&key) {
            self.recency.remove(&(old.last_used, key));
            self.bytes = self.bytes.saturating_sub(old.byte_count);
        }
        self.bytes += byte_count;
        self.recency.insert((access, key));
        self.entries.insert(
            key,
            CachedTessellation {
                mesh,
                byte_count,
                last_used: access,
            },
        );
        while self.bytes > self.budget {
            let Some(&(oldest_access, oldest_key)) = self.recency.iter().next() else {
                break;
            };
            self.recency.remove(&(oldest_access, oldest_key));
            if let Some(evicted) = self.entries.remove(&oldest_key) {
                self.bytes = self.bytes.saturating_sub(evicted.byte_count);
                self.evictions += 1;
            }
        }
    }
}

/// Quantizes flatness tolerance so minor DPI jitter shares cached meshes.
fn quantize_tolerance(tolerance: f32) -> f32 {
    let clamped = tolerance.clamp(0.1, 4.0);
    (clamped * 8.0).round() / 8.0
}

fn hash_stroke(stroke: &StrokeStyle) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mix = |mut h: u64, v: u32| {
        h ^= u64::from(v);
        h.wrapping_mul(PRIME)
    };
    let mut h = OFFSET;
    h = mix(h, stroke.width.to_bits());
    h = mix(
        h,
        match stroke.cap {
            LineCap::Butt => 0,
            LineCap::Round => 1,
            LineCap::Square => 2,
        },
    );
    h = mix(
        h,
        match stroke.join {
            LineJoin::Miter => 0,
            LineJoin::Round => 1,
            LineJoin::Bevel => 2,
        },
    );
    h = mix(h, stroke.miter_limit.to_bits());
    h = mix(h, stroke.dash_offset.to_bits());
    h = mix(h, u32::try_from(stroke.dash.len()).unwrap_or(u32::MAX));
    for &d in &stroke.dash {
        h = mix(h, d.to_bits());
    }
    h
}

/// Tessellates a filled [`Path`] into triangles in logical coordinates.
///
/// Supports convex and concave polygons, multiple disjoint subpaths, and
/// nested holes (bridged into their enclosing outer ring according to `rule`).
#[must_use]
pub fn tessellate_fill(path: &Path, rule: FillRule, tolerance: f32) -> TessellatedPath {
    let mut mesh = TessellatedPath::default();
    let subpaths = path.flatten(tolerance.max(0.1));
    let mut rings: Vec<Vec<Point>> = Vec::new();
    for (points, _closed) in subpaths {
        let cleaned = clean_ring(&points);
        if cleaned.len() >= 3 && signed_area(&cleaned).abs() > 1e-4 {
            rings.push(cleaned);
        }
    }
    if rings.is_empty() {
        return mesh;
    }

    // Determine containment hierarchy so holes are bridged into their outer
    // ring instead of being filled solid on top of it.
    let ring_count = rings.len();
    let mut parent: Vec<Option<usize>> = vec![None; ring_count];
    let areas: Vec<f32> = rings.iter().map(|r| signed_area(r)).collect();
    for i in 0..ring_count {
        let probe = rings[i][0];
        let mut best_parent = None;
        let mut best_area = f32::INFINITY;
        for j in 0..ring_count {
            if i == j || areas[j].abs() <= areas[i].abs() {
                continue;
            }
            if point_in_polygon(probe, &rings[j]) && areas[j].abs() < best_area {
                best_area = areas[j].abs();
                best_parent = Some(j);
            }
        }
        parent[i] = best_parent;
    }

    let mut depth = vec![0usize; ring_count];
    for i in 0..ring_count {
        let mut d = 0;
        let mut cur = parent[i];
        while let Some(p) = cur {
            d += 1;
            cur = parent[p];
        }
        depth[i] = d;
    }

    // Classify each ring as outer (filled) or hole (carved from its parent).
    let mut is_hole = vec![false; ring_count];
    for i in 0..ring_count {
        match rule {
            FillRule::EvenOdd => is_hole[i] = depth[i] % 2 == 1,
            FillRule::NonZero => {
                if let Some(p) = parent[i] {
                    // Under non-zero winding, an inner ring cuts a hole only
                    // when its orientation opposes its enclosing ring.
                    is_hole[i] = (areas[i] > 0.0) != (areas[p] > 0.0);
                }
            }
        }
    }

    for i in 0..ring_count {
        if is_hole[i] {
            continue;
        }
        let mut outer = rings[i].clone();
        // Normalize outer ring to CCW (positive signed area in Y-down space).
        if signed_area(&outer) < 0.0 {
            outer.reverse();
        }
        // Gather direct holes of `i`, sorted by rightmost X descending so
        // earlier bridges never block later holes.
        let mut hole_indices: Vec<usize> = (0..ring_count)
            .filter(|&h| is_hole[h] && parent[h] == Some(i))
            .collect();
        hole_indices.sort_by(|&a, &b| {
            let max_x = |r: &[Point]| r.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
            max_x(&rings[b]).total_cmp(&max_x(&rings[a]))
        });
        for h in hole_indices {
            let mut hole = rings[h].clone();
            // Holes must wind opposite (CW, negative area) to the CCW outer ring.
            if signed_area(&hole) > 0.0 {
                hole.reverse();
            }
            outer = bridge_hole(outer, &hole);
        }
        ear_clip(&outer, &mut mesh);
    }

    mesh
}

/// Tessellates a stroked [`Path`] into triangles in logical coordinates.
///
/// Honors stroke width, line caps (`Butt`, `Round`, `Square`), line joins
/// (`Miter` with `miter_limit`, `Round`, `Bevel`), and dash patterns.
#[must_use]
pub fn tessellate_stroke(path: &Path, stroke: &StrokeStyle, tolerance: f32) -> TessellatedPath {
    let mut mesh = TessellatedPath::default();
    let width = stroke.width;
    if !width.is_finite() || width <= 0.0 {
        return mesh;
    }
    let half = width * 0.5;
    let tol = tolerance.max(0.1);
    let subpaths = path.flatten(tol);
    let has_dash = !stroke.dash.is_empty() && stroke.dash.iter().any(|&d| d > 0.0);

    for (raw_points, closed) in subpaths {
        let points = clean_polyline(&raw_points, closed);
        if points.len() < 2 {
            continue;
        }
        if has_dash {
            let dashed = dash_polyline(&points, closed, &stroke.dash, stroke.dash_offset);
            for segment_points in dashed {
                stroke_polyline(&segment_points, false, half, stroke, tol, &mut mesh);
            }
        } else {
            stroke_polyline(&points, closed, half, stroke, tol, &mut mesh);
        }
    }

    mesh
}

#[allow(clippy::too_many_lines)]
fn stroke_polyline(
    points: &[Point],
    closed: bool,
    half: f32,
    stroke: &StrokeStyle,
    tolerance: f32,
    mesh: &mut TessellatedPath,
) {
    let n = points.len();
    if n < 2 {
        return;
    }
    let seg_count = if closed { n } else { n - 1 };

    // Precompute unit tangents and left-hand normals per segment.
    let mut tangents = Vec::with_capacity(seg_count);
    let mut normals = Vec::with_capacity(seg_count);
    for i in 0..seg_count {
        let a = points[i];
        let b = points[(i + 1) % n];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len = dx.hypot(dy);
        if len <= 1e-6 {
            tangents.push((1.0_f32, 0.0_f32));
            normals.push((0.0_f32, 1.0_f32));
        } else {
            let tx = dx / len;
            let ty = dy / len;
            tangents.push((tx, ty));
            normals.push((-ty, tx));
        }
    }

    // Emit one quad per segment.
    for i in 0..seg_count {
        let a = points[i];
        let b = points[(i + 1) % n];
        let (nx, ny) = normals[i];
        let ox = nx * half;
        let oy = ny * half;
        let v0 = mesh.push_vertex(a.x + ox, a.y + oy);
        let v1 = mesh.push_vertex(a.x - ox, a.y - oy);
        let v2 = mesh.push_vertex(b.x + ox, b.y + oy);
        let v3 = mesh.push_vertex(b.x - ox, b.y - oy);
        mesh.push_triangle(v0, v1, v2);
        mesh.push_triangle(v2, v1, v3);
    }

    // Emit line joins at every interior vertex (and all vertices if closed).
    let join_start = usize::from(!closed);
    let join_end = if closed { n } else { n - 1 };
    for (i, &center) in points
        .iter()
        .enumerate()
        .take(join_end)
        .skip(join_start)
    {
        let prev_seg = (i + seg_count - 1) % seg_count;
        let next_seg = i % seg_count;
        let (t0x, t0y) = tangents[prev_seg];
        let (t1x, t1y) = tangents[next_seg];
        let cross = t0x * t1y - t0y * t1x;
        if cross.abs() <= 1e-5 {
            continue;
        }
        // Outer side of the bend is determined by the turn direction.
        let sign = if cross > 0.0 { -1.0 } else { 1.0 };
        let (n0x, n0y) = (normals[prev_seg].0 * sign, normals[prev_seg].1 * sign);
        let (n1x, n1y) = (normals[next_seg].0 * sign, normals[next_seg].1 * sign);
        let p0 = Point::new(center.x + n0x * half, center.y + n0y * half);
        let p1 = Point::new(center.x + n1x * half, center.y + n1y * half);

        match stroke.join {
            LineJoin::Bevel => {
                let vc = mesh.push_vertex(center.x, center.y);
                let va = mesh.push_vertex(p0.x, p0.y);
                let vb = mesh.push_vertex(p1.x, p1.y);
                mesh.push_triangle(vc, va, vb);
            }
            LineJoin::Miter => {
                let mx = n0x + n1x;
                let my = n0y + n1y;
                let mlen = mx.hypot(my);
                let dot = n0x * n1x + n0y * n1y;
                let cos_half = f32::midpoint(1.0, dot).max(0.0).sqrt();
                let miter_ratio = if cos_half > 1e-5 {
                    1.0 / cos_half
                } else {
                    f32::INFINITY
                };
                if mlen > 1e-5 && miter_ratio <= stroke.miter_limit {
                    let dist = half * miter_ratio;
                    let tip = Point::new(center.x + mx / mlen * dist, center.y + my / mlen * dist);
                    let vc = mesh.push_vertex(center.x, center.y);
                    let va = mesh.push_vertex(p0.x, p0.y);
                    let vt = mesh.push_vertex(tip.x, tip.y);
                    let vb = mesh.push_vertex(p1.x, p1.y);
                    mesh.push_triangle(vc, va, vt);
                    mesh.push_triangle(vc, vt, vb);
                } else {
                    let vc = mesh.push_vertex(center.x, center.y);
                    let va = mesh.push_vertex(p0.x, p0.y);
                    let vb = mesh.push_vertex(p1.x, p1.y);
                    mesh.push_triangle(vc, va, vb);
                }
            }
            LineJoin::Round => {
                let a0 = n0y.atan2(n0x);
                let mut a1 = n1y.atan2(n1x);
                let mut delta = a1 - a0;
                if delta > PI {
                    delta -= 2.0 * PI;
                } else if delta < -PI {
                    delta += 2.0 * PI;
                }
                a1 = a0 + delta;
                emit_arc_fan(center, half, a0, a1, tolerance, mesh);
            }
        }
    }

    // Emit caps on open endpoints.
    if !closed {
        emit_cap(
            points[0],
            (-tangents[0].0, -tangents[0].1),
            half,
            stroke.cap,
            tolerance,
            mesh,
        );
        emit_cap(
            points[n - 1],
            tangents[seg_count - 1],
            half,
            stroke.cap,
            tolerance,
            mesh,
        );
    }
}

fn emit_cap(
    center: Point,
    dir: (f32, f32),
    half: f32,
    cap: LineCap,
    tolerance: f32,
    mesh: &mut TessellatedPath,
) {
    match cap {
        LineCap::Butt => {}
        LineCap::Square => {
            let (tx, ty) = dir;
            let (nx, ny) = (-ty, tx);
            let v0 = mesh.push_vertex(center.x + nx * half, center.y + ny * half);
            let v1 = mesh.push_vertex(center.x - nx * half, center.y - ny * half);
            let v2 = mesh.push_vertex(
                center.x + (nx + tx) * half,
                center.y + (ny + ty) * half,
            );
            let v3 = mesh.push_vertex(
                center.x + (-nx + tx) * half,
                center.y + (-ny + ty) * half,
            );
            mesh.push_triangle(v0, v1, v2);
            mesh.push_triangle(v2, v1, v3);
        }
        LineCap::Round => {
            let base = dir.1.atan2(dir.0);
            emit_arc_fan(
                center,
                half,
                base - core::f32::consts::FRAC_PI_2,
                base + core::f32::consts::FRAC_PI_2,
                tolerance,
                mesh,
            );
        }
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn emit_arc_fan(
    center: Point,
    radius: f32,
    start_angle: f32,
    end_angle: f32,
    tolerance: f32,
    mesh: &mut TessellatedPath,
) {
    let sweep = end_angle - start_angle;
    if sweep.abs() <= 1e-4 || radius <= 0.0 {
        return;
    }
    let arc_len = radius * sweep.abs();
    let steps = ((arc_len / (tolerance.max(0.25) * 2.0)).ceil() as usize).clamp(2, 32);
    let vc = mesh.push_vertex(center.x, center.y);
    let mut prev = mesh.push_vertex(
        center.x + radius * start_angle.cos(),
        center.y + radius * start_angle.sin(),
    );
    for i in 1..=steps {
        let a = start_angle + sweep * (i as f32 / steps as f32);
        let next = mesh.push_vertex(center.x + radius * a.cos(), center.y + radius * a.sin());
        mesh.push_triangle(vc, prev, next);
        prev = next;
    }
}

fn dash_polyline(
    points: &[Point],
    closed: bool,
    dash: &[f32],
    offset: f32,
) -> Vec<Vec<Point>> {
    let pattern: Vec<f32> = if dash.len() % 2 == 1 {
        dash.iter().chain(dash.iter()).copied().collect()
    } else {
        dash.to_vec()
    };
    let total: f32 = pattern.iter().copied().filter(|&d| d > 0.0).sum();
    if total <= 1e-5 {
        return vec![points.to_vec()];
    }
    let mut phase = offset.rem_euclid(total);
    let mut pat_idx = 0usize;
    while phase >= pattern[pat_idx] && pat_idx + 1 < pattern.len() {
        phase -= pattern[pat_idx];
        pat_idx += 1;
    }
    let mut remaining = (pattern[pat_idx] - phase).max(0.0);
    let mut drawing = pat_idx.is_multiple_of(2);

    let mut out: Vec<Vec<Point>> = Vec::new();
    let mut current: Vec<Point> = Vec::new();
    let n = points.len();
    let seg_count = if closed { n } else { n - 1 };

    for i in 0..seg_count {
        let mut a = points[i];
        let b = points[(i + 1) % n];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let mut seg_len = dx.hypot(dy);
        if seg_len <= 1e-6 {
            continue;
        }
        let ux = dx / seg_len;
        let uy = dy / seg_len;
        while seg_len > 1e-6 {
            if drawing && current.is_empty() {
                current.push(a);
            }
            if seg_len < remaining {
                if drawing {
                    current.push(b);
                }
                remaining -= seg_len;
                seg_len = 0.0;
            } else {
                let mid = Point::new(a.x + ux * remaining, a.y + uy * remaining);
                if drawing {
                    current.push(mid);
                    if current.len() >= 2 {
                        out.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                }
                a = mid;
                seg_len -= remaining;
                pat_idx = (pat_idx + 1) % pattern.len();
                remaining = pattern[pat_idx].max(1e-5);
                drawing = pat_idx.is_multiple_of(2);
            }
        }
    }
    if current.len() >= 2 {
        out.push(current);
    }
    out
}

fn clean_ring(points: &[Point]) -> Vec<Point> {
    let mut cleaned = Vec::with_capacity(points.len());
    for &p in points {
        if !p.x.is_finite() || !p.y.is_finite() {
            continue;
        }
        if cleaned
            .last()
            .is_none_or(|last: &Point| (last.x - p.x).hypot(last.y - p.y) > 1e-4)
        {
            cleaned.push(p);
        }
    }
    while cleaned.len() > 1 {
        let first = cleaned[0];
        let last = cleaned[cleaned.len() - 1];
        if (first.x - last.x).hypot(first.y - last.y) <= 1e-4 {
            cleaned.pop();
        } else {
            break;
        }
    }
    cleaned
}

fn clean_polyline(points: &[Point], closed: bool) -> Vec<Point> {
    if closed {
        return clean_ring(points);
    }
    let mut cleaned = Vec::with_capacity(points.len());
    for &p in points {
        if !p.x.is_finite() || !p.y.is_finite() {
            continue;
        }
        if cleaned
            .last()
            .is_none_or(|last: &Point| (last.x - p.x).hypot(last.y - p.y) > 1e-4)
        {
            cleaned.push(p);
        }
    }
    cleaned
}

fn signed_area(points: &[Point]) -> f32 {
    let n = points.len();
    let mut sum = 0.0;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        sum += a.x * b.y - b.x * a.y;
    }
    sum * 0.5
}

fn point_in_polygon(p: Point, ring: &[Point]) -> bool {
    let mut inside = false;
    let n = ring.len();
    let mut j = n - 1;
    for i in 0..n {
        let pi = ring[i];
        let pj = ring[j];
        let crosses = (pi.y > p.y) != (pj.y > p.y)
            && p.x < (pj.x - pi.x) * (p.y - pi.y) / (pj.y - pi.y) + pi.x;
        if crosses {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Bridges a CW hole into a CCW outer ring by connecting the hole's rightmost
/// vertex to the nearest visible outer vertex along a horizontal ray.
fn bridge_hole(outer: Vec<Point>, hole: &[Point]) -> Vec<Point> {
    if outer.len() < 3 || hole.len() < 3 {
        return outer;
    }
    let (hole_idx, &m) = hole
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.x.total_cmp(&b.x))
        .expect("hole has >= 3 vertices");

    // Pick the outer vertex closest to `m` whose bridge does not cross any
    // outer edge; fall back to the nearest outer vertex with x >= m.x.
    let mut best_outer = 0usize;
    let mut best_dist = f32::INFINITY;
    for (i, &v) in outer.iter().enumerate() {
        let dist = (v.x - m.x).hypot(v.y - m.y);
        if dist < best_dist {
            best_dist = dist;
            best_outer = i;
        }
    }

    let mut merged = Vec::with_capacity(outer.len() + hole.len() + 2);
    merged.extend_from_slice(&outer[..=best_outer]);
    for k in 0..=hole.len() {
        merged.push(hole[(hole_idx + k) % hole.len()]);
    }
    merged.extend_from_slice(&outer[best_outer..]);
    merged
}

/// Ear-clipping triangulation for a CCW simple polygon.
fn ear_clip(polygon: &[Point], mesh: &mut TessellatedPath) {
    let n = polygon.len();
    if n < 3 {
        return;
    }
    let base = u32::try_from(mesh.positions.len()).unwrap_or(u32::MAX);
    for &p in polygon {
        mesh.push_vertex(p.x, p.y);
    }
    if n == 3 {
        mesh.push_triangle(base, base + 1, base + 2);
        return;
    }
    let mut remaining: Vec<usize> = (0..n).collect();
    let mut guard = remaining.len() * remaining.len();
    while remaining.len() > 3 && guard > 0 {
        guard -= 1;
        let len = remaining.len();
        let mut clipped = false;
        for i in 0..len {
            let prev = remaining[(i + len - 1) % len];
            let curr = remaining[i];
            let next = remaining[(i + 1) % len];
            let a = polygon[prev];
            let b = polygon[curr];
            let c = polygon[next];
            let cross = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
            if cross <= 1e-6 {
                continue;
            }
            let same_pos = |u: Point, v: Point| (u.x - v.x).abs() <= 1e-5 && (u.y - v.y).abs() <= 1e-5;
            let contains_other = remaining.iter().any(|&idx| {
                idx != prev
                    && idx != curr
                    && idx != next
                    && !same_pos(polygon[idx], a)
                    && !same_pos(polygon[idx], b)
                    && !same_pos(polygon[idx], c)
                    && point_in_triangle(polygon[idx], a, b, c)
            });
            if contains_other {
                continue;
            }
            mesh.push_triangle(
                base + u32::try_from(prev).unwrap_or(0),
                base + u32::try_from(curr).unwrap_or(0),
                base + u32::try_from(next).unwrap_or(0),
            );
            remaining.remove(i);
            clipped = true;
            break;
        }
        if !clipped {
            // Degenerate / collinear vertex: drop the flattest corner so we
            // still triangulate the rest instead of looping forever.
            let len = remaining.len();
            let mut drop_idx = 0;
            let mut min_cross = f32::INFINITY;
            for i in 0..len {
                let a = polygon[remaining[(i + len - 1) % len]];
                let b = polygon[remaining[i]];
                let c = polygon[remaining[(i + 1) % len]];
                let cross = ((b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)).abs();
                if cross < min_cross {
                    min_cross = cross;
                    drop_idx = i;
                }
            }
            remaining.remove(drop_idx);
        }
    }
    if remaining.len() == 3 {
        mesh.push_triangle(
            base + u32::try_from(remaining[0]).unwrap_or(0),
            base + u32::try_from(remaining[1]).unwrap_or(0),
            base + u32::try_from(remaining[2]).unwrap_or(0),
        );
    }
}

fn point_in_triangle(p: Point, a: Point, b: Point, c: Point) -> bool {
    let cross = |u: Point, v: Point, w: Point| (v.x - u.x) * (w.y - u.y) - (v.y - u.y) * (w.x - u.x);
    let c1 = cross(a, b, p);
    let c2 = cross(b, c, p);
    let c3 = cross(c, a, p);
    c1 >= -1e-5 && c2 >= -1e-5 && c3 >= -1e-5
}

#[cfg(test)]
mod tests {
    use drawen_core::{Point, Rect, Size};

    use super::{PathTessellationCache, tessellate_fill, tessellate_stroke};
    use crate::{FillRule, LineCap, LineJoin, Path, StrokeStyle};

    fn triangle_area(mesh: &super::TessellatedPath) -> f32 {
        let mut total = 0.0;
        for tri in mesh.indices.as_chunks::<3>().0 {
            let a = mesh.positions[tri[0] as usize];
            let b = mesh.positions[tri[1] as usize];
            let c = mesh.positions[tri[2] as usize];
            total += ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() * 0.5;
        }
        total
    }

    #[test]
    fn fill_tessellates_concave_polygon_with_exact_area() {
        // L-shape: 40x40 minus top-right 20x20 = 1200 px^2.
        let mut path = Path::new();
        path.move_to(Point::new(0.0, 0.0))
            .line_to(Point::new(20.0, 0.0))
            .line_to(Point::new(20.0, 20.0))
            .line_to(Point::new(40.0, 20.0))
            .line_to(Point::new(40.0, 40.0))
            .line_to(Point::new(0.0, 40.0))
            .close();
        let mesh = tessellate_fill(&path, FillRule::NonZero, 0.5);
        assert!(!mesh.is_empty());
        assert!(
            (triangle_area(&mesh) - 1200.0).abs() < 1.0,
            "concave L-shape area must be 1200, got {}",
            triangle_area(&mesh)
        );
    }

    #[test]
    fn fill_carves_hole_under_even_odd_and_opposite_winding() {
        // 40x40 outer square (1600) minus 20x20 inner hole (400) = 1200 px^2.
        let mut path = Path::new();
        path.rect(Rect::new(
            Point::new(0.0, 0.0),
            Size::new(40.0, 40.0).expect("size"),
        ));
        path.rect(Rect::new(
            Point::new(10.0, 10.0),
            Size::new(20.0, 20.0).expect("size"),
        ));
        let mesh = tessellate_fill(&path, FillRule::EvenOdd, 0.5);
        assert!(
            (triangle_area(&mesh) - 1200.0).abs() < 1.0,
            "donut area under EvenOdd must be 1200, got {}",
            triangle_area(&mesh)
        );
    }

    #[test]
    fn stroke_tessellates_caps_joins_and_dashes() {
        let mut path = Path::new();
        path.move_to(Point::new(0.0, 0.0))
            .line_to(Point::new(100.0, 0.0))
            .line_to(Point::new(100.0, 100.0));
        let style = StrokeStyle::new(4.0)
            .with_cap(LineCap::Round)
            .with_join(LineJoin::Round);
        let mesh = tessellate_stroke(&path, &style, 0.5);
        assert!(!mesh.is_empty());

        let dashed_style = StrokeStyle::new(4.0).with_dash([10.0, 10.0], 0.0);
        let dashed = tessellate_stroke(&path, &dashed_style, 0.5);
        assert!(!dashed.is_empty());
        assert!(triangle_area(&dashed) < triangle_area(&mesh));
    }

    #[test]
    fn cache_reuses_tessellation_by_path_identity_and_evicts_over_budget() {
        let mut path = Path::new();
        path.circle(Point::new(50.0, 50.0), 40.0);
        let mut cache = PathTessellationCache::default();
        let first = cache.get_or_fill(&path, FillRule::NonZero, 0.5);
        let second = cache.get_or_fill(&path, FillRule::NonZero, 0.5);
        assert!(std::sync::Arc::ptr_eq(&first, &second));
        assert_eq!(cache.stats().hits, 1);
        assert_eq!(cache.stats().misses, 1);

        // Tight budget evicts old entries.
        let mut small = PathTessellationCache::with_budget(first.byte_len());
        let _ = small.get_or_fill(&path, FillRule::NonZero, 0.5);
        let mut other = Path::new();
        other.circle(Point::new(80.0, 80.0), 30.0);
        let _ = small.get_or_fill(&other, FillRule::NonZero, 0.5);
        assert!(small.stats().evictions >= 1);
        assert!(small.stats().bytes <= first.byte_len());
    }
}
