//! Explicit offline tuning diagnostics. Never called by the live path.
use super::*;
use crate::matte::{clip::SynthClip, eval, footprint};
use notele_matte::plate::{Combine, DifferenceParams};
use serde_json::json;

#[path = "r3_contact_tests.rs"]
mod r3_contact_tests;
#[path = "r3_hold_tests.rs"]
mod r3_hold_tests;
#[path = "r3_observe_tests.rs"]
mod r3_observe_tests;
#[path = "r3_tests.rs"]
mod r3_tests;

fn input() -> serde_json::Value {
    serde_json::from_str(
        &std::fs::read_to_string(std::env::var("NOTELE_TUNING_INPUT").unwrap()).unwrap(),
    )
    .unwrap()
}

fn fresh(clip: &SynthClip) {
    assert!(clip.clip["seed"].as_u64().unwrap() >= 4201);
    assert!(!clip.dir.to_string_lossy().contains("SYN-BB-OCCL"));
    assert!(!clip.dir.to_string_lossy().contains("SYN-BB-GLOSS"));
}

#[test]
#[ignore = "explicit fresh reflection tuning inputs only"]
fn probe_reflection_tuning_row() {
    let path = std::env::var("NOTELE_TUNING_CLIP").unwrap();
    let clip = SynthClip::open(Path::new(&path)).unwrap();
    fresh(&clip);
    let graphics = crate::workspace::root()
        .unwrap()
        .join("data/graphics/bb-test.toml");
    let rs = eval::clip_regions(&clip.clip, &graphics).unwrap().unwrap();
    let mut weight = 0.0;
    let mut player_logo_px = 0u64;
    for n in 0..clip.frames {
        let cam = clip.camera(&clip.truth(n).unwrap()).unwrap();
        let fp = footprint::footprint_regions(&cam, &clip.surface, &clip.extent, Some(&rs), 0);
        let m = clip.matte(n).unwrap();
        let r = clip.reflection(n).unwrap();
        for (i, inside) in fp.mask.iter().enumerate() {
            if *inside == 0 {
                continue;
            }
            if m[i] == 0 {
                weight += f64::from(r[i]) / 65535.0;
            }
            let [x, y] = fp.field_xy[i].map(f64::from);
            if m[i] > 0
                && rs.iter().any(|a| {
                    (a.graphic[0]..=a.graphic[1]).contains(&x)
                        && (a.graphic[2]..=a.graphic[3]).contains(&y)
                })
            {
                player_logo_px += 1;
            }
        }
    }
    let report = json!({"seed": clip.clip["seed"], "reflection_weight": weight, "player_logo_px": player_logo_px, "eligible": weight > 0.0 && player_logo_px > 0});
    std::fs::write(
        std::env::var("NOTELE_TUNING_OUTPUT").unwrap(),
        report.to_string(),
    )
    .unwrap();
    eprintln!("TUNING_PROBE {report}");
}

#[derive(Clone, Copy, PartialEq)]
struct Config {
    mode: u8,
    lo: f32,
    hi: f32,
    wc: f32,
}
impl Config {
    fn name(self) -> String {
        format!(
            "{}-{}-{}-{}",
            ["colour", "difference", "min"][self.mode as usize],
            self.lo,
            self.hi,
            self.wc
        )
    }
    fn params(self) -> DifferenceParams {
        DifferenceParams {
            mode: if self.mode == 1 {
                Combine::Difference
            } else {
                Combine::Min
            },
            d_lo: self.lo,
            d_hi: self.hi,
            w_c: self.wc,
        }
    }
}

// Exact footprint plus the existing clamped median's nine source samples.
// These are transient offline inputs, not retained live keyer state.
struct Pixel {
    samples: [[f32; 5]; 9],
    m: f64,
    r: f64,
}
fn raw(s: [f32; 5], c: Config) -> f32 {
    if c.mode == 0 || s[4] == 0.0 {
        return s[3];
    }
    let dy = s[0];
    let cb = s[1] * c.wc;
    let cr = s[2] * c.wc;
    let distance = (dy * dy + cb * cb + cr * cr).sqrt();
    let diff = if distance <= c.lo {
        1.0
    } else if distance >= c.hi {
        0.0
    } else {
        (c.hi - distance) / (c.hi - c.lo)
    };
    if c.mode == 2 { diff.min(s[3]) } else { diff }
}
fn key(p: &Pixel, c: Config) -> u16 {
    let mut values = p.samples.map(|s| raw(s, c));
    values.sort_unstable_by(f32::total_cmp);
    notele_matte::reference::quantise(values[4])
}

