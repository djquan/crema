//! Pure image math: edits applied to scene-linear Rec.709, then encoded for display.

mod pyramid;
mod resample;

pub use pyramid::Pyramid;
