//! Snapping a click to the painted marking under it (card M2-02).
//!
//! A person (or an agent working from a screenshot) clicks within a few
//! pixels of a feature; the snap finds the feature in the luma plane to a
//! fraction of a pixel, from the image alone (no camera is known yet when
//! frames are annotated for calibration):
//!
//! - a **line** sample: the stripe's centre line near the click, found by an
//!   angular scan and refined from cross-sections; the click is moved
//!   perpendicularly onto it;
//! - a **crossing**: the two strongest stripe directions near the click,
//!   each refined the same way, intersected;
//! - a **centre**: the bright blob under the click (a short mark), its
//!   contrast-weighted centroid.
//!
//! A stripe's centre in one cross-section is the midpoint of its two
//! half-maximum edges, so a symmetric blur does not move it (the same idea
//! as the edge-midpoint estimator of docs/DECISIONS.md D-024). Paint is the
//! band that differs from the ground on both sides in the same direction:
//! lighter (football, most court lines) or darker (a court's boundary in
//! dark paint, a team colour on hardwood). Each click is read in both
//! polarities, the darker one on the luma mirrored about a constant, so
//! every threshold applies to the size of the contrast unchanged; when
//! bands of both polarities are within reach of the click, it is refused
//! (card M2-13a). A snap that is not clean (other paint beside or across
//! the stripe, a width unlike the line's other samples, soft or smeared
//! edges, uneven ground, a click off the paint) is refused with a reason
//! and nothing is placed; nothing is guessed. The thresholds are tuned on
//! SYN-P1; retune them on real paint.
//!
//! A curved marking (an arc, `curved` in `snap_line`) is fitted locally as
//! a quadratic along the stripe rather than a straight line, and its
//! earlier samples are checked by following the stripe, not by its
//! direction against the chord.
//!
//! Coordinates follow docs/SPEC.md §4.4: the sample of pixel `(i, j)` sits
//! at `(i + 0.5, j + 0.5)`.

/// Minimum paint-over-background contrast, in 10-bit luma codes, for a
/// cross-section, a scan peak or a blob to count.
pub const MIN_CONTRAST: f64 = 24.0;
/// Luma is mirrored about this level to read dark paint as light:
/// `y' = 2 * MIRROR_LEVEL - y`. Any level does (every background is
/// measured again on the mirrored image); mid-scale keeps the values in
/// range.
const MIRROR_LEVEL: f64 = 512.0;
/// Why a click is refused when both a lighter and a darker band are
/// within reach of it.
pub const UNCLEAR_POLARITY: &str = "paint both lighter and darker than the ground runs within reach of the click (a dark line beside a light one, a joint or a shadow edge beside the line?), so the click could mean either; click where the line runs clear";
/// Window radii tried in turn (pixels), so wide stripes in tight shots are
/// found as well as thin ones in wide shots.
const RADII: [f64; 4] = [16.0, 32.0, 64.0, 128.0];
/// Minimum angle between the two lines of a crossing, degrees.
const MIN_CROSSING_DEG: f64 = 20.0;
/// Cross-section sampling step along the profile, pixels.
const PROFILE_STEP: f64 = 0.125;
/// Minimum cross-sections a line fit needs.
const MIN_STATIONS: usize = 4;
/// Largest pixel-phase bias of a half-maximum edge of a sharp,
/// area-sampled stripe read off the bilinear profile: an edge covering a
/// fraction `c` of its pixel is found `1/(2c) + c - 3/2` px off, at most
/// `3/2 - sqrt(2)` (at `c = 1/sqrt(2)`).
#[cfg(test)]
pub const PHASE_BIAS_PX: f64 = 0.0858;
/// Paint skirt beyond a stripe's half-maximum edge that another stripe
/// must clear before a cross-section is unaffected by it, pixels.
const SKIRT_PX: f64 = 1.5;
/// A crossing is only taken when each line's kept cross-sections reach
/// this close to it: the other line's width across this one (width over
/// the sine of the angle) times `MEET_WIDTHS`, plus one section spacing and
/// two pixels. The paint must meet, so an extended line is never
/// intersected with a stripe it does not touch.
const MEET_WIDTHS: f64 = 1.0;
/// Largest RMS scatter of the cross-section centres about a fitted line.
const MAX_FIT_RMS_PX: f64 = 0.1;
/// Fraction of the cross-sections a fit must keep.
const MIN_KEPT_FRACTION: f64 = 0.3;
/// Smallest outlier threshold of the robust refit, pixels.
const MIN_REJECT_PX: f64 = 0.1;
/// Contrast fraction at which a short mark must still stand alone.
const ISOLATION_LEVEL: f64 = 0.2;
/// A parallel stripe nearer the click is preferred over the brightest one
/// when it scores at least this fraction of it.
const NEAR_PEAK_RATIO: f64 = 0.5;
/// Farthest a snap may move the click, pixels, for a stripe of width
/// `w`: `MAX_MOVE_PX`, or the half width plus `EDGE_REACH_PX` for a stripe
/// wide enough that a click on its paint is farther than that from its
/// centre line. The click must be on (or right beside) the paint meant; a
/// snap that would go farther has found some other paint and is refused.
fn reach(w: f64) -> f64 {
    MAX_MOVE_PX.max(w / 2.0 + EDGE_REACH_PX)
}

/// See `reach`.
pub const MAX_MOVE_PX: f64 = 4.0;
/// See `reach`.
const EDGE_REACH_PX: f64 = 1.5;
/// A line snap must start from a click in the middle half of the stripe
/// when it would move the click farther than `FAR_MOVE_PX`, or the stripe
/// is wider than `WIDE_STRIPE_PX` and the ground on its two sides differs
/// by more than `EDGE_STEP_RATIO` of its contrast. A click nearer the edge
/// of such a stripe than its middle may mean a thin line along that edge,
/// the stripe being a painted area beside it, and the image alone cannot
/// tell the two apart (card t_6f054248: a lane fill seen end-on as a 30 to
/// 37 px dark band, the 0.5 px free-throw line at its edge, clicks moved
/// 14 to 20 px to the band's middle; the apron strip behind a far end line
/// as a 5 to 9 px light band between the wood and the surround, steps 2.1
/// to 4.9, the sub-pixel end line at its inner edge, clicks moved 1.3 to
/// 5.3 px). Of the correct wide snaps on that card's frames, 3 of about
/// 330 had a step over 2 with the click in the outer quarter.
const FAR_MOVE_PX: f64 = MAX_MOVE_PX + EDGE_REACH_PX;
const WIDE_STRIPE_PX: f64 = 4.0;
const EDGE_STEP_RATIO: f64 = 2.0;

/// Whether a click `off` pixels from the centre line of `l` is outside
/// the middle half of a stripe that needs a middle-half click (see
/// `FAR_MOVE_PX`). Holds for each stripe of a crossing too: card
/// t_6f054248 round 2 found an end line's crossing with a lane line placed
/// 6.95 px off, its click 2.9 px from the crossing and 5.8 px from the
/// middle of a 10 px band beside the lane line, taken as that line.
fn off_middle(l: &LineFit, off: f64) -> bool {
    let needs_middle =
        off > FAR_MOVE_PX || (l.width_px > WIDE_STRIPE_PX && l.step_ratio > EDGE_STEP_RATIO);
    needs_middle && off > l.width_px / 4.0
}
/// A curved line's snap (an arc or circle) refuses a stripe wider than
/// this, pixels, whose ground steps by more than `EDGE_STEP_RATIO` of its
/// contrast, wherever it is clicked: such a band is a painted area (a lane
/// fill seen end-on), and an arc painted on it in the fill's colour is
/// invisible, so a click on the arc lands on the band and the band's
/// middle is taken (card t_6f054248 round 2: the free-throw circle and
/// restricted-area arc on the team-colour lane fill, NCAA seeds 61005,
/// 61106 and 91002, read as 19 to 37 px bands with steps 2.6 to 5.0 and
/// were placed 1.2 to 6.2 px off). On that card's population sweeps (over
/// 6,000 curved samples on two seed families) every curved line placed right
/// with a step over 2 was at most 7.3 px wide, and every one wider than
/// 8 px stepped at most 1.0. Straight lines are not held to it: end and
/// lane lines beside the surround or a fill are placed right at over 20 px
/// with steps over 2.
const PAINTED_AREA_PX: f64 = 12.0;
/// Largest bend a curved fit may be extended over to reach a crossing,
/// pixels: `|c| g^2` for a fit `y = c x^2` (about its point there) whose
/// kept cross-sections stop `g` px short of it. A quadratic carries on
/// with the bend it read; a circle in perspective is an ellipse whose bend
/// grows fastest at the ends of its long axis, and the centre circle meets
/// the division line there (it is centred on the line). On a low or
/// oblique view its cross-sections nearest the line are lost to the other
/// stripe and the fits were extended 5 to 13 px around a tip of 20 to
/// 45 px radius: card t_6f054248 round 3, division line by centre circle
/// placed 1.3 to 5.0 px off (seeds 54001, 56003, 61005, 91002, 93105),
/// often as the circle's two halves meeting in a V off the line. On that
/// card's crossing sweeps of every shot plan frame of the 61xxx and 91xxx
/// families (8,697 crossings placed), each of the 16 curved crossings
/// placed over 0.5 px off had been extended, all but one bending 0.52 px
/// or more; of 3,410 placed right 12 had been extended, two bending over
/// 0.25 px (0.34 and 0.44 px off; now refused). Half the truth limit.
const MAX_BEND_PX: f64 = 0.25;
/// Widest stripe accepted at scan radius `r`, as a fraction of `r`
/// (wider ones are measured at a larger radius, with background to spare).
const MAX_WIDTH_OF_RADIUS: f64 = 0.3;
/// A line click with no direction hint is refused when another direction
/// (at least `MIN_CROSSING_DEG` away) scores this fraction of the best:
/// two stripes are under the click and the wrong one could be taken.
const AMBIGUOUS_RATIO: f64 = 0.3;
/// The same when the other direction does not fit as a clean line of its
/// own (a junction): refused once it scores this fraction of the best and
/// is a separate peak (the scores between the two directions dip to this
/// fraction of it).
const NEAR_EQUAL_RATIO: f64 = 0.9;
const SEPARATE_VALLEY_RATIO: f64 = 0.8;
/// A crossing under this angle (degrees) is refused when the ground steps
/// across one of its stripes by more than `BIG_STEP_RATIO` of the
/// stripe's contrast, or the two stripes are of opposite polarity (see
/// `snap_crossing`). Before t_6f054248 this was 0.8; that card found a 24
/// degree crossing with steps of 0.4 placed 0.59 px off (end line on its
/// apron).
const STEEP_CROSSING_DEG: f64 = 45.0;
const BIG_STEP_RATIO: f64 = 0.3;
/// Past a step of 1 (or for stripes of opposite polarity, which count as a
/// step of at least 1) the smallest angle a crossing needs rises by this
/// many degrees per unit of step, to 90 at a step of 3: there the stripe is
/// more the edge of a fill than a line, and no angle saves its centre (card
/// t_6f054248: NBA inner centre circle on the centre-disc fill, steps 10 to
/// 16 at 62 to 76 degrees, 1.6 and 2.5 px off; light on dark at 57 degrees
/// with a step of 1.9, 1.0 px off; lane-fill crossings at 44 to 48 degrees
/// with steps 0.7 to 2.1, 0.50 to 0.55 px off).
const STEP_ANGLE_DEG: f64 = 22.5;

/// The smallest angle at which a crossing is placed when the ground steps
/// across one of its stripes by `step` of the stripe's contrast (see
/// `cross_section`) or its stripes are of opposite polarity (`mixed`). See
/// `STEEP_CROSSING_DEG` and `STEP_ANGLE_DEG`.
fn steep_enough_deg(step: f64, mixed: bool) -> f64 {
    let s = if mixed { step.max(1.0) } else { step };
    (STEEP_CROSSING_DEG + STEP_ANGLE_DEG * (s - 1.0).max(0.0)).min(90.0)
}
/// Background sides differing by more than this fraction of the stripe's
/// contrast are treated as a step, see `cross_section`.
const BG_STEP_RATIO: f64 = 0.15;
/// The fraction of a cross-section at each end taken as its background,
/// see `cross_section`.
const OUTER_FRACTION: f64 = 0.3;
/// Largest 20-80 % edge rise of the paint a snap measures, pixels. Sharp
/// paint rises in about a pixel; a wider rise means the paint is smeared
/// (motion blur, focus) and its centre cannot be trusted to a fraction of
/// a pixel, so the snap is refused. Tuned on SYN-P1; retune on real paint.
pub const MAX_RISE_PX: f64 = 1.6;
/// The same along a short mark, at its ends (see `MarkShape`).
const MAX_END_RISE_PX: f64 = 3.0;
/// Other paint beside a line counts when its contrast is at least this
/// fraction of the line's (see `paint_beside`).
const BESIDE_RATIO: f64 = 0.3;
/// A line sample's width may differ from the width the line has at its
/// earlier samples by this fraction (or 1 px, whichever is more).
const WIDTH_TOLERANCE: f64 = 0.35;
/// A short mark must have at least this many pixels above half contrast.
const MIN_MARK_PX: usize = 8;
/// A centre click must be within this distance of a pixel of the mark
/// (above half contrast), pixels.
const CENTRE_REACH_PX: f64 = 2.5;
/// Paint of another stripe whose peak is within `SAME_LINE_DEG` degrees
/// and `SAME_LINE_PX` pixels (beyond the half width) of the picked line is
/// the picked line itself (see `rival_stripe`).
const SAME_LINE_DEG: f64 = 2.0;
const SAME_LINE_PX: f64 = 1.0;
/// Scan peaks tried as rival stripes, strongest first.
const MAX_RIVALS: usize = 8;
/// A line sample's stripe must run within this angle of the chord to each
/// earlier sample of the line at least `MIN_CHORD_PX` away, and so must
/// the stripe at that earlier sample (see `disagreement`).
const DIR_TOLERANCE_DEG: f64 = 4.0;
const MIN_CHORD_PX: f64 = 24.0;
/// `disagreement`: an earlier sample of a line may be this far across the
/// stripe from the centre line followed to it from the new sample, pixels.
const AGREE_PX: f64 = 0.5;
/// `follow`: the step between cross-sections; the stretch of recent
/// centres the stripe's course is predicted from, and the least spread of
/// them for a quadratic (its bend) rather than a straight line; how far a
/// cross-section's centre may be from the prediction; the longest stretch
/// with no clean cross-section that is bridged; all pixels. Over a 64 px
/// gap the quadratic's prediction is off by the change of curvature, at
/// most 5e-7 c^3 on the true lines of SYN-P1 (0.13 px).
const FOLLOW_STEP_PX: f64 = 8.0;
const FOLLOW_FIT_PX: f64 = 96.0;
/// `follow` on a curved marking: the stretch of centres the quadratic is
/// fitted to is at most this fraction of the radius of curvature (an arc
/// of 34 degrees, which a quadratic fits to 0.06 px on a 60 px circle);
/// below `FOLLOW_CURVE_SPAN_PX` of stretch the bend is carried over.
const FOLLOW_BEND_FRACTION: f64 = 0.6;
const FOLLOW_CURVE_SPAN_PX: f64 = 32.0;
const FOLLOW_JUMP_PX: f64 = 1.0;
const FOLLOW_GAP_PX: f64 = 64.0;
/// An earlier sample must be this close to the centre line of the stripe
/// measured again through it, pixels.
const ON_STRIPE_PX: f64 = 0.3;
/// Samples closer than this are one spot (no chord), pixels.
const SAME_SPOT_PX: f64 = 2.0;
/// A hinted line click searches for its stripe only within this many
/// degrees of the line's direction so far.
const HINT_WINDOW_DEG: usize = 12;
/// `paint_across`: refused when the ground beside the stripe at the click
/// is raised by more than this fraction of the stripe's contrast. On
/// SYN-P1 the clicks placed within 0.5 px reach 0.045 (99th percentile,
/// 0.135 at most, a handful of 20 000), and the whip clicks that took a
/// crisp stripe crossing a smeared yard line 0.14 to 0.38.
const ACROSS_RATIO: f64 = 0.08;
/// Largest offset of a cross-section at the click from the fitted line
/// (see `click_section_mismatch`), pixels.
const CLICK_SECTION_PX: f64 = 0.5;
/// `stray_paint`: grid step, and how many grid points of other paint
/// (a quarter of a pixel each) it takes, so one noisy pixel does not count.
const STRAY_STEP_PX: f64 = 0.5;
const STRAY_MIN_POINTS: usize = 4;
/// A centre snap may move the click at most this far, whatever the size
/// of the mark: a click is meant for the centre of the mark, and a
/// centroid farther away is of something else (a mark merged with other
/// paint), pixels.
const MAX_CENTRE_MOVE_PX: f64 = MAX_MOVE_PX;
/// A short mark is one straight bar: its pixels above half contrast fill
/// at least this fraction of the bar its second moments describe
/// (length and width each `sqrt(12 * variance)`). A mark merged with a
/// line or a blob (a cross, a T, a bar with a lump) fills far less.
const MIN_BAR_FILL: f64 = 0.75;
/// The ground around a short mark (a ring 2 to 4 px out) may vary by at
/// most this fraction of the mark's contrast (10th to 90th percentile).
const RING_RATIO: f64 = 0.15;
/// `paint_across`: how far along the line the ground is compared, and
/// the width of the strip of ground on each side of the stripe, pixels.
const ACROSS_LEN_PX: f64 = 64.0;
const ACROSS_STRIP_PX: f64 = 3.0;

