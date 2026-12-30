//! Renders run one at a time per viewer on the shell's render worker, newest generation
//! wins: a request made while one is running waits in the worker's one-entry mailbox,
//! replacing any older waiting request, and a result older than the frame on screen is
//! dropped.

use std::sync::Arc;
use std::time::Duration;

use crema_core::{EditParams, LinearImage};
use crema_pipeline::{
    CLEAN_REACH, Histogram, NoiseProfile, OutputSpec, Part, Pyramid, Window, frame_size,
    render_part, show_mask, source_window, wanted_noise,
};
use iced::widget::image::{Allocation, Handle};

use super::viewport::{Plan, plan, view};
use super::{Cleaned, Placement, Quality, Source, Viewer};

/// A picture ready to draw.
#[derive(Clone, Debug)]
pub struct Frame {
    pub generation: u64,
    pub image: Handle,
    /// The image in the renderer's memory. The renderer uploads a large image in the
    /// background and draws nothing for it until then; a frame goes on screen only once
    /// it holds this, so the picture before it stays up meanwhile.
    pub allocation: Option<Allocation>,
    pub width: u32,
    pub height: u32,
    pub placement: Placement,
    pub histogram: Option<Box<Histogram>>,
    pub quality: Quality,
    /// How long the render took on its worker.
    pub elapsed: Duration,
}

/// iced_wgpu uploads an RGBA image this big or bigger on its one background thread, an
/// image at a time and each waiting on the GPU, and draws nothing for it until then. A
/// smaller one it uploads within the frame that first draws it.
const BACKGROUND_UPLOAD_BYTES: usize = 2 * 1024 * 1024;

impl Frame {
    /// The renderer draws this frame the first time it is on screen, without an
    /// allocation first. Allocating one anyway would queue it behind every other
    /// side's upload on iced's background thread.
    pub fn draws_at_once(&self) -> bool {
        self.width as usize * self.height as usize * 4 < BACKGROUND_UPLOAD_BYTES
    }
}

/// One render for a worker.
#[derive(Clone, Debug)]
pub struct RenderJob {
    pub session: u64,
    pub generation: u64,
    pub source: Arc<Pyramid>,
    /// The source without its noise, once there is one.
    pub cleaned: Option<Arc<Pyramid>>,
    /// A full-resolution part of a shrunk picture holding what the plan reads, rendered
    /// from in place of the pyramid.
    pub detail: Option<Arc<Detail>>,
    pub edits: EditParams,
    pub plan: Plan,
    pub quality: Quality,
    /// Paint clipped highlights red and crushed shadows blue into the picture.
    pub clipping: bool,
    /// Tint where this mask applies.
    pub show_mask: Option<usize>,
}

impl RenderJob {
    fn level<'a>(&self, source: &'a Pyramid) -> &'a LinearImage {
        let last = source.levels().len() - 1;
        if self.quality == Quality::Draft
            && self.plan.level == last
            && let Some(proxy) = source.draft_proxy(&self.edits, self.plan.frame)
        {
            return proxy;
        }
        &source.levels()[self.plan.level.min(last)]
    }

    /// Renders on the calling thread; the shell calls this on a worker.
    pub fn run(&self) -> Frame {
        let started = std::time::Instant::now();
        let (frame, window) = (self.plan.frame, self.plan.window);
        let part = match &self.detail {
            Some(detail) => Part {
                image: &detail.image,
                cleaned: detail.cleaned.as_ref(),
                rect: detail.rect,
                size: self.source.size(),
            },
            None => Part {
                cleaned: self.cleaned.as_ref().map(|c| self.level(c)),
                ..Part::whole(self.level(&self.source))
            },
        };
        let mut out = render_part(part, &self.edits, frame, window, self.clipping);
        if let Some(index) = self.show_mask {
            show_mask(
                &mut out,
                self.source.size(),
                &self.edits,
                index,
                frame,
                window,
            );
        }
        Frame {
            generation: self.generation,
            image: Handle::from_rgba(out.width, out.height, out.rgba8),
            allocation: None,
            width: out.width,
            height: out.height,
            placement: self.plan.placement,
            histogram: Some(Box::new(out.histogram)),
            quality: self.quality,
            elapsed: started.elapsed(),
        }
    }
}

/// `rect` of the upright picture at full resolution.
#[derive(Debug)]
pub struct Detail {
    pub rect: Window,
    pub image: LinearImage,
    /// `image` without its noise, when that was asked for.
    pub cleaned: Option<LinearImage>,
}

/// A detail to decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DetailAsk {
    pub rect: Window,
    /// The part of the picture to measure the noise in, when the detail is to be cleaned.
    pub noise: Option<Window>,
}

