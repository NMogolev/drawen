//! Lightweight deterministic CPU particle system emitting [`crate::Billboard`]s.
//!
//! No threads, timers, or platform clocks are used: applications advance
//! simulations explicitly with [`ParticleSystem::step`] (for example from a
//! fixed-timestep loop) and append live particles to a [`crate::Scene`] via
//! [`crate::Scene::add_particles`].

use std::sync::Arc;

use crate::math::{Vec2, Vec3};
use crate::scene::{AlphaMode, Billboard, BillboardMode, Color};
use crate::texture::{Texture, TextureArray};

/// One simulated particle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Particle {
    /// Current world-space position.
    pub position: Vec3,
    /// Current velocity in world units per second.
    pub velocity: Vec3,
    /// Constant acceleration in world units per second squared (e.g. gravity).
    pub acceleration: Vec3,
    /// Elapsed age in seconds.
    pub age: f32,
    /// Total lifetime in seconds; particle is removed once `age >= lifetime`.
    pub lifetime: f32,
    /// Billboard size at spawn (`age == 0`).
    pub size_start: Vec2,
    /// Billboard size at expiration (`age == lifetime`).
    pub size_end: Vec2,
    /// Linear RGBA color at spawn.
    pub color_start: Color,
    /// Linear RGBA color at expiration.
    pub color_end: Color,
    /// Roll angle in radians around the camera view axis.
    pub rotation: f32,
    /// Roll angular velocity in radians per second.
    pub angular_velocity: f32,
    /// Texture array layer index (ignored when no [`TextureArray`] is attached).
    pub texture_layer: u32,
}

impl Particle {
    /// Creates a particle with linear fade from `color_start` to `color_end`.
    #[must_use]
    pub const fn new(position: Vec3, velocity: Vec3, lifetime: f32) -> Self {
        Self {
            position,
            velocity,
            acceleration: Vec3::ZERO,
            age: 0.0,
            lifetime,
            size_start: Vec2::new(0.25, 0.25),
            size_end: Vec2::new(0.25, 0.25),
            color_start: Color::WHITE,
            color_end: Color::TRANSPARENT,
            rotation: 0.0,
            angular_velocity: 0.0,
            texture_layer: 0,
        }
    }
}

/// Parameters controlling randomized burst and continuous particle emission.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleEmitter {
    /// World-space emission center.
    pub origin: Vec3,
    /// Half-extents of the random spawn box around `origin`.
    pub spread: Vec3,
    /// Minimum initial velocity component-wise.
    pub velocity_min: Vec3,
    /// Maximum initial velocity component-wise.
    pub velocity_max: Vec3,
    /// Acceleration applied to spawned particles (e.g. `Vec3::new(0.0, -9.8, 0.0)`).
    pub acceleration: Vec3,
    /// Minimum lifetime in seconds.
    pub lifetime_min: f32,
    /// Maximum lifetime in seconds.
    pub lifetime_max: f32,
    /// Starting billboard size.
    pub size_start: Vec2,
    /// Ending billboard size.
    pub size_end: Vec2,
    /// Starting linear color.
    pub color_start: Color,
    /// Ending linear color.
    pub color_end: Color,
    /// Maximum absolute initial roll angle in radians (`0.0` = upright).
    pub rotation_spread: f32,
    /// Maximum absolute angular velocity in radians per second.
    pub angular_velocity_spread: f32,
    /// Texture array layer assigned to spawned particles.
    pub texture_layer: u32,
}

impl Default for ParticleEmitter {
    fn default() -> Self {
        Self {
            origin: Vec3::ZERO,
            spread: Vec3::ZERO,
            velocity_min: Vec3::new(-0.5, 1.0, -0.5),
            velocity_max: Vec3::new(0.5, 2.5, 0.5),
            acceleration: Vec3::ZERO,
            lifetime_min: 0.6,
            lifetime_max: 1.4,
            size_start: Vec2::new(0.25, 0.25),
            size_end: Vec2::new(0.5, 0.5),
            color_start: Color::from_srgb8(220, 220, 220, 220),
            color_end: Color::from_srgb8(220, 220, 220, 0),
            rotation_spread: 0.0,
            angular_velocity_spread: 0.0,
            texture_layer: 0,
        }
    }
}