/// The luma plane of one frame, 10-bit codes as `f32`.
#[derive(Clone, Debug, PartialEq)]
pub struct Luma {
    pub width: usize,
    pub height: usize,
    pub y: Vec<f32>,
}

impl Luma {
    pub fn new(width: usize, height: usize, y: Vec<f32>) -> Luma {
        Luma { width, height, y }
    }

    /// The sample of pixel `(i, j)`.
    fn px(&self, i: usize, j: usize) -> f64 {
        f64::from(self.y[j * self.width + i])
    }

    /// The luma mirrored about `MIRROR_LEVEL`: dark paint becomes light
    /// paint of the same contrast, so the light-paint snap reads it.
    pub fn mirrored(&self) -> Luma {
        let m = 2.0 * MIRROR_LEVEL as f32;
        Luma {
            width: self.width,
            height: self.height,
            y: self.y.iter().map(|&y| m - y).collect(),
        }
    }

    /// Bilinear interpolation between pixel centres at image point
    /// `(u, v)`; `None` outside the hull of the pixel centres.
    pub fn at(&self, u: f64, v: f64) -> Option<f64> {
        let x = u - 0.5;
        let y = v - 0.5;
        if self.width < 2 || self.height < 2 {
            return None;
        }
        let (xmax, ymax) = ((self.width - 1) as f64, (self.height - 1) as f64);
        if !(x >= 0.0 && y >= 0.0 && x <= xmax && y <= ymax) {
            return None;
        }
        let i = (x.floor() as usize).min(self.width - 2);
        let j = (y.floor() as usize).min(self.height - 2);
        let fx = x - i as f64;
        let fy = y - j as f64;
        let a = self.px(i, j) * (1.0 - fx) + self.px(i + 1, j) * fx;
        let b = self.px(i, j + 1) * (1.0 - fx) + self.px(i + 1, j + 1) * fx;
        Some(a * (1.0 - fy) + b * fy)
    }

    /// Median of the pixel samples in the square of half-side `r` around
    /// `c` (the background level near a click).
    fn median_around(&self, c: (f64, f64), r: f64) -> Option<f64> {
        let step = (r / 16.0).max(1.0);
        let n = (r / step).ceil() as i64;
        let mut vals = Vec::new();
        for a in -n..=n {
            for b in -n..=n {
                if let Some(x) = self.at(c.0 + a as f64 * step, c.1 + b as f64 * step) {
                    vals.push(x);
                }
            }
        }
        median(&mut vals)
    }
}

fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len() / 2])
}

/// A snapped image position and how it was found.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapped {
    pub u: f64,
    pub v: f64,
    pub detail: String,
}

/// Which way the paint differs from the ground.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Polarity {
    /// Paint lighter than the ground (read on the luma as it is).
    Light,
    /// Paint darker than the ground (read on the mirrored luma).
    Dark,
}

impl Polarity {
    fn other(self) -> Polarity {
        match self {
            Polarity::Light => Polarity::Dark,
            Polarity::Dark => Polarity::Light,
        }
    }

    fn index(self) -> usize {
        match self {
            Polarity::Light => 0,
            Polarity::Dark => 1,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Polarity::Light => "light",
            Polarity::Dark => "dark",
        }
    }

    fn adjective(self) -> &'static str {
        match self {
            Polarity::Light => "lighter",
            Polarity::Dark => "darker",
        }
    }
}

/// A frame's luma in both polarities.
struct Pair<'a> {
    light: &'a Luma,
    dark: Luma,
}

impl Pair<'_> {
    fn new(img: &Luma) -> Pair<'_> {
        Pair {
            light: img,
            dark: img.mirrored(),
        }
    }

    fn img(&self, pol: Polarity) -> &Luma {
        match pol {
            Polarity::Light => self.light,
            Polarity::Dark => &self.dark,
        }
    }

    /// The background level `bg` of the light image, as the dark image
    /// sees it.
    fn bg(pol: Polarity, bg_light: f64) -> f64 {
        match pol {
            Polarity::Light => bg_light,
            Polarity::Dark => 2.0 * MIRROR_LEVEL - bg_light,
        }
    }
}

/// A centre line fitted to cross-sections: straight, or (a curved
/// marking) a quadratic `y = curv x^2` in the frame of `p` and `d`, with
/// `x` along `d` and `y` to its left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineFit {
    /// A point on the line (the centroid of the cross-section centres for
    /// a straight fit; on the curve for a curved one).
    pub p: (f64, f64),
    /// Unit direction (the tangent at `p` for a curved fit).
    pub d: (f64, f64),
    /// Quadratic coefficient of a curved fit, pixels^-1; 0 for a straight
    /// one. The curvature at `p` is `2 curv`.
    pub curv: f64,
    /// Median stripe width between the half-maximum edges, pixels.
    pub width_px: f64,
    /// Cross-sections used.
    pub stations: usize,
    /// RMS distance of the cross-section centres from the line, pixels.
    pub rms_px: f64,
    /// Extent of the kept cross-sections along the line, measured from `p`.
    pub span: (f64, f64),
    /// Spacing of the cross-sections, pixels.
    pub step: f64,
    /// Median 20-80 % edge rise of the kept cross-sections, pixels.
    pub rise_px: f64,
    /// Median size of the kept cross-sections' skew (see `Section::skew`),
    /// pixels.
    pub skew_px: f64,
    /// Largest step of ground across the kept cross-sections, as a
    /// fraction of the stripe's contrast (see `Section::step`).
    pub step_ratio: f64,
}

/// Where a line has been sampled before on this frame: the first and last
/// earlier samples. Their direction keeps a nearby crossing line from
/// being picked, and the line's width there is what a new sample's
/// stripe must have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineHint {
    pub a: (f64, f64),
    pub b: (f64, f64),
}

impl LineHint {
    fn dir(&self) -> Option<(f64, f64)> {
        let (x, y) = (self.b.0 - self.a.0, self.b.1 - self.a.1);
        let l = x.hypot(y);
        (l >= 1.0).then(|| (x / l, y / l))
    }
}

impl LineFit {
    fn normal(&self) -> (f64, f64) {
        (-self.d.1, self.d.0)
    }

    /// The point `x` along the fit (on the curve for a curved one).
    fn point_at(&self, x: f64) -> (f64, f64) {
        if self.curv == 0.0 {
            return (self.p.0 + x * self.d.0, self.p.1 + x * self.d.1);
        }
        let n = self.normal();
        let y = self.curv * x * x;
        (
            self.p.0 + x * self.d.0 + y * n.0,
            self.p.1 + x * self.d.1 + y * n.1,
        )
    }

    /// The unit tangent at `x` along the fit.
    fn tangent_at(&self, x: f64) -> (f64, f64) {
        if self.curv == 0.0 {
            return self.d;
        }
        let n = self.normal();
        let slope = 2.0 * self.curv * x;
        let l = slope.hypot(1.0);
        ((self.d.0 + slope * n.0) / l, (self.d.1 + slope * n.1) / l)
    }

    /// The unit normal (to the left of the tangent) at `x` along the fit.
    fn normal_at(&self, x: f64) -> (f64, f64) {
        let t = self.tangent_at(x);
        (-t.1, t.0)
    }

    /// The parameter `x` of the point of the fit nearest `q`.
    fn param_of(&self, q: (f64, f64)) -> f64 {
        let x0 = (q.0 - self.p.0) * self.d.0 + (q.1 - self.p.1) * self.d.1;
        if self.curv == 0.0 {
            return x0;
        }
        // Newton on f(x) = (q - point(x)) . tangent(x) = 0.
        let mut x = x0;
        for _ in 0..12 {
            let pt = self.point_at(x);
            let t = self.tangent_at(x);
            let f = (q.0 - pt.0) * t.0 + (q.1 - pt.1) * t.1;
            // df/dx = -|P'| + (q - P) . T', with P' = d + slope n,
            // |P'| = l and T' = 2 curv (n - slope d) / l^3.
            let n = self.normal();
            let slope = 2.0 * self.curv * x;
            let l = slope.hypot(1.0);
            let l3 = l * l * l;
            let tp = (
                2.0 * self.curv * (n.0 - slope * self.d.0) / l3,
                2.0 * self.curv * (n.1 - slope * self.d.1) / l3,
            );
            let df = -l + (q.0 - pt.0) * tp.0 + (q.1 - pt.1) * tp.1;
            if df.abs() < 1e-12 {
                break;
            }
            let step = f / df;
            x -= step;
            if step.abs() < 1e-9 {
                break;
            }
        }
        x
    }

    /// Signed distance of `q` from the line (to the left is positive).
    fn distance(&self, q: (f64, f64)) -> f64 {
        if self.curv == 0.0 {
            let n = self.normal();
            return (q.0 - self.p.0) * n.0 + (q.1 - self.p.1) * n.1;
        }
        let x = self.param_of(q);
        let pt = self.point_at(x);
        let t = self.tangent_at(x);
        (q.0 - pt.0) * -t.1 + (q.1 - pt.1) * t.0
    }

    /// The foot of the perpendicular from `q`.
    fn foot(&self, q: (f64, f64)) -> (f64, f64) {
        if self.curv == 0.0 {
            let t = (q.0 - self.p.0) * self.d.0 + (q.1 - self.p.1) * self.d.1;
            return (self.p.0 + t * self.d.0, self.p.1 + t * self.d.1);
        }
        self.point_at(self.param_of(q))
    }

    /// The same fit expressed at the foot of `q`: `p` there, `d` the
    /// tangent there (so the local checks around a click on a curved
    /// marking use the tangent and normal at the click, not at the
    /// window's centre). A straight fit is returned as it is.
    fn recentred_at(&self, q: (f64, f64)) -> LineFit {
        if self.curv == 0.0 {
            return *self;
        }
        let x = self.param_of(q);
        let slope = 2.0 * self.curv * x;
        let l2 = slope * slope + 1.0;
        LineFit {
            p: self.point_at(x),
            d: self.tangent_at(x),
            // Half the curvature there: kappa = 2 c / (1 + slope^2)^(3/2).
            curv: self.curv / (l2 * l2.sqrt()),
            span: (self.span.0 - x, self.span.1 - x),
            ..*self
        }
    }

    /// The radius of curvature at `p`, pixels (infinite when straight).
    fn radius_px(&self) -> f64 {
        if self.curv == 0.0 {
            f64::INFINITY
        } else {
            0.5 / self.curv.abs()
        }
    }
}

/// Best score per scan angle: `(score above background, offset)`, and the
/// whole offset profile per angle.
#[derive(Clone)]
struct AngleScan {
    best: Vec<(f64, f64)>,
    /// Score per angle (whole degrees) and offset `(k - n_off) * off_step`.
    prof: Vec<Vec<f64>>,
    off_step: f64,
    n_off: i64,
}

fn dir_of(deg: f64) -> (f64, f64) {
    let t = deg.to_radians();
    (t.cos(), t.sin())
}

/// Angular scan around `c`: for each whole degree and each offset
/// perpendicular to it, the mean luma along a half-segment of length `r`
/// on either side of the foot (the better half counts, so a line that
/// ends at a junction still scores). Both polarities from one pass over
/// the samples: `[light, dark]`, the light scores `mean - bg` as before,
/// the dark ones `bg - mean` (what the scan of the mirrored luma gives).
fn scan(img: &Luma, c: (f64, f64), r: f64, bg: f64) -> [AngleScan; 2] {
    let off_step = (r / 40.0).max(0.5);
    let n_off = (r / 2.0 / off_step).floor() as i64;
    let n_s = r.ceil() as i64;
    let mut best = [Vec::with_capacity(180), Vec::with_capacity(180)];
    let mut all = [Vec::with_capacity(180), Vec::with_capacity(180)];
    for deg in 0..180 {
        let d = dir_of(f64::from(deg));
        let n = (-d.1, d.0);
        let mut prof = [
            Vec::with_capacity((2 * n_off + 1) as usize),
            Vec::with_capacity((2 * n_off + 1) as usize),
        ];
        for k in -n_off..=n_off {
            let o = k as f64 * off_step;
            let base = (c.0 + o * n.0, c.1 + o * n.1);
            let mut halves = [(0.0, 0u32), (0.0, 0u32)];
            for s in 1..=n_s {
                for (h, sign) in [(0usize, 1.0), (1, -1.0)] {
                    let t = sign * s as f64;
                    if let Some(x) = img.at(base.0 + t * d.0, base.1 + t * d.1) {
                        halves[h].0 += x;
                        halves[h].1 += 1;
                    }
                }
            }
            let mut m_best = [f64::NEG_INFINITY; 2];
            for (sum, cnt) in halves {
                if cnt as i64 * 2 >= n_s {
                    let mean = sum / f64::from(cnt);
                    m_best[0] = m_best[0].max(mean - bg);
                    m_best[1] = m_best[1].max(bg - mean);
                }
            }
            prof[0].push((m_best[0], o));
            prof[1].push((m_best[1], o));
        }
        for k in 0..2 {
            best[k].push(nearest_peak(&prof[k]));
            all[k].push(prof[k].iter().map(|p| p.0).collect());
        }
    }
    let [best_l, best_d] = best;
    let [all_l, all_d] = all;
    [
        AngleScan {
            best: best_l,
            prof: all_l,
            off_step,
            n_off,
        },
        AngleScan {
            best: best_d,
            prof: all_d,
            off_step,
            n_off,
        },
    ]
}

