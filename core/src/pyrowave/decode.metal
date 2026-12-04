// PyroWave decoder kernels for Metal (Photon).
//
// A port of upstream PyroWave's decoder shaders, shaders/wavelet_dequant.comp and
// shaders/idwt.comp at Themaister/pyrowave@7fe0e2667cd3076b8b2bf04bcb80bc8d691b800b, to the
// Metal Shading Language, following bitstream/bitstream.md (v1) at that commit. The dequantiser
// keeps upstream's lane layout, byte-offset scan and sign scan. The inverse transform is
// restructured as two separable passes per level over buffers, in fp32 throughout (upstream's
// PYROWAVE_PRECISION=2 maths), with the bitstream's JPEG2000 whole-sample symmetric extension
// at the band edges.
//
// Original work:
//   Copyright (c) 2025 Hans-Kristian Arntzen
//   SPDX-License-Identifier: MIT
//
//   Permission is hereby granted, free of charge, to any person obtaining a copy of this
//   software and associated documentation files (the "Software"), to deal in the Software
//   without restriction, including without limitation the rights to use, copy, modify, merge,
//   publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons
//   to whom the Software is furnished to do so, subject to the following conditions:
//
//   The above copyright notice and this permission notice shall be included in all copies or
//   substantial portions of the Software.
//
//   THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED,
//   INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
//   PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE
//   FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//   OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
//   DEALINGS IN THE SOFTWARE.
//
// Modifications for Photon are under the Photon repository's licence (see THIRD_PARTY.md).

#include <metal_stdlib>
using namespace metal;

constant uint BLOCK_ZERO = 0xffffffffu;
constant uint BLOCK_LOST = 0xfffffffeu;

// ---------------------------------------------------------------------------------------------
// Dequantisation: one 128-lane threadgroup per 32x32 block. Lane bits 0-2 pick a 4x2 subblock,
// bits 3-4 and 5-6 the 8x8 block's x and y, so lane order is the bitstream's coefficient order.

static int2 unswizzle8x8(uint index) {
    uint y = index & 1u;
    uint x = (index >> 1) & 3u;
    y |= ((index >> 3) & 3u) << 1;
    x |= ((index >> 5) & 1u) << 2;
    return int2(int(x), int(y));
}

static uint low_bits(uint v, uint n) {
    return n == 0 ? 0u : (v & ((1u << n) - 1u));
}

static float decode_quant(uint quant_code) {
    int e = 4 - int(quant_code >> 3);
    int m = int(quant_code) & 7;
    return (1.0f / (8.0f * 1024.0f * 1024.0f)) * float((8 + m) * (1 << (20 + e)));
}

static float decode_quant_scale(uint code) {
    return float(code) / 8.0f + 0.25f;
}

