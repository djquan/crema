//! Measures how well culling ranks frames, on real pictures made worse by known amounts.
//!
//! `cull_review [--only ranking|near|face|focus|brackets|pan|looks|speed] <photo>...` takes the camera's preview of each photo, cuts scenes out of it,
//! and for each scene ranks the sharp original against copies that are blurred, shaken, noisy,
//! or lit differently, then against near-identical frames, and prints how often the original
//! came first. It then does the same for a soft face on a sharp background, and prints how
//! alike the looks of the same scene and of different scenes are. `focus` ranks a frame
//! focused on its subject against one focused behind it with no face known, `brackets`
//! ranks exposure brackets, and `pan` cuts a slow pan into bursts.
//!
//! The photos are only read.

use std::error::Error;
use std::path::Path;
use std::time::Instant;

use crema_core::EditParams;
use crema_core::cull::{
    Acuity, Contender, GRID, Mark, Measure, Ranking, Region, Shot, Verdict, bursts, rank,
};
use crema_io::{Extent, decode_extent, embedded_preview, encoded_preview};
use crema_library::image_orientation;
use crema_pipeline::focus::measure;
use crema_pipeline::{OutputSpec, orient, render};
use image::{DynamicImage, RgbImage, imageops};

const SCENE_W: u32 = 1000;
const SCENE_H: u32 = 667;

fn main() -> Result<(), Box<dyn Error>> {
    crema_io::silence_contained_panics();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let only = match args.first().map(String::as_str) {
        Some("--only") if args.len() > 2 => {
            let name = args[1].clone();
            args.drain(..2);
            Some(name)
        }
        _ => None,
    };
    if args.is_empty() {
        return Err("usage: cull_review [--only SECTION] <photo>...".into());
    }
    let mut scenes = Vec::new();
    let mut sources = Vec::new();
    let mut pictures = Vec::new();
    for (source, file) in args.iter().enumerate() {
        let picture = load(Path::new(file))?;
        let mine = cut_scenes(&picture);
        eprintln!(
            "{file}: {}x{}, {} scenes",
            picture.width(),
            picture.height(),
            mine.len()
        );
        sources.extend(mine.iter().map(|_| source));
        scenes.extend(mine);
        pictures.push((file, picture));
    }
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let wanted = |name: &str| only.as_deref().is_none_or(|only| only == name);
    println!("# {} scenes of {SCENE_W}x{SCENE_H}\n", scenes.len());
    if wanted("ranking") {
        ranking_by_kind(&scenes, &mut rng);
    }
    if wanted("near") {
        near_identical(&scenes, &mut rng);
    }
    if wanted("face") {
        soft_face(&scenes);
    }
    if wanted("focus") {
        focus_moved(&scenes);
    }
    if wanted("brackets") {
        brackets(&scenes);
    }
    if wanted("pan") {
        hand_held(&scenes);
        slow_pan(&pictures);
    }
    if wanted("looks") {
        looks(&scenes, &sources);
    }
    if wanted("speed") {
        speed(&scenes);
    }
    Ok(())
}

fn load(path: &Path) -> Result<RgbImage, Box<dyn Error>> {
    let preview = match embedded_preview(path) {
        Ok(Some(preview)) => preview,
        _ => match encoded_preview(path, 4096) {
            Ok(preview) => preview,
            Err(_) => return develop(path),
        },
    };
    let mut image = DynamicImage::ImageRgb8(preview.image);
    image.apply_orientation(image_orientation(preview.orientation));
    Ok(image.into_rgb8())
}

/// A RAW with no preview, developed at the size a preview would be.
fn develop(path: &Path) -> Result<RgbImage, Box<dyn Error>> {
    let decoded = decode_extent(path, Extent::LongEdge(3200))?;
    let upright = orient(&decoded.image, decoded.exif.orientation);
    let out = render(&upright, &EditParams::default(), OutputSpec::LongEdge(1600));
    let rgba = image::RgbaImage::from_raw(out.width, out.height, out.rgba8).ok_or("size")?;
    Ok(DynamicImage::ImageRgba8(rgba).into_rgb8())
}

