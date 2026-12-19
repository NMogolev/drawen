//! Codec configuration records and NAL framing shared by the backends.
//!
//! Containers carry H.264 and HEVC configuration out of band (`avcC`, `hvcC`)
//! and frame packets with length-prefixed NAL units. Platform decoders want
//! Annex B start codes with the parameter sets in band on keyframes, so this
//! module parses the records, converts the framing, and scans for
//! random-access points without decoding anything.

/// Parsed `AVCDecoderConfigurationRecord`.
pub(crate) struct AvcConfig {
    /// Sequence parameter sets, in record order.
    pub(crate) sps: Vec<Vec<u8>>,
    /// Picture parameter sets, in record order.
    pub(crate) pps: Vec<Vec<u8>>,
    /// Bytes per NAL length prefix in length-framed packets.
    pub(crate) length_size: usize,
}

impl AvcConfig {
    /// Parses an `avcC` record, returning `None` when it is malformed.
    pub(crate) fn parse(record: &[u8]) -> Option<Self> {
        let mut cursor = Cursor::new(record);
        cursor.skip(4)?;
        let length_size = usize::from(cursor.byte()? & 0x03) + 1;
        let sps_count = usize::from(cursor.byte()? & 0x1f);
        let mut sps = Vec::new();
        for _ in 0..sps_count {
            sps.push(cursor.length_prefixed()?);
        }
        let pps_count = usize::from(cursor.byte()?);
        let mut pps = Vec::new();
        for _ in 0..pps_count {
            pps.push(cursor.length_prefixed()?);
        }
        Some(Self {
            sps,
            pps,
            length_size,
        })
    }

    /// Returns the parameter sets to prepend before a keyframe.
    // The Windows and macOS backends prepend sets in band; VA-API ingests
    // them directly, so this helper is unused on Linux.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(crate) fn parameter_sets(&self) -> Vec<&[u8]> {
        self.sps
            .iter()
            .chain(self.pps.iter())
            .map(Vec::as_slice)
            .collect()
    }
}

/// Parsed `HEVCDecoderConfigurationRecord`.
// HEVC stays software-only on Linux for now; the record helpers serve the
/// Windows and macOS backends.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) struct HevcConfig {
    /// Parameter-set NAL units (VPS, SPS, PPS), in record order.
    pub(crate) arrays: Vec<Vec<u8>>,
    /// Bytes per NAL length prefix in length-framed packets.
    pub(crate) length_size: usize,
}

#[cfg_attr(target_os = "linux", allow(dead_code))]
impl HevcConfig {
    /// Parses an `hvcC` record, returning `None` when it is malformed.
    pub(crate) fn parse(record: &[u8]) -> Option<Self> {
        let mut cursor = Cursor::new(record);
        cursor.skip(21)?;
        let length_size = usize::from(cursor.byte()? & 0x03) + 1;
        let array_count = usize::from(cursor.byte()?);
        let mut arrays = Vec::new();
        for _ in 0..array_count {
            let nal_type = cursor.byte()? & 0x3f;
            let count = usize::from(cursor.u16()?);
            for _ in 0..count {
                let nal = cursor.length_prefixed()?;
                // VPS (32), SPS (33), PPS (34); other arrays (SEI and so on)
                // are not needed to start a decode.
                if matches!(nal_type, 32..=34) {
                    arrays.push(nal);
                }
            }
        }
        Some(Self {
            arrays,
            length_size,
        })
    }

    /// Returns the parameter sets to prepend before a keyframe.
    pub(crate) fn parameter_sets(&self) -> Vec<&[u8]> {
        self.arrays.iter().map(Vec::as_slice).collect()
    }
}

