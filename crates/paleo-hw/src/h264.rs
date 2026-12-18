//! H.264 bitstream bookkeeping for the VA-API backend.
//!
//! VA-API decodes macroblocks in hardware but leaves the bitstream plumbing to
//! the caller: parameter sets, slice headers, picture order counts, the decoded
//! picture buffer, and reference lists all live here. Parameter-set parsing
//! reuses the software backend's pinned parser, and the POC / DPB / reference
//! logic mirrors it picture for picture, so a hardware decode and a software
//! decode of the same stream agree on reference selection and output order.
//!
//! This module is plain data and logic with no FFI, so its tests run on every
//! host, not only on Linux.

// Helpers used only by the Linux backend are dead code in host test builds.
#![cfg_attr(all(test, not(target_os = "linux")), allow(dead_code))]
// Bitstream fields are range-checked before they are packed into the narrow
// header types, and POC arithmetic wraps by spec; the casts are the packing.
#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]

use std::collections::HashMap;

use rusty_h264_common::BitReader;
use rusty_h264_common::nal::emulation_unprevent;
use rusty_h264_decoder::{DecodeError, Pps, Sps};

/// The supported subset is progressive 4:2:0 8-bit H.264 without the tools the
/// software parser already refuses (MBAFF, FMO, SP/SI). These extra checks
/// reject streams whose DPB or POC derivation the hardware path cannot mirror.
pub(crate) fn validate_sps(sps: &Sps) -> Result<(), DecodeError> {
    if sps.pic_order_cnt_type == 1 {
        return Err(DecodeError::Unsupported("POC type 1"));
    }
    if !sps.frame_mbs_only {
        return Err(DecodeError::Unsupported("field coding"));
    }
    if sps.transform_bypass {
        return Err(DecodeError::Unsupported("lossless transform bypass"));
    }
    if sps.gaps_in_frame_num_allowed {
        return Err(DecodeError::Unsupported("frame_num gaps"));
    }
    Ok(())
}

/// Parameter sets keyed by id, refreshed from in-band NAL units.
pub(crate) struct ParameterSets {
    sps: HashMap<u32, Sps>,
    pps: HashMap<u32, Pps>,
}

impl ParameterSets {
    /// An empty store; sets arrive from the container record or in band.
    pub(crate) fn new() -> Self {
        Self {
            sps: HashMap::new(),
            pps: HashMap::new(),
        }
    }

    /// Parses one raw NAL unit, storing SPS/PPS and ignoring everything else.
    pub(crate) fn ingest(&mut self, nal: &[u8]) -> Result<(), DecodeError> {
        let Some(&header) = nal.first() else {
            return Ok(());
        };
        let rbsp = emulation_unprevent(&nal[1..]);
        match header & 0x1f {
            7 => {
                let sps = Sps::parse(&rbsp)?;
                validate_sps(&sps)?;
                self.sps.insert(sps.seq_parameter_set_id, sps);
            }
            8 => {
                let pps = Pps::parse(&rbsp)?;
                self.pps.insert(pps.pic_parameter_set_id, pps);
            }
            _ => {}
        }
        Ok(())
    }

    /// Returns a sequence parameter set by id.
    pub(crate) fn sps(&self, id: u32) -> Option<&Sps> {
        self.sps.get(&id)
    }

    /// Returns a picture parameter set by id.
    pub(crate) fn pps(&self, id: u32) -> Option<&Pps> {
        self.pps.get(&id)
    }

    /// Returns any stored SPS, for profile and dimension selection at open.
    pub(crate) fn first_sps(&self) -> Option<&Sps> {
        self.sps.values().next()
    }
}

/// A memory-management control operation (`dec_ref_pic_marking`, spec 7.4.3.3).
#[derive(Clone, Copy)]
pub(crate) enum Mmco {
    /// 1: mark a short-term reference (by `PicNum`) unused.
    Unref(u32),
    /// 2: mark a long-term reference (by `LongTermPicNum`) unused.
    UnrefLong(u32),
    /// 3: assign a short-term reference a `LongTermFrameIdx`.
    AssignLong(u32, u32),
    /// 4: drop long-term references with idx >= `max_long_term_frame_idx_plus1`.
    MaxLong(u32),
    /// 5: empty the DPB and reset the current `frame_num` to 0.
    Reset,
    /// 6: mark the current picture long-term with this idx.
    CurrentLong(u32),
}

/// The `dec_ref_pic_marking` syntax of a reference picture.
#[derive(Clone)]
pub(crate) enum Marking {
    /// Non-reference picture: no marking syntax and no DPB entry.
    NonReference,
    /// IDR: `long_term_reference_flag` decides the current picture's marking.
    Idr { long_term: bool },
    /// Adaptive marking; an empty list means the sliding window applies.
    Adaptive(Vec<Mmco>),
}

/// Explicit prediction weights (spec 7.3.3.2) with VA-API's per-list flags.
pub(crate) struct WeightTable {
    pub(crate) luma_log2_denom: u8,
    pub(crate) chroma_log2_denom: u8,
    /// Per-list scalar flag: set when any entry carries non-default weights.
    pub(crate) luma_flag: [bool; 2],
    pub(crate) chroma_flag: [bool; 2],
    /// Per-entry `(weight, offset)`; absent entries hold inferred defaults.
    pub(crate) luma: [Vec<(i16, i16)>; 2],
    pub(crate) chroma: [Vec<[(i16, i16); 2]>; 2],
}

