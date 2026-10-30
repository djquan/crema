#![allow(dead_code)]

use crema_core::LinearImage;

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// Uniform in `[0, 1)`.
    pub fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.unit()
    }

    pub fn below(&mut self, n: u32) -> u32 {
        (self.next_u64() % u64::from(n)) as u32
    }

    pub fn chance(&mut self, p: f32) -> bool {
        self.unit() < p
    }
}

/// Mostly display-range values, with some above white and a few slightly negative, as a
/// camera matrix produces.
pub fn noise_image(rng: &mut Rng, width: u32, height: u32) -> LinearImage {
    let pixels = (0..width * height)
        .map(|_| {
            let scale = if rng.chance(0.1) { 4.0 } else { 1.0 };
            std::array::from_fn(|_| rng.range(-0.02, 1.0) * scale)
        })
        .collect();
    LinearImage::new(width, height, pixels).expect("sized to match")
}

pub fn exact_srgb(linear: f32) -> f64 {
    let x = f64::from(linear).clamp(0.0, 1.0);
    if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}