/// Of the offset profile at one angle, the local maximum nearest the
/// click among those scoring at least `NEAR_PEAK_RATIO` of the top one:
/// beside a parallel stripe (a hash mark a yard from a yard line, a tick
/// beside a sideline) the stripe under the click wins, not the brightest.
fn nearest_peak(prof: &[(f64, f64)]) -> (f64, f64) {
    let top = prof.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    if !top.is_finite() || top <= 0.0 {
        return (top, 0.0);
    }
    let mut pick: Option<(f64, f64)> = None;
    for (i, &(s, o)) in prof.iter().enumerate() {
        let left = if i > 0 {
            prof[i - 1].0
        } else {
            f64::NEG_INFINITY
        };
        let right = prof.get(i + 1).map_or(f64::NEG_INFINITY, |p| p.0);
        if s >= NEAR_PEAK_RATIO * top
            && s >= left
            && s >= right
            && pick.is_none_or(|p| o.abs() < p.1.abs())
        {
            pick = Some((s, o));
        }
    }
    pick.unwrap_or((top, 0.0))
}

fn angle_gap(a: usize, b: usize) -> usize {
    let d = a.abs_diff(b) % 180;
    d.min(180 - d)
}

impl AngleScan {
    /// The best angle (optionally within `within` degrees of `hint`) and
    /// not within `away` degrees of `avoid`.
    fn peak(&self, hint: Option<(usize, usize)>, avoid: Option<(usize, usize)>) -> Option<usize> {
        let mut top: Option<usize> = None;
        for (deg, &(score, _)) in self.best.iter().enumerate() {
            if let Some((h, w)) = hint
                && angle_gap(deg, h) > w
            {
                continue;
            }
            if let Some((a, w)) = avoid
                && angle_gap(deg, a) < w
            {
                continue;
            }
            if top.is_none_or(|t| score > self.best[t].0) {
                top = Some(deg);
            }
        }
        top
    }

    /// Lowest score between directions `a` and `b` (the shorter way
    /// round): low when they are two separate peaks, high when both lie on
    /// the broad peak of one wide stripe.
    fn valley(&self, a: usize, b: usize) -> f64 {
        let n = self.best.len();
        let fwd = (b + n - a) % n;
        let (from, len) = if fwd <= n / 2 { (a, fwd) } else { (b, n - fwd) };
        (0..=len)
            .map(|k| self.best[(from + k) % n].0)
            .fold(f64::INFINITY, f64::min)
    }

    /// Every peak of the scan (a local maximum over both angle and offset)
    /// scoring at least `min`: `(degree, offset, score)`, strongest first.
    /// Angle 180 is angle 0 with the offset negated, so the angle wraps.
    fn peaks(&self, min: f64) -> Vec<(usize, f64, f64)> {
        let na = self.prof.len();
        let mut out = Vec::new();
        for (a, row) in self.prof.iter().enumerate() {
            let m = row.len();
            for (k, &s) in row.iter().enumerate() {
                if s.is_nan() || s < min {
                    continue;
                }
                let around = |aa: usize, kk: usize| self.prof[aa].get(kk).copied();
                let (prev, next) = if a == 0 {
                    (around(na - 1, m - 1 - k), around(1, k))
                } else if a + 1 == na {
                    (around(a - 1, k), around(0, m - 1 - k))
                } else {
                    (around(a - 1, k), around(a + 1, k))
                };
                let higher = |x: Option<f64>| x.is_some_and(|x| x > s);
                if higher(k.checked_sub(1).and_then(|kk| row.get(kk).copied()))
                    || higher(row.get(k + 1).copied())
                    || higher(prev)
                    || higher(next)
                {
                    continue;
                }
                out.push((a, (k as f64 - self.n_off as f64) * self.off_step, s));
            }
        }
        out.sort_by(|x, y| y.2.total_cmp(&x.2));
        out
    }
}

/// One cross-section across a stripe.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Section {
    /// Centre offset along the normal, pixels.
    t: f64,
    /// Width between the half-maximum edges, pixels.
    w: f64,
    /// Mean 20-80 % rise of the two edges, pixels.
    rise: f64,
    /// How far the midpoint of the 20 % edges and of the 80 % edges each
    /// lie from the half-maximum midpoint, pixels (the larger of the two
    /// in size, signed): zero for a symmetric profile, and the size of
    /// the midpoint's bias when the ground differs across a blurred
    /// stripe (card M2-13a round 1).
    skew: f64,
    /// The difference of the two sides' ground as a fraction of the
    /// stripe's contrast (0 when the sides agree within `BG_STEP_RATIO`).
    step: f64,
}

/// Fractional index at which `g` first falls below `level`, walking from
/// `from` in direction `dir` (+1 or -1); `None` when it never does.
fn fall(g: &[f64], from: usize, level: f64, dir: isize) -> Option<f64> {
    let mut i = from as isize;
    loop {
        let j = i + dir;
        if j < 0 || j as usize >= g.len() {
            return None;
        }
        let (a, b) = (g[i as usize], g[j as usize]);
        if b < level {
            let f = if a > b { (a - level) / (a - b) } else { 0.0 };
            return Some(i as f64 + dir as f64 * f.clamp(0.0, 1.0));
        }
        i = j;
    }
}

/// One cross-section across a stripe, or `None` when no clean bump is
/// there.
fn cross_section(img: &Luma, q: (f64, f64), n: (f64, f64), half: f64) -> Option<Section> {
    let k = (half / PROFILE_STEP).round() as i64;
    let mut f = Vec::with_capacity((2 * k + 1) as usize);
    for i in -k..=k {
        let t = i as f64 * PROFILE_STEP;
        f.push(img.at(q.0 + t * n.0, q.1 + t * n.1)?);
    }
    let len = f.len();
    let t_of = |idx: f64| (idx - k as f64) * PROFILE_STEP;
    // Background: the median of the outer 30 % on each side. When the two
    // sides differ by more than BG_STEP_RATIO of the stripe's contrast
    // (paint or turf of another shade on one side: an end-zone colour, the
    // surround past a sideline), each edge is measured against its own
    // side; otherwise against their pooled median, which a short mark in
    // one tail cannot move.
    let outer = (len as f64 * OUTER_FRACTION) as usize;
    let bg_l = median(&mut f[..outer].to_vec())?;
    let bg_r = median(&mut f[len - outer..].to_vec())?;
    let pooled = median(
        &mut f[..outer]
            .iter()
            .chain(&f[len - outer..])
            .copied()
            .collect::<Vec<_>>(),
    )?;
    let lo = len / 4;
    let hi = len - len / 4;
    let inner_top = f[lo..hi].iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let step = (bg_l - bg_r).abs() > BG_STEP_RATIO * (inner_top - pooled);
    let step_ratio = if step {
        (bg_l - bg_r).abs() / (inner_top - pooled).max(1e-9)
    } else {
        0.0
    };
    let (bl, br) = if step { (bg_l, bg_r) } else { (pooled, pooled) };
    // The peak in the inner half, above the background line between the
    // two sides (so a brighter side does not win).
    let (c_l, c_r) = (
        (outer as f64 - 1.0) / 2.0,
        (len - outer) as f64 + (outer as f64 - 1.0) / 2.0,
    );
    let (imax, _) = (lo..hi)
        .map(|i| {
            let b = bl + (br - bl) * ((i as f64 - c_l) / (c_r - c_l));
            (i, f[i] - b)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let (pl, pr) = (f[imax] - bl, f[imax] - br);
    if pl.min(pr) < MIN_CONTRAST {
        return None;
    }
    let gl: Vec<f64> = f.iter().map(|x| x - bl).collect();
    let gr: Vec<f64> = f.iter().map(|x| x - br).collect();
    let left = fall(&gl, imax, 0.5 * pl, -1)?;
    let right = fall(&gr, imax, 0.5 * pr, 1)?;
    let (l80, l20) = (
        fall(&gl, imax, 0.8 * pl, -1)?,
        fall(&gl, imax, 0.2 * pl, -1)?,
    );
    let (r20, r80) = (fall(&gr, imax, 0.2 * pr, 1)?, fall(&gr, imax, 0.8 * pr, 1)?);
    let rise_l = l80 - l20;
    let rise_r = r20 - r80;
    let rise = 0.5 * (rise_l + rise_r) * PROFILE_STEP;
    let w = (right - left) * PROFILE_STEP;
    let mid = 0.5 * (left + right);
    let skew20 = (0.5 * (l20 + r20) - mid) * PROFILE_STEP;
    let skew80 = (0.5 * (l80 + r80) - mid) * PROFILE_STEP;
    let skew = if skew20.abs() >= skew80.abs() {
        skew20
    } else {
        skew80
    };
    // The centre: the midpoint of the two half-maximum edges (each against
    // its own side across a step). A symmetric blur does not move it, and
    // a shade difference across the stripe moves it far less than it
    // moves a contrast-weighted centroid: on SYN-P1 the centroid had
    // larger rms and p95 on every clip (up to 0.17 px off on a 1.4 px
    // sideline with 5 % of the contrast more on its field side). Its cost
    // is a pixel-phase bias: a sharp, area-sampled edge read off the
    // bilinear profile at half maximum lands up to PHASE_BIAS_PX off
    // (worst for a stripe along a pixel axis; it averages out along an
    // oblique one).
    Some(Section {
        t: t_of(mid),
        w,
        rise,
        skew,
        step: step_ratio,
    })
}

/// Total least squares line through points; `(centroid, unit direction)`.
fn fit_points(pts: &[(f64, f64)]) -> Option<((f64, f64), (f64, f64))> {
    if pts.len() < 2 {
        return None;
    }
    let n = pts.len() as f64;
    let cx = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let cy = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for p in pts {
        let (x, y) = (p.0 - cx, p.1 - cy);
        sxx += x * x;
        sxy += x * y;
        syy += y * y;
    }
    let theta = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    let d = (theta.cos(), theta.sin());
    d.0.is_finite().then_some(((cx, cy), d))
}

/// Keeps the cross-sections of one stripe of a crossing clear of the
/// other stripe `of`: no sample of a section comes within `reach` pixels
/// of `of`'s centre line (its half width and blur skirt). A section's half
/// length is cut short where it would reach, and a section left shorter
/// than `min_half` (too little ground beside the stripe to measure its
/// background) is not taken.
///
/// A cross-section's background is the median of its outer tails, and
/// near a crossing those tails reach the other stripe and the ground
/// beyond it. That moves one side's background: a step is then read that
/// is not under the stripe, or a real one is missed, and the section's
/// centre moves by tenths of a pixel to pixels. Those sections are the
/// ones nearest the crossing, so they weigh most where the two fits are
/// carried to their meeting (card t_6f054248 round 2: on seed 83003 the
/// free-throw circle's section 7 px from the free-throw line read a step
/// of 0.8 and a skew of 3 px from the lane fill past the line, and the
/// crossing landed 0.5 to 0.9 px off at 61 to 64 degrees; on seed 63001
/// the lane line's and free-throw line's sections 10 to 20 px from their
/// corner lost the lane fill's step to the other line in their tails and
/// sat 0.2 px off, 0.55 px at the crossing at 45 degrees). Until then only
/// the sections whose stripe itself the other stripe reached were left
/// out.
#[derive(Clone, Copy)]
struct Clear<'a> {
    of: &'a LineFit,
    reach: f64,
    min_half: f64,
}

impl Clear<'_> {
    /// For the stripe `l` of a crossing, clear of the other one `of`.
    fn of_stripe<'a>(l: &LineFit, of: &'a LineFit) -> Clear<'a> {
        Clear {
            of,
            reach: of.width_px / 2.0 + SKIRT_PX,
            min_half: (l.width_px / 2.0 + SKIRT_PX) / (1.0 - OUTER_FRACTION),
        }
    }

    /// The half length (at most `half`) of a section through `q` along
    /// `n`, or `None` when the section cannot be kept clear.
    fn half_at(&self, q: (f64, f64), n: (f64, f64), half: f64) -> Option<f64> {
        let dq = self.of.distance(q).abs();
        if dq <= self.reach {
            return None;
        }
        let no = self.of.normal_at(self.of.param_of(q));
        let c = (n.0 * no.0 + n.1 * no.1).abs();
        let h = if c > 1e-9 {
            half.min((dq - self.reach) / c)
        } else {
            half
        };
        (h >= self.min_half).then_some(h)
    }
}

