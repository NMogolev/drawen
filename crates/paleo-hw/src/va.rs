//! VA-API buffer layouts and the fill functions that populate them.
//!
//! The structures mirror `va/va.h` byte for byte (sizes and field offsets are
//! asserted in the tests), and the fill functions mirror `FFmpeg`'s
//! `vaapi_h264.c`: the same bitfield packing, the same reference-frame
//! ordering, the same plain weight tables, and the same scaling-matrix
//! fall-back rule B the software decoder resolves. Keeping the mapping here,
//! free of FFI, lets every host run the fill tests.

// Helpers used only by the Linux backend are dead code in host test builds.
#![cfg_attr(all(test, not(target_os = "linux")), allow(dead_code))]
// The fills pack range-checked bitstream values into the narrow va.h ABI
// fields; the casts are the packing, not accidents.
#![allow(clippy::cast_possible_truncation)]

use rusty_h264_decoder::{Pps, Sps};

use crate::h264::{DpbEntry, SliceHeader};

/// `VA_INVALID_ID`: an unused surface, buffer, config, or context slot.
pub(crate) const VA_INVALID_ID: u32 = 0xffff_ffff;

/// `VAProfile` values for the H.264 profiles this backend opens.
pub(crate) const VA_PROFILE_H264_BASELINE: i32 = 5;
pub(crate) const VA_PROFILE_H264_MAIN: i32 = 6;
pub(crate) const VA_PROFILE_H264_HIGH: i32 = 7;
pub(crate) const VA_PROFILE_H264_CONSTRAINED_BASELINE: i32 = 13;

/// `VAEntrypointVLD`: variable-length decoding (the decode entrypoint).
pub(crate) const VA_ENTRYPOINT_VLD: i32 = 1;
/// `VAConfigAttribRTFormat`.
pub(crate) const VA_CONFIG_ATTRIB_RT_FORMAT: i32 = 0;
/// `VA_RT_FORMAT_YUV420`: the only render-target format this backend uses.
pub(crate) const VA_RT_FORMAT_YUV420: u32 = 1;
/// `VA_PROGRESSIVE`: frame-only context creation flag.
pub(crate) const VA_PROGRESSIVE: i32 = 0x1;
/// `VA_FOURCC_NV12` ('NV12'), the semi-planar layout the converter expects.
pub(crate) const VA_FOURCC_NV12: u32 = 0x3231_564e;
/// `VA_LSB_FIRST`.
pub(crate) const VA_LSB_FIRST: u32 = 1;

/// `VABufferType` values used by the decode path.
pub(crate) const VA_PICTURE_PARAMETER_BUFFER_TYPE: i32 = 0;
pub(crate) const VA_IQ_MATRIX_BUFFER_TYPE: i32 = 1;
pub(crate) const VA_SLICE_PARAMETER_BUFFER_TYPE: i32 = 4;
pub(crate) const VA_SLICE_DATA_BUFFER_TYPE: i32 = 5;

/// `VA_SLICE_DATA_FLAG_ALL`: the whole slice lives in one data buffer.
pub(crate) const VA_SLICE_DATA_FLAG_ALL: u32 = 0;

/// `VAPictureH264` flags.
pub(crate) const VA_PICTURE_H264_INVALID: u32 = 1;
pub(crate) const VA_PICTURE_H264_SHORT_TERM_REF: u32 = 8;
pub(crate) const VA_PICTURE_H264_LONG_TERM_REF: u32 = 0x10;

/// One picture reference (`VAPictureH264`, 36 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VaPictureH264 {
    pub(crate) picture_id: u32,
    pub(crate) frame_idx: u32,
    pub(crate) flags: u32,
    pub(crate) top_field_order_cnt: i32,
    pub(crate) bottom_field_order_cnt: i32,
    pub(crate) va_reserved: [u32; 4],
}

/// An unused reference slot.
pub(crate) const fn invalid_picture() -> VaPictureH264 {
    VaPictureH264 {
        picture_id: VA_INVALID_ID,
        frame_idx: 0,
        flags: VA_PICTURE_H264_INVALID,
        top_field_order_cnt: 0,
        bottom_field_order_cnt: 0,
        va_reserved: [0; 4],
    }
}

/// A DPB entry as a progressive reference picture: `frame_idx` carries the
/// long-term index for long-term references and `frame_num` otherwise, and
/// both field order counts hold the frame POC.
pub(crate) const fn fill_picture(entry: &DpbEntry) -> VaPictureH264 {
    VaPictureH264 {
        picture_id: entry.surface,
        frame_idx: if entry.long_term {
            entry.lt_idx
        } else {
            entry.frame_num
        },
        flags: if entry.long_term {
            VA_PICTURE_H264_LONG_TERM_REF
        } else {
            VA_PICTURE_H264_SHORT_TERM_REF
        },
        top_field_order_cnt: entry.poc,
        bottom_field_order_cnt: entry.poc,
        va_reserved: [0; 4],
    }
}