/// Up to nine scenes from a picture, kept apart so they share little.
fn cut_scenes(picture: &RgbImage) -> Vec<RgbImage> {
    let (w, h) = picture.dimensions();
    if w < SCENE_W || h < SCENE_H {
        return Vec::new();
    }
    let (columns, rows) = (3usize, 3usize);
    let mut scenes = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            let x = (w - SCENE_W) * column as u32 / (columns as u32 - 1);
            let y = (h - SCENE_H) * row as u32 / (rows as u32 - 1);
            scenes.push(imageops::crop_imm(picture, x, y, SCENE_W, SCENE_H).to_image());
        }
    }
    scenes
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    }

    fn gauss(&mut self) -> f32 {
        let (a, b) = (self.next(), self.next());
        (-2.0 * a.ln()).sqrt() * (std::f32::consts::TAU * b).cos()
    }
}

fn measured(picture: &RgbImage) -> Measure {
    measure(
        picture.as_raw(),
        picture.width() as usize,
        picture.height() as usize,
        None,
    )
    .expect("a picture is measurable")
}

fn blurred(picture: &RgbImage, sigma: f32) -> RgbImage {
    imageops::blur(picture, sigma)
}

/// A shake of `length` pixels along `angle` radians.
fn shaken(picture: &RgbImage, length: f32, angle: f32) -> RgbImage {
    let (w, h) = picture.dimensions();
    let (dx, dy) = (angle.cos(), angle.sin());
    let taps = length.ceil() as i32 + 1;
    let mut out = RgbImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0.0f32; 3];
            for i in 0..taps {
                let t = (i as f32 / (taps - 1) as f32 - 0.5) * length;
                let (sx, sy) = (x as f32 + t * dx, y as f32 + t * dy);
                let px = bilinear(picture, sx, sy);
                for c in 0..3 {
                    sum[c] += px[c];
                }
            }
            out.put_pixel(
                x,
                y,
                image::Rgb(sum.map(|v| (v / taps as f32).round().clamp(0.0, 255.0) as u8)),
            );
        }
    }
    out
}