/// Cross-sections along a rough line through `p` with direction `d`,
/// over `[-len, len]`, then a fit with outliers removed: a straight line,
/// or for a curved marking a quadratic along `d` (`y = a + b x + c x^2`,
/// then re-expressed at its point over `p` with its tangent there).
/// `clear`: every cross-section kept clear of another stripe (see
/// `Clear`).
fn fit_line(
    img: &Luma,
    p: (f64, f64),
    d: (f64, f64),
    len: f64,
    half: f64,
    clear: Option<Clear<'_>>,
    curved: bool,
) -> Option<LineFit> {
    let n = (-d.1, d.0);
    let step = (len / 12.0).max(1.0);
    let k = (len / step).floor() as i64;
    // (centre point, section)
    let mut sec: Vec<((f64, f64), Section)> = Vec::new();
    let mut tried = 0usize;
    for i in -k..=k {
        let s = i as f64 * step;
        let q = (p.0 + s * d.0, p.1 + s * d.1);
        let Some(h) = clear.map_or(Some(half), |c| c.half_at(q, n, half)) else {
            continue;
        };
        tried += 1;
        if let Some(x) = cross_section(img, q, n, h) {
            sec.push(((q.0 + x.t * n.0, q.1 + x.t * n.1), x));
        }
    }
    // Sections widened by a crossing marking or other paint are dropped.
    let mut widths: Vec<f64> = sec.iter().map(|s| s.1.w).collect();
    let med = median(&mut widths)?;
    sec.retain(|s| (s.1.w - med).abs() <= (WIDTH_TOLERANCE * med).max(1.0));
    let pts_of = |sec: &[((f64, f64), Section)]| sec.iter().map(|s| s.0).collect::<Vec<_>>();
    if sec.len() < MIN_STATIONS {
        return None;
    }
    if curved {
        return fit_curve(p, d, sec, tried, med, step);
    }
    // Robust refit: stations nudged by nearby paint (a tick beside a
    // sideline, the other line of a crossing) sit off the line by more than
    // the noise does; drop them by a MAD rule and refit.
    let (mut c, mut dd) = fit_points(&pts_of(&sec))?;
    for _ in 0..6 {
        let nn = (-dd.1, dd.0);
        let res = |q: &(f64, f64)| ((q.0 - c.0) * nn.0 + (q.1 - c.1) * nn.1).abs();
        let mut r: Vec<f64> = sec.iter().map(|s| res(&s.0)).collect();
        let sigma = 1.4826 * median(&mut r)?;
        let thr = (3.0 * sigma).max(MIN_REJECT_PX);
        let before = sec.len();
        sec.retain(|s| res(&s.0) <= thr);
        if sec.len() < MIN_STATIONS {
            return None;
        }
        (c, dd) = fit_points(&pts_of(&sec))?;
        if sec.len() == before {
            break;
        }
    }
    let pts = pts_of(&sec);
    let nn = (-dd.1, dd.0);
    let ss: f64 = pts
        .iter()
        .map(|q| ((q.0 - c.0) * nn.0 + (q.1 - c.1) * nn.1).powi(2))
        .sum();
    let rms = (ss / pts.len() as f64).sqrt();
    if std::env::var_os("NOTELE_ANNOTATE_DEBUG_FIT").is_some() {
        let res: Vec<String> = pts
            .iter()
            .map(|q| {
                format!(
                    "{:.1}:{:+.3}",
                    (q.0 - c.0) * dd.0 + (q.1 - c.1) * dd.1,
                    (q.0 - c.0) * nn.0 + (q.1 - c.1) * nn.1
                )
            })
            .collect();
        eprintln!(
            "fit_line: len {len} p ({:.2},{:.2}) kept {}/{tried} width {med:.2} rms {rms:.3} residuals(along:across) {}",
            p.0,
            p.1,
            pts.len(),
            res.join(" ")
        );
    }
    // Quality gates: a clean stripe fits to a few hundredths of a pixel
    // over most of the window; anything else is refused, not guessed.
    if rms > MAX_FIT_RMS_PX || (pts.len() as f64) < MIN_KEPT_FRACTION * tried as f64 {
        return None;
    }
    let along: Vec<f64> = pts
        .iter()
        .map(|q| (q.0 - c.0) * dd.0 + (q.1 - c.1) * dd.1)
        .collect();
    let span = along
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &t| {
            (a.min(t), b.max(t))
        });
    let rise_px = median(&mut sec.iter().map(|s| s.1.rise).collect::<Vec<_>>())?;
    let skew_px = median(&mut sec.iter().map(|s| s.1.skew.abs()).collect::<Vec<_>>())?;
    let step_ratio = sec.iter().map(|s| s.1.step).fold(0.0, f64::max);
    Some(LineFit {
        p: c,
        d: dd,
        curv: 0.0,
        skew_px,
        step_ratio,
        width_px: med,
        stations: pts.len(),
        rms_px: rms,
        span,
        step,
        rise_px,
    })
}

/// Least squares `y = a + b x + c x^2` through `(x, y)` points (normal
/// equations by Cramer's rule); `None` when they do not fix a quadratic
/// (fewer than 3 distinct `x`).
fn quadratic_lsq(xy: &[(f64, f64)]) -> Option<(f64, f64, f64)> {
    if xy.len() < 3 {
        return None;
    }
    let s = |k: i32, m: i32| xy.iter().map(|p| p.0.powi(k) * p.1.powi(m)).sum::<f64>();
    let (s0, s1, s2, s3, s4) = (xy.len() as f64, s(1, 0), s(2, 0), s(3, 0), s(4, 0));
    let (t0, t1, t2) = (s(0, 1), s(1, 1), s(2, 1));
    let det3 = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let a = [[s0, s1, s2], [s1, s2, s3], [s2, s3, s4]];
    let dt = det3(a);
    // The scale of the determinant: (sum x^2)^3 at most, so this is a
    // relative test.
    if dt.abs() <= 1e-12 * (s2 * s2 * s2).max(1.0) {
        return None;
    }
    let col = |k: usize| {
        let mut m = a;
        for (r, t) in [t0, t1, t2].into_iter().enumerate() {
            m[r][k] = t;
        }
        det3(m) / dt
    };
    let q = (col(0), col(1), col(2));
    (q.0.is_finite() && q.1.is_finite() && q.2.is_finite()).then_some(q)
}

/// The curved half of `fit_line`: a quadratic through the cross-section
/// centres in the frame of `p` and `d` (`local_quadratic`), outliers
/// dropped by the same MAD rule, the same RMS and kept-fraction gates.
/// Returned at its point over `p` with the tangent there, so the fit's
/// `p` and `d` describe the curve where the window is centred.
fn fit_curve(
    p: (f64, f64),
    d: (f64, f64),
    mut sec: Vec<((f64, f64), Section)>,
    tried: usize,
    med: f64,
    step: f64,
) -> Option<LineFit> {
    let n = (-d.1, d.0);
    let xy = |q: &(f64, f64)| {
        let (x, y) = (q.0 - p.0, q.1 - p.1);
        (x * d.0 + y * d.1, -x * d.1 + y * d.0)
    };
    let fit = |sec: &[((f64, f64), Section)]| {
        quadratic_lsq(&sec.iter().map(|s| xy(&s.0)).collect::<Vec<_>>())
    };
    let mut q = fit(&sec)?;
    for _ in 0..6 {
        let res = |pt: &(f64, f64)| {
            let (x, y) = xy(pt);
            (y - (q.0 + q.1 * x + q.2 * x * x)).abs()
        };
        let mut r: Vec<f64> = sec.iter().map(|s| res(&s.0)).collect();
        let sigma = 1.4826 * median(&mut r)?;
        let thr = (3.0 * sigma).max(MIN_REJECT_PX);
        let before = sec.len();
        sec.retain(|s| res(&s.0) <= thr);
        if sec.len() < MIN_STATIONS {
            return None;
        }
        q = fit(&sec)?;
        if sec.len() == before {
            break;
        }
    }
    let (a, b, c) = q;
    let pts: Vec<(f64, f64)> = sec.iter().map(|s| s.0).collect();
    let ss: f64 = pts
        .iter()
        .map(|pt| {
            let (x, y) = xy(pt);
            (y - (a + b * x + c * x * x)).powi(2)
        })
        .sum();
    let rms = (ss / pts.len() as f64).sqrt();
    if rms > MAX_FIT_RMS_PX || (pts.len() as f64) < MIN_KEPT_FRACTION * tried as f64 {
        return None;
    }
    // Re-express at x = 0: the point (0, a), the tangent of slope b, and
    // the quadratic coefficient in that frame (half the curvature there).
    let l = b.hypot(1.0);
    let dd = ((d.0 + b * n.0) / l, (d.1 + b * n.1) / l);
    let curv = c / (l * l * l);
    let span = pts
        .iter()
        .map(|pt| xy(pt).0)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), t| {
            (lo.min(t), hi.max(t))
        });
    let rise_px = median(&mut sec.iter().map(|s| s.1.rise).collect::<Vec<_>>())?;
    let skew_px = median(&mut sec.iter().map(|s| s.1.skew.abs()).collect::<Vec<_>>())?;
    let step_ratio = sec.iter().map(|s| s.1.step).fold(0.0, f64::max);
    Some(LineFit {
        p: (p.0 + a * n.0, p.1 + a * n.1),
        d: dd,
        curv,
        skew_px,
        step_ratio,
        width_px: med,
        stations: pts.len(),
        rms_px: rms,
        span,
        step,
        rise_px,
    })
}

/// A line from a scan peak, fitted twice (the second pass with
/// cross-sections perpendicular to the first fit; for a curved marking,
/// along its tangent at the window's centre).
fn line_from_peak(
    img: &Luma,
    c: (f64, f64),
    r: f64,
    scan: &AngleScan,
    deg: usize,
    curved: bool,
) -> Option<LineFit> {
    let (score, off) = scan.best[deg];
    if score < MIN_CONTRAST {
        return None;
    }
    let d = dir_of(deg as f64);
    let p = (c.0 - off * d.1, c.1 + off * d.0);
    // Cross-sections reach out to 0.75 r on each side: a stripe up to
    // MAX_WIDTH_OF_RADIUS r wide then leaves at least 0.6 r of clean
    // background beyond each edge for the background estimate.
    let first = fit_line(img, p, d, r, 0.75 * r, None, curved)?;
    let second = fit_line(img, first.p, first.d, r, 0.75 * r, None, curved)?;
    // A stripe wider than the window allows is found at a larger radius.
    (second.width_px <= MAX_WIDTH_OF_RADIUS * r).then_some(second)
}

fn deg_of(d: (f64, f64)) -> usize {
    let a = d.1.atan2(d.0).to_degrees().rem_euclid(180.0);
    (a.round() as usize) % 180
}

/// The stripe width of the line through `p` with direction `d`, measured
/// there (`None` when no clean stripe is found).
fn width_at(img: &Luma, p: (f64, f64), d: (f64, f64)) -> Option<f64> {
    RADII[..2].iter().find_map(|&r| {
        fit_line(img, p, d, r, 0.75 * r, None, false)
            .map(|l| l.width_px)
            .filter(|&w| w <= MAX_WIDTH_OF_RADIUS * r)
    })
}

/// The line's width expected at `q` from its earlier samples: measured at
/// both, then interpolated along the line (perspective makes a line wider
/// where it is nearer).
fn expected_width(img: &Luma, h: &LineHint, d: (f64, f64), q: (f64, f64)) -> Option<f64> {
    let (wa, wb) = (width_at(img, h.a, d), width_at(img, h.b, d));
    let (Some(wa), Some(wb)) = (wa, wb) else {
        return wa.or(wb);
    };
    let ab = (h.b.0 - h.a.0, h.b.1 - h.a.1);
    let l2 = ab.0 * ab.0 + ab.1 * ab.1;
    if l2 < 1.0 {
        return Some(wa);
    }
    let t = (((q.0 - h.a.0) * ab.0 + (q.1 - h.a.1) * ab.1) / l2).clamp(-1.0, 2.0);
    Some((wa + t * (wb - wa)).max(wa.min(wb) * 0.5))
}

/// Other paint beside `line` near the click: a separate bump in a
/// cross-section at the click whose centre is within its own reach of the
/// click, so the click could have been meant for it (a numeral or a
/// region outline next to a yard line, a second line of a double
/// sideline). Returns how far that paint is from the click.
fn paint_beside(img: &Luma, line: &LineFit, click: (f64, f64)) -> Option<f64> {
    let n = line.normal();
    let foot = line.foot(click);
    let tc = line.distance(click);
    let span = 3.0 * reach(line.width_px) + line.width_px;
    let k = (span / PROFILE_STEP).round() as i64;
    let c = k as usize;
    let hw = ((line.width_px / 2.0 + 0.5) / PROFILE_STEP).round() as usize;
    for s in [-2.0, 0.0, 2.0] {
        let q = (foot.0 + s * line.d.0, foot.1 + s * line.d.1);
        let Some(f) = (-k..=k)
            .map(|i| {
                let t = i as f64 * PROFILE_STEP;
                img.at(q.0 + t * n.0, q.1 + t * n.1)
            })
            .collect::<Option<Vec<f64>>>()
        else {
            continue;
        };
        let Some(bg) = median(&mut f.clone()) else {
            continue;
        };
        let g: Vec<f64> = f.iter().map(|x| x - bg).collect();
        let Some((ip, p)) = (c.saturating_sub(hw)..=(c + hw).min(g.len() - 1))
            .map(|i| (i, g[i]))
            .max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            continue;
        };
        if p < MIN_CONTRAST {
            continue;
        }
        let thr = (BESIDE_RATIO * p).max(MIN_CONTRAST);
        for dir in [-1isize, 1] {
            let Some(edge) = fall(&g, ip, 0.5 * p, dir) else {
                continue;
            };
            let mut i = edge.round() as isize;
            let mut low = f64::INFINITY;
            while i + dir >= 0 && ((i + dir) as usize) < g.len() {
                i += dir;
                let gi = g[i as usize];
                low = low.min(gi);
                let prev = g[(i - dir) as usize];
                let next = g
                    .get((i + dir) as usize)
                    .copied()
                    .unwrap_or(f64::NEG_INFINITY);
                if gi < thr || gi < prev || gi < next || low > 0.5 * gi {
                    continue;
                }
                // A separate bump: its own half-maximum edges.
                let iu = i as usize;
                if let (Some(a), Some(b)) = (fall(&g, iu, 0.5 * gi, -1), fall(&g, iu, 0.5 * gi, 1))
                {
                    let tb = (0.5 * (a + b) - c as f64) * PROFILE_STEP;
                    let wb = (b - a) * PROFILE_STEP;
                    let dist = (tb - tc).abs();
                    if dist <= reach(wb) {
                        return Some(dist);
                    }
                }
                low = gi;
            }
        }
    }
    None
}

/// Another stripe within reach of the click: a peak of the scan other
/// than `line` that fits as a clean line of its own (at any angle,
/// parallel included), whose paint runs near the click and whose centre
/// line the click is within that stripe's reach of. The click could have
/// been meant for it, so a snap that has picked one of the two cannot be
/// trusted (a numeral edge or region outline beside a yard line, a
/// painted box side along it, a line crossing at a shallow angle).
/// `img` and `scan` are of one polarity, `line` was found in `own`: in
/// the other polarity (`own` false) every peak counts, the line itself
/// makes none there. `min` is the least peak score tried. Returns how far
/// that stripe is from the click, and the stripe.
fn rival_stripe(
    img: &Luma,
    click: (f64, f64),
    r: f64,
    scan: &AngleScan,
    line: &LineFit,
    min: f64,
    own: bool,
) -> Option<(f64, LineFit)> {
    let deg_l = deg_of(line.d);
    let foot = line.foot(click);
    let mut tried = 0;
    for (deg, off, _) in scan.peaks(min) {
        let d = dir_of(deg as f64);
        let p = (click.0 - off * d.1, click.1 + off * d.0);
        // The picked line's own peak and its shoulders.
        if own
            && angle_gap(deg, deg_l) <= SAME_LINE_DEG as usize
            && line.distance(p).abs() <= line.width_px / 2.0 + SAME_LINE_PX
        {
            continue;
        }
        tried += 1;
        if tried > MAX_RIVALS {
            break;
        }
        let Some(o) = fit_line(img, p, d, r, 0.75 * r, None, false)
            .and_then(|f| fit_line(img, f.p, f.d, r, 0.75 * r, None, false))
            .filter(|o| o.width_px <= MAX_WIDTH_OF_RADIUS * r)
        else {
            continue;
        };
        let cos = (o.d.0 * line.d.0 + o.d.1 * line.d.1).abs();
        if own && cos >= SAME_LINE_DEG.to_radians().cos() && o.distance(foot).abs() <= SAME_LINE_PX
        {
            continue; // converged onto the picked line
        }
        let dist = o.distance(click).abs();
        if dist <= reach(o.width_px) && gap(&o, o.foot(click)) <= o.step + EDGE_REACH_PX {
            return Some((dist, o));
        }
    }
    None
}

