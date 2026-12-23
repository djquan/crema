/// A unit vector that is close to those of the same individual and far from others', in 8
/// bits a component. That takes a quarter of the memory of floats, and moves a similarity by
/// less than 0.01.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Embedding(Box<[i8]>);

impl Embedding {
    /// The direction of `vector`. `None` when it has none: empty, all zero, or not finite.
    pub fn new(vector: &[f32]) -> Option<Embedding> {
        let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
        let peak = vector.iter().fold(0.0f32, |peak, v| peak.max(v.abs()));
        if !length.is_finite() || peak <= 0.0 {
            return None;
        }
        Some(Embedding(
            vector
                .iter()
                .map(|v| (v / peak * 127.0).round() as i8)
                .collect(),
        ))
    }

    /// One stored earlier with [`bytes`](Self::bytes).
    pub fn from_bytes(bytes: &[u8]) -> Option<Embedding> {
        let values: Box<[i8]> = bytes.iter().map(|&b| b as i8).collect();
        values.iter().any(|&v| v != 0).then_some(Embedding(values))
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.0.iter().map(|&v| v as u8).collect()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The cosine between the two: 1 for the same direction, near 0 for strangers. 0 when
    /// they come from different models.
    pub fn similarity(&self, other: &Embedding) -> f32 {
        if self.len() != other.len() {
            return 0.0;
        }
        dot(&self.0, &other.0) as f32 * self.scale() * other.scale()
    }

    pub(crate) fn values(&self) -> &[i8] {
        &self.0
    }

    /// What the stored values are multiplied by to make a unit vector.
    pub(crate) fn scale(&self) -> f32 {
        1.0 / (dot(&self.0, &self.0) as f32).sqrt()
    }
}

pub(crate) fn dot(a: &[i8], b: &[i8]) -> i32 {
    a.iter()
        .zip(b)
        .map(|(&a, &b)| i32::from(a) * i32::from(b))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repeatable vector of values in -1 to 1.
    fn vector(seed: u32, len: usize) -> Vec<f32> {
        let mut state = seed.wrapping_mul(2_654_435_761).max(1);
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as f32 / u32::MAX as f32 * 2.0 - 1.0
            })
            .collect()
    }

    fn cosine(a: &[f32], b: &[f32]) -> f32 {
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f32>();
        dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()
    }

    #[test]
    fn eight_bits_keep_the_similarity_of_the_floats() {
        for len in [128, 384, 512] {
            for seed in 1..40 {
                let a = vector(seed, len);
                let noise = vector(seed + 100, len);
                let b: Vec<f32> = a.iter().zip(&noise).map(|(a, n)| a + n).collect();
                let kept = Embedding::new(&a)
                    .unwrap()
                    .similarity(&Embedding::new(&b).unwrap());
                assert!((kept - cosine(&a, &b)).abs() < 0.01, "{len} {seed}");
            }
        }
    }

    #[test]
    fn a_vector_without_a_direction_is_refused() {
        assert!(Embedding::new(&[]).is_none());
        assert!(Embedding::new(&[0.0; 8]).is_none());
        assert!(Embedding::new(&[1.0, f32::NAN]).is_none());
        assert!(Embedding::new(&[f32::INFINITY, 1.0]).is_none());
        assert!(Embedding::from_bytes(&[0; 8]).is_none());
    }

    #[test]
    fn bytes_read_back_as_the_same_embedding() {
        let a = Embedding::new(&vector(3, 128)).unwrap();
        assert_eq!(Embedding::from_bytes(&a.bytes()), Some(a));
    }

    #[test]
    fn embeddings_of_two_models_are_never_alike() {
        let a = Embedding::new(&[1.0; 128]).unwrap();
        assert_eq!(a.similarity(&Embedding::new(&[1.0; 512]).unwrap()), 0.0);
    }
}