/// Returns whether the packet data carries Annex B start codes.
///
/// A length-prefixed packet whose first NAL is 256..511 bytes long also
/// starts with `00 00 01` — the high bytes of its length prefix — so the
/// start-code sniff alone misreads small pictures (B slices especially) as
/// Annex B and drops their NAL units. A packet is Annex B only when it
/// starts with a start code and the length-prefixed walk cannot consume it
/// exactly.
pub(crate) fn is_annexb(data: &[u8], length_size: usize) -> bool {
    if !data.starts_with(&[0, 0, 1]) && !data.starts_with(&[0, 0, 0, 1]) {
        return false;
    }
    !length_walk_exact(data, length_size)
}

/// Walks length prefixes, reporting whether they consume the packet exactly.
fn length_walk_exact(data: &[u8], length_size: usize) -> bool {
    let mut rest = data;
    while !rest.is_empty() {
        if rest.len() < length_size {
            return false;
        }
        let (prefix, tail) = rest.split_at(length_size);
        let length = prefix
            .iter()
            .fold(0usize, |length, &byte| (length << 8) | usize::from(byte));
        if length == 0 || tail.len() < length {
            return false;
        }
        rest = &tail[length..];
    }
    true
}

/// Appends `nal` behind a four-byte start code.
#[cfg_attr(not(windows), allow(dead_code))]
fn push_nal(out: &mut Vec<u8>, nal: &[u8]) {
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend_from_slice(nal);
}

/// Converts one packet into Annex B framing in `out`.
///
/// Length-prefixed packets are rewritten with start codes; packets already in
/// Annex B pass through. On a keyframe the parameter sets are prepended so a
/// decoder reset mid-stream can start from any random-access point. Returns
/// `false` when a length prefix runs past the packet.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn packet_to_annexb(
    data: &[u8],
    length_size: usize,
    parameter_sets: &[&[u8]],
    keyframe: bool,
    out: &mut Vec<u8>,
) -> bool {
    out.clear();
    if keyframe {
        for set in parameter_sets {
            push_nal(out, set);
        }
    }
    if is_annexb(data, length_size) {
        out.extend_from_slice(data);
        return true;
    }
    let mut rest = data;
    while !rest.is_empty() {
        if rest.len() < length_size {
            return false;
        }
        let (prefix, tail) = rest.split_at(length_size);
        let length = prefix
            .iter()
            .fold(0usize, |length, &byte| (length << 8) | usize::from(byte));
        if length == 0 || tail.len() < length {
            return false;
        }
        push_nal(out, &tail[..length]);
        rest = &tail[length..];
    }
    true
}

/// Converts one packet into length-prefixed framing in `out`.
///
/// Annex B packets are rewritten with `length_size`-byte length prefixes;
/// packets already length-framed pass through untouched. Returns `false` when
/// a NAL unit is too large for the prefix width.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn packet_to_length_prefixed(
    data: &[u8],
    length_size: usize,
    out: &mut Vec<u8>,
) -> bool {
    out.clear();
    if !is_annexb(data, length_size) {
        out.extend_from_slice(data);
        return true;
    }
    let mut ok = true;
    for_each_nal(data, length_size, |nal| {
        if nal.len() >= 1usize << (length_size * 8) {
            ok = false;
            return true;
        }
        let bytes = (nal.len() as u64).to_be_bytes();
        out.extend_from_slice(&bytes[8 - length_size..]);
        out.extend_from_slice(nal);
        false
    });
    ok
}

/// Reports whether an H.264 packet contains an IDR picture.
pub(crate) fn h264_is_keyframe(data: &[u8], length_size: usize) -> bool {
    for_each_nal(data, length_size, |nal| {
        nal.first().is_some_and(|byte| byte & 0x1f == 5)
    })
}

/// Reports whether an HEVC packet contains an IRAP picture (BLA, IDR, CRA).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(crate) fn hevc_is_keyframe(data: &[u8], length_size: usize) -> bool {
    for_each_nal(data, length_size, |nal| {
        nal.first()
            .is_some_and(|byte| matches!((byte >> 1) & 0x3f, 16..=21))
    })
}