/// Paint within reach of the click that is not the picked stripe: points
/// of a disk of radius `reach(width)` around the click, farther from the
/// line than its half width plus its edge ramp, above half the stripe's
/// contrast over `bg`. Another stripe crossing at a shallow angle, an
/// outline merged with the line, a numeral or box touching it: the click
/// could mean either, so the snap is refused. Returns the nearest such
/// paint's distance from the click.
fn stray_paint(img: &Luma, line: &LineFit, click: (f64, f64), bg: f64) -> Option<f64> {
    let foot = line.foot(click);
    let mut on: Vec<f64> = (-4..=4)
        .filter_map(|s| {
            let s = f64::from(s) * 0.5;
            img.at(foot.0 + s * line.d.0, foot.1 + s * line.d.1)
        })
        .collect();
    let contrast = median(&mut on)? - bg;
    if contrast < MIN_CONTRAST {
        return None;
    }
    let reach_px = reach(line.width_px);
    let margin = line.width_px / 2.0 + line.rise_px.max(1.0);
    let k = (reach_px / STRAY_STEP_PX).ceil() as i64;
    let (mut count, mut nearest) = (0usize, f64::INFINITY);
    for a in -k..=k {
        for b in -k..=k {
            let (x, y) = (a as f64 * STRAY_STEP_PX, b as f64 * STRAY_STEP_PX);
            let dist = x.hypot(y);
            let q = (click.0 + x, click.1 + y);
            if dist > reach_px || line.distance(q).abs() <= margin {
                continue;
            }
            if img.at(q.0, q.1).is_some_and(|l| l - bg >= 0.5 * contrast) {
                count += 1;
                nearest = nearest.min(dist);
            }
        }
    }
    (count >= STRAY_MIN_POINTS).then_some(nearest)
}

/// Weak or smeared paint across the stripe at the click: how much the
/// ground beside the stripe (a strip `ACROSS_STRIP_PX` wide on each side,
/// clear of its edges) is raised near the click over the ground farther
/// along the same side, as a fraction of the stripe's contrast. Another
/// marking crossing or meeting the stripe here, smeared by camera motion
/// into a soft band or worn faint, raises it although it is too weak to
/// show as a stripe of its own (`rival_stripe`, the junction check) or as
/// paint above half contrast (`stray_paint`); the click may have been
/// meant for it. Near: within `reach(w) + 2` px of the click along the
/// line. Farther: two flanks, `ACROSS_LEN_PX / 2` to `ACROSS_LEN_PX` on
/// either side, each its median, and the higher of the two (so a shade
/// gradient along the line does not count). Returns the larger side.
fn paint_across(img: &Luma, line: &LineFit, click: (f64, f64)) -> Option<f64> {
    let n = line.normal();
    let foot = line.foot(click);
    // Along a curved fit (expressed at the foot of the click, see
    // `LineFit::recentred_at`) the stations follow the curve.
    let at = |s: f64, o: f64| {
        if line.curv == 0.0 {
            img.at(
                foot.0 + s * line.d.0 + o * n.0,
                foot.1 + s * line.d.1 + o * n.1,
            )
        } else {
            let pt = line.point_at(s);
            let nn = line.normal_at(s);
            img.at(pt.0 + o * nn.0, pt.1 + o * nn.1)
        }
    };
    let mut on: Vec<f64> = (-4..=4)
        .filter_map(|k| at(f64::from(k) * 0.5, 0.0))
        .collect();
    let on = median(&mut on)?;
    let o1 = line.width_px / 2.0 + line.rise_px.max(1.0) + 1.0;
    let near = reach(line.width_px) + 2.0;
    let len = ACROSS_LEN_PX.max(4.0 * near);
    let mut worst = f64::NEG_INFINITY;
    let mut ground_ref = f64::INFINITY;
    let mut sides = Vec::new();
    for side in [-1.0, 1.0] {
        // Ground per station along the line: the strip's mean.
        let ground = |s: f64| {
            let v: Vec<f64> = (0..=((ACROSS_STRIP_PX / 0.5) as i64))
                .filter_map(|k| at(s, side * (o1 + 0.5 * k as f64)))
                .collect();
            (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
        };
        let stations = |from: f64, to: f64| -> Vec<f64> {
            let k = (to - from).ceil() as i64;
            (0..=k).filter_map(|i| ground(from + i as f64)).collect()
        };
        let mut nearv = stations(-near, near);
        let mut fa = stations(-len, -len / 2.0);
        let mut fb = stations(len / 2.0, len);
        let (Some(nm), Some(a), Some(b)) = (median(&mut nearv), median(&mut fa), median(&mut fb))
        else {
            continue;
        };
        let far = a.max(b);
        ground_ref = ground_ref.min(far);
        sides.push((nm, far));
    }
    let contrast = on - ground_ref;
    if sides.is_empty() || contrast < MIN_CONTRAST {
        return None;
    }
    for (nm, far) in sides {
        worst = worst.max((nm - far) / contrast);
    }
    Some(worst)
}

/// The paint at the click must be the picked stripe's own: cross-sections
/// through the foot of the click (and 2 px either side) must find a clean
/// stripe of the line's width, centred on it. Where the line runs into
/// other paint at the click (a box or numeral touching it), they find the
/// merged paint, and the snap is refused. Returns what was found.
fn click_section_mismatch(img: &Luma, line: &LineFit, click: (f64, f64), r: f64) -> Option<String> {
    let n = line.normal();
    let foot = line.foot(click);
    for s in [-2.0, 0.0, 2.0] {
        let q = (foot.0 + s * line.d.0, foot.1 + s * line.d.1);
        let Some(x) = cross_section(img, q, n, 0.75 * r) else {
            return Some("no clean stripe".into());
        };
        if (x.w - line.width_px).abs() > (WIDTH_TOLERANCE * line.width_px).max(1.0)
            || x.t.abs() > CLICK_SECTION_PX
        {
            return Some(format!(
                "paint {:.1} px wide centred {:.1} px off the line",
                x.w, x.t
            ));
        }
    }
    None
}

/// The sharp stripe through an earlier sample `e` of a line, measured
/// again there with its direction searched only within `HINT_WINDOW_DEG`
/// of `d` (the stripe the new sample is on; for a curved marking, the
/// direction the stripe was followed to `e` in): the first radius that
/// fits one, as `snap_line` does, in the polarity of `img`. `None` when
/// no stripe running that way fits there, or it is smeared.
fn stripe_at(img: &Luma, e: (f64, f64), d: (f64, f64), curved: bool) -> Option<LineFit> {
    let want = (deg_of(d), HINT_WINDOW_DEG);
    for r in RADII {
        let bg = img.median_around(e, r)?;
        let [scan, _] = scan(img, e, r, bg);
        let Some(deg) = scan.peak(Some(want), None) else {
            continue;
        };
        if let Some(l) = line_from_peak(img, e, r, &scan, deg, curved) {
            let l = l.recentred_at(e);
            return (l.distance(e).abs() <= reach(l.width_px) && l.rise_px <= MAX_RISE_PX)
                .then_some(l);
        }
    }
    None
}

/// Whether a new line sample `q` (on `line`, the stripe fitted at the
/// click) and the line's earlier samples (`h`: the first and the last)
/// lie on one stripe, checked both ways. For each earlier sample `e`:
///
/// - the stripe through `e` is measured again there (`stripe_at`, along
///   the new stripe's direction): it must be found, sharp, with `e` on its
///   centre line (within `ON_STRIPE_PX`);
/// - each of the two stripes, the one at `e` and the one at `q`, must run
///   within `DIR_TOLERANCE_DEG` of the chord from `e` to `q` (chords of at
///   least `MIN_CHORD_PX`);
/// - the two samples must lie on one smooth stripe to a fraction of a
///   pixel: with `a` and `b` the signed angles of the two stripes from the
///   chord, `c (a + b) / 2` is how far apart across the stripe the two
///   samples are (a sample moved `x` across a straight stripe makes it
///   `x`). A stripe of constant curvature (a circular arc, or a parabola)
///   gives 0, whatever its curvature: its tangents at the two ends turn
///   from the chord by equal and opposite angles. What is left is the
///   change of curvature along the stripe; it must stay within
///   `AGREE_PX + min(BEND_K c^3, BEND_CAP_PX)`.
///
/// Returns why they disagree.
fn disagreement(img: &Luma, line: &LineFit, q: (f64, f64), h: &LineHint) -> Option<String> {
    let mut earlier = vec![h.a];
    if (h.b.0 - h.a.0).hypot(h.b.1 - h.a.1) > SAME_SPOT_PX {
        earlier.push(h.b);
    }
    for e in earlier {
        let (x, y) = (q.0 - e.0, q.1 - e.1);
        let c = x.hypot(y);
        if c <= SAME_SPOT_PX {
            continue;
        }
        let u = (x / c, y / c);
        let Some(own) = stripe_at(img, e, line.d, false) else {
            return Some(format!(
                "at this line's earlier sample {c:.0} px away no sharp stripe runs this way, so the two are not on one stripe (one may be on other paint); click on the line itself, or undo the earlier sample"
            ));
        };
        let on = own.distance(e).abs();
        if on > ON_STRIPE_PX {
            return Some(format!(
                "this line's earlier sample {c:.0} px away is {on:.2} px off the centre of the stripe that runs this way there (it may be on other paint); undo it and click on the line itself"
            ));
        }
        // Signed angle of a stripe direction from the chord.
        let from_chord = |d: (f64, f64)| {
            let d = if d.0 * u.0 + d.1 * u.1 < 0.0 {
                (-d.0, -d.1)
            } else {
                d
            };
            (u.0 * d.1 - u.1 * d.0).atan2(u.0 * d.0 + u.1 * d.1)
        };
        let (ae, aq) = (from_chord(own.d), from_chord(line.d));
        if c >= MIN_CHORD_PX {
            let worst = ae.abs().max(aq.abs()).to_degrees();
            if worst > DIR_TOLERANCE_DEG {
                return Some(format!(
                    "the stripe {} runs {worst:.0} deg off the direction between this sample and the line's earlier one {c:.0} px away (other paint?); click on the line itself",
                    if ae.abs() > aq.abs() {
                        "at the earlier sample"
                    } else {
                        "here"
                    }
                ));
            }
        }
        match follow(img, line.width_px, q, line.d, 0.0, e) {
            Err(why) => {
                return Some(format!(
                    "this line cannot be followed from here to its earlier sample {c:.0} px away ({why}), so the two are not known to be on one stripe; place the samples where the line runs clear between them"
                ));
            }
            Ok((across, _)) => {
                if across > AGREE_PX {
                    return Some(format!(
                        "followed along the stripe from here, this line's earlier sample {c:.0} px away is {across:.2} px off its centre, so one of the two is not on the line; click on the line itself, or undo the earlier sample"
                    ));
                }
            }
        }
    }
    None
}

/// `disagreement` for a curved marking (card M2-13a): the stripe is
/// followed from the new sample `q` (on `line`, expressed at `q`) to each
/// earlier sample first, since its direction at the earlier sample is not
/// known until it has been followed there; the earlier sample must lie
/// within `AGREE_PX` of the followed centre line, a sharp stripe running
/// the followed way must pass through it within `ON_STRIPE_PX`, and the
/// new stripe's width must lie within the widths at the earlier samples
/// (with `WIDTH_TOLERANCE`). The chord-direction check of a straight
/// line does not apply: a curved stripe's tangents leave the chord by
/// design, and the follow check is what holds the samples to one
/// stripe.
fn curved_disagreement(img: &Luma, line: &LineFit, q: (f64, f64), h: &LineHint) -> Option<String> {
    let mut earlier = vec![h.a];
    if (h.b.0 - h.a.0).hypot(h.b.1 - h.a.1) > SAME_SPOT_PX {
        earlier.push(h.b);
    }
    let mut widths = Vec::new();
    for e in earlier {
        let c = (q.0 - e.0).hypot(q.1 - e.1);
        if c <= SAME_SPOT_PX {
            continue;
        }
        let (across, d_e) = match follow(img, line.width_px, q, line.d, line.curv, e) {
            Ok(x) => x,
            Err(why) => {
                return Some(format!(
                    "this line cannot be followed from here to its earlier sample {c:.0} px away ({why}), so the two are not known to be on one stripe; place the samples where the line runs clear between them"
                ));
            }
        };
        if across > AGREE_PX {
            return Some(format!(
                "followed along the stripe from here, this line's earlier sample {c:.0} px away is {across:.2} px off its centre, so one of the two is not on the line; click on the line itself, or undo the earlier sample"
            ));
        }
        let Some(own) = stripe_at(img, e, d_e, true) else {
            return Some(format!(
                "at this line's earlier sample {c:.0} px away no sharp stripe runs the followed way, so the two are not on one stripe (one may be on other paint); click on the line itself, or undo the earlier sample"
            ));
        };
        let on = own.distance(e).abs();
        if on > ON_STRIPE_PX {
            return Some(format!(
                "this line's earlier sample {c:.0} px away is {on:.2} px off the centre of the stripe that runs there (it may be on other paint); undo it and click on the line itself"
            ));
        }
        widths.push(own.width_px);
    }
    if let (Some(lo), Some(hi)) = (
        widths.iter().copied().reduce(f64::min),
        widths.iter().copied().reduce(f64::max),
    ) {
        let want = line.width_px.clamp(lo, hi);
        if (line.width_px - want).abs() > (WIDTH_TOLERANCE * want).max(1.0) {
            return Some(format!(
                "the stripe here is {:.1} px wide but this line is {want:.1} px at its other samples (other paint?); click on the line itself",
                line.width_px
            ));
        }
    }
    None
}

/// A quadratic `y = a + b x + c x^2` fitted to points in the frame of
/// origin `o` and unit direction `d` (`x` along `d`, `y` to its left);
/// with fewer than `3` points or under `FOLLOW_CURVE_SPAN_PX` of spread
/// along `d` the bend is `prior` (0: a straight line) and only `a` and
/// `b` are fitted; constant with one point.
fn local_quadratic(
    pts: &[(f64, f64)],
    o: (f64, f64),
    d: (f64, f64),
    prior: f64,
) -> (f64, f64, f64) {
    let xy: Vec<(f64, f64)> = pts
        .iter()
        .map(|p| {
            let (x, y) = (p.0 - o.0, p.1 - o.1);
            (x * d.0 + y * d.1, -x * d.1 + y * d.0)
        })
        .collect();
    let n = xy.len();
    let (lo, hi) = xy
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| {
            (a.min(p.0), b.max(p.0))
        });
    let spread = hi - lo;
    // Normal equations, solved by Cramer's rule.
    let s = |k: i32, m: i32| xy.iter().map(|p| p.0.powi(k) * p.1.powi(m)).sum::<f64>();
    if n >= 3 && spread >= FOLLOW_CURVE_SPAN_PX {
        let (s0, s1, s2, s3, s4) = (n as f64, s(1, 0), s(2, 0), s(3, 0), s(4, 0));
        let (t0, t1, t2) = (s(0, 1), s(1, 1), s(2, 1));
        let det3 = |m: [[f64; 3]; 3]| {
            m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
                - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
        };
        let a = [[s0, s1, s2], [s1, s2, s3], [s2, s3, s4]];
        let dt = det3(a);
        if dt.abs() > 1e-12 {
            let col = |k: usize| {
                let mut m = a;
                for (r, t) in [t0, t1, t2].into_iter().enumerate() {
                    m[r][k] = t;
                }
                det3(m) / dt
            };
            return (col(0), col(1), col(2));
        }
    }
    // The bend fixed at `prior`: a straight fit of `y - prior x^2`.
    let xy: Vec<(f64, f64)> = xy.iter().map(|p| (p.0, p.1 - prior * p.0 * p.0)).collect();
    let s = |k: i32, m: i32| xy.iter().map(|p| p.0.powi(k) * p.1.powi(m)).sum::<f64>();
    if n >= 2 && spread > 0.0 {
        let (s0, s1, s2) = (n as f64, s(1, 0), s(2, 0));
        let (t0, t1) = (s(0, 1), s(1, 1));
        let dt = s0 * s2 - s1 * s1;
        if dt.abs() > 1e-12 {
            return ((t0 * s2 - s1 * t1) / dt, (s0 * t1 - s1 * t0) / dt, prior);
        }
    }
    (
        xy.iter().map(|p| p.1).sum::<f64>() / n.max(1) as f64,
        0.0,
        prior,
    )
}

