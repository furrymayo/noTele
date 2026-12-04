// Shared 10-bit Y'CbCr fetch for both frame layouts (SPEC §6.3). Appended
// to a module that declares `kp` (fields `width`, `height`, `pixel_layout`,
// `row_words`) and `frame_words` (the raw frame bytes as little-endian u32
// words): keyer.wgsl and compositor.wgsl.

// Sample `s` of the Planar16 byte stream (u16 little-endian, Y' plane then
// Cb then Cr), as a 10-bit code.
fn planar_sample(s: u32) -> u32 {
    let w = frame_words[s / 2u];
    let half = (s & 1u) * 16u;
    return (w >> half) & 0x3ffu;
}

fn planar_luma(x: u32, row: u32) -> u32 {
    return planar_sample(row * kp.width + x);
}

// (cb, cr) of chroma sample k in `row`.
fn planar_chroma(k: u32, row: u32) -> vec2<u32> {
    let half_w = kp.width / 2u;
    let wh = kp.width * kp.height;
    let i = row * half_w + k;
    return vec2<u32>(planar_sample(wh + i), planar_sample(wh + half_w * kp.height + i));
}

// V210 words of a 6-pixel group: Cb0 Y0 Cr0 | Y1 Cb1 Y2 | Cr1 Y3 Cb2 | Y4 Cr2 Y5
// (10 bits each, low to high).
fn v210_word(row: u32, index: u32) -> u32 {
    return frame_words[row * kp.row_words + index];
}

fn v210_luma(x: u32, row: u32) -> u32 {
    let g = x / 6u;
    let k = x % 6u;
    var word = 0u;
    var shift = 10u;
    if (k == 1u) { word = 1u; shift = 0u; }
    else if (k == 2u) { word = 1u; shift = 20u; }
    else if (k == 3u) { word = 2u; shift = 10u; }
    else if (k == 4u) { word = 3u; shift = 0u; }
    else if (k == 5u) { word = 3u; shift = 20u; }
    return (v210_word(row, 4u * g + word) >> shift) & 0x3ffu;
}

fn v210_chroma(k: u32, row: u32) -> vec2<u32> {
    let g = k / 3u;
    let j = k % 3u;
    var cb_word = 0u;
    var cb_shift = 0u;
    var cr_word = 0u;
    var cr_shift = 20u;
    if (j == 1u) { cb_word = 1u; cb_shift = 10u; cr_word = 2u; cr_shift = 0u; }
    else if (j == 2u) { cb_word = 2u; cb_shift = 20u; cr_word = 3u; cr_shift = 10u; }
    let cb = (v210_word(row, 4u * g + cb_word) >> cb_shift) & 0x3ffu;
    let cr = (v210_word(row, 4u * g + cr_word) >> cr_shift) & 0x3ffu;
    return vec2<u32>(cb, cr);
}

fn luma(x: u32, row: u32) -> u32 {
    if (kp.pixel_layout == 1u) {
        return v210_luma(x, row);
    }
    return planar_luma(x, row);
}

fn chroma(k: u32, row: u32) -> vec2<u32> {
    if (kp.pixel_layout == 1u) {
        return v210_chroma(k, row);
    }
    return planar_chroma(k, row);
}