/// `VAPictureParameterBufferH264` (672 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VaPictureParameterH264 {
    pub(crate) curr_pic: VaPictureH264,
    pub(crate) reference_frames: [VaPictureH264; 16],
    pub(crate) picture_width_in_mbs_minus1: u16,
    pub(crate) picture_height_in_mbs_minus1: u16,
    pub(crate) bit_depth_luma_minus8: u8,
    pub(crate) bit_depth_chroma_minus8: u8,
    pub(crate) num_ref_frames: u8,
    /// `seq_fields` bitfield union, packed LSB-first by [`seq_fields`].
    pub(crate) seq_fields: u32,
    // Deprecated FMO fields, kept for layout: always zero.
    pub(crate) num_slice_groups_minus1: u8,
    pub(crate) slice_group_map_type: u8,
    pub(crate) slice_group_change_rate_minus1: u16,
    pub(crate) pic_init_qp_minus26: i8,
    pub(crate) pic_init_qs_minus26: i8,
    pub(crate) chroma_qp_index_offset: i8,
    pub(crate) second_chroma_qp_index_offset: i8,
    /// `pic_fields` bitfield union, packed LSB-first by [`pic_fields`].
    pub(crate) pic_fields: u32,
    pub(crate) frame_num: u16,
    pub(crate) va_reserved: [u32; 8],
}

/// `VASliceParameterBufferH264` (3128 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VaSliceParameterH264 {
    pub(crate) slice_data_size: u32,
    pub(crate) slice_data_offset: u32,
    pub(crate) slice_data_flag: u32,
    pub(crate) slice_data_bit_offset: u16,
    pub(crate) first_mb_in_slice: u16,
    pub(crate) slice_type: u8,
    pub(crate) direct_spatial_mv_pred_flag: u8,
    pub(crate) num_ref_idx_l0_active_minus1: u8,
    pub(crate) num_ref_idx_l1_active_minus1: u8,
    pub(crate) cabac_init_idc: u8,
    pub(crate) slice_qp_delta: i8,
    pub(crate) disable_deblocking_filter_idc: u8,
    pub(crate) slice_alpha_c0_offset_div2: i8,
    pub(crate) slice_beta_offset_div2: i8,
    pub(crate) ref_pic_list0: [VaPictureH264; 32],
    pub(crate) ref_pic_list1: [VaPictureH264; 32],
    pub(crate) luma_log2_weight_denom: u8,
    pub(crate) chroma_log2_weight_denom: u8,
    pub(crate) luma_weight_l0_flag: u8,
    pub(crate) luma_weight_l0: [i16; 32],
    pub(crate) luma_offset_l0: [i16; 32],
    pub(crate) chroma_weight_l0_flag: u8,
    pub(crate) chroma_weight_l0: [[i16; 2]; 32],
    pub(crate) chroma_offset_l0: [[i16; 2]; 32],
    pub(crate) luma_weight_l1_flag: u8,
    pub(crate) luma_weight_l1: [i16; 32],
    pub(crate) luma_offset_l1: [i16; 32],
    pub(crate) chroma_weight_l1_flag: u8,
    pub(crate) chroma_weight_l1: [[i16; 2]; 32],
    pub(crate) chroma_offset_l1: [[i16; 2]; 32],
    pub(crate) va_reserved: [u32; 4],
}

/// `VAIQMatrixBufferH264` (240 bytes): scaling lists in raster order.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VaIQMatrixH264 {
    pub(crate) scaling_list4x4: [[u8; 16]; 6],
    pub(crate) scaling_list8x8: [[u8; 64]; 2],
    pub(crate) va_reserved: [u32; 4],
}

/// `VAImageFormat` (48 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VaImageFormat {
    pub(crate) fourcc: u32,
    pub(crate) byte_order: u32,
    pub(crate) bits_per_pixel: u32,
    pub(crate) depth: u32,
    pub(crate) red_mask: u32,
    pub(crate) green_mask: u32,
    pub(crate) blue_mask: u32,
    pub(crate) alpha_mask: u32,
    pub(crate) va_reserved: [u32; 4],
}

impl VaImageFormat {
    /// The NV12 format descriptor for `vaCreateImage` readback; the driver
    /// takes the layout from the fourcc and fills the rest itself.
    pub(crate) const fn nv12() -> Self {
        Self {
            fourcc: VA_FOURCC_NV12,
            byte_order: VA_LSB_FIRST,
            bits_per_pixel: 12,
            depth: 8,
            red_mask: 0,
            green_mask: 0,
            blue_mask: 0,
            alpha_mask: 0,
            va_reserved: [0; 4],
        }
    }
}