/// Follows a stripe of width `width` from the new sample `q`, where it
/// runs along `dq`, to an earlier sample `e`: a cross-section every
/// `FOLLOW_STEP_PX`, where the stripe is predicted from its last
/// `FOLLOW_FIT_PX` of centres (a quadratic, so it follows the bend of a
/// crowned field, a distorting lens or a court's arc), taken when it is
/// a clean stripe of the line's width within `FOLLOW_JUMP_PX` of the
/// prediction. A stretch of up to `FOLLOW_GAP_PX` with no such section (a
/// crossing marking, a player, a worn patch) is bridged by the
/// prediction; a longer one stops it. `curv` is the bend of the fit at
/// `q` (its quadratic coefficient, 0 for a straight fit): until the
/// centres span enough for a quadratic of their own, the prediction
/// bends by it, so a tight arc is not lost at the first step. Returns
/// how far `e` is across the stripe from the followed centre line where
/// it passes `e`, and the direction the stripe runs in there, or why the
/// stripe could not be followed.
fn follow(
    img: &Luma,
    width: f64,
    q: (f64, f64),
    dq: (f64, f64),
    curv: f64,
    e: (f64, f64),
) -> Result<(f64, (f64, f64)), String> {
    let along_e = (e.0 - q.0) * dq.0 + (e.1 - q.1) * dq.1;
    let d0 = if along_e >= 0.0 { dq } else { (-dq.0, -dq.1) };
    // Going back along the fit, its left-hand normal flips with the
    // direction, and so does the sign of the bend.
    let prior = if along_e >= 0.0 { curv } else { -curv };
    let mut w = width;
    let mut pts: Vec<(f64, f64)> = vec![q];
    let mut last = q;
    let mut d = d0;
    let mut gap = 0.0;
    let mut travelled = 0.0;
    // The bend in force: the fit's at first, then each free quadratic's.
    let mut bend = prior;
    loop {
        // The local model: a quadratic through the recent centres, in the
        // frame of the last one and the current direction. On a tight
        // bend (a court's arc near the camera) the stretch is shortened to
        // `FOLLOW_BEND_FRACTION` of the radius of curvature, where a
        // quadratic still describes a circle to a small fraction of a
        // pixel; a straight or gently bent stripe keeps the full stretch.
        let radius = 0.5 / bend.abs().max(1e-12);
        let stretch = FOLLOW_FIT_PX.min((FOLLOW_BEND_FRACTION * radius).max(FOLLOW_CURVE_SPAN_PX));
        let recent: Vec<(f64, f64)> = pts
            .iter()
            .copied()
            .filter(|p| (p.0 - last.0).hypot(p.1 - last.1) <= stretch)
            .collect();
        let (a, b, c) = local_quadratic(&recent, last, d, bend);
        bend = c;
        let n = (-d.1, d.0);
        let y_at = |x: f64| a + b * x + c * x * x;
        let point = |x: f64| {
            let y = y_at(x);
            (last.0 + x * d.0 + y * n.0, last.1 + x * d.1 + y * n.1)
        };
        let normal_at = |x: f64| {
            let slope = b + 2.0 * c * x;
            let l = slope.hypot(1.0);
            ((-slope * d.0 + n.0) / l, (-slope * d.1 + n.1) / l)
        };
        let rem = (e.0 - last.0) * d.0 + (e.1 - last.1) * d.1;
        let x = (gap + FOLLOW_STEP_PX).min(rem.max(0.0));
        let at_e = x >= rem - 1e-9;
        let p = point(x);
        let np = normal_at(x);
        let half = 1.5 * w + 6.0;
        let sec = cross_section(img, p, np, half).filter(|s| {
            (s.w - w).abs() <= (WIDTH_TOLERANCE * w).max(1.0) && s.t.abs() <= FOLLOW_JUMP_PX
        });
        if std::env::var_os("NOTELE_ANNOTATE_DEBUG_FOLLOW").is_some() {
            eprintln!(
                "follow: last ({:.2},{:.2}) d ({:.3},{:.3}) model a {a:.3} b {b:.3} c {c:.5} n {} x {x:.1} rem {rem:.1} at_e {at_e} p ({:.2},{:.2}) sec {:?}",
                last.0,
                last.1,
                d.0,
                d.1,
                recent.len(),
                p.0,
                p.1,
                sec.map(|s| (s.t, s.w))
            );
        }
        if at_e {
            // Across distance of e from the followed line, at e, and the
            // tangent of the model there.
            let (centre, nrm) = match sec {
                Some(s) => ((p.0 + s.t * np.0, p.1 + s.t * np.1), np),
                None if gap + x <= FOLLOW_GAP_PX => (p, np),
                None => return Err(format!("no clean stripe over the last {:.0} px", gap + x)),
            };
            let d_e = (nrm.1, -nrm.0);
            return Ok((
                ((e.0 - centre.0) * nrm.0 + (e.1 - centre.1) * nrm.1).abs(),
                d_e,
            ));
        }
        match sec {
            Some(s) => {
                let cpt = (p.0 + s.t * np.0, p.1 + s.t * np.1);
                // The new direction: the tangent of the model at x.
                let slope = b + 2.0 * c * x;
                let l = slope.hypot(1.0);
                d = ((d.0 + slope * n.0) / l, (d.1 + slope * n.1) / l);
                travelled += (cpt.0 - last.0).hypot(cpt.1 - last.1);
                pts.push(cpt);
                last = cpt;
                gap = 0.0;
                w += 0.3 * (s.w - w);
            }
            None => {
                gap = x;
                if gap > FOLLOW_GAP_PX {
                    return Err(format!(
                        "no clean stripe for over {FOLLOW_GAP_PX:.0} px, {:.0} px from here",
                        travelled + gap
                    ));
                }
            }
        }
    }
}

/// A stripe located near a click in one polarity: the radius it was
/// found at, the background there, the scans of both polarities at that
/// radius, its scan peak and the fit.
struct Found {
    pol: Polarity,
    r: f64,
    /// Background of the polarity's own image at `r`.
    bg: f64,
    scans: [AngleScan; 2],
    deg: usize,
    line: LineFit,
}

impl Found {
    fn within_reach(&self, click: (f64, f64)) -> bool {
        self.line.distance(click).abs() <= reach(self.line.width_px)
    }
}

/// Whether `img` has any sample within `NEAR_LEN_PX` of the click, along
/// eight rays, at `NEAR_RATIO` of `MIN_CONTRAST` or more above `bg`: a
/// band of this polarity that could be within reach of the click (its
/// centre line within `reach` of it, its width at most `MAX_WIDTH_OF_
/// RADIUS` of the largest radius, its contrast at least `MIN_CONTRAST`)
/// is crossed by one of the rays well within this length, at a level
/// well above this. False means no such band, so the search for this
/// polarity can stop; true only costs the search.
fn paint_of_polarity_near(img: &Luma, click: (f64, f64), bg: f64) -> bool {
    let level = bg + NEAR_RATIO * MIN_CONTRAST;
    let n = (NEAR_LEN_PX / 0.5) as i64;
    for deg in [0.0, 45.0, 90.0, 135.0] {
        let d = dir_of(deg);
        for k in -n..=n {
            let t = k as f64 * 0.5;
            if img
                .at(click.0 + t * d.0, click.1 + t * d.1)
                .is_some_and(|x| x >= level)
            {
                return true;
            }
        }
    }
    false
}

/// See `paint_of_polarity_near`: the rays' half length (the largest
/// reach, about 21 px, plus half the widest stripe, 19 px, with room),
/// and the fraction of `MIN_CONTRAST` a sample must reach.
const NEAR_LEN_PX: f64 = 48.0;
const NEAR_RATIO: f64 = 0.5;

/// The stripe nearest the click in each polarity: at each radius in turn
/// the best scan direction (within the hint's window when there is one)
/// is fitted, and the first radius at which a fit lies within the radius
/// of the click is that polarity's answer, as `snap_line` has always
/// done for light paint. Both polarities are searched over every radius,
/// so a dark band near a light line (or the other way round) is seen
/// whatever its width; once one polarity has its stripe, the other is
/// searched on only while `paint_of_polarity_near` says it could have
/// one.
fn locate_line(
    pair: &Pair<'_>,
    click: (f64, f64),
    hint_deg: Option<(usize, usize)>,
    curved: bool,
) -> [Option<Found>; 2] {
    let mut found: [Option<Found>; 2] = [None, None];
    for r in RADII {
        let Some(bg_light) = pair.light.median_around(click, r) else {
            break;
        };
        let scans = scan(pair.light, click, r, bg_light);
        for pol in [Polarity::Light, Polarity::Dark] {
            let k = pol.index();
            if found[k].is_some() {
                continue;
            }
            let Some(deg) = scans[k].peak(hint_deg, None) else {
                continue;
            };
            if let Some(line) = line_from_peak(pair.img(pol), click, r, &scans[k], deg, curved)
                && line.distance(click).abs() <= r
            {
                found[k] = Some(Found {
                    pol,
                    r,
                    bg: Pair::bg(pol, bg_light),
                    scans: scans.clone(),
                    deg,
                    line: line.recentred_at(click),
                });
            }
        }
        match &found {
            [Some(_), Some(_)] => break,
            [Some(_), None] | [None, Some(_)] => {
                let other = if found[0].is_some() {
                    Polarity::Dark
                } else {
                    Polarity::Light
                };
                if !paint_of_polarity_near(pair.img(other), click, Pair::bg(other, bg_light)) {
                    break;
                }
            }
            [None, None] => {}
        }
    }
    found
}

/// The checks of a located stripe against the click, the line's earlier
/// samples and the paint around: every refusal of docs/DECISIONS.md D-028,
/// plus the other polarity's paint (card M2-13a). `hint_deg` is the
/// direction window the stripe was searched in (none for a curved
/// marking, so the ambiguity check applies).
fn judge_line(
    pair: &Pair<'_>,
    f: &Found,
    click: (f64, f64),
    hint: Option<&LineHint>,
    hint_deg: Option<(usize, usize)>,
    curved: bool,
) -> Result<Snapped, String> {
    let img = pair.img(f.pol);
    let other_img = pair.img(f.pol.other());
    let scan = &f.scans[f.pol.index()];
    let other_scan = &f.scans[f.pol.other().index()];
    let (r, bg, deg, line) = (f.r, f.bg, f.deg, &f.line);
    let dist = line.distance(click).abs();
    // With no direction hint, a second stripe through the window at a
    // clearly different angle makes the pick ambiguous: refuse when it
    // fits as a clean line on its own near the click, or when it scores
    // about as high as the picked one (a junction, where neither fits
    // cleanly past the other).
    let other = scan.peak(None, Some((deg, MIN_CROSSING_DEG.round() as usize)));
    if hint_deg.is_none()
        && let Some(other) = other
        && scan.best[other].0 >= AMBIGUOUS_RATIO * scan.best[deg].0
    {
        let near_equal = scan.best[other].0 >= NEAR_EQUAL_RATIO * scan.best[deg].0
            && scan.valley(deg, other) <= SEPARATE_VALLEY_RATIO * scan.best[other].0;
        let clean = line_from_peak(img, click, r, scan, other, curved).is_some_and(|o| {
            (o.d.0 * line.d.0 + o.d.1 * line.d.1).abs() < MIN_CROSSING_DEG.to_radians().cos()
                && o.distance(click).abs() <= r / 2.0
        });
        if clean || near_equal {
            return Err("two stripes cross or meet near the click; click on the line farther from other paint".into());
        }
    }
    if dist > reach(line.width_px) {
        return Err(format!(
            "the nearest stripe is {dist:.1} px from the click; click on the paint (zoom in), or turn snap off"
        ));
    }
    if off_middle(line, dist) {
        return Err(format!(
            "the click is {dist:.1} px from the middle of a {:.0} px wide band, nearer its edge than its middle: the band may be a painted area and the line meant may run along its edge; click in the middle of the line, or turn snap off",
            line.width_px
        ));
    }
    if curved && line.width_px > PAINTED_AREA_PX && line.step_ratio > EDGE_STEP_RATIO {
        return Err(format!(
            "the stripe here is {:.0} px wide with ground {:.1} times its contrast different on its two sides: more likely a painted area than this arc, and an arc painted on it in the same colour would not show; click the arc where it runs on plain ground, or turn snap off",
            line.width_px, line.step_ratio
        ));
    }
    if line.rise_px > MAX_RISE_PX {
        return Err(format!(
            "the stripe is smeared here (edges rise over {:.1} px; motion blur?), so its centre is not sharp; pick a still frame, or turn snap off",
            line.rise_px
        ));
    }
    if let Some(h) = hint {
        if curved {
            if let Some(why) = curved_disagreement(img, line, line.foot(click), h) {
                return Err(why);
            }
        } else {
            let d = h.dir().unwrap_or(line.d);
            if let Some(want) = expected_width(img, h, d, click)
                && (line.width_px - want).abs() > (WIDTH_TOLERANCE * want).max(1.0)
            {
                return Err(format!(
                    "the stripe here is {:.1} px wide but this line is {want:.1} px at its other samples (other paint?); click on the line itself",
                    line.width_px
                ));
            }
            // The earlier samples must lie on this stripe, checked both
            // ways (`disagreement`).
            if let Some(why) = disagreement(img, line, line.foot(click), h) {
                return Err(why);
            }
        }
    }
    if let Some(o) = paint_beside(img, line, click) {
        return Err(format!(
            "other paint runs beside the line {o:.1} px from the click, so the click could mean either; click on the line away from other paint"
        ));
    }
    let own_score = scan.best[deg_of(line.d)].0;
    let min = (BESIDE_RATIO * own_score).max(MIN_CONTRAST);
    if let Some((o, _)) = rival_stripe(img, click, r, scan, line, min, true) {
        return Err(format!(
            "another stripe runs beside or across the line {o:.1} px from the click, so the click could mean either; click on the line away from other paint"
        ));
    }
    // The other polarity: paint darker than the ground beside or across a
    // light line, or lighter beside a dark one.
    if let Some((o, _)) = rival_stripe(other_img, click, r, other_scan, line, min, false) {
        return Err(format!(
            "a stripe {} than the ground runs beside or across this {} line {o:.1} px from the click, so the click could mean either; click on the line away from other paint",
            f.pol.other().adjective(),
            f.pol.name()
        ));
    }
    if let Some(what) = click_section_mismatch(img, line, click, r) {
        return Err(format!(
            "at the click the line runs into other paint ({what}; the line is {:.1} px wide), so the click could mean either; click on the line away from other paint",
            line.width_px
        ));
    }
    if let Some(o) = stray_paint(img, line, click, bg) {
        return Err(format!(
            "other paint lies {o:.1} px from the click, off the line, so the click could mean either; click on the line away from other paint"
        ));
    }
    if let Some(x) = paint_across(img, line, click)
        && x > ACROSS_RATIO
    {
        return Err(format!(
            "faint or smeared paint crosses or meets the line at the click (the ground beside it is {:.0} % of the line's contrast brighter here than farther along), so the click could mean either; click on the line away from other paint, or pick a still frame",
            100.0 * x
        ));
    }
    let (u, v) = line.foot(click);
    let bend = if curved {
        format!("; curvature radius {:.0} px", line.radius_px())
    } else {
        String::new()
    };
    Ok(Snapped {
        u,
        v,
        detail: format!(
            "line ({} paint): moved {dist:.2} px; width {:.1} px; edge rise {:.1} px; skew {:.2} px; step {:.2}; {} sections, rms {:.2} px{bend}",
            f.pol.name(),
            line.width_px,
            line.rise_px,
            line.skew_px,
            line.step_ratio,
            line.stations,
            line.rms_px
        ),
    })
}