/// One parsed slice header plus the bit offset where `slice_data()` begins.
pub(crate) struct SliceHeader {
    pub(crate) first_mb_in_slice: u32,
    /// Slice type modulo 5: 0 P, 1 B, 2 I.
    pub(crate) slice_type: u8,
    pub(crate) is_idr: bool,
    pub(crate) nal_ref_idc: u8,
    pub(crate) frame_num: u32,
    pub(crate) poc_lsb: u32,
    pub(crate) delta_poc_bottom: i32,
    pub(crate) direct_spatial_mv_pred: bool,
    pub(crate) num_ref_idx_l0: usize,
    pub(crate) num_ref_idx_l1: usize,
    pub(crate) reorder_l0: Vec<(u32, u32)>,
    pub(crate) reorder_l1: Vec<(u32, u32)>,
    pub(crate) weights: Option<WeightTable>,
    pub(crate) cabac_init_idc: u8,
    pub(crate) slice_qp_delta: i32,
    pub(crate) disable_deblocking_filter_idc: u8,
    pub(crate) slice_alpha_c0_offset_div2: i32,
    pub(crate) slice_beta_offset_div2: i32,
    pub(crate) marking: Marking,
    /// A non-zero `redundant_pic_cnt`: this slice is an alternative
    /// representation the primary decoder discards.
    pub(crate) redundant: bool,
    /// Bits parsed over the RBSP including the 8-bit NAL header; the driver
    /// skips emulation-prevention bytes itself, so the data buffer stays raw.
    pub(crate) bit_offset: u16,
}

/// Parses a slice NAL header, resolving the parameter sets it references.
///
/// The returned references borrow `sets`; the bit offset counts the NAL header
/// byte plus every header bit, matching `slice_data_bit_offset` in va.h.
// One linear pass over the spec 7.3.3.3 syntax table; splitting it would
// scatter the bit order across helpers.
#[allow(clippy::too_many_lines)]
pub(crate) fn parse_slice_header<'a>(
    nal: &[u8],
    sets: &'a ParameterSets,
) -> Result<(SliceHeader, &'a Sps, &'a Pps), DecodeError> {
    let header = *nal.first().ok_or(DecodeError::Truncated)?;
    let nal_type = header & 0x1f;
    if !matches!(nal_type, 1 | 5) {
        return Err(DecodeError::Unsupported("not a slice NAL"));
    }
    let is_idr = nal_type == 5;
    let nal_ref_idc = header >> 5;
    let rbsp = emulation_unprevent(&nal[1..]);
    let mut r = BitReader::new(&rbsp);

    let first_mb_in_slice = r.read_ue()?;
    let slice_type_raw = r.read_ue()?;
    if matches!(slice_type_raw, 3 | 4 | 8 | 9) {
        return Err(DecodeError::Unsupported("SP/SI slices"));
    }
    let slice_type = (slice_type_raw % 5) as u8;
    let is_p = slice_type == 0;
    let is_b = slice_type == 1;

    let pps_id = r.read_ue()?;
    let pps = sets.pps(pps_id).ok_or(DecodeError::MissingParameterSet)?;
    let sps_id = pps.seq_parameter_set_id;
    let sps = sets.sps(sps_id).ok_or(DecodeError::MissingParameterSet)?;

    let frame_num = r.read_bits(sps.log2_max_frame_num)?;
    if !sps.frame_mbs_only && r.read_bit()? {
        return Err(DecodeError::Unsupported("field picture"));
    }
    if is_idr {
        let _idr_pic_id = r.read_ue()?;
    }
    let mut poc_lsb = 0u32;
    let mut delta_poc_bottom = 0i32;
    if sps.pic_order_cnt_type == 0 {
        poc_lsb = r.read_bits(sps.log2_max_pic_order_cnt_lsb)?;
        if pps.bottom_field_pic_order_present {
            delta_poc_bottom = r.read_se()?;
        }
    } else if sps.pic_order_cnt_type != 2 {
        return Err(DecodeError::Unsupported("POC type 1"));
    }
    let mut redundant = false;
    if pps.redundant_pic_cnt_present_flag {
        redundant = r.read_ue()? != 0;
    }
    let direct_spatial_mv_pred = if is_b { r.read_bit()? } else { true };

    let mut num_ref_idx_l0 = pps.num_ref_idx_l0_default as usize;
    let mut num_ref_idx_l1 = pps.num_ref_idx_l1_default as usize;
    let mut reorder_l0 = Vec::new();
    let mut reorder_l1 = Vec::new();
    if is_p || is_b {
        if r.read_bit()? {
            num_ref_idx_l0 = (r.read_ue()? + 1) as usize;
            if is_b {
                num_ref_idx_l1 = (r.read_ue()? + 1) as usize;
            }
        }
        if r.read_bit()? {
            parse_reorder(&mut r, &mut reorder_l0)?;
        }
        if is_b && r.read_bit()? {
            parse_reorder(&mut r, &mut reorder_l1)?;
        }
    }

    // The hardware applies explicit weights itself, so unlike the software
    // backend this path accepts explicit B weighted prediction (idc 1).
    let weights = if is_p && pps.weighted_pred {
        Some(parse_weight_table(&mut r, num_ref_idx_l0, 0, false)?)
    } else if is_b && pps.weighted_bipred_idc == 1 {
        Some(parse_weight_table(
            &mut r,
            num_ref_idx_l0,
            num_ref_idx_l1,
            true,
        )?)
    } else {
        None
    };

    let marking = if nal_ref_idc == 0 {
        Marking::NonReference
    } else if is_idr {
        let _no_output_of_prior_pics = r.read_bit()?;
        Marking::Idr {
            long_term: r.read_bit()?,
        }
    } else if r.read_bit()? {
        let mut ops = Vec::new();
        loop {
            let op = r.read_ue()?;
            let mmco = match op {
                0 => break,
                1 => Mmco::Unref(r.read_ue()?),
                2 => Mmco::UnrefLong(r.read_ue()?),
                3 => Mmco::AssignLong(r.read_ue()?, r.read_ue()?),
                4 => Mmco::MaxLong(r.read_ue()?),
                5 => Mmco::Reset,
                6 => Mmco::CurrentLong(r.read_ue()?),
                _ => return Err(DecodeError::Unsupported("invalid MMCO")),
            };
            ops.push(mmco);
            if ops.len() > 128 {
                return Err(DecodeError::Truncated);
            }
        }
        Marking::Adaptive(ops)
    } else {
        Marking::Adaptive(Vec::new())
    };

    let cabac_init_idc = if pps.entropy_coding_mode_flag && !matches!(slice_type, 2) {
        let value = r.read_ue()?;
        if value > 2 {
            return Err(DecodeError::Unsupported("invalid cabac_init_idc"));
        }
        value as u8
    } else {
        0
    };
    let slice_qp_delta = r.read_se()?;
    let mut disable_deblocking_filter_idc = 0u8;
    let mut slice_alpha_c0_offset_div2 = 0i32;
    let mut slice_beta_offset_div2 = 0i32;
    if pps.deblocking_filter_control_present_flag {
        let idc = r.read_ue()?;
        if idc > 2 {
            return Err(DecodeError::Unsupported("invalid deblocking idc"));
        }
        disable_deblocking_filter_idc = idc as u8;
        if idc != 1 {
            slice_alpha_c0_offset_div2 = r.read_se()?;
            slice_beta_offset_div2 = r.read_se()?;
        }
    }

    let bit_offset = u16::try_from(8 + r.bit_pos()).map_err(|_| DecodeError::Truncated)?;
    Ok((
        SliceHeader {
            first_mb_in_slice,
            slice_type,
            is_idr,
            nal_ref_idc,
            frame_num,
            poc_lsb,
            delta_poc_bottom,
            direct_spatial_mv_pred,
            num_ref_idx_l0,
            num_ref_idx_l1,
            reorder_l0,
            reorder_l1,
            weights,
            cabac_init_idc,
            slice_qp_delta,
            disable_deblocking_filter_idc,
            slice_alpha_c0_offset_div2,
            slice_beta_offset_div2,
            marking,
            redundant,
            bit_offset,
        },
        sps,
        pps,
    ))
}