/// A bounded, deterministic CPU particle pool that renders as instanced
/// [`Billboard`]s.
#[derive(Clone, Debug)]
pub struct ParticleSystem {
    particles: Vec<Particle>,
    max_particles: usize,
    mode: BillboardMode,
    alpha_mode: AlphaMode,
    texture: Option<Arc<Texture>>,
    texture_array: Option<Arc<TextureArray>>,
    uv_min: Vec2,
    uv_max: Vec2,
    emit_accumulator: f32,
    rng_state: u64,
}

impl ParticleSystem {
    /// Creates an empty particle system capped at `max_particles` live
    /// particles.
    #[must_use]
    pub fn new(max_particles: usize) -> Self {
        Self {
            particles: Vec::new(),
            max_particles,
            mode: BillboardMode::Spherical,
            alpha_mode: AlphaMode::Blend,
            texture: None,
            texture_array: None,
            uv_min: Vec2::ZERO,
            uv_max: Vec2::new(1.0, 1.0),
            emit_accumulator: 0.0,
            rng_state: 0x9E37_79B9_7F4A_7C15,
        }
    }

    /// Sets the deterministic PRNG seed (`0` is remapped to a non-zero state).
    #[must_use]
    pub const fn with_seed(mut self, seed: u64) -> Self {
        self.rng_state = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        self
    }

    /// Sets the [`BillboardMode`] used for emitted billboards.
    #[must_use]
    pub const fn with_mode(mut self, mode: BillboardMode) -> Self {
        self.mode = mode;
        self
    }

    /// Sets the [`AlphaMode`] used for emitted billboards.
    #[must_use]
    pub const fn with_alpha_mode(mut self, alpha_mode: AlphaMode) -> Self {
        self.alpha_mode = alpha_mode;
        self
    }

    /// Attaches a single 2D sprite texture to emitted billboards.
    #[must_use]
    pub fn with_texture(mut self, texture: Arc<Texture>) -> Self {
        self.texture = Some(texture);
        self.texture_array = None;
        self
    }

    /// Attaches a [`TextureArray`] to emitted billboards (indexed by
    /// [`Particle::texture_layer`]).
    #[must_use]
    pub fn with_texture_array(mut self, array: Arc<TextureArray>) -> Self {
        self.texture_array = Some(array);
        self.texture = None;
        self
    }

    /// Sets a sub-rectangle UV window for atlas sprites.
    #[must_use]
    pub const fn with_uv_rect(mut self, uv_min: Vec2, uv_max: Vec2) -> Self {
        self.uv_min = uv_min;
        self.uv_max = uv_max;
        self
    }

    /// Returns the number of currently live particles.
    #[must_use]
    pub fn len(&self) -> usize {
        self.particles.len()
    }