/// Visits every NAL unit of a packet in either framing, stopping early when
/// `visit` returns `true`. Returns whether `visit` stopped the walk.
///
/// The callback receives slices that live as long as `data`, so a caller can
/// collect them without copying.
pub(crate) fn for_each_nal<'a>(
    data: &'a [u8],
    length_size: usize,
    mut visit: impl FnMut(&'a [u8]) -> bool,
) -> bool {
    if is_annexb(data, length_size) {
        let mut start = None;
        let mut index = 0;
        while index + 3 <= data.len() {
            if data[index..].starts_with(&[0, 0, 1]) {
                if let Some(previous) = start {
                    let mut end = index;
                    while end > previous && data[end - 1] == 0 {
                        end -= 1;
                    }
                    if visit(&data[previous..end]) {
                        return true;
                    }
                }
                start = Some(index + 3);
                index += 3;
            } else {
                index += 1;
            }
        }
        if let Some(previous) = start
            && previous < data.len()
            && visit(&data[previous..])
        {
            return true;
        }
        return false;
    }
    let mut rest = data;
    while rest.len() >= length_size {
        let (prefix, tail) = rest.split_at(length_size);
        let length = prefix
            .iter()
            .fold(0usize, |length, &byte| (length << 8) | usize::from(byte));
        if length == 0 || tail.len() < length {
            return false;
        }
        if visit(&tail[..length]) {
            return true;
        }
        rest = &tail[length..];
    }
    false
}