/// `VAImage` (120 bytes): a mapped or derived readback image.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VaImage {
    pub(crate) image_id: u32,
    pub(crate) format: VaImageFormat,
    pub(crate) buf: u32,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) data_size: u32,
    pub(crate) num_planes: u32,
    pub(crate) pitches: [u32; 3],
    pub(crate) offsets: [u32; 3],
    pub(crate) num_palette_entries: i32,
    pub(crate) entry_bytes: i32,
    pub(crate) component_order: [i8; 4],
    pub(crate) va_reserved: [u32; 4],
}

/// `VAConfigAttrib` (8 bytes): one attribute query or creation value.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct VaConfigAttrib {
    pub(crate) kind: i32,
    pub(crate) value: u32,
}

/// Packs the `seq_fields` bitfield union (LSB-first, as va.h declares it).
fn seq_fields(sps: &Sps) -> u32 {
    let mut bits = sps.chroma_format_idc & 0x3;
    // residual_colour_transform_flag (bit 2) and
    // gaps_in_frame_num_value_allowed_flag (bit 3) are zero: the subset
    // rejects separate colour planes and frame_num gaps.
    bits |= u32::from(sps.frame_mbs_only) << 4;
    // mb_adaptive_frame_field_flag (bit 5) is zero: MBAFF is rejected.
    bits |= u32::from(sps.direct_8x8_inference) << 6;
    bits |= u32::from(sps.level_idc >= 31) << 7;
    bits |= ((sps.log2_max_frame_num - 4) & 0xf) << 8;
    bits |= (sps.pic_order_cnt_type & 0x3) << 12;
    // Like FFmpeg, the raw log2 value minus 4 even for POC types that never
    // parsed it; the driver ignores the field unless pic_order_cnt_type is 0.
    bits |= (sps.log2_max_pic_order_cnt_lsb.wrapping_sub(4) & 0xf) << 14;
    bits |= u32::from(sps.delta_pic_order_always_zero) << 18;
    bits
}

/// Packs the `pic_fields` bitfield union (LSB-first).
fn pic_fields(pps: &Pps, nal_ref_idc: u8) -> u32 {
    let mut bits = u32::from(pps.entropy_coding_mode_flag);
    bits |= u32::from(pps.weighted_pred) << 1;
    bits |= u32::from(pps.weighted_bipred_idc & 0x3) << 2;
    bits |= u32::from(pps.transform_8x8_mode_flag) << 4;
    // field_pic_flag (bit 5) is zero: progressive frames only.
    bits |= u32::from(pps.constrained_intra_pred_flag) << 6;
    bits |= u32::from(pps.bottom_field_pic_order_present) << 7;
    bits |= u32::from(pps.deblocking_filter_control_present_flag) << 8;
    bits |= u32::from(pps.redundant_pic_cnt_present_flag) << 9;
    bits |= u32::from(nal_ref_idc != 0) << 10;
    bits
}

/// Fills `ReferenceFrames`: short-term references in DPB order (newest first),
/// then long-term references by index, the rest invalid — `FFmpeg`'s order.
pub(crate) fn fill_reference_frames(dpb: &[DpbEntry]) -> [VaPictureH264; 16] {
    let mut frames = [invalid_picture(); 16];
    let mut count = 0;
    for entry in dpb {
        if !entry.long_term && count < 16 {
            frames[count] = fill_picture(entry);
            count += 1;
        }
    }
    let mut long: Vec<&DpbEntry> = dpb.iter().filter(|e| e.long_term).collect();
    long.sort_by_key(|e| e.lt_idx);
    for entry in long {
        if count >= 16 {
            break;
        }
        frames[count] = fill_picture(entry);
        count += 1;
    }
    frames
}

/// Fills the picture parameter buffer for the current picture.
///
/// `dpb` is the buffer *before* the current picture's marking applies, and
/// `curr_poc` / `header.frame_num` describe the picture being submitted; the
/// current picture is not part of `ReferenceFrames`.
pub(crate) fn fill_picture_parameter(
    sps: &Sps,
    pps: &Pps,
    header: &SliceHeader,
    curr_surface: u32,
    curr_poc: i32,
    dpb: &[DpbEntry],
) -> VaPictureParameterH264 {
    VaPictureParameterH264 {
        curr_pic: VaPictureH264 {
            picture_id: curr_surface,
            frame_idx: header.frame_num,
            flags: 0,
            top_field_order_cnt: curr_poc,
            bottom_field_order_cnt: curr_poc,
            va_reserved: [0; 4],
        },
        reference_frames: fill_reference_frames(dpb),
        picture_width_in_mbs_minus1: (sps.pic_width_in_mbs - 1) as u16,
        picture_height_in_mbs_minus1: (sps.pic_height_in_mbs - 1) as u16,
        bit_depth_luma_minus8: 0,
        bit_depth_chroma_minus8: 0,
        num_ref_frames: sps.max_num_ref_frames as u8,
        seq_fields: seq_fields(sps),
        num_slice_groups_minus1: 0,
        slice_group_map_type: 0,
        slice_group_change_rate_minus1: 0,
        pic_init_qp_minus26: (pps.pic_init_qp - 26) as i8,
        // The parser does not retain pic_init_qs; 26 (delta 0) is the default
        // and only SP/SI slices — which the subset rejects — would read it.
        pic_init_qs_minus26: 0,
        chroma_qp_index_offset: pps.chroma_qp_index_offset as i8,
        second_chroma_qp_index_offset: pps.second_chroma_qp_index_offset as i8,
        pic_fields: pic_fields(pps, header.nal_ref_idc),
        frame_num: header.frame_num as u16,
        va_reserved: [0; 8],
    }
}