// Band table entry: x = first coefficient (floats) of the band in `coef`, y = width, z = height.
kernel void pw_dequant(device const uint *offsets [[buffer(0)]],
                       device const uint *payload [[buffer(1)]],
                       device const uint *block_info [[buffer(2)]],
                       device const uint4 *bands [[buffer(3)]],
                       device float *coef [[buffer(4)]],
                       uint block [[threadgroup_position_in_grid]],
                       uint li [[thread_index_in_threadgroup]],
                       uint sg [[simdgroup_index_in_threadgroup]],
                       uint lane [[thread_index_in_simdgroup]],
                       uint sg_size [[threads_per_simdgroup]]) {
    threadgroup uint plane_offsets[16];
    threadgroup uint sign_base;
    threadgroup uint sg_sums[32];

    uint off = offsets[block];
    if (off == BLOCK_LOST)
        return; // Concealment: this index keeps the previous frame's coefficients.

    uint info = block_info[block];
    uint4 band = bands[info >> 24];
    uint bx = info & 0xfffu;
    uint by = (info >> 12) & 0xfffu;

    uint sub = li & 7u;
    uint blk_x = (li >> 3) & 3u;
    uint blk_y = (li >> 5) & 3u;
    uint linear_block = blk_y * 4u + blk_x;
    int2 coord = int2(int(bx), int(by)) * 32 + 8 * int2(int(blk_x), int(blk_y)) + unswizzle8x8(sub << 3);

    float v[8] = {0, 0, 0, 0, 0, 0, 0, 0};

    if (off != BLOCK_ZERO) {
        device const uchar *p8 = (device const uchar *)payload;
        device const ushort *p16 = (device const ushort *)payload;
        uint ballot = payload[off] & 0xffffu;
        uint q_code = payload[off + 1] & 0xffu;
        uint set = popcount(ballot);

        if (sg == 0) {
            uint byte_cost = 0;
            if (li < 16 && ((ballot >> li) & 1u) != 0) {
                uint lco = popcount(low_bits(ballot, li));
                uint cw = uint(p16[off * 2 + 4 + lco]);
                uint q_bits = uint(p8[off * 4 + 8 + set * 2 + lco]) & 0xfu;
                uint lsbs = cw & 0x5555u;
                uint msbs = cw & 0xaaaau;
                msbs |= msbs >> 1;
                byte_cost = popcount(lsbs) + popcount(msbs) + q_bits * 8u;
            }
            uint scan = simd_prefix_inclusive_sum(byte_cost);
            uint byte_scan = off * 4 + 8 + 3 * set + scan;
            if (li == 15)
                sign_base = 8 * byte_scan;
            if (li < 16)
                plane_offsets[li] = byte_scan - byte_cost;
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);

        uint significant = 0;
        if (((ballot >> linear_block) & 1u) != 0) {
            uint lco = popcount(low_bits(ballot, linear_block));
            uint cw = uint(p16[off * 2 + 4 + lco]);
            uint cw2 = uint(p8[off * 4 + 8 + set * 2 + lco]);
            uint q_bits = cw2 & 0xfu;
            if (cw != 0) {
                uint bit_offset = 2 * sub;
                uint lsbs = cw & 0x5555u;
                uint msbs = cw & 0xaaaau;
                msbs |= msbs >> 1;
                uint byte_offset = popcount(low_bits(lsbs, bit_offset)) +
                                   popcount(low_bits(msbs, bit_offset)) +
                                   q_bits * sub + plane_offsets[linear_block];
                int planes = int(q_bits + ((cw >> bit_offset) & 3u));
                uint mags[8] = {0, 0, 0, 0, 0, 0, 0, 0};
                for (int q = planes - 1; q >= 0; q--) {
                    uint plane = uint(p8[byte_offset++]);
                    for (int b = 0; b < 8; b++)
                        mags[b] |= ((plane >> b) & 1u) << q;
                }
                float scale = decode_quant(q_code) * decode_quant_scale((cw2 >> 4) & 0xfu);
                for (int b = 0; b < 8; b++) {
                    if (mags[b] != 0) {
                        v[b] = (float(mags[b]) + 0.5f) * scale;
                        significant++;
                    }
                }
            }
        }

        // Where this lane's sign bits start: the block's sign base plus every earlier lane's
        // nonzero count.
        uint scan = simd_prefix_inclusive_sum(significant);
        if (lane == sg_size - 1)
            sg_sums[sg] = scan;
        threadgroup_barrier(mem_flags::mem_threadgroup);
        uint sign_offset = sign_base + scan - significant;
        for (uint i = 0; i < sg; i++)
            sign_offset += sg_sums[i];

        uint sign_word = payload[sign_offset / 32];
        uint upper = payload[sign_offset / 32 + 1];
        uint shift = sign_offset & 31u;
        if (shift != 0)
            sign_word = (sign_word >> shift) | (upper << (32 - shift));
        uint counter = 0;
        for (int b = 0; b < 8; b++) {
            if (v[b] != 0.0f) {
                if (((sign_word >> counter) & 1u) != 0)
                    v[b] = -v[b];
                counter++;
            }
        }
    }

    // Element b of a 4x2 subblock sits at (b / 2, b % 2).
    for (int b = 0; b < 8; b++) {
        int2 c = coord + int2(b >> 1, b & 1);
        if (uint(c.x) < band.y && uint(c.y) < band.z)
            coef[band.x + uint(c.y) * band.y + uint(c.x)] = v[b];
    }
}

// ---------------------------------------------------------------------------------------------
// Inverse CDF 9/7 (ITU-T T.800 F.4.8.2), one level at a time: a row pass that joins LL+HL into
// the even rows' signal and LH+HH into the odd rows', then a column pass that joins those two.
// Each thread produces one output pair (2k, 2k+1) from the interleaved window 2k-4 .. 2k+5.

constant float ALPHA = -1.586134342059924f;
constant float BETA = -0.052980118572961f;
constant float GAMMA = 0.882911075530934f;
constant float DELTA = 0.443506852043971f;
constant float K = 1.230174104914001f;
constant float INV_K = 1.0f / 1.230174104914001f;

// Whole-sample symmetric extension of the interleaved signal x[0, 2n): x[-i] = x[i] and
// x[2n-1+i] = x[2n-1-i], written per band (low = even samples, high = odd samples).
static int ext_low(int i, int n) {
    return i < 0 ? -i : (i >= n ? 2 * n - 1 - i : i);
}
static int ext_high(int i, int n) {
    return i < 0 ? -i - 1 : (i >= n ? 2 * n - 2 - i : i);
}

static float2 synth(thread float *x) {
    for (int i = 2; i <= 8; i += 2) x[i] -= DELTA * (x[i - 1] + x[i + 1]);
    for (int i = 3; i <= 7; i += 2) x[i] -= GAMMA * (x[i - 1] + x[i + 1]);
    for (int i = 4; i <= 6; i += 2) x[i] -= BETA * (x[i - 1] + x[i + 1]);
    x[5] -= ALPHA * (x[4] + x[6]);
    return float2(x[4], x[5]);
}