#[derive(Clone, Default)]
struct Totals {
    f: u64,
    p: f64,
    h: f64,
    hr: f64,
    rw: f64,
    rh: f64,
    colour_lower: f64,
    difference_lower: f64,
    tied: f64,
    unplated: u64,
}
impl Totals {
    fn json(&self) -> serde_json::Value {
        let f = self.f.max(1) as f64;
        json!({"F": self.f, "P": self.p/f, "H": self.h/f, "H_R": self.hr/f, "reflection_weight": self.rw, "R": if self.rw > 0.0 { self.rh/self.rw } else { 0.0 }, "R_holes_colour_lower_weight": self.colour_lower, "R_holes_difference_lower_weight": self.difference_lower, "R_holes_tied_weight": self.tied, "unplated_footprint_px": self.unplated})
    }
    fn add(&mut self, p: &Pixel, k: u16, c: Config) {
        let k = f64::from(k) / 65535.0;
        self.f += 1;
        self.p += p.m * k;
        self.hr += (1.0 - p.m) * (1.0 - k);
        if p.r == 0.0 {
            self.h += (1.0 - p.m) * (1.0 - k);
        }
        self.unplated += u64::from(p.samples[4][4] == 0.0);
        if p.m == 0.0 && p.r > 0.0 {
            self.rw += p.r;
            let hole = p.r * (1.0 - k);
            self.rh += hole;
            let colour = p.samples[4][3];
            let diff = raw(p.samples[4], Config { mode: 1, ..c });
            if colour < diff {
                self.colour_lower += hole;
            } else if diff < colour {
                self.difference_lower += hole;
            } else {
                self.tied += hole;
            }
        }
    }
}

#[test]
fn tuning_median_and_attribution_preserve_reference_rules() {
    let p = Pixel {
        samples: [[10.0, 0.0, 0.0, 0.5, 1.0]; 9],
        m: 0.0,
        r: 0.25,
    };
    let c = Config {
        mode: 2,
        lo: 16.0,
        hi: 64.0,
        wc: 2.0,
    };
    assert_eq!(key(&p, c), notele_matte::reference::quantise(0.5));
    let mut t = Totals::default();
    t.add(&p, key(&p, c), c);
    assert_eq!(t.colour_lower, t.rh);
    assert_eq!(t.rw, 0.25);
    assert_eq!(
        raw([10.0, 0.0, 0.0, 0.5, 0.0], Config { mode: 1, ..c }),
        0.5
    );
    for (dy, colour, lower) in [(100.0, 0.5, "difference"), (100.0, 0.0, "tie")] {
        let p = Pixel {
            samples: [[dy, 0.0, 0.0, colour, 1.0]; 9],
            m: 0.0,
            r: 0.25,
        };
        let mut sums = Totals::default();
        sums.add(&p, key(&p, c), c);
        assert_eq!(
            sums.colour_lower + sums.difference_lower + sums.tied,
            sums.rh
        );
        assert_eq!(
            if lower == "tie" {
                sums.tied
            } else {
                sums.difference_lower
            },
            sums.rh
        );
    }
    let p = Pixel {
        samples: std::array::from_fn(|i| [0.0, 0.0, 0.0, i as f32 / 9.0, 1.0]),
        m: 0.0,
        r: 0.0,
    };
    let colour: Vec<_> = p.samples.iter().map(|s| s[3]).collect();
    let expected = notele_matte::reference::median3x3(&colour, 3, 3)[4];
    assert_eq!(
        key(&p, Config { mode: 0, ..c }),
        notele_matte::reference::quantise(expected)
    );
}

