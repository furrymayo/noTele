//! Video, audio and ancillary-data formats (SPEC §6). Phase 1 supports one
//! video format, the house format; anything else is rejected with an error,
//! never converted silently.

use crate::geometry::ImageSize;
use crate::time::FrameRate;

/// Scanning structure. Progressive only in Phase 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scan {
    Progressive,
}

/// Chroma subsampling. 4:2:2 with chroma co-sited with even luma samples
/// (SPEC §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChromaSampling {
    Y422Cosited,
}

/// Colour primaries, transfer characteristic and Y'CbCr matrix (SPEC §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Colorimetry {
    /// ITU-R BT.709 primaries, transfer and matrix (SDR).
    Bt709,
}

/// Signal range. Limited ("narrow") range only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SignalRange {
    /// 10-bit codes: Y' black 64, white 940; Cb/Cr 64..=960 centred on 512.
    Limited,
}

/// 10-bit code values that bound every sample the engine writes
/// (SPEC §6.2): 0..=3 and 1020..=1023 are reserved for SDI timing.
pub const MIN_LEGAL_CODE_10: u16 = 4;
/// See [`MIN_LEGAL_CODE_10`].
pub const MAX_LEGAL_CODE_10: u16 = 1019;

/// A video format (SPEC §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VideoFormat {
    pub raster: ImageSize,
    pub rate: FrameRate,
    pub scan: Scan,
    pub sampling: ChromaSampling,
    pub bit_depth: u8,
    pub colorimetry: Colorimetry,
    pub range: SignalRange,
}

impl VideoFormat {
    /// The house format (brief §3): 1080p59.94, 10-bit Y'CbCr 4:2:2,
    /// BT.709, limited range.
    pub const HD_1080P59_94_10BIT_422: VideoFormat = VideoFormat {
        raster: ImageSize::HD_1080,
        rate: FrameRate::P59_94,
        scan: Scan::Progressive,
        sampling: ChromaSampling::Y422Cosited,
        bit_depth: 10,
        colorimetry: Colorimetry::Bt709,
        range: SignalRange::Limited,
    };
}

/// Memory layout of a frame in a frame-ring slot (SPEC §6.3, §13.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PixelLayout {
    /// Packed 10-bit 4:2:2, three samples per 32-bit word, rows padded to a
    /// multiple of 128 bytes (the SDI card layout).
    V210,
    /// Planar Y', Cb, Cr, one little-endian 16-bit word per 10-bit sample
    /// (the file and GPU layout).
    Planar16,
}

/// v210 packing (SPEC §6.3): six pixels (6 Y', 3 Cb, 3 Cr) in four 32-bit
/// words.
pub const V210_PIXELS_PER_GROUP: u32 = 6;
/// See [`V210_PIXELS_PER_GROUP`].
pub const V210_BYTES_PER_GROUP: u32 = 16;
/// v210 rows are padded to whole 128-byte blocks of 48 pixels (SPEC §6.3).
pub const V210_PIXELS_PER_BLOCK: u32 = 48;
/// See [`V210_PIXELS_PER_BLOCK`].
pub const V210_BYTES_PER_BLOCK: u32 = 128;

/// Layer tile width in pixels (SPEC §11.3). A multiple of
/// [`V210_PIXELS_PER_BLOCK`], so every tile column starts on a v210 block
/// boundary and the mixer never splits a 6-pixel group at a tile edge.
pub const LAYER_TILE_WIDTH_PX: u32 = 96;
/// Layer tile height in pixels (SPEC §11.3). Divides 1080, so the house
/// raster has no partial tile row.
pub const LAYER_TILE_HEIGHT_PX: u32 = 72;

/// Embedded audio format (SPEC §6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AudioFormat {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
}

impl AudioFormat {
    /// SDI embedded audio as carried in Phase 1: 48 kHz, 16 channels,
    /// 24-bit.
    pub const SDI_48K_16CH_24BIT: AudioFormat = AudioFormat {
        sample_rate_hz: 48_000,
        channels: 16,
        bits_per_sample: 24,
    };
}

/// One ancillary data packet (SMPTE ST 291-1) carried with a frame
/// (SPEC §6.4). Passed through unchanged with the frame's delay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AncPacket {
    pub did: u8,
    pub sdid: u8,
    /// Line number in the source raster where the packet was found.
    pub line: u16,
    /// `true` if carried in the luma (Y) stream, `false` for chroma.
    pub luma_stream: bool,
    /// User data words, 8 significant bits each (parity bits stripped).
    pub user_data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn house_format_is_1080p59_94_10bit() {
        let f = VideoFormat::HD_1080P59_94_10BIT_422;
        assert_eq!((f.raster.width, f.raster.height), (1920, 1080));
        assert_eq!((f.rate.num, f.rate.den), (60_000, 1_001));
        assert_eq!(f.bit_depth, 10);
    }

    #[test]
    fn layer_tiles_align_with_v210_and_cover_the_raster_exactly() {
        // SPEC §6.3, §11.3: tile columns start on v210 block boundaries and
        // the house raster divides into whole tiles (20 x 15).
        let r = ImageSize::HD_1080;
        assert_eq!(V210_PIXELS_PER_BLOCK % V210_PIXELS_PER_GROUP, 0);
        assert_eq!(
            V210_PIXELS_PER_BLOCK / V210_PIXELS_PER_GROUP * V210_BYTES_PER_GROUP,
            V210_BYTES_PER_BLOCK
        );
        assert_eq!(LAYER_TILE_WIDTH_PX % V210_PIXELS_PER_BLOCK, 0);
        assert_eq!(r.width % LAYER_TILE_WIDTH_PX, 0);
        assert_eq!(r.height % LAYER_TILE_HEIGHT_PX, 0);
        assert_eq!(
            (
                r.width / LAYER_TILE_WIDTH_PX,
                r.height / LAYER_TILE_HEIGHT_PX
            ),
            (20, 15)
        );
        // One tile row in v210 is 256 bytes; a 1920 row is 5120 bytes.
        let tile_row_bytes = LAYER_TILE_WIDTH_PX / V210_PIXELS_PER_BLOCK * V210_BYTES_PER_BLOCK;
        let row_bytes = r.width.div_ceil(V210_PIXELS_PER_BLOCK) * V210_BYTES_PER_BLOCK;
        assert_eq!((tile_row_bytes, row_bytes), (256, 5120));
        // Chroma is 4:2:2: a tile edge must fall on an even luma sample.
        assert_eq!(LAYER_TILE_WIDTH_PX % 2, 0);
    }

    #[test]
    fn audio_per_frame_cadence_sums_to_4004_over_five_frames() {
        // 48000 * 1001 / 60000 = 800.8 samples per frame, so five frames hold
        // exactly 4004 samples (SPEC §6.4).
        let a = AudioFormat::SDI_48K_16CH_24BIT;
        let r = FrameRate::P59_94;
        let per_five = u64::from(a.sample_rate_hz) * 5 * u64::from(r.den) / u64::from(r.num);
        let exact = u64::from(a.sample_rate_hz) * 5 * u64::from(r.den) % u64::from(r.num);
        assert_eq!((per_five, exact), (4004, 0));
    }
}