/// Parses a `ref_pic_list_modification` command list into `(idc, value)` pairs.
fn parse_reorder(r: &mut BitReader, out: &mut Vec<(u32, u32)>) -> Result<(), DecodeError> {
    loop {
        let idc = r.read_ue()?;
        if idc == 3 {
            break;
        }
        if idc > 3 {
            return Err(DecodeError::Unsupported("invalid ref list modification"));
        }
        out.push((idc, r.read_ue()?));
        if out.len() > 64 {
            return Err(DecodeError::Truncated);
        }
    }
    Ok(())
}

/// Parses `pred_weight_table()` (spec 7.3.3.2) for the active lists.
///
/// Per-entry values keep the inferred defaults for absent flags; the per-list
/// scalar flag follows `FFmpeg`: set only when an explicit flag carries a
/// non-default weight or offset.
fn parse_weight_table(
    r: &mut BitReader,
    num_l0: usize,
    num_l1: usize,
    is_b: bool,
) -> Result<WeightTable, DecodeError> {
    let luma_log2_denom = r.read_ue()?;
    let chroma_log2_denom = r.read_ue()?;
    if luma_log2_denom > 7 || chroma_log2_denom > 7 {
        return Err(DecodeError::Unsupported("invalid weight denom"));
    }
    let luma_def = 1i16 << luma_log2_denom;
    let chroma_def = 1i16 << chroma_log2_denom;
    let mut table = WeightTable {
        luma_log2_denom: luma_log2_denom as u8,
        chroma_log2_denom: chroma_log2_denom as u8,
        luma_flag: [false; 2],
        chroma_flag: [false; 2],
        luma: [Vec::new(), Vec::new()],
        chroma: [Vec::new(), Vec::new()],
    };
    let lists: [(usize, usize); 2] = if is_b {
        [(0, num_l0), (1, num_l1)]
    } else {
        [(0, num_l0), (1, 0)]
    };
    for (list, count) in lists {
        for _ in 0..count {
            let mut luma = (luma_def, 0i16);
            if r.read_bit()? {
                luma = (read_weight(r)?, read_weight(r)?);
                if luma.0 != luma_def || luma.1 != 0 {
                    table.luma_flag[list] = true;
                }
            }
            table.luma[list].push(luma);
            let mut chroma = [(chroma_def, 0i16); 2];
            if r.read_bit()? {
                for slot in &mut chroma {
                    *slot = (read_weight(r)?, read_weight(r)?);
                    if slot.0 != chroma_def || slot.1 != 0 {
                        table.chroma_flag[list] = true;
                    }
                }
            }
            table.chroma[list].push(chroma);
        }
    }
    Ok(table)
}

/// Reads one `se(v)` weight, rejecting values outside the spec's `[-128, 127]`.
fn read_weight(r: &mut BitReader) -> Result<i16, DecodeError> {
    let value = r.read_se()?;
    i16::try_from(value)
        .ok()
        .filter(|v| i8::try_from(*v).is_ok())
        .ok_or(DecodeError::Unsupported("weight out of range"))
}

/// Running picture-order-count derivation state, mirroring the software
/// decoder's `PocState` (spec 8.2.1). Types 0 and 2 are exact; type 1 is
/// rejected at open.
#[derive(Default)]
// The names mirror the spec's `PrevPicOrderCnt*` / `prevFrameNum*` variables.
#[allow(clippy::struct_field_names)]
pub(crate) struct PocState {
    prev_msb: i32,
    prev_lsb: i32,
    prev_frame_num: u32,
    prev_frame_num_offset: i64,
}