/// Fills one reference list, leaving unused slots invalid.
fn fill_ref_list(list: &[usize], dpb: &[DpbEntry]) -> [VaPictureH264; 32] {
    let mut out = [invalid_picture(); 32];
    for (slot, &index) in out.iter_mut().zip(list) {
        *slot = fill_picture(&dpb[index]);
    }
    out
}

/// Fills the plain prediction-weight section of a slice parameter buffer.
///
/// VA-API infers nothing, so every slot carries a value: explicit entries
/// from the parsed table (which already holds inferred defaults for absent
/// flags) and `1 << denom` / 0 beyond the active length. Without a table the
/// denominators are 0 and every weight is 1, exactly `FFmpeg`'s zeroed state.
fn fill_weights(slice: &mut VaSliceParameterH264, header: &SliceHeader) {
    let Some(weights) = &header.weights else {
        slice.luma_log2_weight_denom = 0;
        slice.chroma_log2_weight_denom = 0;
        slice.luma_weight_l0 = [1; 32];
        slice.luma_weight_l1 = [1; 32];
        slice.chroma_weight_l0 = [[1; 2]; 32];
        slice.chroma_weight_l1 = [[1; 2]; 32];
        return;
    };
    slice.luma_log2_weight_denom = weights.luma_log2_denom;
    slice.chroma_log2_weight_denom = weights.chroma_log2_denom;
    let luma_def = 1i16 << weights.luma_log2_denom;
    let chroma_def = 1i16 << weights.chroma_log2_denom;
    for list in 0..2 {
        let luma_flag = u8::from(weights.luma_flag[list]);
        let chroma_flag = u8::from(weights.chroma_flag[list]);
        let mut luma_weight = [luma_def; 32];
        let mut luma_offset = [0i16; 32];
        let mut chroma_weight = [[chroma_def; 2]; 32];
        let mut chroma_offset = [[0i16; 2]; 32];
        for (i, &(weight, offset)) in weights.luma[list].iter().enumerate() {
            luma_weight[i] = weight;
            luma_offset[i] = offset;
        }
        for (i, &pair) in weights.chroma[list].iter().enumerate() {
            chroma_weight[i] = [pair[0].0, pair[1].0];
            chroma_offset[i] = [pair[0].1, pair[1].1];
        }
        if list == 0 {
            slice.luma_weight_l0_flag = luma_flag;
            slice.luma_weight_l0 = luma_weight;
            slice.luma_offset_l0 = luma_offset;
            slice.chroma_weight_l0_flag = chroma_flag;
            slice.chroma_weight_l0 = chroma_weight;
            slice.chroma_offset_l0 = chroma_offset;
        } else {
            slice.luma_weight_l1_flag = luma_flag;
            slice.luma_weight_l1 = luma_weight;
            slice.luma_offset_l1 = luma_offset;
            slice.chroma_weight_l1_flag = chroma_flag;
            slice.chroma_weight_l1 = chroma_weight;
            slice.chroma_offset_l1 = chroma_offset;
        }
    }
}

/// Fills the slice parameter buffer for one slice of the current picture.
///
/// `list0` / `list1` index the pre-marking DPB; `data_size` / `data_offset`
/// locate this slice's raw NAL bytes in the submitted slice data buffer.
pub(crate) fn fill_slice_parameter(
    header: &SliceHeader,
    dpb: &[DpbEntry],
    list0: &[usize],
    list1: &[usize],
    data_size: u32,
    data_offset: u32,
) -> VaSliceParameterH264 {
    let mut slice = VaSliceParameterH264 {
        slice_data_size: data_size,
        slice_data_offset: data_offset,
        slice_data_flag: VA_SLICE_DATA_FLAG_ALL,
        slice_data_bit_offset: header.bit_offset,
        first_mb_in_slice: header.first_mb_in_slice as u16,
        slice_type: header.slice_type,
        direct_spatial_mv_pred_flag: u8::from(header.direct_spatial_mv_pred),
        num_ref_idx_l0_active_minus1: list0.len().saturating_sub(1) as u8,
        num_ref_idx_l1_active_minus1: list1.len().saturating_sub(1) as u8,
        cabac_init_idc: header.cabac_init_idc,
        slice_qp_delta: header.slice_qp_delta as i8,
        disable_deblocking_filter_idc: header.disable_deblocking_filter_idc,
        // The div2 syntax values pass through; VA-API applies the factor.
        slice_alpha_c0_offset_div2: header.slice_alpha_c0_offset_div2 as i8,
        slice_beta_offset_div2: header.slice_beta_offset_div2 as i8,
        ref_pic_list0: fill_ref_list(list0, dpb),
        ref_pic_list1: fill_ref_list(list1, dpb),
        luma_log2_weight_denom: 0,
        chroma_log2_weight_denom: 0,
        luma_weight_l0_flag: 0,
        luma_weight_l0: [0; 32],
        luma_offset_l0: [0; 32],
        chroma_weight_l0_flag: 0,
        chroma_weight_l0: [[0; 2]; 32],
        chroma_offset_l0: [[0; 2]; 32],
        luma_weight_l1_flag: 0,
        luma_weight_l1: [0; 32],
        luma_offset_l1: [0; 32],
        chroma_weight_l1_flag: 0,
        chroma_weight_l1: [[0; 2]; 32],
        chroma_offset_l1: [[0; 2]; 32],
        va_reserved: [0; 4],
    };
    fill_weights(&mut slice, header);
    slice
}

