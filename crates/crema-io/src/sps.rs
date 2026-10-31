//! What a HEIC's HEVC sequence parameter sets say and heic-rs keeps to itself: the size each
//! coded picture allocates, whatever the container claims, and its colour signal, which on an
//! iPhone is the only place the file says its samples are full range. Rec. ITU-T H.265,
//! 7.3.2.2 and Annex E.

/// The most `pic_width_in_luma_samples` or height any level allows.
const MAX_EDGE: u32 = 16_888;

const SPS_NAL: u8 = 33;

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
        .filter(|nal| nal.first().is_some_and(|b| (b >> 1) & 0x3f == SPS_NAL))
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
    // A still picture refers to no other: reference sets are a video's.
    if r.ue()? != 0 || r.flag()? {
        return None;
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

    /// An SPS as an iPhone writes it, up to the signal description.
    fn sps(width: u32, height: u32, full_range: bool) -> Vec<u8> {
        let mut w = Writer::default();
        w.u(4, 0).u(3, 0).u(1, 1);
        for _ in 0..12 {
            w.u(8, 0);
        }
        w.ue(0).ue(1).ue(width).ue(height);
        w.u(1, 0).ue(0).ue(0).ue(4).u(1, 1).ue(0).ue(0).ue(0);
        for _ in 0..6 {
            w.ue(0);
        }
        w.u(1, 0).u(2, 0).u(1, 0).ue(0).u(1, 0).u(2, 0);
        w.u(1, 1)
            .u(1, 0)
            .u(1, 0)
            .u(1, 1)
            .u(3, 5)
            .u(1, u32::from(full_range));
        w.u(1, 1).u(8, 12).u(8, 13).u(8, 6);
        w.bytes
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
        assert_eq!(all(&[&[32 << 1, 1, 0]]), Some(Vec::new()));
        assert_eq!(all(&[&[SPS_NAL << 1, 1]]), None);
    }
}