    /// Returns whether there are no live particles.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.particles.is_empty()
    }

    /// Returns the configured maximum live particle budget.
    #[must_use]
    pub const fn capacity_limit(&self) -> usize {
        self.max_particles
    }

    /// Returns a slice of live particles.
    #[must_use]
    pub fn particles(&self) -> &[Particle] {
        &self.particles
    }

    /// Removes all live particles and resets the continuous emission
    /// accumulator.
    pub fn clear(&mut self) {
        self.particles.clear();
        self.emit_accumulator = 0.0;
    }

    /// Spawns one particle if below `max_particles` and `lifetime > 0`.
    pub fn spawn(&mut self, particle: Particle) -> bool {
        if self.particles.len() >= self.max_particles
            || !particle.lifetime.is_finite()
            || particle.lifetime <= 0.0
        {
            return false;
        }
        self.particles.push(particle);
        true
    }

    /// Spawns up to `count` randomized particles from `emitter`.
    pub fn spawn_burst(&mut self, count: usize, emitter: &ParticleEmitter) {
        for _ in 0..count {
            if self.particles.len() >= self.max_particles {
                break;
            }
            let position = Vec3::new(
                emitter.origin.x + self.next_signed() * emitter.spread.x,
                emitter.origin.y + self.next_signed() * emitter.spread.y,
                emitter.origin.z + self.next_signed() * emitter.spread.z,
            );
            let velocity = Vec3::new(
                lerp(
                    emitter.velocity_min.x,
                    emitter.velocity_max.x,
                    self.next_unit(),
                ),
                lerp(
                    emitter.velocity_min.y,
                    emitter.velocity_max.y,
                    self.next_unit(),
                ),
                lerp(
                    emitter.velocity_min.z,
                    emitter.velocity_max.z,
                    self.next_unit(),
                ),
            );
            let lifetime =
                lerp(emitter.lifetime_min, emitter.lifetime_max, self.next_unit()).max(1.0e-4);
            let rotation = self.next_signed() * emitter.rotation_spread;
            let angular_velocity = self.next_signed() * emitter.angular_velocity_spread;
            self.particles.push(Particle {
                position,
                velocity,
                acceleration: emitter.acceleration,
                age: 0.0,
                lifetime,
                size_start: emitter.size_start,
                size_end: emitter.size_end,
                color_start: emitter.color_start,
                color_end: emitter.color_end,
                rotation,
                angular_velocity,
                texture_layer: emitter.texture_layer,
            });
        }
    }

    /// Continuously emits particles at `rate` particles per second over `dt`.
    pub fn emit_continuous(&mut self, dt: f32, rate: f32, emitter: &ParticleEmitter) {
        if !dt.is_finite() || dt <= 0.0 || !rate.is_finite() || rate <= 0.0 {
            return;
        }
        self.emit_accumulator += dt * rate;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let count = self.emit_accumulator.floor() as usize;
        if count > 0 {
            #[allow(clippy::cast_precision_loss)]
            {
                self.emit_accumulator -= count as f32;
            }
            self.spawn_burst(count, emitter);
        }
    }

    /// Advances all live particles by `dt` seconds and removes expired ones.
    pub fn step(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let mut index = 0;
        while index < self.particles.len() {
            let p = &mut self.particles[index];
            p.age += dt;
            if p.age >= p.lifetime {
                self.particles.swap_remove(index);
                continue;
            }
            p.velocity += p.acceleration * dt;
            p.position += p.velocity * dt;
            p.rotation += p.angular_velocity * dt;
            index += 1;
        }
    }

    /// Appends a [`Billboard`] for every live particle to `out`.
    pub fn append_billboards(&self, out: &mut Vec<Billboard>) {
        out.reserve(self.particles.len());
        for p in &self.particles {
            let t = (p.age / p.lifetime).clamp(0.0, 1.0);
            let size = p.size_start.lerp(p.size_end, t);
            let color = Color::linear_rgba(
                lerp(p.color_start.red, p.color_end.red, t),
                lerp(p.color_start.green, p.color_end.green, t),
                lerp(p.color_start.blue, p.color_end.blue, t),
                lerp(p.color_start.alpha, p.color_end.alpha, t),
            );
            let mut bb = Billboard::new(p.position, size, color)
                .with_mode(self.mode)
                .with_rotation(p.rotation)
                .with_alpha_mode(self.alpha_mode)
                .with_uv_rect(self.uv_min, self.uv_max)
                .with_texture_layer(p.texture_layer);
            if let Some(tex) = &self.texture {
                bb = bb.with_texture(Arc::clone(tex));
            } else if let Some(arr) = &self.texture_array {
                bb = bb.with_texture_array(Arc::clone(arr));
            }
            out.push(bb);
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        x
    }

    #[allow(clippy::cast_precision_loss)]
    fn next_unit(&mut self) -> f32 {
        // Use top 24 bits for uniform [0.0, 1.0) f32.
        ((self.next_u64() >> 40) as f32) * (1.0 / 16_777_216.0)
    }

    fn next_signed(&mut self) -> f32 {
        self.next_unit() * 2.0 - 1.0
    }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::{ParticleEmitter, ParticleSystem};
    use crate::math::Vec3;

    #[test]
    fn burst_step_and_expiry_are_deterministic_and_bounded() {
        let emitter = ParticleEmitter {
            origin: Vec3::new(1.0, 2.0, 3.0),
            spread: Vec3::new(0.2, 0.2, 0.2),
            acceleration: Vec3::new(0.0, -9.8, 0.0),
            lifetime_min: 0.5,
            lifetime_max: 0.5,
            ..ParticleEmitter::default()
        };
        let mut a = ParticleSystem::new(8).with_seed(42);
        let mut b = ParticleSystem::new(8).with_seed(42);
        a.spawn_burst(12, &emitter);
        b.spawn_burst(12, &emitter);
        assert_eq!(a.len(), 8);
        assert_eq!(a.particles(), b.particles());

        a.step(0.25);
        assert_eq!(a.len(), 8);
        let mut billboards = Vec::new();
        a.append_billboards(&mut billboards);
        assert_eq!(billboards.len(), 8);

        a.step(0.3);
        assert!(a.is_empty());
    }
}