/// Default 4×4 scaling lists in zig-zag order (spec Table 7-3).
const DEFAULT_4X4_INTRA: [u8; 16] = [
    6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42,
];
const DEFAULT_4X4_INTER: [u8; 16] = [
    10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
];
/// Default 8×8 scaling lists in zig-zag order (spec Table 7-4).
const DEFAULT_8X8_INTRA: [u8; 64] = [
    6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23, 23, 23, 23, 23, 23, 25, 25, 25,
    25, 25, 25, 25, 27, 27, 27, 27, 27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31,
    31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
];
const DEFAULT_8X8_INTER: [u8; 64] = [
    9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21, 21, 21, 21, 21, 21, 22, 22, 22,
    22, 22, 22, 22, 24, 24, 24, 24, 24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27,
    27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
];
/// 4×4 zig-zag scan → raster index.
const ZZ4: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
/// 8×8 frame zig-zag scan → raster index (spec Table 8-12).
const ZZ8: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// Fills the IQ matrix buffer, resolving the effective scaling lists with
/// fall-back rule B and un-zig-zagging them to raster order.
///
/// Mirrors the software decoder's `resolve_scaling`: a present PPS list wins;
/// an absent PPS list falls back to the SPS list (or the spec default, or the
/// previous resolved list for the chroma 4×4 slots).
pub(crate) fn fill_iq_matrix(sps: &Sps, pps: &Pps) -> VaIQMatrixH264 {
    let mut z4 = [[16u8; 16]; 6];
    for i in 0..6 {
        z4[i] = if pps.pic_scaling_matrix_present {
            if pps.scaling_present_4x4[i] {
                pps.scaling_4x4[i]
            } else {
                match i {
                    0 if sps.has_scaling => sps.scaling_4x4[0],
                    0 => DEFAULT_4X4_INTRA,
                    3 if sps.has_scaling => sps.scaling_4x4[3],
                    3 => DEFAULT_4X4_INTER,
                    _ => z4[i - 1],
                }
            }
        } else {
            sps.scaling_4x4[i]
        };
    }
    let mut z8 = [[16u8; 64]; 2];
    for (i, list) in z8.iter_mut().enumerate() {
        *list = if pps.pic_scaling_matrix_present {
            if pps.scaling_present_8x8[i] {
                pps.scaling_8x8[i]
            } else if sps.has_scaling {
                sps.scaling_8x8[i]
            } else if i == 0 {
                DEFAULT_8X8_INTRA
            } else {
                DEFAULT_8X8_INTER
            }
        } else {
            sps.scaling_8x8[i]
        };
    }
    let mut out = VaIQMatrixH264 {
        scaling_list4x4: [[16; 16]; 6],
        scaling_list8x8: [[16; 64]; 2],
        va_reserved: [0; 4],
    };
    for (li, list) in out.scaling_list4x4.iter_mut().enumerate() {
        for k in 0..16 {
            list[ZZ4[k]] = z4[li][k];
        }
    }
    for (li, list) in out.scaling_list8x8.iter_mut().enumerate() {
        for k in 0..64 {
            list[ZZ8[k]] = z8[li][k];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::{Marking, ParameterSets};
    use rusty_h264_common::BitWriter;
    use std::mem::{offset_of, size_of};

    #[test]
    fn layouts_match_va_h() {
        assert_eq!(size_of::<VaPictureH264>(), 36);
        assert_eq!(size_of::<VaPictureParameterH264>(), 672);
        assert_eq!(size_of::<VaSliceParameterH264>(), 3128);
        assert_eq!(size_of::<VaIQMatrixH264>(), 240);
        assert_eq!(size_of::<VaImageFormat>(), 48);
        assert_eq!(size_of::<VaImage>(), 120);
        assert_eq!(size_of::<VaConfigAttrib>(), 8);

        assert_eq!(offset_of!(VaPictureParameterH264, reference_frames), 36);
        assert_eq!(offset_of!(VaPictureParameterH264, seq_fields), 620);
        assert_eq!(offset_of!(VaPictureParameterH264, pic_fields), 632);
        assert_eq!(offset_of!(VaPictureParameterH264, frame_num), 636);
        assert_eq!(offset_of!(VaSliceParameterH264, ref_pic_list0), 28);
        assert_eq!(offset_of!(VaSliceParameterH264, ref_pic_list1), 1180);
        assert_eq!(
            offset_of!(VaSliceParameterH264, luma_log2_weight_denom),
            2332
        );
        assert_eq!(offset_of!(VaSliceParameterH264, luma_weight_l0), 2336);
        assert_eq!(offset_of!(VaSliceParameterH264, chroma_weight_l0), 2466);
        assert_eq!(offset_of!(VaSliceParameterH264, luma_weight_l1), 2724);
        assert_eq!(offset_of!(VaSliceParameterH264, chroma_weight_l1), 2854);
        assert_eq!(offset_of!(VaImage, pitches), 68);
        assert_eq!(offset_of!(VaImage, offsets), 80);
    }

    /// A Baseline SPS/PPS pair plus an IDR slice header, as the fill tests'
    /// stream context.
    fn context() -> (ParameterSets, SliceHeader) {
        let mut sets = ParameterSets::new();
        let mut w = BitWriter::new();
        w.write_bits(66, 8); // profile_idc Baseline
        w.write_bits(0, 8);
        w.write_bits(30, 8); // level_idc 3.0
        w.write_ue(0); // seq_parameter_set_id
        w.write_ue(0); // log2_max_frame_num_minus4
        w.write_ue(0); // pic_order_cnt_type 0
        w.write_ue(0); // log2_max_pic_order_cnt_lsb_minus4
        w.write_ue(4); // max_num_ref_frames
        w.write_bit(false); // gaps
        w.write_ue(7); // width 8 mbs
        w.write_ue(7); // height 8 mbs
        w.write_bit(true); // frame_mbs_only
        w.write_bit(true); // direct_8x8_inference
        w.write_bit(false); // cropping
        w.write_bit(false); // vui
        w.rbsp_trailing_bits();
        let mut nal = vec![0x67];
        nal.extend_from_slice(&w.into_bytes());
        sets.ingest(&nal).expect("SPS parses");

        let mut w = BitWriter::new();
        w.write_ue(0); // pic_parameter_set_id
        w.write_ue(0); // seq_parameter_set_id
        w.write_bit(false); // CAVLC
        w.write_bit(false); // bottom_field_pic_order
        w.write_ue(0); // num_slice_groups_minus1
        w.write_ue(1); // num_ref_idx_l0_default -> 2
        w.write_ue(1); // num_ref_idx_l1_default -> 2
        w.write_bit(false); // weighted_pred
        w.write_bits(0, 2); // weighted_bipred_idc
        w.write_se(2); // pic_init_qp_minus26 -> 28
        w.write_se(0); // pic_init_qs_minus26
        w.write_se(-1); // chroma_qp_index_offset
        w.write_bit(true); // deblocking control
        w.write_bit(false); // constrained_intra
        w.write_bit(false); // redundant_pic_cnt
        w.rbsp_trailing_bits();
        let mut nal = vec![0x68];
        nal.extend_from_slice(&w.into_bytes());
        sets.ingest(&nal).expect("PPS parses");

        let mut w = BitWriter::new();
        w.write_ue(0); // first_mb_in_slice
        w.write_ue(2); // I slice
        w.write_ue(0); // pps id
        w.write_bits(3, 4); // frame_num
        w.write_ue(0); // idr_pic_id
        w.write_bits(6, 4); // poc_lsb
        w.write_bit(false); // no_output_of_prior_pics
        w.write_bit(false); // long_term_reference
        w.write_se(-2); // slice_qp_delta
        w.write_ue(0); // disable_deblocking_filter_idc
        w.write_se(1); // alpha offset div2
        w.write_se(-1); // beta offset div2
        let bit_offset = u16::try_from(8 + w.bit_len()).expect("offset fits");
        w.rbsp_trailing_bits();
        let mut nal = vec![0x65];
        nal.extend_from_slice(&w.into_bytes());
        let (header, _, _) = crate::h264::parse_slice_header(&nal, &sets).expect("header parses");
        assert_eq!(header.bit_offset, bit_offset);
        (sets, header)
    }

    fn entry(surface: u32, frame_num: u32, poc: i32, long_term: bool, lt_idx: u32) -> DpbEntry {
        DpbEntry {
            surface,
            frame_num,
            poc,
            long_term,
            lt_idx,
        }
    }

    #[test]
    fn picture_parameter_packs_the_sequence_and_picture_fields() {
        let (sets, header) = context();
        let sps = sets.sps(0).expect("SPS");
        let pps = sets.pps(0).expect("PPS");
        let param = fill_picture_parameter(sps, pps, &header, 7, 6, &[]);
        assert_eq!(param.curr_pic.picture_id, 7);
        assert_eq!(param.curr_pic.frame_idx, 3);
        assert_eq!(param.curr_pic.flags, 0);
        assert_eq!(param.curr_pic.top_field_order_cnt, 6);
        assert_eq!(param.curr_pic.bottom_field_order_cnt, 6);
        assert_eq!(param.picture_width_in_mbs_minus1, 7);
        assert_eq!(param.picture_height_in_mbs_minus1, 7);
        assert_eq!(param.num_ref_frames, 4);
        assert_eq!(param.pic_init_qp_minus26, 2);
        assert_eq!(param.pic_init_qs_minus26, 0);
        assert_eq!(param.chroma_qp_index_offset, -1);
        assert_eq!(param.frame_num, 3);
        // seq_fields: chroma 1, frame_mbs_only, direct_8x8, level < 31,
        // log2_max_frame_num_minus4 = 0, poc type 0, lsb minus4 = 0.
        let expected_seq = 1 | (1 << 4) | (1 << 6);
        assert_eq!(param.seq_fields, expected_seq);
        // pic_fields: deblocking control + reference picture.
        let expected_pic = (1 << 8) | (1 << 10);
        assert_eq!(param.pic_fields, expected_pic);
        assert!(
            param
                .reference_frames
                .iter()
                .all(|p| p.flags == VA_PICTURE_H264_INVALID)
        );
    }

    #[test]
    fn reference_frames_order_short_then_long_by_index() {
        let dpb = [
            entry(10, 5, 10, false, 0),
            entry(11, 2, 4, true, 3),
            entry(12, 4, 8, false, 0),
            entry(13, 1, 2, true, 1),
        ];
        let frames = fill_reference_frames(&dpb);
        assert_eq!(frames[0].picture_id, 10);
        assert_eq!(frames[0].flags, VA_PICTURE_H264_SHORT_TERM_REF);
        assert_eq!(frames[0].frame_idx, 5);
        assert_eq!(frames[1].picture_id, 12);
        // Long-term sorted by index: idx 1 before idx 3, frame_idx = idx.
        assert_eq!(frames[2].picture_id, 13);
        assert_eq!(frames[2].flags, VA_PICTURE_H264_LONG_TERM_REF);
        assert_eq!(frames[2].frame_idx, 1);
        assert_eq!(frames[3].picture_id, 11);
        assert_eq!(frames[3].frame_idx, 3);
        assert_eq!(frames[4].flags, VA_PICTURE_H264_INVALID);
        assert_eq!(frames[15].picture_id, VA_INVALID_ID);
    }

    #[test]
    fn slice_parameter_fills_lists_and_deblocking() {
        let (_, mut header) = context();
        header.slice_type = 0; // P slice for list filling
        header.marking = Marking::Adaptive(Vec::new());
        let dpb = [entry(20, 2, 4, false, 0), entry(21, 1, 2, false, 0)];
        let slice = fill_slice_parameter(&header, &dpb, &[0, 1], &[], 128, 0);
        assert_eq!(slice.slice_data_size, 128);
        assert_eq!(slice.slice_data_offset, 0);
        assert_eq!(slice.slice_data_flag, VA_SLICE_DATA_FLAG_ALL);
        assert_eq!(slice.slice_data_bit_offset, header.bit_offset);
        assert_eq!(slice.slice_type, 0);
        assert_eq!(slice.num_ref_idx_l0_active_minus1, 1);
        assert_eq!(slice.num_ref_idx_l1_active_minus1, 0);
        assert_eq!(slice.slice_qp_delta, -2);
        assert_eq!(slice.slice_alpha_c0_offset_div2, 1);
        assert_eq!(slice.slice_beta_offset_div2, -1);
        assert_eq!(slice.ref_pic_list0[0].picture_id, 20);
        assert_eq!(slice.ref_pic_list0[0].top_field_order_cnt, 4);
        assert_eq!(slice.ref_pic_list0[1].picture_id, 21);
        assert_eq!(slice.ref_pic_list0[2].flags, VA_PICTURE_H264_INVALID);
        assert_eq!(slice.ref_pic_list1[0].flags, VA_PICTURE_H264_INVALID);
        // No weight table: denominators 0, flags 0, every weight 1.
        assert_eq!(slice.luma_log2_weight_denom, 0);
        assert_eq!(slice.luma_weight_l0_flag, 0);
        assert_eq!(slice.luma_weight_l0, [1; 32]);
        assert_eq!(slice.luma_offset_l0, [0; 32]);
        assert_eq!(slice.chroma_weight_l1, [[1; 2]; 32]);
    }

    #[test]
    fn slice_parameter_carries_explicit_weights() {
        let (_, mut header) = context();
        header.slice_type = 0;
        header.weights = Some(crate::h264::WeightTable {
            luma_log2_denom: 2,
            chroma_log2_denom: 3,
            luma_flag: [true, false],
            chroma_flag: [false, false],
            luma: [vec![(8, -3), (4, 0)], Vec::new()],
            chroma: [vec![[(8, 0); 2], [(8, 0); 2]], Vec::new()],
        });
        let dpb = [entry(20, 2, 4, false, 0), entry(21, 1, 2, false, 0)];
        let slice = fill_slice_parameter(&header, &dpb, &[0, 1], &[], 64, 0);
        assert_eq!(slice.luma_log2_weight_denom, 2);
        assert_eq!(slice.chroma_log2_weight_denom, 3);
        assert_eq!(slice.luma_weight_l0_flag, 1);
        assert_eq!(slice.luma_weight_l0[0], 8);
        assert_eq!(slice.luma_offset_l0[0], -3);
        assert_eq!(slice.luma_weight_l0[1], 4);
        // Beyond the active length: inferred defaults.
        assert_eq!(slice.luma_weight_l0[2], 4);
        assert_eq!(slice.luma_offset_l0[2], 0);
        assert_eq!(slice.chroma_weight_l0[0], [8, 8]);
        assert_eq!(slice.chroma_weight_l0[2], [8, 8]);
        // List 1 has no table entries: defaults at its own denominators.
        assert_eq!(slice.luma_weight_l1_flag, 0);
        assert_eq!(slice.luma_weight_l1, [4; 32]);
        assert_eq!(slice.chroma_weight_l1, [[8; 2]; 32]);
    }

    #[test]
    fn iq_matrix_defaults_are_flat_without_scaling() {
        let (sets, _) = context();
        let sps = sets.sps(0).expect("SPS");
        let pps = sets.pps(0).expect("PPS");
        let iq = fill_iq_matrix(sps, pps);
        assert_eq!(iq.scaling_list4x4, [[16; 16]; 6]);
        assert_eq!(iq.scaling_list8x8, [[16; 64]; 2]);
    }

    #[test]
    fn iq_matrix_un_zigzags_the_spec_defaults() {
        let (sets, _) = context();
        let mut sps = sets.sps(0).expect("SPS").clone();
        let pps = sets.pps(0).expect("PPS");
        // No custom lists anywhere: rule B resolves the spec defaults.
        sps.has_scaling = false;
        sps.scaling_4x4 = [[16; 16]; 6];
        sps.scaling_8x8 = [[16; 64]; 2];
        let mut pps = pps.clone();
        pps.pic_scaling_matrix_present = true;
        pps.scaling_present_4x4 = [false; 6];
        pps.scaling_present_8x8 = [false; 2];
        let iq = fill_iq_matrix(&sps, &pps);
        // Intra 4×4 default: zig-zag [6, 13, ...] lands at raster [0]=6,
        // [1]=13, [4]=13, [8]=20.
        assert_eq!(iq.scaling_list4x4[0][0], 6);
        assert_eq!(iq.scaling_list4x4[0][1], 13);
        assert_eq!(iq.scaling_list4x4[0][4], 13);
        assert_eq!(iq.scaling_list4x4[0][8], 20);
        // Inter 4×4 default starts 10, 14.
        assert_eq!(iq.scaling_list4x4[3][0], 10);
        // Chroma slots copy the previous resolved luma list (rule B).
        assert_eq!(iq.scaling_list4x4[1], iq.scaling_list4x4[0]);
        assert_eq!(iq.scaling_list4x4[4], iq.scaling_list4x4[3]);
        // 8×8 intra default: raster [0]=6, [1]=10, [8]=10, [16]=13.
        assert_eq!(iq.scaling_list8x8[0][0], 6);
        assert_eq!(iq.scaling_list8x8[0][1], 10);
        assert_eq!(iq.scaling_list8x8[0][8], 10);
        assert_eq!(iq.scaling_list8x8[0][16], 13);
        assert_eq!(iq.scaling_list8x8[1][0], 9);
    }

    #[test]
    fn iq_matrix_prefers_present_pps_lists() {
        let (sets, _) = context();
        let mut sps = sets.sps(0).expect("SPS").clone();
        sps.has_scaling = true;
        sps.scaling_4x4[0] = [5; 16];
        let mut pps = sets.pps(0).expect("PPS").clone();
        pps.pic_scaling_matrix_present = true;
        pps.scaling_present_4x4 = [false, false, false, true, false, false];
        pps.scaling_4x4[3] = [9; 16];
        let iq = fill_iq_matrix(&sps, &pps);
        // Slot 0 absent in the PPS falls back to the SPS list.
        assert_eq!(iq.scaling_list4x4[0], [5; 16]);
        // Slot 1 copies the previous resolved list (rule B).
        assert_eq!(iq.scaling_list4x4[1], [5; 16]);
        // Slot 3 present in the PPS wins over the SPS.
        assert_eq!(iq.scaling_list4x4[3], [9; 16]);
    }
}