// Pass parameters (`setBytes`), one per level:
//   p[0] w, p[1] h                       the level's band size
//   p[2 + c*4 + b]                       band b of component c in `coef` (b 0 LL .. 3 HH)
//   p[14 + c], p[17 + c]                 component c's low-row and high-row scratch in `tmp`
//   p[20 + c]                            component c's output (the next level's LL) in `coef`
//   p[23] out_w, p[24] out_h             the picture size, for the final pass's crop
//   p[25]                                the first component of this dispatch (grid z adds to it)

kernel void pw_idwt_rows(constant uint *p [[buffer(0)]],
                         device const float *coef [[buffer(1)]],
                         device float *tmp [[buffer(2)]],
                         uint3 gid [[thread_position_in_grid]]) {
    int w = int(p[0]), h = int(p[1]);
    int k = int(gid.x), y = int(gid.y);
    if (k >= w || y >= h)
        return;
    uint c = p[25] + gid.z / 2;
    uint high_rows = gid.z & 1;
    device const float *lo = coef + p[2 + c * 4 + (high_rows ? 2 : 0)] + uint(y * w);
    device const float *hi = coef + p[2 + c * 4 + (high_rows ? 3 : 1)] + uint(y * w);
    float x[10];
    for (int j = 0; j < 5; j++) {
        x[2 * j] = lo[ext_low(k - 2 + j, w)] * K;
        x[2 * j + 1] = hi[ext_high(k - 2 + j, w)] * INV_K;
    }
    float2 r = synth(x);
    device float *out = tmp + (high_rows ? p[17 + c] : p[14 + c]) + uint(y * 2 * w);
    out[2 * k] = r.x;
    out[2 * k + 1] = r.y;
}

static float2 column(constant uint *p, device const float *tmp, uint c, int x0, int k) {
    int w2 = int(p[0]) * 2, h = int(p[1]);
    device const float *lo = tmp + p[14 + c];
    device const float *hi = tmp + p[17 + c];
    float x[10];
    for (int j = 0; j < 5; j++) {
        x[2 * j] = lo[ext_low(k - 2 + j, h) * w2 + x0] * K;
        x[2 * j + 1] = hi[ext_high(k - 2 + j, h) * w2 + x0] * INV_K;
    }
    return synth(x);
}

// Column pass into the next level's LL.
kernel void pw_idwt_cols(constant uint *p [[buffer(0)]],
                         device const float *tmp [[buffer(1)]],
                         device float *coef [[buffer(2)]],
                         uint3 gid [[thread_position_in_grid]]) {
    int w2 = int(p[0]) * 2, h = int(p[1]);
    int x0 = int(gid.x), k = int(gid.y);
    if (x0 >= w2 || k >= h)
        return;
    uint c = p[25] + gid.z;
    float2 r = column(p, tmp, c, x0, k);
    device float *out = coef + p[20 + c];
    out[(2 * k) * w2 + x0] = r.x;
    out[(2 * k + 1) * w2 + x0] = r.y;
}

// Final luma column pass: DC shift, clamp, crop, store into the 8-bit Y plane.
kernel void pw_idwt_cols_luma(constant uint *p [[buffer(0)]],
                              device const float *tmp [[buffer(1)]],
                              texture2d<float, access::write> plane [[texture(0)]],
                              uint3 gid [[thread_position_in_grid]]) {
    int w2 = int(p[0]) * 2, h = int(p[1]);
    int x0 = int(gid.x), k = int(gid.y);
    if (x0 >= w2 || k >= h)
        return;
    float2 r = clamp(column(p, tmp, 0, x0, k) + 0.5f, 0.0f, 1.0f);
    uint ow = p[23], oh = p[24];
    if (uint(x0) < ow) {
        if (uint(2 * k) < oh)
            plane.write(float4(r.x), uint2(x0, 2 * k));
        if (uint(2 * k + 1) < oh)
            plane.write(float4(r.y), uint2(x0, 2 * k + 1));
    }
}

// Final chroma column pass: both components, into the interleaved CbCr plane.
kernel void pw_idwt_cols_chroma(constant uint *p [[buffer(0)]],
                                device const float *tmp [[buffer(1)]],
                                texture2d<float, access::write> plane [[texture(0)]],
                                uint3 gid [[thread_position_in_grid]]) {
    int w2 = int(p[0]) * 2, h = int(p[1]);
    int x0 = int(gid.x), k = int(gid.y);
    if (x0 >= w2 || k >= h)
        return;
    float2 cb = clamp(column(p, tmp, 1, x0, k) + 0.5f, 0.0f, 1.0f);
    float2 cr = clamp(column(p, tmp, 2, x0, k) + 0.5f, 0.0f, 1.0f);
    // The CbCr plane is half the picture in each axis (4:2:0, matching the target check).
    uint ow = p[23] / 2, oh = p[24] / 2;
    if (uint(x0) < ow) {
        if (uint(2 * k) < oh)
            plane.write(float4(cb.x, cr.x, 0, 0), uint2(x0, 2 * k));
        if (uint(2 * k + 1) < oh)
            plane.write(float4(cb.y, cr.y, 0, 0), uint2(x0, 2 * k + 1));
    }
}