/// A render to run, and the part of the picture to decode at full resolution for a
/// sharper one, when the shrunk pyramid falls short of the view.
#[derive(Debug)]
pub struct Asked {
    pub job: RenderJob,
    pub detail: Option<DetailAsk>,
}

/// Whether `outer` holds all of `inner`.
fn holds(outer: Window, inner: Window) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width
        && inner.y + inner.height <= outer.y + outer.height
}

/// The most pixels of a detail read ahead of a pan. A spot covered from far away can make
/// what a view needs far larger than the view.
const MOST_AHEAD: u64 = 48 << 20;

/// `rect` grown by half its size on each side, inside a `size` picture, so a pan within
/// the view's own width or height needs no new detail.
fn widen(rect: Window, size: (u32, u32)) -> Window {
    if 4 * u64::from(rect.width) * u64::from(rect.height) > MOST_AHEAD {
        return rect;
    }
    grow(rect, (rect.width / 2, rect.height / 2), size)
}

/// `rect` grown by `(dx, dy)` on each side, inside a `size` picture.
fn grow(rect: Window, (dx, dy): (u32, u32), size: (u32, u32)) -> Window {
    let x = rect.x.saturating_sub(dx);
    let y = rect.y.saturating_sub(dy);
    Window {
        x,
        y,
        width: (rect.x + rect.width + dx).min(size.0) - x,
        height: (rect.y + rect.height + dy).min(size.1) - y,
    }
}

/// Tracks requests through presentation, including a failed last render.
#[derive(Clone, Debug, Default)]
pub struct Renders {
    next: u64,
    completed: u64,
    draft: bool,
    failure: Option<String>,
}

impl Renders {
    /// Numbers `job`.
    pub fn submit(&mut self, mut job: RenderJob) -> RenderJob {
        self.next += 1;
        self.draft = job.quality == Quality::Draft;
        self.failure = None;
        job.generation = self.next;
        job
    }

    /// Whether a render is newer than the frame on screen.
    pub fn newer(&self, generation: u64) -> bool {
        generation > self.completed && generation <= self.next
    }

    /// A render is ready to go on screen. Says whether to show it: it is newer than the
    /// frame on screen.
    pub fn finished(&mut self, generation: u64) -> bool {
        let show = self.newer(generation);
        if show {
            self.completed = generation;
        }
        show
    }

    /// Only a failure of the current request belongs on screen.
    pub fn failed(&mut self, generation: u64, reason: String) -> Option<&str> {
        if generation != self.next || !self.newer(generation) {
            return None;
        }
        self.completed = generation;
        self.failure = Some(reason);
        self.failure.as_deref()
    }

    /// A full frame is still needed even if the draft has yet to arrive.
    pub fn needs_full(&self) -> bool {
        self.draft
    }

    pub fn idle(&self) -> bool {
        self.completed == self.next
    }

    pub fn latest(&self) -> u64 {
        self.next
    }
}

impl Viewer {
    /// Asks for a render of what the viewer shows now, or `None` when nothing is decoded.
    /// A view the shrunk pyramid of a large picture falls short of renders from the
    /// detail decoded for it; until that is decoded, from the pyramid, asking for it.
    pub fn render(&mut self, quality: Quality, viewport: (f32, f32)) -> Option<Asked> {
        let source = Arc::clone(self.pyramid()?);
        self.choose_sources();
        let edits = self.shown_edits();
        let (width, height) = source.size();
        let view = view(
            self.zoom,
            frame_size(width, height, &edits, OutputSpec::Full),
            viewport,
        );
        let levels: Vec<(u32, u32)> = source
            .levels()
            .iter()
            .map(|l| (l.width, l.height))
            .collect();
        let plan = plan(&levels, &edits, &view, quality);
        let top = frame_size(levels[0].0, levels[0].1, &edits, OutputSpec::Full);
        let short =
            source.is_shrunk() && plan.level == 0 && (top.0 < plan.frame.0 || top.1 < plan.frame.1);
        let mut wanted = None;
        let detail = if short {
            let needed = source_window(source.size(), &edits, plan.frame, plan.window);
            let noise = wanted_noise(&edits).map(|_| NoiseProfile::sample(source.size()));
            let reads = match noise {
                Some(_) => grow(needed, (CLEAN_REACH, CLEAN_REACH), source.size()),
                None => needed,
            };
            let serves = |rect, cleaned| holds(rect, reads) && (cleaned || noise.is_none());
            let held = (self.detail.as_ref()).is_some_and(|d| serves(d.rect, d.cleaned.is_some()));
            let asked = self
                .asked
                .is_some_and(|a| serves(a.rect, a.noise.is_some()));
            if held && quality == Quality::Full {
                self.asked = None;
            }
            if !(held || asked || self.unread)
                && quality == Quality::Full
                && self.lens.asked.is_none()
            {
                let rect = widen(reads, source.size());
                self.asked = Some(DetailAsk { rect, noise });
                wanted = self.asked;
            }
            self.detail.clone().filter(|d| holds(d.rect, needed))
        } else {
            if quality == Quality::Full {
                self.detail = None;
                self.asked = None;
                self.unread = false;
            }
            None
        };
        let job = RenderJob {
            session: self.session,
            generation: 0,
            plan,
            source,
            cleaned: match &self.cleaned {
                Cleaned::Ready(cleaned) => Some(Arc::clone(cleaned)),
                _ => None,
            },
            detail,
            edits,
            quality,
            clipping: self.clipping,
            show_mask: self.tinted_mask(),
        };
        Some(Asked {
            job: self.renders.submit(job),
            detail: wanted,
        })
    }