impl PocState {
    /// Derives `PicOrderCnt` for the current picture and advances the state.
    pub(crate) fn compute_poc(
        &mut self,
        sps: &Sps,
        is_idr: bool,
        nal_ref_idc: u8,
        frame_num: u32,
        poc_lsb: u32,
        delta_bottom: i32,
    ) -> i32 {
        match sps.pic_order_cnt_type {
            0 => {
                let max_lsb = 1i32 << sps.log2_max_pic_order_cnt_lsb;
                // The previous POC split into its wrapping high part (msb)
                // and low part (lsb); an IDR establishes a fresh (0, 0) base.
                let (prev_high, prev_low) = if is_idr {
                    (0, 0)
                } else {
                    (self.prev_msb, self.prev_lsb)
                };
                let lsb = poc_lsb as i32;
                let msb = if lsb < prev_low && prev_low - lsb >= max_lsb / 2 {
                    prev_high + max_lsb
                } else if lsb > prev_low && lsb - prev_low > max_lsb / 2 {
                    prev_high - max_lsb
                } else {
                    prev_high
                };
                let top = msb + lsb;
                let poc = top.min(top + delta_bottom);
                if nal_ref_idc != 0 {
                    self.prev_msb = msb;
                    self.prev_lsb = lsb;
                }
                poc
            }
            2 => {
                let max_fn = 1i64 << sps.log2_max_frame_num;
                let offset = if is_idr {
                    0
                } else if self.prev_frame_num > frame_num {
                    self.prev_frame_num_offset + max_fn
                } else {
                    self.prev_frame_num_offset
                };
                let poc = if is_idr {
                    0
                } else {
                    2 * (offset + i64::from(frame_num)) - i64::from(nal_ref_idc == 0)
                };
                self.prev_frame_num_offset = offset;
                self.prev_frame_num = frame_num;
                poc as i32
            }
            _ => {
                self.prev_frame_num = frame_num;
                frame_num as i32 * 2
            }
        }
    }
}

/// One reference picture in the decoded picture buffer.
#[derive(Clone, Copy)]
pub(crate) struct DpbEntry {
    /// The VA-API surface holding the reconstructed picture.
    pub(crate) surface: u32,
    pub(crate) frame_num: u32,
    pub(crate) poc: i32,
    pub(crate) long_term: bool,
    pub(crate) lt_idx: u32,
}

/// The decoded picture buffer, newest entry first.
///
/// Marking runs after a picture is decoded and submitted, exactly like the
/// software decoder: reference lists and the VA-API `ReferenceFrames` array are
/// built from the buffer *before* the current picture's marking applies.
#[derive(Default)]
pub(crate) struct Dpb {
    entries: Vec<DpbEntry>,
}

impl Dpb {
    /// The current entries, newest first.
    pub(crate) fn entries(&self) -> &[DpbEntry] {
        &self.entries
    }

    /// Empties the buffer (an IDR or a seek).
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    /// Applies `dec_ref_pic_marking` and inserts the decoded picture.
    ///
    /// Mirrors the software decoder's `apply_ref_marking`: the sliding window
    /// evicts the oldest short-term reference while over capacity, adaptive
    /// operations run in order, and MMCO 5 resets the current `frame_num` to 0.
    pub(crate) fn mark_and_insert(
        &mut self,
        mut current: DpbEntry,
        marking: &Marking,
        max_frame_num: u32,
        max_refs: usize,
    ) {
        match marking {
            Marking::NonReference => {}
            Marking::Idr { long_term } => {
                if *long_term {
                    current.long_term = true;
                    current.lt_idx = 0;
                }
                self.insert_sliding(current, max_refs);
            }
            Marking::Adaptive(ops) if ops.is_empty() => {
                self.insert_sliding(current, max_refs);
            }
            Marking::Adaptive(ops) => {
                let curr = i64::from(current.frame_num);
                let max = i64::from(max_frame_num);
                let pic_num = |e: &DpbEntry| -> i64 {
                    let f = i64::from(e.frame_num);
                    if f > curr { f - max } else { f }
                };
                for op in ops {
                    match *op {
                        Mmco::Unref(diff) => {
                            let target = curr - (i64::from(diff) + 1);
                            self.entries.retain(|e| e.long_term || pic_num(e) != target);
                        }
                        Mmco::UnrefLong(idx) => {
                            self.entries.retain(|e| !(e.long_term && e.lt_idx == idx));
                        }
                        Mmco::AssignLong(diff, idx) => {
                            let target = curr - (i64::from(diff) + 1);
                            self.entries.retain(|e| !(e.long_term && e.lt_idx == idx));
                            for e in &mut self.entries {
                                if !e.long_term && pic_num(e) == target {
                                    e.long_term = true;
                                    e.lt_idx = idx;
                                }
                            }
                        }
                        Mmco::MaxLong(max_plus1) => {
                            self.entries
                                .retain(|e| !(e.long_term && e.lt_idx + 1 > max_plus1));
                        }
                        Mmco::Reset => {
                            self.entries.clear();
                            current.frame_num = 0;
                        }
                        Mmco::CurrentLong(idx) => {
                            self.entries.retain(|e| !(e.long_term && e.lt_idx == idx));
                            current.long_term = true;
                            current.lt_idx = idx;
                        }
                    }
                }
                self.entries.insert(0, current);
                // Safety net so a malformed marking stream cannot grow the DPB
                // without bound (mirrors the software decoder).
                self.entries.truncate(max_refs.max(16));
            }
        }
    }

    /// Inserts the current picture and evicts the oldest short-term reference
    /// while over capacity; long-term references are retained.
    fn insert_sliding(&mut self, current: DpbEntry, max_refs: usize) {
        self.entries.insert(0, current);
        while self.entries.len() > max_refs {
            match self.entries.iter().rposition(|e| !e.long_term) {
                Some(pos) => {
                    self.entries.remove(pos);
                }
                None => break,
            }
        }
    }
}