/// A bounds-checked byte cursor over a configuration record.
struct Cursor<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Cursor<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn byte(&mut self) -> Option<u8> {
        let byte = *self.data.get(self.position)?;
        self.position += 1;
        Some(byte)
    }

    fn u16(&mut self) -> Option<u16> {
        let high = u16::from(self.byte()?);
        let low = u16::from(self.byte()?);
        Some((high << 8) | low)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        self.position = self.position.checked_add(count)?;
        (self.position <= self.data.len()).then_some(())
    }

    fn length_prefixed(&mut self) -> Option<Vec<u8>> {
        let length = usize::from(self.u16()?);
        let end = self.position.checked_add(length)?;
        let bytes = self.data.get(self.position..end)?;
        self.position = end;
        Some(bytes.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn avcc_record() -> Vec<u8> {
        let sps = [0x67, 0x42, 0x00, 0x0a];
        let pps = [0x68, 0xce, 0x3c, 0x80];
        let mut record = vec![1, 0x42, 0x00, 0x0a, 0xff, 0xe1];
        record.extend_from_slice(&u16::try_from(sps.len()).unwrap().to_be_bytes());
        record.extend_from_slice(&sps);
        record.push(1);
        record.extend_from_slice(&u16::try_from(pps.len()).unwrap().to_be_bytes());
        record.extend_from_slice(&pps);
        record
    }

    #[test]
    fn parses_an_avcc_record() {
        let config = AvcConfig::parse(&avcc_record()).expect("the record parses");
        assert_eq!(config.length_size, 4);
        assert_eq!(config.sps.len(), 1);
        assert_eq!(config.pps.len(), 1);
        assert_eq!(config.parameter_sets().len(), 2);
    }

    #[test]
    fn rejects_truncated_records() {
        assert!(AvcConfig::parse(&[1, 2, 3]).is_none());
        assert!(HevcConfig::parse(&[1; 10]).is_none());
    }

    #[test]
    fn converts_length_framing_and_prepends_parameter_sets() {
        let config = AvcConfig::parse(&avcc_record()).expect("the record parses");
        let idr = [0x65, 0x88, 0x84];
        let mut packet = u32::try_from(idr.len()).unwrap().to_be_bytes().to_vec();
        packet.extend_from_slice(&idr);

        let mut out = Vec::new();
        assert!(packet_to_annexb(
            &packet,
            config.length_size,
            &config.parameter_sets(),
            true,
            &mut out
        ));
        assert!(out.starts_with(&[0, 0, 0, 1, 0x67]));
        assert!(out.ends_with(&[0, 0, 0, 1, 0x65, 0x88, 0x84]));
        assert!(h264_is_keyframe(&out, 4));

        let mut plain = Vec::new();
        assert!(packet_to_annexb(
            &packet,
            config.length_size,
            &config.parameter_sets(),
            false,
            &mut plain
        ));
        assert_eq!(plain, [0, 0, 0, 1, 0x65, 0x88, 0x84]);
    }

    #[test]
    fn annexb_packets_pass_through() {
        let packet = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x65, 0x88];
        let mut out = Vec::new();
        assert!(packet_to_annexb(&packet, 4, &[], false, &mut out));
        assert_eq!(out, packet);
        assert!(h264_is_keyframe(&packet, 4));
        assert!(!h264_is_keyframe(&[0, 0, 0, 1, 0x41, 0x9a], 4));
    }

    #[test]
    fn small_length_prefixed_nals_are_not_annexb() {
        // A 386-byte NAL's four-byte length prefix is `00 00 01 82`, so the
        // packet starts with a start-code lookalike. The structural walk must
        // still read it as length-prefixed framing — the small-B-slice case
        // that used to drop the picture and starve the reference DPB.
        let nal: Vec<u8> = std::iter::once(0x41)
            .chain(std::iter::repeat_n(0x9a, 385))
            .collect();
        let mut packet = u32::try_from(nal.len()).unwrap().to_be_bytes().to_vec();
        packet.extend_from_slice(&nal);
        assert!(packet.starts_with(&[0, 0, 1]));
        assert!(!is_annexb(&packet, 4));

        let mut seen = Vec::new();
        for_each_nal(&packet, 4, |nal| {
            seen.push(nal.to_vec());
            false
        });
        assert_eq!(seen, vec![nal.clone()]);
        assert!(!h264_is_keyframe(&packet, 4));

        let mut out = Vec::new();
        assert!(packet_to_annexb(&packet, 4, &[], false, &mut out));
        let mut expected = vec![0, 0, 0, 1];
        expected.extend_from_slice(&nal);
        assert_eq!(out, expected);

        // A genuine start-code packet whose length walk cannot consume it
        // stays Annex B.
        assert!(is_annexb(&[0, 0, 1, 0x65, 0x88], 4));
    }

    #[test]
    fn scans_hevc_irap_types_in_both_framings() {
        // IDR_W_RADL (19): first byte 19 << 1 = 0x26.
        let annexb = [0, 0, 0, 1, 0x26, 0x01];
        assert!(hevc_is_keyframe(&annexb, 4));
        let mut length_framed = 2u32.to_be_bytes().to_vec();
        length_framed.extend_from_slice(&[0x26, 0x01]);
        assert!(hevc_is_keyframe(&length_framed, 4));
        // TRAIL_R (1): not a random-access point.
        assert!(!hevc_is_keyframe(&[0, 0, 0, 1, 0x02, 0x01], 4));
    }

    #[test]
    fn annexb_converts_to_length_framing_and_back() {
        let annexb = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x65, 0x88, 0x84];
        let mut length_framed = Vec::new();
        assert!(packet_to_length_prefixed(&annexb, 4, &mut length_framed));
        assert_eq!(
            length_framed,
            [0, 0, 0, 2, 0x67, 0x42, 0, 0, 0, 3, 0x65, 0x88, 0x84]
        );
        assert!(h264_is_keyframe(&length_framed, 4));

        let mut round_trip = Vec::new();
        assert!(packet_to_annexb(
            &length_framed,
            4,
            &[],
            false,
            &mut round_trip
        ));
        assert_eq!(round_trip, annexb);

        // Length-framed packets pass through untouched.
        let mut pass = Vec::new();
        assert!(packet_to_length_prefixed(&length_framed, 4, &mut pass));
        assert_eq!(pass, length_framed);
    }

    #[test]
    fn rejects_broken_length_prefixes() {
        let mut out = Vec::new();
        assert!(!packet_to_annexb(
            &[0, 0, 0, 99, 0x65],
            4,
            &[],
            false,
            &mut out
        ));
        assert!(!packet_to_annexb(&[0, 0], 4, &[], false, &mut out));
    }
}