fn bilinear(picture: &RgbImage, x: f32, y: f32) -> [f32; 3] {
    let (w, h) = picture.dimensions();
    let x = x.clamp(0.0, (w - 1) as f32);
    let y = y.clamp(0.0, (h - 1) as f32);
    let (x0, y0) = (x.floor() as u32, y.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let at = |x, y| picture.get_pixel(x, y).0.map(f32::from);
    let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    let mut out = [0.0; 3];
    for i in 0..3 {
        out[i] =
            (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy;
    }
    out
}

fn shifted(picture: &RgbImage, dx: f32, dy: f32) -> RgbImage {
    let (w, h) = picture.dimensions();
    RgbImage::from_fn(w, h, |x, y| {
        image::Rgb(bilinear(picture, x as f32 - dx, y as f32 - dy).map(|v| v.round() as u8))
    })
}

fn noisy(picture: &RgbImage, sigma: f32, rng: &mut Rng) -> RgbImage {
    let mut out = picture.clone();
    for pixel in out.pixels_mut() {
        // Brightness noise more than color noise, as a sensor makes.
        let common = rng.gauss() * sigma * 0.8;
        for channel in &mut pixel.0 {
            let value = f32::from(*channel) + common + rng.gauss() * sigma * 0.6;
            *channel = value.round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

fn exposed(picture: &RgbImage, ev: f32) -> RgbImage {
    let gain = 2.0f32.powf(ev);
    let mut out = picture.clone();
    for channel in out.iter_mut() {
        let linear = (f32::from(*channel) / 255.0).powf(2.2) * gain;
        *channel = (linear.min(1.0).powf(1.0 / 2.2) * 255.0).round() as u8;
    }
    out
}

fn recompressed(picture: &RgbImage, quality: u8) -> RgbImage {
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
        .encode_image(picture)
        .expect("encodes");
    image::load_from_memory(&bytes)
        .expect("decodes")
        .into_rgb8()
}

#[derive(Default)]
struct Tally {
    original: u32,
    tie: u32,
    differs: u32,
    wrong: u32,
}

impl Tally {
    fn add(&mut self, rank: &Ranking, original: usize) {
        match &rank.verdict {
            Verdict::Suggest(at) if *at == original => self.original += 1,
            Verdict::Suggest(_) => self.wrong += 1,
            Verdict::Tie(tied) if tied.contains(&original) => self.tie += 1,
            Verdict::Tie(_) => self.wrong += 1,
            Verdict::Differs(_) => self.differs += 1,
            Verdict::Unjudged | Verdict::Gone => self.tie += 1,
        }
    }

    fn row(&self, label: &str) {
        let n = self.original + self.tie + self.differs + self.wrong;
        println!(
            "| {label} | {n} | {:.0}% | {:.0}% | {:.0}% | {:.0}% |",
            100.0 * f64::from(self.original) / f64::from(n),
            100.0 * f64::from(self.tie) / f64::from(n),
            100.0 * f64::from(self.differs) / f64::from(n),
            100.0 * f64::from(self.wrong) / f64::from(n),
        );
    }
}

fn pair(original: &Measure, other: &Measure) -> Ranking {
    without_faces(&[original, other])
}

fn without_faces(measures: &[&Measure]) -> Ranking {
    let contenders: Vec<Contender> = measures
        .iter()
        .map(|&measure| Contender {
            measure,
            faces: &[],
        })
        .collect();
    rank(&contenders)
}

fn ranking_by_kind(scenes: &[RgbImage], rng: &mut Rng) {
    println!("## The sharp original against one worse copy (judged by the sharpest regions)\n");
    println!("| copy | scenes | original first | too close to call | focus differs | copy first |");
    println!("| --- | --- | --- | --- | --- | --- |");
    let originals: Vec<Measure> = scenes.iter().map(measured).collect();
    let run = |label: String, make: &mut dyn FnMut(&RgbImage, usize) -> RgbImage| {
        let mut tally = Tally::default();
        for (i, scene) in scenes.iter().enumerate() {
            let copy = measured(&make(scene, i));
            tally.add(&pair(&originals[i], &copy), 0);
        }
        tally.row(&label);
    };
    for sigma in [0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 5.0] {
        run(format!("focus blur {sigma} px"), &mut |s, _| {
            blurred(s, sigma)
        });
    }
    for length in [3.0, 5.0, 9.0, 15.0] {
        run(format!("shake {length} px"), &mut |s, i| {
            shaken(s, length, i as f32 * 0.9)
        });
    }
    println!("| | | | | | |");
    for (label, sigma) in [("no blur", 0.0), ("blur 2 px", 2.0)] {
        run(format!("camera moved 20 px, {label}"), &mut |s, _| {
            let moved = shifted(s, 20.0, 10.0);
            if sigma > 0.0 {
                blurred(&moved, sigma)
            } else {
                moved
            }
        });
    }
    println!("| | | | | | |");
    for sigma in [2.0, 4.0, 8.0, 16.0, 32.0] {
        let mut tally = Tally::default();
        for (i, scene) in scenes.iter().enumerate() {
            let copy = measured(&noisy(scene, sigma, rng));
            // Noise must never win: only a better copy is a failure.
            tally.add(&pair(&originals[i], &copy), 0);
        }
        tally.row(&format!("noise {sigma} levels"));
    }
    println!("| | | | | | |");
    for ev in [-2.0, -1.0, -0.5, 0.5, 1.0, 2.0] {
        run(format!("exposure {ev:+} EV"), &mut |s, _| exposed(s, ev));
    }
    println!();
    println!("## A noisy sharp frame against a clean soft one\n");
    println!(
        "| noise on the sharp frame | blur on the clean one | scenes | noisy sharp first | too close | focus differs | clean soft first |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- |");
    for (noise, blur) in [(8.0, 1.5), (16.0, 1.5), (16.0, 3.0), (32.0, 3.0)] {
        let mut tally = Tally::default();
        for scene in scenes {
            let sharp_noisy = measured(&noisy(scene, noise, rng));
            let soft = measured(&blurred(scene, blur));
            tally.add(&pair(&sharp_noisy, &soft), 0);
        }
        println!(
            "| {noise} | {blur} | {} | {} | {} | {} | {} |",
            scenes.len(),
            tally.original,
            tally.tie,
            tally.differs,
            tally.wrong
        );
    }
    println!();
}

/// Groups of near-identical frames: the same scene, a few pixels apart, with new noise and
/// another compression. Nothing is soft and nothing is sharper.
fn near_identical(scenes: &[RgbImage], rng: &mut Rng) {
    println!(
        "## Five near-identical frames (a pixel or two apart, new noise of 1 to 2 levels, JPEG quality 88 to 94, up to 0.1 EV)\n"
    );
    let (mut groups, mut suggested, mut soft_marks, mut frames) = (0, 0, 0, 0);
    for scene in scenes {
        let mut set = Vec::new();
        for k in 0..5 {
            let (dx, dy) = (rng.gauss() * 1.0, rng.gauss() * 1.0);
            let mut frame = shifted(scene, dx, dy);
            frame = noisy(&frame, 1.0 + rng.next(), rng);
            frame = exposed(&frame, (rng.next() - 0.5) * 0.2);
            frame = recompressed(&frame, 88 + (k % 3) as u8 * 3);
            set.push(measured(&frame));
        }
        let ranking = without_faces(&set.iter().collect::<Vec<_>>());
        groups += 1;
        frames += set.len();
        if matches!(ranking.verdict, Verdict::Suggest(_)) {
            suggested += 1;
        }
        soft_marks += ranking.marks.iter().filter(|m| **m == Mark::Soft).count();
    }
    println!(
        "{groups} groups of 5: {suggested} got a suggestion ({:.1}%), {soft_marks} of {frames} frames were marked soft ({:.1}%).\n",
        100.0 * suggested as f64 / groups as f64,
        100.0 * soft_marks as f64 / frames as f64,
    );
}

/// The face is `FACE` of the scene's width at its middle. The sharp frame has a sharp face
/// and a soft background, the other a soft face on a sharp background.
fn soft_face(scenes: &[RgbImage]) {
    println!("## A soft face on a sharp background against a sharp face on a soft one\n");
    let face = Region {
        x: 0.4,
        y: 0.3,
        width: 0.2,
        height: 0.3,
    };
    let (mut by_face, mut by_region_wrong, mut by_face_tie, mut by_face_wrong, n) =
        (0, 0, 0, 0, scenes.len());
    for scene in scenes {
        let soft = blurred(scene, 3.0);
        let sharp_face = composite(scene, &soft, &face);
        let soft_face = composite(&soft, scene, &face);
        let (a, b) = (measured(&sharp_face), measured(&soft_face));
        let faces = [face];
        let by = |faces: &[Region]| {
            rank(&[
                Contender { measure: &a, faces },
                Contender { measure: &b, faces },
            ])
        };
        match by(&faces).verdict {
            Verdict::Suggest(0) => by_face += 1,
            Verdict::Suggest(_) => by_face_wrong += 1,
            _ => by_face_tie += 1,
        }
        if matches!(by(&[]).verdict, Verdict::Suggest(1)) {
            by_region_wrong += 1;
        }
    }
    println!(
        "{n} scenes. Judged by the face: the sharp face first {by_face}, too close {by_face_tie}, wrong {by_face_wrong}. Judged by the sharpest regions, where the face is not known: the soft face first (wrongly) in {by_region_wrong}.\n"
    );
}

/// `inside` within `face`, `outside` elsewhere, joined over a few pixels.
fn composite(inside: &RgbImage, outside: &RgbImage, face: &Region) -> RgbImage {
    let (w, h) = inside.dimensions();
    let edge = |v: f32, lo: f32, hi: f32| ((v - lo).min(hi - v) / 8.0 + 0.5).clamp(0.0, 1.0);
    RgbImage::from_fn(w, h, |x, y| {
        let wx = edge(
            x as f32,
            face.x * w as f32,
            (face.x + face.width) * w as f32,
        );
        let wy = edge(
            y as f32,
            face.y * h as f32,
            (face.y + face.height) * h as f32,
        );
        let weight = wx.min(wy);
        let (a, b) = (inside.get_pixel(x, y).0, outside.get_pixel(x, y).0);
        image::Rgb(
            [0, 1, 2].map(|i| {
                (f32::from(a[i]) * weight + f32::from(b[i]) * (1.0 - weight)).round() as u8
            }),
        )
    })
}

/// An ellipse, in fractions of the picture.
#[derive(Clone, Copy)]
struct Spot {
    x: f32,
    y: f32,
    across: f32,
    down: f32,
}

impl Spot {
    /// How far a point is from the middle, where 1 is the edge.
    fn distance(&self, x: f32, y: f32) -> f32 {
        (((x - self.x) / self.across).powi(2) + ((y - self.y) / self.down).powi(2)).sqrt()
    }

    /// How many cells of the spot have an edge in them.
    fn edges(&self, acuity: &Acuity) -> usize {
        let middle = |at: usize| (at as f32 + 0.5) / GRID as f32;
        (0..GRID * GRID)
            .filter(|&at| self.distance(middle(at % GRID), middle(at / GRID)) <= 1.0)
            .filter(|&at| acuity.0[at] > 0)
            .count()
    }
}

/// `inside` within `spot`, `outside` elsewhere, joined over a tenth of the spot.
fn spotted(inside: &RgbImage, outside: &RgbImage, spot: &Spot) -> RgbImage {
    let (w, h) = inside.dimensions();
    RgbImage::from_fn(w, h, |x, y| {
        let from = spot.distance(x as f32 / w as f32, y as f32 / h as f32);
        let weight = ((1.05 - from) / 0.1).clamp(0.0, 1.0);
        let (a, b) = (inside.get_pixel(x, y).0, outside.get_pixel(x, y).0);
        image::Rgb(
            [0, 1, 2].map(|i| {
                (f32::from(a[i]) * weight + f32::from(b[i]) * (1.0 - weight)).round() as u8
            }),
        )
    })
}

/// A sharp subject on a soft ground against a soft subject on a sharp one, with no face
/// known. The right answers are the first and none at all.
fn focus_moved(scenes: &[RgbImage]) {
    println!("## Focus on the subject against focus behind it, no faces known\n");
    println!(
        "In a plain scene the subject's place holds under three cells with an edge, sky say, so there is no subject to lose.\n"
    );
    println!(
        "| subject | blur | on the subject first | too close to call | focus differs | behind it first | of those plain | on the subject marked soft |"
    );
    println!("| --- | --- | --- | --- | --- | --- | --- | --- |");
    let spot = |x, y, across, down| Spot { x, y, across, down };
    for (what, spot) in [
        ("large", spot(0.5, 0.5, 0.25, 0.4)),
        ("medium", spot(0.3, 0.55, 0.15, 0.25)),
        ("small", spot(0.65, 0.4, 0.08, 0.12)),
        ("tiny", spot(0.45, 0.6, 0.05, 0.08)),
    ] {
        for sigma in [1.0, 1.5, 2.0, 3.0] {
            let mut tally = Tally::default();
            let (mut plain, mut marked_soft) = (0, 0);
            for scene in scenes {
                let soft = blurred(scene, sigma);
                let on = measured(&spotted(scene, &soft, &spot));
                let behind = measured(&spotted(&soft, scene, &spot));
                let ranking = pair(&on, &behind);
                tally.add(&ranking, 0);
                let bare = on.acuity.is_none_or(|acuity| spot.edges(&acuity) < 3);
                plain += u32::from(bare && ranking.verdict == Verdict::Suggest(1));
                marked_soft += u32::from(ranking.marks[0] == Mark::Soft);
            }
            println!(
                "| {what} | {sigma} px | {} | {} | {} | {} | {plain} | {marked_soft} |",
                tally.original, tally.tie, tally.differs, tally.wrong
            );
        }
    }
    println!();
}

/// The numbers of `picture`, as if shot `at_ms`.
fn shot_at(picture: &RgbImage, at_ms: i64) -> Measure {
    Measure {
        shot: Some(Shot { at_ms, camera: 1 }),
        ..measured(picture)
    }
}

/// Three frames a stop or two apart, which are one burst and equally sharp.
fn brackets(scenes: &[RgbImage]) {
    println!("## Brackets of three\n");
    println!(
        "| step | brackets with a burst | even frame suggested | darker suggested | brighter suggested | frames marked soft |"
    );
    println!("| --- | --- | --- | --- | --- | --- |");
    for step in [1.0f32, 2.0] {
        let (mut grouped, mut suggested, mut soft) = (0, [0; 3], 0);
        for scene in scenes {
            let frames: Vec<Measure> = [0.0, -step, step]
                .iter()
                .zip(0..)
                .map(|(&ev, at)| shot_at(&exposed(scene, ev), at * 200))
                .collect();
            let frames: Vec<&Measure> = frames.iter().collect();
            let found = bursts(&frames);
            grouped += u32::from(!found.is_empty());
            for burst in found {
                let of: Vec<&Measure> = burst.iter().map(|&at| frames[at]).collect();
                let ranking = without_faces(&of);
                if let Verdict::Suggest(at) = ranking.verdict {
                    suggested[burst[at]] += 1;
                }
                soft += ranking.marks.iter().filter(|m| **m == Mark::Soft).count();
            }
        }
        let [even, darker, brighter] = suggested;
        println!(
            "| {step} EV | {grouped} of {} | {even} | {darker} | {brighter} | {soft} |",
            scenes.len()
        );
    }
    println!();
}

/// Sixteen frames whose view drifts off and comes back, which are one burst.
fn hand_held(scenes: &[RgbImage]) {
    println!("## A burst held by hand\n");
    println!("| the view drifts by up to | bursts of 16 that stay whole |");
    println!("| --- | --- |");
    let (w, h) = (SCENE_W * 7 / 8, SCENE_H * 7 / 8);
    for percent in [2, 5, 10] {
        let whole = scenes.iter().filter(|scene| {
            let frames: Vec<Measure> = (0..16u32)
                .map(|i| {
                    let off = i.min(15 - i) * percent;
                    let (x, y) = (w * off / 700, h * off / 700);
                    let view = imageops::crop_imm(*scene, x, y, w, h).to_image();
                    shot_at(&view, i64::from(i) * 150)
                })
                .collect();
            let found = bursts(&frames.iter().collect::<Vec<_>>());
            found.len() == 1 && found[0].len() == 16
        });
        println!(
            "| {percent}% of its width and height | {} of {} |",
            whole.count(),
            scenes.len()
        );
    }
    println!();
}

/// A window moved across each picture by a few pixels a frame, two frames a second.
fn slow_pan(pictures: &[(&String, RgbImage)]) {
    println!("## A slow pan\n");
    println!(
        "| photo | step | frames | bursts | the longest covers | its first and last frame are alike |"
    );
    println!("| --- | --- | --- | --- | --- | --- |");
    for (file, picture) in pictures {
        let (w, h) = (SCENE_W.min(picture.width() / 2), SCENE_H);
        for step in [10, 20, 40] {
            let frames: Vec<Measure> = (0..48)
                .take_while(|i| i * step + w <= picture.width())
                .map(|i| {
                    let top = (picture.height() - h) / 2;
                    let view = imageops::crop_imm(picture, i * step, top, w, h).to_image();
                    shot_at(&view, i64::from(i) * 500)
                })
                .collect();
            let frames: Vec<&Measure> = frames.iter().collect();
            let found = bursts(&frames);
            let Some(longest) = found.iter().max_by_key(|burst| burst.len()) else {
                continue;
            };
            let ends = [longest[0], longest[longest.len() - 1]].map(|at| frames[at].look);
            println!(
                "| {} | {step} px | {} | {} | {} of {w} px | {:.2} |",
                Path::new(file).file_name().unwrap_or_default().display(),
                frames.len(),
                found.len(),
                (longest.len() - 1) * step as usize,
                ends[0].alike(&ends[1])
            );
        }
    }
    println!();
}

/// How alike the looks of a scene and its variants are, and of different scenes.
fn looks(scenes: &[RgbImage], sources: &[usize]) {
    println!("## How alike two looks are (1 is the same)\n");
    println!("| the same scene, then | least | mean |");
    println!("| --- | --- | --- |");
    let originals: Vec<Measure> = scenes.iter().map(measured).collect();
    let row = |label: &str, make: &mut dyn FnMut(&RgbImage) -> RgbImage| {
        let alike: Vec<f32> = scenes
            .iter()
            .zip(&originals)
            .map(|(s, o)| o.look.alike(&measured(&make(s)).look))
            .collect();
        println!(
            "| {label} | {:.3} | {:.3} |",
            alike.iter().copied().fold(f32::MAX, f32::min),
            alike.iter().sum::<f32>() / alike.len() as f32
        );
    };
    row("blurred 3 px", &mut |s| blurred(s, 3.0));
    row("shaken 15 px", &mut |s| shaken(s, 15.0, 0.4));
    let mut noise_rng = Rng(7);
    row("noise 32 levels", &mut |s| noisy(s, 32.0, &mut noise_rng));
    row("exposure +2 EV", &mut |s| exposed(s, 2.0));
    row("exposure -2 EV", &mut |s| exposed(s, -2.0));
    row("JPEG quality 40", &mut |s| recompressed(s, 40));
    for percent in [1.0, 2.0, 4.0, 8.0, 12.0] {
        row(&format!("moved {percent}% of the width"), &mut |s| {
            shifted(
                s,
                percent / 100.0 * SCENE_W as f32,
                percent / 100.0 * SCENE_W as f32 * 0.5,
            )
        });
    }
    println!();
    println!("| different scenes | most | mean |");
    println!("| --- | --- | --- |");
    let mut all = Vec::new();
    for i in 0..originals.len() {
        for j in i + 1..originals.len() {
            if sources[i] != sources[j] {
                all.push((i, j, originals[i].look.alike(&originals[j].look)));
            }
        }
    }
    let most = all.iter().map(|a| a.2).fold(f32::MIN, f32::max);
    println!(
        "| every pair from different photos ({}) | {most:.3} | {:.3} |",
        all.len(),
        all.iter().map(|a| a.2).sum::<f32>() / all.len() as f32
    );
    let mut sorted: Vec<f32> = all.iter().map(|a| a.2).collect();
    sorted.sort_by(f32::total_cmp);
    let q = |p: f32| sorted[((sorted.len() - 1) as f32 * p) as usize];
    println!(
        "\nPairs: 50% {:.3}, 90% {:.3}, 99% {:.3}, 99.9% {:.3}.\n",
        q(0.5),
        q(0.9),
        q(0.99),
        q(0.999)
    );
}

fn speed(scenes: &[RgbImage]) {
    let start = Instant::now();
    let mut n = 0;
    for scene in scenes.iter().cycle().take(scenes.len().max(20)) {
        std::hint::black_box(measured(scene));
        n += 1;
    }
    let each = start.elapsed().as_secs_f64() * 1000.0 / n as f64;
    println!("## Speed\n\nMeasuring a {SCENE_W}x{SCENE_H} picture takes {each:.1} ms.");
}