/// The two reference picture lists for a slice, as indices into [`Dpb::entries`].
pub(crate) struct RefLists {
    pub(crate) list0: Vec<usize>,
    pub(crate) list1: Vec<usize>,
}

/// Builds `RefPicList0`/`RefPicList1` for a slice from the pre-marking DPB
/// (spec 8.2.4), applying `ref_pic_list_modification`.
pub(crate) fn build_ref_lists(
    dpb: &Dpb,
    header: &SliceHeader,
    curr_poc: i32,
    max_frame_num: u32,
) -> Result<RefLists, DecodeError> {
    let entries = dpb.entries();
    let curr = i64::from(header.frame_num);
    let max = i64::from(max_frame_num);
    let pic_num = |e: &DpbEntry| -> i64 {
        let f = i64::from(e.frame_num);
        if f > curr { f - max } else { f }
    };
    let mut long: Vec<usize> = (0..entries.len())
        .filter(|&i| entries[i].long_term)
        .collect();
    long.sort_by_key(|&i| entries[i].lt_idx);

    let (init0, init1) = match header.slice_type {
        0 => {
            let mut short: Vec<usize> = (0..entries.len())
                .filter(|&i| !entries[i].long_term)
                .collect();
            short.sort_by_key(|&i| std::cmp::Reverse(pic_num(&entries[i])));
            short.extend(long.iter().copied());
            (short, Vec::new())
        }
        1 => {
            let mut less: Vec<usize> = (0..entries.len())
                .filter(|&i| !entries[i].long_term && entries[i].poc < curr_poc)
                .collect();
            let mut greater: Vec<usize> = (0..entries.len())
                .filter(|&i| !entries[i].long_term && entries[i].poc > curr_poc)
                .collect();
            less.sort_by_key(|&i| std::cmp::Reverse(entries[i].poc));
            greater.sort_by_key(|&i| entries[i].poc);
            let mut init0 = less.clone();
            init0.extend(greater.iter().copied());
            init0.extend(long.iter().copied());
            let mut init1 = greater;
            init1.extend(less);
            init1.extend(long.iter().copied());
            // When List1 equals List0 over its active length and has more than
            // one entry, swap its first two entries (spec 8.2.4.2.3).
            let num0 = header.num_ref_idx_l0;
            let num1 = header.num_ref_idx_l1;
            let eq_len = num0.min(num1).min(init0.len()).min(init1.len());
            if num1 > 1
                && init1.len() > 1
                && (0..eq_len).all(|i| same_picture(&entries[init0[i]], &entries[init1[i]]))
                && eq_len == num1.min(init1.len())
                && eq_len == num0.min(init0.len())
            {
                init1.swap(0, 1);
            }
            (init0, init1)
        }
        _ => (Vec::new(), Vec::new()),
    };

    let list0 = apply_modification(
        entries,
        init0,
        header.frame_num,
        max_frame_num,
        header.num_ref_idx_l0,
        &header.reorder_l0,
    )?;
    let list1 = if header.slice_type == 1 {
        apply_modification(
            entries,
            init1,
            header.frame_num,
            max_frame_num,
            header.num_ref_idx_l1,
            &header.reorder_l1,
        )?
    } else {
        Vec::new()
    };
    Ok(RefLists { list0, list1 })
}

/// Two DPB entries refer to the same picture (the List1 swap rule).
fn same_picture(a: &DpbEntry, b: &DpbEntry) -> bool {
    a.long_term == b.long_term
        && if a.long_term {
            a.lt_idx == b.lt_idx
        } else {
            a.poc == b.poc
        }
}