    /// A discarded detail must neither displace a newer one nor block further reads.
    pub fn detailed(
        &mut self,
        ask: DetailAsk,
        result: Result<Arc<Detail>, String>,
    ) -> Result<bool, String> {
        if self.asked != Some(ask) {
            return Ok(false);
        }
        self.asked = None;
        self.unread = result.is_err();
        self.detail = Some(result?);
        Ok(true)
    }

    pub fn render_failure(&self) -> Option<&str> {
        match &self.source {
            Source::Failed(reason) => Some(reason),
            _ => self.renders.failure.as_deref(),
        }
    }

    /// The decoded image is on screen at full quality and nothing more is coming.
    pub fn settled(&self) -> bool {
        self.auto_request.is_none()
            && self.sample_request.is_none()
            && self.mask.is_none_or(|m| m.finding.is_none())
            && (matches!(self.source, Source::Failed(_))
                || (self.renders.idle()
                    && self.asked.is_none()
                    && self.lens.asked.is_none()
                    && !matches!(self.cleaned, Cleaned::Asked)
                    && self.frame.as_ref().is_some_and(|f| {
                        f.generation == self.renders.latest() && f.quality == Quality::Full
                    })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::viewer::Zoom;
    const PORT: (f32, f32) = (1000.0, 800.0);

    fn job() -> RenderJob {
        RenderJob {
            session: 1,
            generation: 0,
            source: Arc::new(Pyramid::build(
                LinearImage::new(2, 2, vec![[0.5; 3]; 4]).unwrap(),
            )),
            cleaned: None,
            detail: None,
            edits: EditParams::default(),
            plan: plan(
                &[(2, 2)],
                &EditParams::default(),
                &view(Zoom::Fit, (2, 2), PORT),
                Quality::Full,
            ),
            quality: Quality::Full,
            clipping: false,
            show_mask: None,
        }
    }

    #[test]
    fn releasing_a_drag_goes_back_to_the_regular_level_even_for_a_small_window() {
        let mut job = job();
        let image = LinearImage::new(1024, 768, vec![[0.3; 3]; 1024 * 768]).unwrap();
        let source = Pyramid::build(image);
        job.plan.level = source.levels().len() - 1;
        job.plan.frame = (60, 45);
        job.quality = Quality::Draft;
        assert_eq!(job.level(&source).width, 64);
        job.quality = Quality::Full;
        assert_eq!(job.level(&source).width, 128);
        job.quality = Quality::Draft;
        job.plan.frame = (90, 67);
        assert_eq!(job.level(&source).width, 128);
    }

    #[test]
    fn renders_are_numbered_and_the_viewer_is_idle_once_the_newest_is_on_screen() {
        let mut r = Renders::default();
        assert!(r.idle());
        assert_eq!(r.submit(job()).generation, 1);
        assert_eq!(r.submit(job()).generation, 2);
        assert_eq!(r.submit(job()).generation, 3);
        assert!(!r.idle());
        assert!(r.finished(1));
        assert!(!r.idle(), "1 is on screen but 3 was asked for");
        assert!(r.finished(3));
        assert!(r.idle());
        assert_eq!(r.latest(), 3);
    }

    #[test]
    fn a_result_older_than_the_frame_on_screen_is_dropped() {
        let mut r = Renders::default();
        r.submit(job());
        assert!(r.finished(1));
        r.submit(job());
        assert!(r.finished(2));
        assert!(!r.finished(1), "generation 1 arriving after 2 is stale");
        assert!(r.idle(), "2 is still the frame on screen");
    }
}