#[test]
#[ignore = "explicit reflection-bearing fresh tuning manifest; CPU sweep verified against GPU"]
fn sweep_reflection_tuning_rows() {
    let manifest = input();
    let preset =
        crate::matte::load_preset(Path::new(manifest["preset"].as_str().unwrap())).unwrap();
    let current = preset.difference.unwrap();
    let mut configs = vec![
        Config {
            mode: 0,
            lo: current.d_lo,
            hi: current.d_hi,
            wc: current.w_c,
        },
        Config {
            mode: 1,
            lo: current.d_lo,
            hi: current.d_hi,
            wc: current.w_c,
        },
        Config {
            mode: 2,
            lo: current.d_lo,
            hi: current.d_hi,
            wc: current.w_c,
        },
    ];
    if manifest["sweep"] == true {
        for mode in [1, 2] {
            for lo in [0.0, 16.0, 24.0, 32.0, 64.0, 128.0] {
                for hi in [64.0, 96.0, 128.0, 256.0, 384.0] {
                    for wc in [0.5, 1.0, 2.0, 3.0] {
                        let c = Config { mode, lo, hi, wc };
                        if hi > lo && !configs.contains(&c) {
                            configs.push(c);
                        }
                    }
                }
            }
        }
    }
    let gpu = notele_render::GpuContext::new().unwrap();
    let mut keyer = crate::matte::GpuKeyer::new(gpu, preset.clone());
    let mut rows = Vec::new();
    for row in manifest["rows"].as_array().unwrap() {
        assert!(row["probe"]["eligible"] == true);
        let dir = Path::new(row["clip"].as_str().unwrap());
        let mut clip = SynthClip::open(dir).unwrap();
        fresh(&clip);
        let rs = eval::clip_regions(
            &clip.clip,
            &crate::workspace::root()
                .unwrap()
                .join("data/graphics/bb-test.toml"),
        )
        .unwrap()
        .unwrap();
        let mut session =
            Session::from_dir(Path::new(row["plates"].as_str().unwrap()), &rs, &preset).unwrap();
        let mut totals = vec![Totals::default(); configs.len()];
        let mut max_error = 0u16;
        for n in 0..clip.frames {
            let line = clip.truth(n).unwrap();
            let cam = clip.camera(&line).unwrap();
            let (pic, hash_ok) = clip.read_frame(n, &line).unwrap();
            assert!(hash_ok);
            let frame = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            let view = session.prepare(&pic, &cam, &clip.surface).unwrap();
            let colour = notele_matte::reference::raw_key(&frame, &session.lut);
            let fp = footprint::footprint_regions(&cam, &clip.surface, &clip.extent, Some(&rs), 0);
            let m = clip.matte(n).unwrap();
            let r = clip.reflection(n).unwrap();
            let w = pic.width as usize;
            let h = pic.height as usize;
            let pixels: Vec<_> = fp
                .mask
                .iter()
                .enumerate()
                .filter(|(_, v)| **v != 0)
                .map(|(i, _)| {
                    let x = i % w;
                    let y = i / w;
                    let samples = std::array::from_fn(|j| {
                        let nx =
                            (x as isize + (j % 3) as isize - 1).clamp(0, w as isize - 1) as usize;
                        let ny =
                            (y as isize + (j / 3) as isize - 1).clamp(0, h as isize - 1) as usize;
                        let q = ny * w + nx;
                        let f = frame.colour(nx, ny);
                        [
                            f[0] - view.y[q],
                            f[1] - view.cb[q],
                            f[2] - view.cr[q],
                            colour[q],
                            f32::from(view.valid[q]),
                        ]
                    });
                    (
                        i,
                        Pixel {
                            samples,
                            m: f64::from(m[i]) / 65535.0,
                            r: f64::from(r[i]) / 65535.0,
                        },
                    )
                })
                .collect();
            // Every tuning frame: compare all three current modes against the
            // actual GPU, including filtering, quantisation and fallback.
            for (ci, c) in configs.iter().copied().enumerate() {
                let gpu_matte = if ci < 3 {
                    if ci == 0 {
                        let mut p = preset.clone();
                        p.difference = None;
                        keyer.set_preset(p).unwrap();
                        Some(keyer.key(&pic, Some(&fp.mask), u64::from(n)).unwrap().matte)
                    } else {
                        keyer.set_preset(preset.clone()).unwrap();
                        Some(
                            keyer
                                .key_with_plate(
                                    &pic,
                                    Some(&fp.mask),
                                    u64::from(n),
                                    &view,
                                    &c.params(),
                                )
                                .unwrap()
                                .matte,
                        )
                    }
                } else {
                    None
                };
                for (i, p) in &pixels {
                    let k = key(p, c);
                    if let Some(g) = &gpu_matte {
                        max_error = max_error.max(k.abs_diff(g[*i]));
                    }
                    totals[ci].add(p, k, c);
                }
            }
        }
        assert!(
            max_error <= 65,
            "CPU/GPU error {max_error} exceeds unchanged 1e-3 full scale tolerance"
        );
        let results: Vec<_> = configs.iter().zip(&totals).map(|(c,t)| {
            let mode = ["colour", "difference", "min"][c.mode as usize];
            json!({"name":c.name(),"mode":mode,"d_lo":c.lo,"d_hi":c.hi,"w_c":c.wc,"result":t.json()})
        }).collect();
        rows.push(json!({"clip":dir,"seed":clip.clip["seed"],"gloss":row["gloss"],"camera":row["camera"],"probe":row["probe"],"max_cpu_gpu_error_codes":max_error,"configs":results}));
        std::fs::write(
            std::env::var("NOTELE_TUNING_OUTPUT").unwrap(),
            serde_json::to_string_pretty(&rows).unwrap(),
        )
        .unwrap();
        eprintln!("TUNING_ROW {} CPU_GPU_MAX {max_error}", dir.display());
    }
}
