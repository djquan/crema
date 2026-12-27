//! Memory reservations shared by decoders and export. Each gate owns its limit.

use super::{DecodeError, Decoded, Extent, LensCorrection, decode_reserved};
use std::path::Path;

/// Decodes hold their working sets under this many bytes between them, so the thumbnail
/// workers and the viewer never each develop a panorama at once. A decode costing more than
/// all of it waits for the others and then runs alone.
pub(super) const DECODE_BUDGET: u64 = 2 << 30;

/// A linear RAW holds three samples a pixel, a four-colour one or a picture with alpha four.
pub(super) const MOST_SAMPLES_PER_PIXEL: u64 = 4;

/// The largest picture Crema decodes. The largest that cameras make are the 400 MP composites
/// of medium format multi-shot backs.
pub(super) const MOST_PIXELS: u64 = 500_000_000;

pub(super) const TOO_LARGE: &str = "the picture is larger than Crema opens";

pub(super) struct Gate {
    budget: u64,
    queue: std::sync::Mutex<Queue>,
    freed: std::sync::Condvar,
}

/// Bytes held, and the tickets that keep waiters in order, so a large decode that must wait
/// for room is not overtaken by a stream of small ones.
struct Queue {
    used: u64,
    issued: u64,
    admitted: u64,
}

pub(super) static GATE: Gate = Gate::new(DECODE_BUDGET);

/// Keep the source charged while the export sizes its render.
pub fn decode_for_export<T>(
    path: &Path,
    lens: LensCorrection,
    render_cost: impl FnOnce(&Decoded) -> Result<(u64, T), DecodeError>,
) -> Result<(Decoded, Permit, T), DecodeError> {
    // Only one job can grow its permit. Two upgrades could each wait for the other's bytes.
    static UPGRADING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _upgrade = UPGRADING.lock().unwrap_or_else(|e| e.into_inner());
    let (decoded, mut permit) = decode_reserved(path, Extent::Full, lens)?;
    let decoded = decoded.complete(path)?;
    let (cost, plan) = render_cost(&decoded)?;
    permit.resize(cost);
    Ok((decoded, permit, plan))
}

/// Holds `cost` bytes of a gate's budget until dropped.
pub struct Permit {
    gate: &'static Gate,
    cost: u64,
}

impl Gate {
    pub(super) const fn new(budget: u64) -> Self {
        Self {
            budget,
            queue: std::sync::Mutex::new(Queue {
                used: 0,
                issued: 0,
                admitted: 0,
            }),
            freed: std::sync::Condvar::new(),
        }
    }

    pub(super) fn admit(&'static self, cost: u64) -> Permit {
        let budget = self.budget;
        let cost = cost.clamp(1, budget);
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let ticket = queue.issued;
        queue.issued += 1;
        while queue.admitted != ticket || queue.used + cost > budget {
            queue = self.freed.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
        queue.admitted += 1;
        queue.used += cost;
        self.freed.notify_all();
        Permit { gate: self, cost }
    }
}

impl Permit {
    #[cfg(test)]
    pub(super) fn reserved(&self) -> u64 {
        self.cost
    }

    /// Release render scratch while retaining the pixels and encoder buffers.
    pub fn shrink_to(&mut self, bytes: u64) {
        self.resize(bytes.min(self.cost));
    }

    fn resize(&mut self, bytes: u64) {
        let budget = self.gate.budget;
        let cost = bytes.clamp(1, budget);
        let mut queue = self.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
        // A queued decode may itself need these pixels released before it can start.
        while queue.used - self.cost + cost > budget {
            queue = self
                .gate
                .freed
                .wait(queue)
                .unwrap_or_else(|e| e.into_inner());
        }
        queue.used = queue.used - self.cost + cost;
        self.cost = cost;
        self.gate.freed.notify_all();
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut queue = self.gate.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.used -= self.cost;
        self.gate.freed.notify_all();
    }
}

#[cfg(test)]
mod tests;