/// Snaps a click onto the centre line of the stripe under it. `hint` is
/// where the same line was sampled before on this frame (one sample, or
/// the first and last): its direction keeps a nearby crossing line from
/// being picked, and the line's width and direction there must match.
/// `curved`: the marking is an arc (card M2-13a), fitted locally as a
/// quadratic, searched with no direction hint (an arc's direction at the
/// click is not its chord's), and checked against its earlier samples by
/// following the stripe.
///
/// The click is read in both polarities (light paint on the luma, dark
/// paint on the mirrored luma): the polarity whose stripe is within reach
/// of the click is taken; both within reach is refused
/// (`UNCLEAR_POLARITY`); neither, and the nearer is reported as too far.
pub fn snap_line(
    img: &Luma,
    click: (f64, f64),
    hint: Option<LineHint>,
    curved: bool,
) -> Result<Snapped, String> {
    let pair = Pair::new(img);
    let hint_dir = hint.as_ref().and_then(LineHint::dir);
    let hint_deg = if curved {
        None
    } else {
        hint_dir.map(|d| (deg_of(d), HINT_WINDOW_DEG))
    };
    let [light, dark] = locate_line(&pair, click, hint_deg, curved);
    let pick = match (light, dark) {
        (Some(l), Some(d)) => match (l.within_reach(click), d.within_reach(click)) {
            (true, true) => return Err(UNCLEAR_POLARITY.into()),
            (true, false) => l,
            (false, true) => d,
            (false, false) => {
                if l.line.distance(click).abs() <= d.line.distance(click).abs() {
                    l
                } else {
                    d
                }
            }
        },
        (Some(f), None) | (None, Some(f)) => f,
        (None, None) => {
            return Err(
                "no stripe found under the click (zoom in and click on the paint, or turn snap off)"
                    .into(),
            );
        }
    };
    judge_line(&pair, &pick, click, hint.as_ref(), hint_deg, curved)
}

/// Whether two straight fits describe one stripe: within `SAME_LINE_DEG`
/// of each other, each one's point within the other's half width plus
/// `SAME_LINE_PX` of its centre line.
fn same_stripe(x: &LineFit, y: &LineFit) -> bool {
    let cos = (x.d.0 * y.d.0 + x.d.1 * y.d.1).abs();
    cos >= SAME_LINE_DEG.to_radians().cos()
        && y.distance(x.p).abs() <= y.width_px / 2.0 + SAME_LINE_PX
        && x.distance(y.p).abs() <= x.width_px / 2.0 + SAME_LINE_PX
}

/// Intersection of two fits: of their tangent lines at `p`, refined for
/// curved fits by Newton's method along `a` until the point lies on `b`
/// (within 1e-6 px).
fn intersect(a: &LineFit, b: &LineFit) -> Option<(f64, f64)> {
    let den = a.d.0 * b.d.1 - a.d.1 * b.d.0;
    if den.abs() < 1e-9 {
        return None;
    }
    let w = (b.p.0 - a.p.0, b.p.1 - a.p.1);
    let mut t = (w.0 * b.d.1 - w.1 * b.d.0) / den;
    if a.curv == 0.0 && b.curv == 0.0 {
        return Some((a.p.0 + t * a.d.0, a.p.1 + t * a.d.1));
    }
    for _ in 0..30 {
        let pt = a.point_at(t);
        let g = b.distance(pt);
        if g.abs() < 1e-6 {
            return Some(pt);
        }
        // dg/dt = tangent of a . normal of b at the foot.
        let ta = a.tangent_at(t);
        let nb = b.normal_at(b.param_of(pt));
        let dg = ta.0 * nb.0 + ta.1 * nb.1;
        if dg.abs() < 1e-9 {
            return None;
        }
        t -= g / dg;
        if !t.is_finite() {
            return None;
        }
    }
    None
}

/// How far `x` lies beyond the kept cross-sections of `l`, along it.
fn gap(l: &LineFit, x: (f64, f64)) -> f64 {
    let t = l.param_of(x);
    (l.span.0 - t).max(t - l.span.1).max(0.0)
}

/// Snaps a click to the crossing of the two stripes under it (their
/// centre lines, extended where paint stops short). Each stripe is read
/// in its own polarity (card M2-13a: a dark boundary line crossed by a
/// light lane line): the two strongest directions over both polarities,
/// at least `MIN_CROSSING_DEG` apart. A stripe of the other polarity
/// running near either of the two within reach of the click is refused,
/// as in `snap_line`. `curved`: one of the two markings is an arc, so
/// both stripes are fitted as quadratics (a straight one fits with no
/// bend) and intersected as curves; the snap cannot tell which of the
/// two found is the arc.
pub fn snap_crossing(img: &Luma, click: (f64, f64), curved: bool) -> Result<Snapped, String> {
    let pair = Pair::new(img);
    let mut why = "no two stripes found under the click";
    for r in RADII {
        let Some(bg_light) = pair.light.median_around(click, r) else {
            break;
        };
        let scans = scan(pair.light, click, r, bg_light);
        // In each polarity its strongest direction (optionally away from
        // another) fitted as a stripe, as the light-only snap did; of the
        // polarities whose direction fits, the stronger. A polarity whose
        // top direction is no stripe (the edge of a coloured fill in the
        // dark polarity) is simply absent at this radius.
        let best = |avoid: Option<(usize, usize)>| -> Option<(Polarity, usize, LineFit)> {
            [Polarity::Light, Polarity::Dark]
                .into_iter()
                .filter_map(|pol| {
                    let deg = scans[pol.index()].peak(None, avoid)?;
                    let l =
                        line_from_peak(pair.img(pol), click, r, &scans[pol.index()], deg, curved)?;
                    Some((pol, deg, l))
                })
                .max_by(|x, y| {
                    scans[x.0.index()].best[x.1]
                        .0
                        .total_cmp(&scans[y.0.index()].best[y.1].0)
                })
        };
        let first = best(None);
        if std::env::var_os("NOTELE_ANNOTATE_DEBUG_FIT").is_some() {
            eprintln!(
                "snap_crossing r {r}: light top {:?} dark top {:?} first {:?}",
                scans[0].peak(None, None).map(|d| (d, scans[0].best[d])),
                scans[1].peak(None, None).map(|d| (d, scans[1].best[d])),
                first
                    .as_ref()
                    .map(|(p, d, l)| (*p, *d, l.width_px, l.rms_px))
            );
        }
        let Some((p1, d1, a)) = first else {
            continue;
        };
        let away = (d1, MIN_CROSSING_DEG.round() as usize);
        let second = best(Some(away));
        if std::env::var_os("NOTELE_ANNOTATE_DEBUG_FIT").is_some() {
            eprintln!(
                "snap_crossing r {r}: second {:?} (light away {:?} dark away {:?})",
                second
                    .as_ref()
                    .map(|(p, d, l)| (*p, *d, l.width_px, l.rms_px)),
                scans[0]
                    .peak(None, Some(away))
                    .map(|d| (d, scans[0].best[d])),
                scans[1]
                    .peak(None, Some(away))
                    .map(|d| (d, scans[1].best[d]))
            );
        }
        let Some((p2, d2, b)) = second else {
            continue;
        };
        let cos = (a.d.0 * b.d.0 + a.d.1 * b.d.1).abs();
        if cos > MIN_CROSSING_DEG.to_radians().cos() {
            why = "the two stripes found are nearly parallel";
            continue;
        }
        let Some(x) = intersect(&a, &b) else { continue };
        // At the crossing itself for a curved fit (the angle and the zone
        // below use the tangents there).
        let (a, b) = (a.recentred_at(x), b.recentred_at(x));
        let cos = (a.d.0 * b.d.0 + a.d.1 * b.d.1).abs();
        let dist = (x.0 - click.0).hypot(x.1 - click.1);
        if dist > r {
            why = "the stripes found cross too far from the click";
            continue;
        }
        if dist > reach(a.width_px.max(b.width_px)) {
            return Err(format!(
                "the crossing found is {dist:.1} px from the click; click on the crossing itself (zoom in), or turn snap off"
            ));
        }
        for l in [&a, &b] {
            let off = l.distance(click).abs();
            if off_middle(l, off) {
                return Err(format!(
                    "the click is {off:.1} px from the middle of a {:.0} px wide band of the crossing, nearer its edge than its middle: the band may be a painted area and the line meant may run along its edge; click on the crossing of the lines themselves, or turn snap off",
                    l.width_px
                ));
            }
        }
        let sin = (1.0 - cos * cos).sqrt();
        if gap(&a, x) > MEET_WIDTHS * b.width_px / sin + a.step + 2.0
            || gap(&b, x) > MEET_WIDTHS * a.width_px / sin + b.step + 2.0
        {
            why = "the paint of the two stripes found does not meet here";
            continue;
        }
        let rise = a.rise_px.max(b.rise_px);
        if rise > MAX_RISE_PX {
            return Err(format!(
                "the stripes are smeared here (edges rise over {rise:.1} px; motion blur?), so the crossing is not sharp; pick a still frame, or turn snap off"
            ));
        }
        // A shallow crossing amplifies each stripe's centre error by
        // 1 / sin(angle). Where the ground steps strongly across a stripe
        // (a court's lane fill beside the lane and end lines) or the two
        // stripes are of opposite polarity (a light line ending on a dark
        // boundary), the centres carry a few tenths of a pixel of bias
        // that a shallow angle takes over the limit (card M2-13a round 1:
        // 0.50 to 0.65 px at 34 to 39 degrees on the court pan clips,
        // under 0.31 px at 77 degrees); such a crossing is refused. The
        // bias grows with the step, so a strongly stepped crossing needs a
        // steeper angle, and one stepped by three times its contrast is
        // never placed (`steep_enough_deg`).
        let angle = cos.acos().to_degrees();
        let step = a.step_ratio.max(b.step_ratio);
        let stepped = step > BIG_STEP_RATIO;
        let mixed = p1 != p2;
        let need = steep_enough_deg(if stepped { step } else { 0.0 }, mixed);
        if (stepped || mixed) && angle < need {
            return Err(format!(
                "the two stripes meet at {angle:.0} degrees and {}, which needs at least {need:.0} degrees to keep the crossing's error under the limit; pick a crossing nearer a right angle or away from painted areas, or turn snap off",
                if stepped {
                    format!(
                        "the ground steps strongly across one of them ({step:.1} times its contrast)"
                    )
                } else {
                    "they are of opposite polarity".to_string()
                }
            ));
        }
        // Paint of the other polarity within reach of the click near
        // either stripe, other than the crossing's own other stripe: a
        // dark line beside a light one (or a joint, a shadow edge) could
        // be what was meant.
        for (pol, deg, l, partner) in [(p1, d1, &a, &b), (p2, d2, &b, &a)] {
            let other = pol.other();
            let min = (BESIDE_RATIO * scans[pol.index()].best[deg].0).max(MIN_CONTRAST);
            if let Some((o, rival)) = rival_stripe(
                pair.img(other),
                click,
                r,
                &scans[other.index()],
                l,
                min,
                false,
            ) && o <= reach(l.width_px)
                && !same_stripe(&rival, partner)
            {
                return Err(format!(
                    "a stripe {} than the ground runs {o:.1} px from the click beside a {} one of the crossing, so the click could mean another crossing; click on the crossing away from other paint",
                    other.adjective(),
                    pol.name()
                ));
            }
        }
        // Refit each line with its cross-sections kept clear of the other
        // stripe (`Clear`): none whose stripe the other one reaches into
        // (its paint in their skirt pulls them towards it; at a T-junction
        // that is all on one side), and none whose background tails reach
        // it or the ground beyond it.
        // The refit window is centred where the first fit was (the
        // click's foot), so the kept cross-sections are the same
        // stations less those that cannot be kept clear.
        let refit = |pol: Polarity, l: &LineFit, o: &LineFit| {
            let at = l.recentred_at(click);
            fit_line(
                pair.img(pol),
                at.p,
                at.d,
                r,
                0.75 * r,
                Some(Clear::of_stripe(l, o)),
                curved,
            )
            .filter(|f| (f.d.0 * at.d.0 + f.d.1 * at.d.1).abs() > 0.999)
        };
        let (Some(a), Some(b)) = (refit(p1, &a, &b), refit(p2, &b, &a)) else {
            // A larger window leaves more of each stripe clear.
            why = "too little of the stripes is clear of the crossing to fit them";
            continue;
        };
        let Some(x) = intersect(&a, &b) else { continue };
        // A curved fit extended to the crossing past its last kept
        // cross-section keeps the bend it read there (`MAX_BEND_PX`).
        if let Some(bend) = [&a, &b]
            .into_iter()
            .map(|l| {
                let g = gap(l, x);
                l.recentred_at(x).curv.abs() * g * g
            })
            .find(|&bend| bend > MAX_BEND_PX)
        {
            return Err(format!(
                "a curved stripe of the crossing stops short of it where it bends ({bend:.2} px of bend over the gap), so where the two meet is a guess; click a crossing whose paint is seen right up to it, or turn snap off"
            ));
        }
        let dist = (x.0 - click.0).hypot(x.1 - click.1);
        return Ok(Snapped {
            u: x.0,
            v: x.1,
            detail: format!(
                "crossing ({} and {} paint): moved {dist:.2} px; angle {angle:.0} deg; widths {:.1} and {:.1} px; edge rise {rise:.1} px; skew {:.2} and {:.2} px; step {:.2} and {:.2}; rms {:.2} and {:.2} px",
                p1.name(),
                p2.name(),
                a.width_px,
                b.width_px,
                a.skew_px,
                b.skew_px,
                a.step_ratio,
                b.step_ratio,
                a.rms_px,
                b.rms_px
            ),
        });
    }
    Err(format!(
        "{why} (zoom in, click nearer the crossing, or turn snap off)"
    ))
}