/// Applies `ref_pic_list_modification` and truncates to the active length
/// (spec 8.2.4.3), mirroring the software decoder's `apply_list_modification`.
fn apply_modification(
    entries: &[DpbEntry],
    init: Vec<usize>,
    curr_frame_num: u32,
    max_frame_num: u32,
    num_active: usize,
    mods: &[(u32, u32)],
) -> Result<Vec<usize>, DecodeError> {
    if mods.is_empty() {
        let mut init = init;
        init.truncate(num_active.max(1));
        return Ok(init);
    }
    let curr = i64::from(curr_frame_num);
    let max = i64::from(max_frame_num);
    let pic_num = |e: &DpbEntry| -> i64 {
        let f = i64::from(e.frame_num);
        if f > curr { f - max } else { f }
    };
    let mut list = init.clone();
    let mut pred = curr;
    let mut refidx = 0usize;
    for &(idc, val) in mods {
        let is_long = idc == 2;
        let mut target = 0i64;
        if !is_long {
            let abs_diff = i64::from(val) + 1;
            let x = if idc == 0 {
                pred - abs_diff
            } else {
                pred + abs_diff
            };
            let wrapped = if x < 0 {
                x + max
            } else if x >= max {
                x - max
            } else {
                x
            };
            pred = wrapped;
            target = if wrapped > curr {
                wrapped - max
            } else {
                wrapped
            };
        }
        let matches = |e: &DpbEntry| -> bool {
            if is_long {
                e.long_term && e.lt_idx == val
            } else {
                !e.long_term && pic_num(e) == target
            }
        };
        let found = init.iter().copied().find(|&i| matches(&entries[i]));
        let Some(found) = found else {
            return Err(DecodeError::Truncated);
        };
        if refidx > list.len() {
            break;
        }
        list.insert(refidx, found);
        if let Some(dup) = list
            .iter()
            .enumerate()
            .skip(refidx + 1)
            .find(|&(_, &i)| matches(&entries[i]))
            .map(|(i, _)| i)
        {
            list.remove(dup);
        }
        refidx += 1;
        if refidx >= num_active {
            break;
        }
    }
    list.truncate(num_active.max(1));
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_h264_common::BitWriter;

    /// A minimal Baseline SPS RBSP: 4:2:0, POC type 0, 4-bit lsb, 4 refs.
    fn sps_rbsp(width_mbs: u32, height_mbs: u32) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_bits(66, 8); // profile_idc Baseline
        w.write_bits(0, 8); // constraint flags
        w.write_bits(30, 8); // level_idc
        w.write_ue(0); // seq_parameter_set_id
        w.write_ue(0); // log2_max_frame_num_minus4 -> 4
        w.write_ue(0); // pic_order_cnt_type 0
        w.write_ue(0); // log2_max_pic_order_cnt_lsb_minus4 -> 4
        w.write_ue(4); // max_num_ref_frames
        w.write_bit(false); // gaps_in_frame_num_value_allowed_flag
        w.write_ue(width_mbs - 1);
        w.write_ue(height_mbs - 1);
        w.write_bit(true); // frame_mbs_only_flag
        w.write_bit(true); // direct_8x8_inference_flag
        w.write_bit(false); // frame_cropping_flag
        w.write_bit(false); // vui_parameters_present_flag
        w.write_bit(true); // rbsp_stop_one_bit
        w.align_zero();
        w.into_bytes()
    }

    fn pps_rbsp() -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_ue(0); // pic_parameter_set_id
        w.write_ue(0); // seq_parameter_set_id
        w.write_bit(false); // entropy_coding_mode_flag (CAVLC)
        w.write_bit(false); // bottom_field_pic_order_in_frame_present_flag
        w.write_ue(0); // num_slice_groups_minus1
        w.write_ue(1); // num_ref_idx_l0_default_active_minus1 -> 2
        w.write_ue(1); // num_ref_idx_l1_default_active_minus1 -> 2
        w.write_bit(false); // weighted_pred_flag
        w.write_bits(0, 2); // weighted_bipred_idc
        w.write_se(0); // pic_init_qp_minus26
        w.write_se(0); // pic_init_qs_minus26
        w.write_se(0); // chroma_qp_index_offset
        w.write_bit(true); // deblocking_filter_control_present_flag
        w.write_bit(false); // constrained_intra_pred_flag
        w.write_bit(false); // redundant_pic_cnt_present_flag
        w.write_bit(true);
        w.align_zero();
        w.into_bytes()
    }

    fn store() -> ParameterSets {
        let mut sets = ParameterSets::new();
        let mut sps_nal = vec![0x67];
        sps_nal.extend_from_slice(&sps_rbsp(8, 8));
        let mut pps_nal = vec![0x68];
        pps_nal.extend_from_slice(&pps_rbsp());
        sets.ingest(&sps_nal).expect("SPS parses");
        sets.ingest(&pps_nal).expect("PPS parses");
        sets
    }

    /// Builds an IDR I-slice NAL and returns it with the expected header bit
    /// offset (NAL header byte plus the parsed header bits).
    fn idr_slice(frame_num: u32, poc_lsb: u32) -> (Vec<u8>, u16) {
        let mut w = BitWriter::new();
        w.write_ue(0); // first_mb_in_slice
        w.write_ue(2); // slice_type I
        w.write_ue(0); // pic_parameter_set_id
        w.write_bits(frame_num, 4);
        w.write_ue(0); // idr_pic_id
        w.write_bits(poc_lsb, 4);
        w.write_bit(false); // no_output_of_prior_pics_flag
        w.write_bit(false); // long_term_reference_flag
        w.write_se(0); // slice_qp_delta
        w.write_ue(0); // disable_deblocking_filter_idc
        w.write_se(0); // slice_alpha_c0_offset_div2
        w.write_se(0); // slice_beta_offset_div2
        let offset = u16::try_from(8 + w.bit_len()).expect("offset fits");
        w.write_bit(true);
        w.align_zero();
        let mut nal = vec![0x65];
        nal.extend_from_slice(&w.into_bytes());
        (nal, offset)
    }

    #[test]
    fn parses_an_idr_slice_header() {
        let sets = store();
        let (nal, offset) = idr_slice(0, 0);
        let (header, sps, pps) = parse_slice_header(&nal, &sets).expect("header parses");
        assert_eq!(header.first_mb_in_slice, 0);
        assert_eq!(header.slice_type, 2);
        assert!(header.is_idr);
        assert_eq!(header.nal_ref_idc, 3);
        assert_eq!(header.frame_num, 0);
        assert_eq!(header.bit_offset, offset);
        assert!(!header.redundant);
        assert!(matches!(header.marking, Marking::Idr { long_term: false }));
        assert_eq!(sps.pic_width_in_mbs, 8);
        assert_eq!(pps.num_ref_idx_l0_default, 2);
    }

    #[test]
    fn rejects_sp_si_slices() {
        let sets = store();
        let mut w = BitWriter::new();
        w.write_ue(0);
        w.write_ue(3); // SP slice
        w.write_bit(true);
        w.align_zero();
        let mut nal = vec![0x61];
        nal.extend_from_slice(&w.into_bytes());
        assert!(matches!(
            parse_slice_header(&nal, &sets),
            Err(DecodeError::Unsupported(_))
        ));
    }

    #[test]
    fn poc_type0_wraps_and_resets_on_idr() {
        let sets = store();
        let sps = sets.first_sps().expect("SPS stored");
        let mut poc = PocState::default();
        // max lsb = 16; an IDR at lsb 0 establishes prev (0, 0), then the
        // lsb advances by 2 per reference picture as a real stream does.
        assert_eq!(poc.compute_poc(sps, true, 3, 0, 0, 0), 0);
        for (frame, lsb) in [(1, 2), (2, 4), (3, 6), (4, 8), (5, 10), (6, 12), (7, 14)] {
            assert_eq!(poc.compute_poc(sps, false, 3, frame, lsb, 0), lsb as i32);
        }
        // lsb wraps 14 -> 0: msb += 16.
        assert_eq!(poc.compute_poc(sps, false, 3, 8, 0, 0), 16);
        assert_eq!(poc.compute_poc(sps, false, 3, 9, 2, 0), 18);
        // A non-reference picture does not advance prev.
        assert_eq!(poc.compute_poc(sps, false, 0, 10, 4, 0), 20);
        // prev is still 18's msb/lsb (2): lsb 6 -> 22.
        assert_eq!(poc.compute_poc(sps, false, 3, 11, 6, 0), 22);
        // IDR resets to 0 regardless of prev (its lsb is always 0).
        assert_eq!(poc.compute_poc(sps, true, 3, 0, 0, 0), 0);
        // From prev lsb 0, a jump past half the range wraps msb down
        // (spec 8.2.1.1); streams reach this only through reordering.
        assert_eq!(poc.compute_poc(sps, false, 3, 1, 14, 0), -2);
    }

    #[test]
    fn poc_type0_delta_bottom_picks_min() {
        let sets = store();
        let sps = sets.first_sps().expect("SPS stored");
        let mut poc = PocState::default();
        assert_eq!(poc.compute_poc(sps, false, 3, 0, 4, -2), 2);
    }

    #[test]
    fn poc_type2_counts_frame_num_and_non_ref() {
        let mut sets = ParameterSets::new();
        let mut w = BitWriter::new();
        w.write_bits(66, 8);
        w.write_bits(0, 8);
        w.write_bits(30, 8);
        w.write_ue(0);
        w.write_ue(0); // log2_max_frame_num -> 4
        w.write_ue(2); // pic_order_cnt_type 2
        w.write_ue(4);
        w.write_bit(false);
        w.write_ue(7);
        w.write_ue(7);
        w.write_bit(true);
        w.write_bit(true);
        w.write_bit(false);
        w.write_bit(false);
        w.write_bit(true);
        w.align_zero();
        let mut nal = vec![0x67];
        nal.extend_from_slice(&w.into_bytes());
        sets.ingest(&nal).expect("SPS parses");
        let sps = sets.first_sps().expect("SPS stored");
        let mut poc = PocState::default();
        assert_eq!(poc.compute_poc(sps, true, 3, 0, 0, 0), 0);
        assert_eq!(poc.compute_poc(sps, false, 3, 1, 0, 0), 2);
        // Non-reference picture subtracts 1.
        assert_eq!(poc.compute_poc(sps, false, 0, 2, 0, 0), 3);
        assert_eq!(poc.compute_poc(sps, false, 3, 3, 0, 0), 6);
    }

    fn entry(surface: u32, frame_num: u32, poc: i32) -> DpbEntry {
        DpbEntry {
            surface,
            frame_num,
            poc,
            long_term: false,
            lt_idx: 0,
        }
    }

    #[test]
    fn sliding_window_evicts_oldest_short_term() {
        let mut dpb = Dpb::default();
        for i in 0..4 {
            dpb.mark_and_insert(
                entry(i, i, i as i32 * 2),
                &Marking::Adaptive(Vec::new()),
                16,
                4,
            );
        }
        assert_eq!(dpb.entries().len(), 4);
        // Inserting a fifth evicts frame_num 0 (the oldest).
        dpb.mark_and_insert(entry(4, 4, 8), &Marking::Adaptive(Vec::new()), 16, 4);
        assert_eq!(dpb.entries().len(), 4);
        assert!(dpb.entries().iter().all(|e| e.frame_num != 0));
        assert_eq!(dpb.entries()[0].frame_num, 4);
    }

    #[test]
    fn sliding_window_retains_long_term() {
        let mut dpb = Dpb::default();
        let mut long = entry(0, 0, 0);
        long.long_term = true;
        long.lt_idx = 0;
        dpb.mark_and_insert(long, &Marking::Adaptive(Vec::new()), 16, 2);
        dpb.mark_and_insert(entry(1, 1, 2), &Marking::Adaptive(Vec::new()), 16, 2);
        dpb.mark_and_insert(entry(2, 2, 4), &Marking::Adaptive(Vec::new()), 16, 2);
        // Capacity 2: the long-term stays, the oldest short-term goes.
        assert_eq!(dpb.entries().len(), 2);
        assert!(dpb.entries().iter().any(|e| e.long_term));
        assert!(dpb.entries().iter().all(|e| e.frame_num != 1));
    }

    #[test]
    fn mmco_assign_long_and_max_long() {
        let mut dpb = Dpb::default();
        dpb.mark_and_insert(entry(0, 5, 10), &Marking::Adaptive(Vec::new()), 16, 4);
        dpb.mark_and_insert(entry(1, 6, 12), &Marking::Adaptive(Vec::new()), 16, 4);
        // Assign frame_num 5 (diff 1 from curr 6) to long-term idx 2.
        dpb.mark_and_insert(
            entry(2, 7, 14),
            &Marking::Adaptive(vec![Mmco::AssignLong(1, 2)]),
            16,
            4,
        );
        let assigned = dpb
            .entries()
            .iter()
            .find(|e| e.frame_num == 5)
            .expect("still present");
        assert!(assigned.long_term);
        assert_eq!(assigned.lt_idx, 2);
        // MaxLong(2) drops long-term idx >= 2.
        dpb.mark_and_insert(
            entry(3, 8, 16),
            &Marking::Adaptive(vec![Mmco::MaxLong(2)]),
            16,
            4,
        );
        assert!(dpb.entries().iter().all(|e| e.frame_num != 5));
    }

    #[test]
    fn mmco_reset_clears_and_zeroes_frame_num() {
        let mut dpb = Dpb::default();
        dpb.mark_and_insert(entry(0, 3, 6), &Marking::Adaptive(Vec::new()), 16, 4);
        dpb.mark_and_insert(entry(1, 4, 8), &Marking::Adaptive(vec![Mmco::Reset]), 16, 4);
        assert_eq!(dpb.entries().len(), 1);
        assert_eq!(dpb.entries()[0].frame_num, 0);
    }

    #[test]
    fn mmco_current_long_marks_the_new_picture() {
        let mut dpb = Dpb::default();
        dpb.mark_and_insert(
            entry(0, 1, 2),
            &Marking::Adaptive(vec![Mmco::CurrentLong(3)]),
            16,
            4,
        );
        assert!(dpb.entries()[0].long_term);
        assert_eq!(dpb.entries()[0].lt_idx, 3);
    }

    fn header_for(slice_type: u8, frame_num: u32, num0: usize, num1: usize) -> SliceHeader {
        SliceHeader {
            first_mb_in_slice: 0,
            slice_type,
            is_idr: false,
            nal_ref_idc: 3,
            frame_num,
            poc_lsb: 0,
            delta_poc_bottom: 0,
            direct_spatial_mv_pred: true,
            num_ref_idx_l0: num0,
            num_ref_idx_l1: num1,
            reorder_l0: Vec::new(),
            reorder_l1: Vec::new(),
            weights: None,
            cabac_init_idc: 0,
            slice_qp_delta: 0,
            disable_deblocking_filter_idc: 0,
            slice_alpha_c0_offset_div2: 0,
            slice_beta_offset_div2: 0,
            marking: Marking::Adaptive(Vec::new()),
            redundant: false,
            bit_offset: 0,
        }
    }

    #[test]
    fn p_list_orders_by_descending_frame_num_wrap() {
        let mut dpb = Dpb::default();
        // frame_num wraps 15 -> 0; current frame_num 1.
        dpb.mark_and_insert(entry(0, 14, 28), &Marking::Adaptive(Vec::new()), 16, 4);
        dpb.mark_and_insert(entry(1, 15, 30), &Marking::Adaptive(Vec::new()), 16, 4);
        dpb.mark_and_insert(entry(2, 0, 32), &Marking::Adaptive(Vec::new()), 16, 4);
        let header = header_for(0, 1, 3, 0);
        let lists = build_ref_lists(&dpb, &header, 34, 16).expect("lists build");
        let frame_nums: Vec<u32> = lists
            .list0
            .iter()
            .map(|&i| dpb.entries()[i].frame_num)
            .collect();
        // PicNum wrap: 0 -> 0, 15 -> -1, 14 -> -2; descending.
        assert_eq!(frame_nums, vec![0, 15, 14]);
        assert_eq!(lists.list1, [] as [usize; 0]);
    }

    #[test]
    fn b_lists_split_past_and_future() {
        let mut dpb = Dpb::default();
        dpb.mark_and_insert(entry(0, 0, 0), &Marking::Adaptive(Vec::new()), 16, 4);
        dpb.mark_and_insert(entry(1, 1, 4), &Marking::Adaptive(Vec::new()), 16, 4);
        dpb.mark_and_insert(entry(2, 2, 8), &Marking::Adaptive(Vec::new()), 16, 4);
        // Current poc 4 sits between 0 and 8.
        let header = header_for(1, 3, 2, 2);
        let lists = build_ref_lists(&dpb, &header, 4, 16).expect("lists build");
        let poc0: Vec<i32> = lists.list0.iter().map(|&i| dpb.entries()[i].poc).collect();
        let poc1: Vec<i32> = lists.list1.iter().map(|&i| dpb.entries()[i].poc).collect();
        assert_eq!(poc0, vec![0, 8]);
        assert_eq!(poc1, vec![8, 0]);
    }

    #[test]
    fn reordering_idc0_moves_a_short_term_reference() {
        let mut dpb = Dpb::default();
        dpb.mark_and_insert(entry(0, 10, 20), &Marking::Adaptive(Vec::new()), 16, 4);
        dpb.mark_and_insert(entry(1, 11, 22), &Marking::Adaptive(Vec::new()), 16, 4);
        dpb.mark_and_insert(entry(2, 12, 24), &Marking::Adaptive(Vec::new()), 16, 4);
        let mut header = header_for(0, 13, 2, 0);
        // Default list0 = [12, 11]; move frame_num 10 (diff 2 from pred 13) to front.
        header.reorder_l0 = vec![(0, 2)];
        let lists = build_ref_lists(&dpb, &header, 26, 16).expect("lists build");
        let frame_nums: Vec<u32> = lists
            .list0
            .iter()
            .map(|&i| dpb.entries()[i].frame_num)
            .collect();
        assert_eq!(frame_nums, vec![10, 12]);
    }

    #[test]
    fn reordering_missing_reference_is_an_error() {
        let mut dpb = Dpb::default();
        dpb.mark_and_insert(entry(0, 10, 20), &Marking::Adaptive(Vec::new()), 16, 4);
        let mut header = header_for(0, 13, 1, 0);
        header.reorder_l0 = vec![(0, 5)]; // frame_num 7 not in DPB
        assert!(build_ref_lists(&dpb, &header, 26, 16).is_err());
    }

    #[test]
    fn validate_rejects_out_of_subset_streams() {
        let sets = store();
        let mut sps = sets.first_sps().expect("SPS stored").clone();
        assert!(validate_sps(&sps).is_ok());
        sps.pic_order_cnt_type = 1;
        assert!(validate_sps(&sps).is_err());
        sps.pic_order_cnt_type = 0;
        sps.gaps_in_frame_num_allowed = true;
        assert!(validate_sps(&sps).is_err());
    }
}
