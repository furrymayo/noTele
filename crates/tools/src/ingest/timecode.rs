//! SMPTE timecode at 59.94 for `ingest` (card M2-13a, A14): the source's
//! start timecode is recorded on ingest, and `ingest frame` maps a camera
//! timecode to the zero-based clip frame the annotation files use.
//!
//! Drop-frame at 59.94 (SMPTE ST 12-1, 60 fps nominal): frame numbers 0 to
//! 3 are skipped at the start of every minute except minutes 0, 10, 20,
//! 30, 40 and 50, so 86400 s of 59.94 video carry 5178816 frame numbers
//! (60 x 86400 minus 4 x 1296). Non-drop counts straight through (and
//! drifts 3.6 s a day; the camera's choice, not ours). A `;` (or `,` or
//! `.`) before the frames marks drop-frame; `:` marks non-drop.

use std::fmt;

/// Nominal frames per second of 59.94 timecode.
pub const FPS: u64 = 60;
/// Frame numbers dropped at a drop minute.
const DROP: u64 = 4;

/// A timecode at 59.94, with its counting mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmpteTimecode {
    pub hours: u64,
    pub minutes: u64,
    pub seconds: u64,
    pub frames: u64,
    pub drop_frame: bool,
}

impl fmt::Display for SmpteTimecode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02}:{:02}:{:02}{}{:02}",
            self.hours,
            self.minutes,
            self.seconds,
            if self.drop_frame { ';' } else { ':' },
            self.frames
        )
    }
}

impl SmpteTimecode {
    /// Parses `HH:MM:SS:FF` (non-drop) or `HH:MM:SS;FF` (drop-frame; `,`
    /// and `.` are accepted for `;`). Refuses anything else, including a
    /// drop-frame value that names a dropped frame number (00:01:00;02).
    pub fn parse(s: &str) -> Result<SmpteTimecode, String> {
        let s = s.trim();
        let bad =
            || format!("timecode {s:?} is not HH:MM:SS:FF (non-drop) or HH:MM:SS;FF (drop-frame)");
        let bytes = s.as_bytes();
        if bytes.len() != 11 || bytes[2] != b':' || bytes[5] != b':' {
            return Err(bad());
        }
        let drop_frame = match bytes[8] {
            b':' => false,
            b';' | b',' | b'.' => true,
            _ => return Err(bad()),
        };
        let num = |a: usize| -> Result<u64, String> {
            let t = &s[a..a + 2];
            if !t.bytes().all(|b| b.is_ascii_digit()) {
                return Err(bad());
            }
            t.parse().map_err(|_| bad())
        };
        let tc = SmpteTimecode {
            hours: num(0)?,
            minutes: num(3)?,
            seconds: num(6)?,
            frames: num(9)?,
            drop_frame,
        };
        if tc.hours > 23 || tc.minutes > 59 || tc.seconds > 59 || tc.frames >= FPS {
            return Err(format!(
                "timecode {s}: fields out of range (hours 0-23, minutes and seconds 0-59, frames 0-59 at 59.94)"
            ));
        }
        if tc.drop_frame && tc.seconds == 0 && tc.frames < DROP && !tc.minutes.is_multiple_of(10) {
            return Err(format!(
                "timecode {s}: drop-frame skips frame numbers 00 to 03 at the start of this minute (SMPTE 12-1); the first frame of minute {:02} is ;04",
                tc.minutes
            ));
        }
        Ok(tc)
    }

    /// Frames since 00:00:00:00 of the same day, counting the way this
    /// timecode counts.
    pub fn to_frame_count(self) -> u64 {
        let total_minutes = self.hours * 60 + self.minutes;
        let nominal = ((total_minutes * 60) + self.seconds) * FPS + self.frames;
        if self.drop_frame {
            let dropped = DROP * (total_minutes - total_minutes / 10);
            nominal - dropped
        } else {
            nominal
        }
    }

    /// The timecode of frame number `n` since 00:00:00 in the given mode.
    pub fn from_frame_count(n: u64, drop_frame: bool) -> SmpteTimecode {
        let n = n % day_frames(drop_frame);
        let mut nominal = n;
        if drop_frame {
            // Frames per ten minutes and per drop minute.
            let per_ten = FPS * 600 - DROP * 9;
            let per_minute = FPS * 60 - DROP;
            let tens = n / per_ten;
            let rem = n % per_ten;
            // The first minute of each ten has no drop and holds 60 * FPS.
            let minutes_in_ten = if rem < FPS * 60 {
                0
            } else {
                1 + (rem - FPS * 60) / per_minute
            };
            nominal = n + DROP * (tens * 9 + minutes_in_ten);
        }
        let frames = nominal % FPS;
        let secs = nominal / FPS;
        SmpteTimecode {
            hours: secs / 3600,
            minutes: secs / 60 % 60,
            seconds: secs % 60,
            frames,
            drop_frame,
        }
    }

    /// The timecode `n` frames after this one.
    pub fn plus_frames(self, n: u64) -> SmpteTimecode {
        SmpteTimecode::from_frame_count(self.to_frame_count() + n, self.drop_frame)
    }
}

/// Frame numbers in one day of this mode.
pub fn day_frames(drop_frame: bool) -> u64 {
    if drop_frame {
        FPS * 86_400 - DROP * (1440 - 144)
    } else {
        FPS * 86_400
    }
}

/// The zero-based clip frame of camera timecode `tc` in a clip whose first
/// frame is `start` and which holds `frames` frames. Refuses a timecode
/// before the start, past the end, or counted in the other mode (a drop-
/// frame source needs a `;` timecode and vice versa: the two differ by up
/// to 3.6 s a day and would place the frame wrongly).
pub fn frame_of(start: SmpteTimecode, frames: u64, tc: SmpteTimecode) -> Result<u64, String> {
    if tc.drop_frame != start.drop_frame {
        return Err(format!(
            "timecode {tc} is {} but the clip's timecode is {} (starts {start}); write it as {}",
            mode(tc.drop_frame),
            mode(start.drop_frame),
            SmpteTimecode {
                drop_frame: start.drop_frame,
                ..tc
            }
        ));
    }
    let (s, t) = (start.to_frame_count(), tc.to_frame_count());
    if t < s {
        return Err(format!(
            "timecode {tc} is {} frame(s) before the clip's first frame ({start})",
            s - t
        ));
    }
    let n = t - s;
    if n >= frames {
        return Err(format!(
            "timecode {tc} is frame {n} of the clip, which holds {frames} frames ({start} to {})",
            start.plus_frames(frames.saturating_sub(1))
        ));
    }
    Ok(n)
}

fn mode(drop_frame: bool) -> &'static str {
    if drop_frame {
        "drop-frame (;)"
    } else {
        "non-drop (:)"
    }
}
