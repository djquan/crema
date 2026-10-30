use crema_core::LinearImage;
use rayon::prelude::*;

/// For each output index, the first source index and the weights of the source pixels
/// its footprint overlaps. Weights sum to 1.
fn footprints(src: usize, dst: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = src as f64 / dst as f64;
    (0..dst)
        .map(|i| {
            let (a, b) = (i as f64 * scale, (i + 1) as f64 * scale);
            let first = a.floor() as usize;
            let last = (b.ceil() as usize).min(src).max(first + 1);
            let weights = (first..last)
                .map(|j| ((b.min(j as f64 + 1.0) - a.max(j as f64)) / scale) as f32)
                .collect();
            (first, weights)
        })
        .collect()
}

/// Area-average resample: each output pixel is the mean of the source area it covers.
pub fn resize(src: &LinearImage, width: u32, height: u32) -> LinearImage {
    let (sw, sh) = (src.width as usize, src.height as usize);
    let (dw, dh) = (width as usize, height as usize);
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return LinearImage::new(width, height, vec![[0.0; 3]; dw * dh]).expect("sized to match");
    }
    let xs = footprints(sw, dw);
    let mut wide = vec![[0.0f32; 3]; dw * sh];
    wide.par_chunks_mut(dw).enumerate().for_each(|(y, row)| {
        let src_row = &src.pixels[y * sw..(y + 1) * sw];
        for (p, (first, weights)) in row.iter_mut().zip(&xs) {
            *p = weights.iter().enumerate().fold([0.0; 3], |acc, (k, wt)| {
                let s = src_row[first + k];
                std::array::from_fn(|c| acc[c] + s[c] * wt)
            });
        }
    });
    let ys = footprints(sh, dh);
    let mut pixels = vec![[0.0f32; 3]; dw * dh];
    pixels
        .par_chunks_mut(dw)
        .zip(&ys)
        .for_each(|(row, (first, weights))| {
            for (k, wt) in weights.iter().enumerate() {
                let src_row = &wide[(first + k) * dw..(first + k + 1) * dw];
                for (p, s) in row.iter_mut().zip(src_row) {
                    *p = std::array::from_fn(|c| p[c] + s[c] * wt);
                }
            }
        });
    LinearImage::new(width, height, pixels).expect("sized to match")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_weights_sum_to_one() {
        for (src, dst) in [(10, 3), (9504, 1188), (7, 7), (3, 8), (1, 1), (5, 2)] {
            for (first, w) in footprints(src, dst) {
                let sum: f32 = w.iter().sum();
                assert!((sum - 1.0).abs() < 1e-5, "{src}->{dst}: {sum}");
                assert!(first + w.len() <= src);
                assert!(w.iter().all(|v| *v >= 0.0));
            }
        }
    }

    #[test]
    fn halving_averages_blocks() {
        let src = LinearImage::new(4, 2, (0..8).map(|i| [i as f32, 1.0, 0.0]).collect()).unwrap();
        let out = resize(&src, 2, 1);
        assert_eq!(out.pixels, vec![[2.5, 1.0, 0.0], [4.5, 1.0, 0.0]]);
    }

    #[test]
    fn odd_sizes_weight_partial_pixels() {
        let src = LinearImage::new(3, 1, vec![[0.0; 3], [3.0; 3], [6.0; 3]]).unwrap();
        let out = resize(&src, 2, 1);
        for (p, want) in out.pixels.iter().zip([1.0, 5.0]) {
            assert!(p.iter().all(|v| (v - want).abs() < 1e-5), "{p:?} vs {want}");
        }
    }

    #[test]
    fn preserves_mean_and_flat_fields() {
        let (w, h) = (37u32, 23u32);
        let src = LinearImage::new(
            w,
            h,
            (0..w * h).map(|i| [(i % 13) as f32, 0.5, 2.0]).collect(),
        )
        .unwrap();
        let mean = |img: &LinearImage| {
            img.pixels.iter().map(|p| f64::from(p[0])).sum::<f64>() / img.pixels.len() as f64
        };
        for (dw, dh) in [(10, 7), (37, 23), (1, 1), (36, 22)] {
            let out = resize(&src, dw, dh);
            assert_eq!(out.pixels.len(), (dw * dh) as usize);
            assert!(
                out.pixels
                    .iter()
                    .all(|p| (p[1] - 0.5).abs() < 1e-6 && (p[2] - 2.0).abs() < 1e-5)
            );
            if w % dw == 0 && h % dh == 0 {
                assert!((mean(&out) - mean(&src)).abs() < 1e-4);
            }
        }
        assert_eq!(resize(&src, w, h), src);
    }
}
