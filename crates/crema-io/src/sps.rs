//! What a HEIC's HEVC sequence parameter sets say and heic-rs keeps to itself: the size each
//! coded picture allocates, whatever the container claims, and its colour signal, which on an
//! iPhone is the only place the file says its samples are full range. Rec. ITU-T H.265,
//! 7.3.2.2 and Annex E.

/// The most `pic_width_in_luma_samples` or height any level allows.
const MAX_EDGE: u32 = 16_888;

const SPS_NAL: u8 = 33;

/// H.265's bounds on reference sets in one SPS, and on pictures in one set.
const MOST_REFERENCE_SETS: u32 = 64;
const MOST_REFERENCES: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Signal {
    pub full_range: bool,
    pub primaries: u8,
    pub transfer: u8,
    pub matrix: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Sps {
    pub width: u32,
    pub height: u32,
    /// 1 is 4:2:0, 2 is 4:2:2, 3 is 4:4:4, 0 is monochrome.
    pub chroma: u32,
    /// `None` when the stream carries no signal description, or one past syntax a still
    /// picture does not use.
    pub signal: Option<Signal>,
}

/// Every SPS among `parameter_sets`, which are NAL units with their two-byte headers. `None`
/// when one cannot be read as far as the picture size.
pub(crate) fn all(parameter_sets: &[&[u8]]) -> Option<Vec<Sps>> {
    parameter_sets
        .iter()
        .filter(|nal| {
            let base_layer = nal.len() >= 2 && nal[0] & 1 == 0 && nal[1] >> 3 == 0;
            base_layer && (nal[0] >> 1) & 0x3f == SPS_NAL
        })
        .map(|nal| parse(&unescape(nal.get(2..)?)))
        .collect()
}

fn parse(rbsp: &[u8]) -> Option<Sps> {
    let r = &mut Bits { data: rbsp, at: 0 };
    r.skip(4)?;
    let sub_layers = r.u(3)?;
    r.skip(1)?;
    profile_tier_level(r, sub_layers)?;
    r.ue()?;
    let chroma = r.ue()?;
    if chroma == 3 {
        r.skip(1)?;
    }
    let (width, height) = (r.ue()?, r.ue()?);
    if chroma > 3 || width == 0 || height == 0 || width.max(height) > MAX_EDGE {
        return None;
    }
    let signal = signal(r, sub_layers);
    Some(Sps {
        width,
        height,
        chroma,
        signal,
    })
}

/// The rest of the SPS up to the VUI's `video_signal_type`.
fn signal(r: &mut Bits<'_>, sub_layers: u32) -> Option<Signal> {
    if r.flag()? {
        for _ in 0..4 {
            r.ue()?;
        }
    }
    r.ue()?;
    r.ue()?;
    let poc_bits = r.ue()?.checked_add(4)?;
    if poc_bits > 16 {
        return None;
    }
    let first = if r.flag()? { 0 } else { sub_layers };
    for _ in first..=sub_layers {
        for _ in 0..3 {
            r.ue()?;
        }
    }
    for _ in 0..6 {
        r.ue()?;
    }
    if r.flag()? && r.flag()? {
        scaling_lists(r)?;
    }
    r.skip(2)?;
    if r.flag()? {
        r.skip(8)?;
        r.ue()?;
        r.ue()?;
        r.skip(1)?;
    }
    reference_sets(r)?;
    if r.flag()? {
        let long_term = r.ue()?;
        if long_term > 32 {
            return None;
        }
        for _ in 0..long_term {
            r.skip(poc_bits as usize + 1)?;
        }
    }
    r.skip(2)?;
    if !r.flag()? {
        return None;
    }
    if r.flag()? && r.u(8)? == EXTENDED_SAR {
        r.skip(32)?;
    }
    if r.flag()? {
        r.skip(1)?;
    }
    if !r.flag()? {
        return None;
    }
    r.skip(3)?;
    let full_range = r.flag()?;
    let (mut primaries, mut transfer, mut matrix) = (2, 2, 2);
    if r.flag()? {
        (primaries, transfer, matrix) = (r.u(8)? as u8, r.u(8)? as u8, r.u(8)? as u8);
    }
    Some(Signal {
        full_range,
        primaries,
        transfer,
        matrix,
    })
}

const EXTENDED_SAR: u32 = 255;

fn profile_tier_level(r: &mut Bits<'_>, sub_layers: u32) -> Option<()> {
    r.skip(96)?;
    let mut present = [(false, false); 7];
    for p in present.iter_mut().take(sub_layers as usize) {
        *p = (r.flag()?, r.flag()?);
    }
    if sub_layers > 0 {
        r.skip(2 * (8 - sub_layers as usize))?;
    }
    for &(profile, level) in present.iter().take(sub_layers as usize) {
        if profile {
            r.skip(88)?;
        }
        if level {
            r.skip(8)?;
        }
    }
    Some(())
}

/// Skips `st_ref_pic_set` for each set (7.3.7). A set predicted from the one before it needs
/// that set's size, which comes from following its deltas (7.4.8).
fn reference_sets(r: &mut Bits<'_>) -> Option<()> {
    let sets = r.ue()?;
    if sets > MOST_REFERENCE_SETS {
        return None;
    }
    let mut deltas: Vec<i64> = Vec::new();
    for set in 0..sets {
        deltas = if set != 0 && r.flag()? {
            let negative = r.flag()?;
            let step = i64::from(r.ue()?) + 1;
            let step = if negative { -step } else { step };
            let mut next = Vec::new();
            for &delta in deltas.iter().chain(&[0]) {
                let used = r.flag()? || r.flag()?;
                if used && delta + step != 0 {
                    next.push(delta + step);
                }
            }
            next
        } else {
            let (before, after) = (r.ue()?, r.ue()?);
            if u64::from(before) + u64::from(after) > MOST_REFERENCES as u64 {
                return None;
            }
            let mut next = Vec::new();
            for sign in [-1, 1] {
                let mut delta = 0;
                for _ in 0..if sign < 0 { before } else { after } {
                    delta += sign * (i64::from(r.ue()?) + 1);
                    r.skip(1)?;
                    next.push(delta);
                }
            }
            next
        };
        if deltas.len() > MOST_REFERENCES {
            return None;
        }
    }
    Some(())
}

fn scaling_lists(r: &mut Bits<'_>) -> Option<()> {
    for size in 0..4_u32 {
        for _ in (0..6).step_by(if size == 3 { 3 } else { 1 }) {
            if !r.flag()? {
                r.ue()?;
                continue;
            }
            if size > 1 {
                r.ue()?;
            }
            for _ in 0..64.min(1_u32 << (4 + (size << 1))) {
                r.ue()?;
            }
        }
    }
    Some(())
}

/// Drops the emulation prevention byte from each `00 00 03`.
fn unescape(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &byte in nal {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn u(&mut self, bits: u32) -> Option<u32> {
        let mut value = 0;
        for _ in 0..bits {
            let byte = *self.data.get(self.at / 8)?;
            value = (value << 1) | u32::from((byte >> (7 - self.at % 8)) & 1);
            self.at += 1;
        }
        Some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        self.u(1).map(|bit| bit == 1)
    }

    fn skip(&mut self, bits: usize) -> Option<()> {
        self.at = self.at.checked_add(bits)?;
        (self.at <= self.data.len() * 8).then_some(())
    }

    /// `ue(v)`, and `se(v)` where only its length matters.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let rest = self.u(zeros)?;
        u32::try_from((1_u64 << zeros) - 1 + u64::from(rest)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bits written most significant first.
    #[derive(Default)]
    struct Writer {
        bytes: Vec<u8>,
        used: u32,
    }

    impl Writer {
        fn u(&mut self, bits: u32, value: u32) -> &mut Self {
            for i in (0..bits).rev() {
                if self.used.is_multiple_of(8) {
                    self.bytes.push(0);
                }
                let last = self.bytes.last_mut().unwrap();
                *last |= (((value >> i) & 1) as u8) << (7 - self.used % 8);
                self.used += 1;
            }
            self
        }

        fn ue(&mut self, value: u32) -> &mut Self {
            let coded = value + 1;
            let length = 32 - coded.leading_zeros();
            self.u(length - 1, 0).u(length, coded)
        }
    }

    /// The syntax an SPS may or may not carry, each writing itself when set.
    #[derive(Default)]
    struct Parts {
        sub_layers: u32,
        separate_planes: bool,
        window: bool,
        one_ordering: bool,
        scaling: bool,
        pcm: bool,
        reference_sets: Option<fn(&mut Writer)>,
        long_term: u32,
        extended_aspect: bool,
        overscan: bool,
    }

    /// An SPS with a signal, width and height as asked.
    fn build(width: u32, height: u32, full_range: bool, parts: &Parts) -> Vec<u8> {
        let mut w = Writer::default();
        w.u(4, 0).u(3, parts.sub_layers).u(1, 1);
        for _ in 0..12 {
            w.u(8, 0);
        }
        for _ in 0..parts.sub_layers {
            w.u(1, 1).u(1, 1);
        }
        if parts.sub_layers > 0 {
            w.u(2 * (8 - parts.sub_layers), 0);
        }
        for _ in 0..parts.sub_layers {
            for _ in 0..12 {
                w.u(8, 0);
            }
        }
        w.ue(0);
        if parts.separate_planes {
            w.ue(3).u(1, 1);
        } else {
            w.ue(1);
        }
        w.ue(width).ue(height);
        w.u(1, u32::from(parts.window));
        if parts.window {
            w.ue(1).ue(1).ue(1).ue(1);
        }
        w.ue(0).ue(0).ue(4);
        w.u(1, u32::from(!parts.one_ordering));
        let orderings = if parts.one_ordering {
            1
        } else {
            parts.sub_layers + 1
        };
        for _ in 0..orderings {
            w.ue(0).ue(0).ue(0);
        }
        for _ in 0..6 {
            w.ue(0);
        }
        w.u(1, u32::from(parts.scaling));
        if parts.scaling {
            w.u(1, 1);
            for size in 0..4_u32 {
                for _ in (0..6).step_by(if size == 3 { 3 } else { 1 }) {
                    w.u(1, 0).ue(0);
                }
            }
        }
        w.u(2, 0).u(1, u32::from(parts.pcm));
        if parts.pcm {
            w.u(8, 0x77).ue(0).ue(0).u(1, 0);
        }
        match parts.reference_sets {
            Some(write) => write(&mut w),
            None => {
                w.ue(0);
            }
        }
        w.u(1, u32::from(parts.long_term > 0));
        if parts.long_term > 0 {
            w.ue(parts.long_term);
            for _ in 0..parts.long_term {
                w.u(8, 3).u(1, 1);
            }
        }
        w.u(2, 0).u(1, 1);
        w.u(1, u32::from(parts.extended_aspect));
        if parts.extended_aspect {
            w.u(8, 255).u(16, 4).u(16, 3);
        }
        w.u(1, u32::from(parts.overscan));
        if parts.overscan {
            w.u(1, 1);
        }
        w.u(1, 1).u(3, 5).u(1, u32::from(full_range));
        w.u(1, 1).u(8, 12).u(8, 13).u(8, 6);
        w.bytes
    }

    fn sps(width: u32, height: u32, full_range: bool) -> Vec<u8> {
        build(width, height, full_range, &Parts::default())
    }

    /// Each optional part, alone: the bits after it must still land on the signal.
    #[test]
    fn the_signal_is_found_past_every_optional_part() {
        let cases = [
            (
                "two sub-layers",
                Parts {
                    sub_layers: 1,
                    ..Parts::default()
                },
            ),
            (
                "six sub-layers",
                Parts {
                    sub_layers: 5,
                    ..Parts::default()
                },
            ),
            (
                "one ordering",
                Parts {
                    sub_layers: 2,
                    one_ordering: true,
                    ..Parts::default()
                },
            ),
            (
                "separate planes",
                Parts {
                    separate_planes: true,
                    ..Parts::default()
                },
            ),
            (
                "window",
                Parts {
                    window: true,
                    ..Parts::default()
                },
            ),
            (
                "scaling",
                Parts {
                    scaling: true,
                    ..Parts::default()
                },
            ),
            (
                "pcm",
                Parts {
                    pcm: true,
                    ..Parts::default()
                },
            ),
            (
                "long term",
                Parts {
                    long_term: 2,
                    ..Parts::default()
                },
            ),
            (
                "aspect",
                Parts {
                    extended_aspect: true,
                    ..Parts::default()
                },
            ),
            (
                "overscan",
                Parts {
                    overscan: true,
                    ..Parts::default()
                },
            ),
            (
                "explicit sets",
                Parts {
                    reference_sets: Some(|w| {
                        w.ue(2);
                        w.ue(1).ue(1).ue(0).u(1, 1).ue(2).u(1, 0);
                        w.u(1, 0).ue(0).ue(0);
                    }),
                    ..Parts::default()
                },
            ),
            (
                "a predicted set",
                Parts {
                    reference_sets: Some(|w| {
                        w.ue(3);
                        w.ue(1).ue(1).ue(0).u(1, 1).ue(0).u(1, 1);
                        // -1 and +1 stepped by +1: 0 is dropped, +2 kept, +1 new.
                        w.u(1, 1).u(1, 0).ue(0).u(1, 1).u(1, 1).u(1, 1);
                        w.u(1, 1).u(1, 1).ue(0).u(1, 1).u(1, 0).u(1, 0).u(1, 1);
                    }),
                    ..Parts::default()
                },
            ),
        ];
        for (name, parts) in &cases {
            let parsed = parse(&build(512, 384, true, parts)).expect(name);
            assert_eq!((parsed.width, parsed.height), (512, 384), "{name}");
            let want = Signal {
                full_range: true,
                primaries: 12,
                transfer: 13,
                matrix: 6,
            };
            assert_eq!(parsed.signal, Some(want), "{name}");
        }
    }

    #[test]
    fn a_reference_list_past_any_level_gives_no_signal_and_keeps_the_size() {
        let parts = Parts {
            reference_sets: Some(|w| {
                w.ue(1).ue(40).ue(0);
            }),
            ..Parts::default()
        };
        let parsed = parse(&build(512, 384, true, &parts)).unwrap();
        assert_eq!((parsed.width, parsed.signal), (512, None));
    }

    #[test]
    fn a_higher_layers_set_is_not_this_pictures() {
        let mut nal = vec![SPS_NAL << 1, 1 << 3];
        nal.extend(sps(512, 384, true));
        assert_eq!(all(&[&nal]), Some(Vec::new()));
    }

    #[test]
    fn reads_the_size_and_the_signal() {
        let parsed = parse(&sps(512, 384, true)).unwrap();
        assert_eq!((parsed.width, parsed.height, parsed.chroma), (512, 384, 1));
        assert_eq!(
            parsed.signal,
            Some(Signal {
                full_range: true,
                primaries: 12,
                transfer: 13,
                matrix: 6,
            })
        );
        assert!(
            !parse(&sps(512, 384, false))
                .unwrap()
                .signal
                .unwrap()
                .full_range
        );
    }

    #[test]
    fn a_stream_cut_after_its_size_still_gives_the_size() {
        let whole = sps(512, 384, true);
        let cut = parse(&whole[..19]).unwrap();
        assert_eq!((cut.width, cut.height), (512, 384));
        assert_eq!(cut.signal, None);
    }

    #[test]
    fn a_size_no_level_allows_is_refused() {
        assert_eq!(parse(&sps(0, 384, true)), None);
        assert_eq!(parse(&sps(1 << 20, 384, true)), None);
    }

    #[test]
    fn every_truncation_is_an_answer_and_not_a_panic() {
        let whole = sps(4096, 2160, true);
        for len in 0..whole.len() {
            let _ = parse(&whole[..len]);
        }
    }

    #[test]
    fn emulation_prevention_bytes_are_dropped() {
        assert_eq!(unescape(&[1, 0, 0, 3, 1, 0, 0, 3]), [1, 0, 0, 1, 0, 0]);
    }

    #[test]
    fn a_header_with_no_sps_lists_none_and_a_bad_one_fails_the_list() {
        assert_eq!(all(&[&[32 << 1, 0, 0]]), Some(Vec::new()));
        assert_eq!(all(&[&[SPS_NAL << 1, 0, 0]]), None);
    }
}