/// 4-connected region of pixels at or above `level` from `seed`, inside
/// the window `(x0, y0, x1, y1)` (end-exclusive): the mask over the
/// window, its pixel count, and whether it reached the window's edge.
fn flood(
    img: &Luma,
    seed: (usize, usize),
    level: f64,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
) -> (Vec<bool>, usize, bool) {
    let w = x1 - x0;
    let mut inside = vec![false; w * (y1 - y0)];
    let mut stack = vec![seed];
    let mut touches_edge = false;
    let mut count = 0usize;
    while let Some((i, j)) = stack.pop() {
        let k = (j - y0) * w + (i - x0);
        if inside[k] || img.px(i, j) < level {
            continue;
        }
        inside[k] = true;
        count += 1;
        if i == x0 || j == y0 || i + 1 == x1 || j + 1 == y1 {
            touches_edge = true;
            continue;
        }
        stack.extend([(i - 1, j), (i + 1, j), (i, j - 1), (i, j + 1)]);
    }
    (inside, count, touches_edge)
}

/// Pixels of the window within `outer` (Chebyshev distance) of `mask` but
/// farther than `inner`: the ring of ground around a mark.
fn ring(mask: &[bool], w: usize, h: usize, inner: usize, outer: usize) -> Vec<usize> {
    let mut dist = vec![usize::MAX; w * h];
    for (k, &m) in mask.iter().enumerate() {
        if m {
            dist[k] = 0;
        }
    }
    for step in 1..=outer {
        let prev = dist.clone();
        for j in 0..h {
            for i in 0..w {
                let k = j * w + i;
                if prev[k] != usize::MAX {
                    continue;
                }
                let near = (j.saturating_sub(1)..=(j + 1).min(h - 1)).any(|y| {
                    (i.saturating_sub(1)..=(i + 1).min(w - 1)).any(|x| prev[y * w + x] == step - 1)
                });
                if near {
                    dist[k] = step;
                }
            }
        }
    }
    (0..w * h)
        .filter(|&k| dist[k] != usize::MAX && dist[k] > inner && dist[k] <= outer)
        .collect()
}

/// How much of the bar its second moments describe a mask fills: each
/// pixel a unit square (`1/12` added to each variance), the bar's length
/// and width `sqrt(12 * variance)` along the two principal axes, so a
/// solid rectangle at any angle gives about 1.
fn bar_fill(mask: &[bool], w: usize) -> f64 {
    let pts: Vec<(f64, f64)> = mask
        .iter()
        .enumerate()
        .filter(|(_, m)| **m)
        .map(|(k, _)| ((k % w) as f64, (k / w) as f64))
        .collect();
    if pts.is_empty() {
        return 0.0;
    }
    let n = pts.len() as f64;
    let mu = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let mv = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let (mut cuu, mut cuv, mut cvv) = (0.0, 0.0, 0.0);
    for p in &pts {
        cuu += (p.0 - mu) * (p.0 - mu);
        cuv += (p.0 - mu) * (p.1 - mv);
        cvv += (p.1 - mv) * (p.1 - mv);
    }
    let (cuu, cuv, cvv) = (cuu / n + 1.0 / 12.0, cuv / n, cvv / n + 1.0 / 12.0);
    // The product of the two principal variances is the determinant.
    let det = (cuu * cvv - cuv * cuv).max(f64::MIN_POSITIVE);
    n / (12.0 * det.sqrt())
}

/// Profile of `img` above `bg` from `c` along `d`, every PROFILE_STEP up
/// to `len` pixels; stops at the raster edge.
fn ray(img: &Luma, c: (f64, f64), d: (f64, f64), len: f64, bg: f64) -> Vec<f64> {
    let n = (len / PROFILE_STEP).ceil() as usize;
    (0..=n)
        .map_while(|i| {
            let t = i as f64 * PROFILE_STEP;
            img.at(c.0 + t * d.0, c.1 + t * d.1).map(|x| x - bg)
        })
        .collect()
}

/// Where a ray from inside a mark falls below `frac` of `top`, pixels.
fn ray_fall(g: &[f64], top: f64, frac: f64) -> Option<f64> {
    fall(g, 0, frac * top, 1).map(|i| i * PROFILE_STEP)
}

/// What the shape of a short mark says about its centroid: the 20-80 %
/// edge rise of its two sides and of its two ends (smear), and its length.
struct MarkShape {
    /// Largest rise across the mark (its long sides), pixels.
    rise_side: f64,
    /// Largest rise along it (its ends), pixels. An end is often oblique
    /// to the axis (a parallelogram in the image), which stretches the
    /// rise measured along the axis, so it has a looser limit.
    rise_end: f64,
    /// Between the half-maximum ends, pixels.
    length: f64,
}

fn mark_shape(
    img: &Luma,
    c: (f64, f64),
    axis: (f64, f64),
    bg: f64,
    reach: f64,
) -> Option<MarkShape> {
    let across = (-axis.1, axis.0);
    let (mut rise_side, mut rise_end): (f64, f64) = (0.0, 0.0);
    let mut length = 0.0;
    for (k, d) in [axis, (-axis.0, -axis.1), across, (-across.0, -across.1)]
        .into_iter()
        .enumerate()
    {
        let g = ray(img, c, d, reach, bg);
        let top = g
            .iter()
            .take((1.0 / PROFILE_STEP) as usize + 1)
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        if top < MIN_CONTRAST {
            return None;
        }
        // A ray that never falls to a fifth of the contrast inside the
        // window is smeared out of it.
        let r = match (ray_fall(&g, top, 0.8), ray_fall(&g, top, 0.2)) {
            (Some(a), Some(b)) => b - a,
            _ => f64::INFINITY,
        };
        if k < 2 {
            rise_end = rise_end.max(r);
            length += ray_fall(&g, top, 0.5).unwrap_or(f64::INFINITY);
        } else {
            rise_side = rise_side.max(r);
        }
    }
    Some(MarkShape {
        rise_side,
        rise_end,
        length,
    })
}

/// Snaps a click to the centroid of the blob under it (a short mark seen
/// whole), lighter or darker than the ground (card M2-13a): the centre
/// snap is run on the luma and on the mirrored luma; a mark in exactly one
/// polarity is taken, marks in both are refused (`UNCLEAR_POLARITY`),
/// none is the light polarity's reason (or the dark one's when it says
/// more than "no mark").
pub fn snap_centre(img: &Luma, click: (f64, f64)) -> Result<Snapped, String> {
    let dark = img.mirrored();
    match (snap_centre_in(img, click), snap_centre_in(&dark, click)) {
        (Ok(_), Ok(_)) => Err(UNCLEAR_POLARITY.into()),
        (Ok(s), Err(_)) => Ok(Snapped {
            detail: format!("{} (light paint)", s.detail),
            ..s
        }),
        (Err(_), Ok(s)) => Ok(Snapped {
            detail: format!("{} (dark paint)", s.detail),
            ..s
        }),
        (Err(l), Err(d)) => Err(if l.starts_with("no ") && !d.starts_with("no ") {
            d
        } else {
            l
        }),
    }
}

/// `snap_centre` in one polarity: the bright blob of `img`. Refused when
/// the mark is tiny, not under the click, touches other paint or a change
/// of ground shade, or is smeared.
///
/// The image of a mark's centre is not exactly its area centroid under
/// perspective: it lies towards the farther end by about `l * e / 3`,
/// where `l` is the mark's image length and `e` the relative change of
/// image scale along it. For the marks of SYN-P1, tight shots included,
/// that stays under about 0.1 px, and no placed centre there is off by
/// more than 0.38 px (docs/STATUS.md M2-02), so it is not corrected.
fn snap_centre_in(img: &Luma, click: (f64, f64)) -> Result<Snapped, String> {
    for r in [12.0, 24.0, 48.0, 96.0] {
        let Some(bg) = img.median_around(click, r) else {
            break;
        };
        let x0 = (click.0 - r).floor().max(0.0) as usize;
        let y0 = (click.1 - r).floor().max(0.0) as usize;
        let x1 = ((click.0 + r).ceil() as usize).min(img.width);
        let y1 = ((click.1 + r).ceil() as usize).min(img.height);
        if x1 <= x0 + 2 || y1 <= y0 + 2 {
            break;
        }
        let w = x1 - x0;
        let h = y1 - y0;
        // Seed: the brightest pixel within r / 3 of the click.
        let seek = r / 3.0;
        let mut seed: Option<(usize, usize)> = None;
        for j in y0..y1 {
            for i in x0..x1 {
                let (cu, cv) = (i as f64 + 0.5, j as f64 + 0.5);
                if (cu - click.0).hypot(cv - click.1) <= seek
                    && seed.is_none_or(|(si, sj)| img.px(i, j) > img.px(si, sj))
                {
                    seed = Some((i, j));
                }
            }
        }
        let Some((si, sj)) = seed else { continue };
        let peak = img.px(si, sj);
        if peak - bg < MIN_CONTRAST {
            return Err("no mark (lighter or darker than the ground) under the click".into());
        }
        let level = bg + 0.5 * (peak - bg);
        let (half_mask, count, touches_edge) = flood(img, (si, sj), level, (x0, y0, x1, y1));
        if touches_edge {
            continue;
        }
        // Reach: the click must be on the mark or right beside it.
        let off = (0..w * h)
            .filter(|&k| half_mask[k])
            .map(|k| {
                let (i, j) = (x0 + k % w, y0 + k / w);
                (i as f64 + 0.5 - click.0).hypot(j as f64 + 0.5 - click.1)
            })
            .fold(f64::INFINITY, f64::min);
        if off > CENTRE_REACH_PX {
            return Err(format!(
                "the nearest mark is {off:.1} px from the click; click on the mark itself (zoom in), or turn snap off"
            ));
        }
        if count < MIN_MARK_PX {
            return Err(format!(
                "the mark under the click is too small ({count} px) to centre to a fraction of a pixel; pick a larger mark or a crossing"
            ));
        }
        // Isolation: at a fifth of the contrast the mark must still stand
        // alone. A tick beside a sideline merges with it there, and its
        // centroid would be pulled; such a mark is refused.
        let low = bg + ISOLATION_LEVEL * (peak - bg);
        let (region, count_low, edge_low) = flood(img, (si, sj), low, (x0, y0, x1, y1));
        if edge_low || count_low > 3 * count + 12 {
            return Err(
                "the mark touches other paint here, so its centre is not clean (pick another mark)"
                    .into(),
            );
        }
        // Shape: one straight bar. A hash crossing or touching a line, or
        // merged with a larger blob, is not, and its centroid is not the
        // mark's centre.
        let fill = bar_fill(&half_mask, w);
        if fill < MIN_BAR_FILL {
            return Err(format!(
                "the paint under the click is not one short bar (it fills {:.0} % of the bar it spans: a mark joined to a line or other paint), so its centroid is not the mark's centre; pick another mark or a crossing",
                100.0 * fill
            ));
        }
        // The mark's region at the low level, grown by one pixel into its
        // skirt (only pixels below the low level, so neighbouring paint is
        // never taken in).
        let mut grown = region.clone();
        for j in 1..h - 1 {
            for i in 1..w - 1 {
                let k = j * w + i;
                if !region[k]
                    && img.px(x0 + i, y0 + j) < low
                    && (region[k - 1] || region[k + 1] || region[k - w] || region[k + w])
                {
                    grown[k] = true;
                }
            }
        }
        // The ground around the mark (2 to 4 px out) must be even: other
        // paint, a shade change or a shadow there would pull the centroid.
        // Its median is the background the centroid is weighted against.
        let mut ground: Vec<f64> = ring(&grown, w, h, 1, 4)
            .into_iter()
            .map(|k| img.px(x0 + k % w, y0 + k / w))
            .collect();
        if ground.len() < 8 {
            continue;
        }
        ground.sort_by(f64::total_cmp);
        let q = |p: f64| ground[((ground.len() - 1) as f64 * p).round() as usize];
        let ground_bg = q(0.5);
        let contrast = peak - ground_bg;
        if contrast < MIN_CONTRAST {
            return Err("no mark (lighter or darker than the ground) under the click".into());
        }
        if q(0.9) - q(0.1) > RING_RATIO * contrast || (bg - ground_bg).abs() > RING_RATIO * contrast
        {
            return Err(
                "the ground around the mark is not even (other paint, a shade change or a shadow touches it), so its centre would be pulled; pick another mark or a crossing"
                    .into(),
            );
        }
        // The contrast-weighted centroid, and the second moments for the
        // mark's axis.
        let (mut sw, mut su, mut sv) = (0.0, 0.0, 0.0);
        let mut px = Vec::new();
        for j in 0..h {
            for i in 0..w {
                if grown[j * w + i] {
                    let wt = (img.px(x0 + i, y0 + j) - ground_bg).max(0.0);
                    let (pu, pv) = ((x0 + i) as f64 + 0.5, (y0 + j) as f64 + 0.5);
                    sw += wt;
                    su += wt * pu;
                    sv += wt * pv;
                    px.push((pu, pv, wt));
                }
            }
        }
        if sw <= 0.0 {
            continue;
        }
        let (u, v) = (su / sw, sv / sw);
        let (mut cuu, mut cuv, mut cvv) = (0.0, 0.0, 0.0);
        for (pu, pv, wt) in px {
            cuu += wt * (pu - u) * (pu - u);
            cuv += wt * (pu - u) * (pv - v);
            cvv += wt * (pv - v) * (pv - v);
        }
        let theta = 0.5 * (2.0 * cuv).atan2(cuu - cvv);
        let axis = (theta.cos(), theta.sin());
        let Some(shape) = mark_shape(img, (u, v), axis, ground_bg, r) else {
            return Err("the mark's shape could not be measured (pick another mark)".into());
        };
        if shape.rise_side > MAX_RISE_PX || shape.rise_end > MAX_END_RISE_PX {
            return Err(format!(
                "the mark's edges are soft (they rise over {:.1} px across it, {:.1} px at its ends: motion blur, or an end seen edge-on), so its centre is not sharp; pick a still frame or a crossing, or turn snap off",
                shape.rise_side, shape.rise_end
            ));
        }
        let dist = (u - click.0).hypot(v - click.1);
        if dist > MAX_CENTRE_MOVE_PX {
            return Err(format!(
                "the centre found is {dist:.1} px from the click; click on the centre of the mark (zoom in), or turn snap off"
            ));
        }
        return Ok(Snapped {
            u,
            v,
            detail: format!(
                "centre: moved {dist:.2} px; {count} px above half contrast; length {:.1} px; bar fill {:.2}; edge rise {:.1} px, ends {:.1} px",
                shape.length, fill, shape.rise_side, shape.rise_end
            ),
        });
    }
    Err(
        "no whole mark found under the click (it may run off the window; zoom in or turn snap off)"
            .into(),
    )
}
