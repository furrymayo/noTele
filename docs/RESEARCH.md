# RESEARCH.md: prior art, candidate crates, models, datasets and SDKs

Snapshot: 2026-11-28. Revisit by 2027-02-28: versions, licences and maintenance status go stale.
Attribution: copied unchanged (apart from this line) from the repo-ready draft of the Phase 0 research report by Robin (Head of Research), card P0-B, 2026-11-28. The full report, with its sourcing notes and decision digest, is kept outside this public repo in the org research library as `research/notele/2026-11-28-notele-phase0-research.md`; this file is the public subset. Copied into the repo by the stack-spike card (P0-C).
Source: Phase 0 research (P0-B). Every row was checked against its primary source: crates.io API, GitHub API and LICENSE files, papers, rule books, Google Patents.
Project licence: **MIT OR Apache-2.0**. **Flag** marks anything whose terms conflict with that licence or with commercial use.
Legend: *documented* = the source says it; *inferred* = our reading. Nothing here is legal advice.

## 1. Prior art

### 1.1 Methods and products (functional descriptions only; no code, assets, UI or names are reused)
| Item | Link | What it tells us | Licence / status | Verdict |
|---|---|---|---|---|
| G. A. Thomas, "Real-Time Camera Tracking using Sports Pitch Markings", BBC R&D WHP 168 (Jul 2008); J. Real-Time Image Proc. 2(2-3), 2007, doi:10.1007/s11554-007-0041-1 | https://downloads.bbc.co.uk/rd/pubs/whp/whp-pdf-files/WHP168.pdf | Fixed camera position solved once from 10-20 views. Per frame: pan, tilt and focal length from line pixels (blue-channel 1-D filter plus grass key, searched near the predicted lines, weighted line fit, LM-style update from the previous pose). Re-initialisation is an exhaustive pan/tilt/FOV search scored by a "spatialised" Hough. Lock is judged by a match-value threshold. No smoothing. 5.8 ms/frame at SD on a 2008 CPU. No explicit repeated-line handling | published method (BBC copyright on the text) | reference design for the tracker |
| Sportvision / SMT "1st & Ten" (public descriptions) | https://entertainment.howstuffworks.com/first-down-line.htm ; https://ethw.org/First-Hand:My_Recollections:_Development_of_Football's_Virtual_First_Down_Line ; https://spectrum.ieee.org/all-in-the-game | Per-venue laser-surveyed 3D field model including crown. Pan/tilt/zoom/focus encoders. Per-zoom lens calibration. VITC-synchronised data. Include/exclude colour palettes in YCrCb. Operator-entered line. Graphics operator fades the line. An image-based variant is listed by SMT but not described | commercial product | behavioural reference |
| PIERO (public brochures) | https://www.rossvideo.com/products/graphics-and-virtual/piero | Optical "line and texture" tracking or encoded heads. Football down-and-distance with crown, lens distortion and adjustable keying. Burned-in output (no key/fill). Linux, Ubuntu, RTX A4000 Ada, AJA/Matrox I/O | commercial product | functional peer |
| Nie, Chen, Hamid, "A Robust and Efficient Framework for Sports-Field Registration", WACV 2021 | https://openaccess.thecvf.com/content/WACV2021/html/Nie_A_Robust_and_Efficient_Framework_for_Sports-Field_Registration_WACV_2021_paper.html | The only published **American-football** registration numbers: keypoint grid + dense line/region (yard-number) features + online refinement. AF IoU_part 96.2 mean; 25 fps on a GTX 1080 Ti. Homography only | paper; no code or data released | design reference |
| Sawafuji et al., "3D Reconstruction of American Football Game Situations from Handheld Monocular Video", CVPRW 2026 | https://openaccess.thecvf.com/content/CVPR2026W/CVsports/papers/Sawafuji_3D_Reconstruction_of_American_Football_Game_Situations_from_Handheld_Monocular_CVPRW_2026_paper.pdf | Hash-mark + yard-line heatmaps at 270x480 and a topology-constrained hypothesis search for **repeated yard lines** | paper; no code found | design reference |
| Magera et al., "BroadTrack", WACV 2025 | https://arxiv.org/abs/2412.01721 | Tripod camera model (fixed rotation centre, f, k1), LK flow + LM tracking, 2-point re-init. 16 fps HD on 2x RTX 4090 | **Flag: code is non-commercial research only and derivatives are owned by EVS. Do not read or port the code; cite the paper only** | design reference (paper only) |

### 1.2 Patent landscape (US; Google Patents status, 2026-11-28; not legal advice)
| Patent | Assignee | Priority | Expires | Status | Relevance |
|---|---|---|---|---|---|
| US 6,229,550 (colour include/exclude blend) | Sportvision → SMT | 1998-09-04 | 2018-09-24 | expired | basis of palette keying: free |
| US 6,266,100 / 6,597,406 (3D model + PTZ projection) | Sportvision → SMT | 1998-09-04 | 2018-09-24 | expired | free |
| US 7,015,978 (occlusion on multi-colour turf) | PVI → Disney | 1999-12-13 | 2021-09-03 | expired | free |
| US 5,264,933 / 5,491,517 / 5,892,554 / 6,100,925 / 6,208,386 | PVI et al. | 1991-1997 | 2012-2017 | expired | free |
| US 7,116,342 (virtual marker line from view model) | SMT | 2003-07-03 | 2024-04-12 | expired | free |
| **US 8,599,317** (camera model from dynamic reference features + virtual insertion) | Disney | 2009-03-13 | 2031-05-04 | active | **high: counsel** |
| **US 10,080,066** (virtual mark mask, foreground exclusion, segment re-allocation) | Disney | 2016-01-29 | 2036-08-23 | active | **high: counsel** |
| **US 11,887,289** (occlusion key from per-pixel background history) | Brandmagic | 2022-05-15 | 2043-05-15 | active | medium-high: avoid that design |
| US 11,979,620 (trained calibration + mask + ad placement) | ITRI | 2021-12-17 | 2042-12-29 | active | medium |
| US 11,606,512 (NN camera params + GAN empty field) | Disney | 2020-09-25 | 2041-08-26 | active | medium-low |
| US 8,805,007 (feature-point camera tracking) | Disney | 2011-10-13 | 2032-03-02 | active | medium |
| US 8,077,981 (inserts with image tracking + sensors) | SMT | 2007-07-27 | 2030-09-14 | active | low |
| US 10,290,119 / 12,462,432 (multi-view registration) | SMT | 2016-09-15 | 2037-03-17 / 2036-09-15 | active | low |
| US 10,051,343 (projection matrix from field features) | SAP | 2016-11-22 | 2036-11-22 | active | low-medium |
| **US 2025/0095157 A1** (AF field lines confirmed by hash/number intercepts) | individual applicants | filed 2023-09-19 | — | pending | **watch** |

## 2. Field registration: code, weights, datasets
| Name | Link | Code licence | Weights | Maintenance | AF? | Verdict |
|---|---|---|---|---|---|---|
| TVCalib (WACV 2023) | https://github.com/MM4SPA/tvcalib | MIT | unlicensed download, SoccerNet-trained (flag) | last commit 2023-12-02; no releases; 4 open | no | design reference (MIT code readable) |
| KpSFR (CVPRW 2022) | https://github.com/ericsujw/KpSFR | MIT | not stated | last commit 2022-10-10; 7 open | no | design reference |
| SCCvSD (Chen & Little 2019, re-impl.) | https://github.com/lood339/SCCvSD | BSD-2-Clause | — | last commit 2021-02-06 | no | historical |
| No Bells, Just Whistles (CVPRW 2024) | https://github.com/mguti97/No-Bells-Just-Whistles | **GPL-2.0 (flag)** | not stated (flag) | v1.0.0 2024-06-27; last commit 2024-10-25 | no | paper only |
| PnLCalib (CVIU 2026) | https://github.com/mguti97/PnLCalib | **GPL-2.0-or-later (flag)** | CC BY 4.0 per author; SoccerNet-trained (provenance flag) | v1.0.0 2024-10-23; last commit 2026-10-26; 0 open | no | paper only |
| BroadTrack (WACV 2025) | https://github.com/evs-broadcast/BroadTrack | **non-commercial research only (flag)** | in repo, same terms | last commit 2025-02-17; no releases | no | do not read code |
| Jiang et al. (WACV 2020) | https://github.com/vcg-uvic/sportsfield_release | **non-commercial + patents pending (flag)** | soccer | last commit 2021-03-28 | no | paper only |
| Sportlight (SoccerNet 2023 winner) | https://github.com/NikolasEnt/soccernet-calibration-sportlight | **no licence (flag)** | — | v1.0.0 2024-07-28; last commit 2024-12-30 | no | paper only |
| FULBO | https://github.com/varbelaiz/FULBO | **AGPL-3.0 (flag)** | Ultralytics | last commit 2025-12-07 | no | no |
| football-homography-tracking | https://github.com/cmj13759-collab/football-homography-tracking | **no licence (flag)** | Roboflow-hosted | last commit 2026-03-04 | yes | no |

| Dataset | Link | Terms | Commercial / shipped-model use | Verdict |
|---|---|---|---|---|
| SoccerNet (Calibration, GSR, Tracking) | https://www.soccer-net.org/data | NDA; "not intended for commercial purposes"; leagues own footage | **no (flag)** | benchmark only, never for shipped weights |
| WorldCup 2014 | https://nhoma.github.io/ | none found | **unclear (flag)** | benchmark only |
| TS-WorldCup | https://ericsujw.github.io/KpSFR/ | none found | **unclear (flag)** | benchmark only |
| ISSIA-CNR | https://pspagnolo.jimdofree.com/download/ | non-commercial research only | **no (flag)** | no |
| SoccerTrack v2 | https://github.com/AtomScott/SoccerTrack-v2 | data CC BY 4.0, code MIT | yes (attribution) | optional pretraining (soccer, panoramic) |
| NFL Kaggle (Impact/Contact Detection, Big Data Bowl) | https://www.kaggle.com/competitions/nfl-player-contact-detection/rules | competition / non-commercial only | **no (flag)** | no |
| Roboflow Universe AF yard-line/hash sets | https://universe.roboflow.com/ | per-set; often not shown; broadcast-screenshot provenance | **unclear (flag)** | no |
| SportsMOT | https://huggingface.co/datasets/MCG-NJU/SportsMOT | CC BY-NC 4.0 | **no (flag)** | no |
| DeepSportRadar | https://github.com/gabriel-vanzandycke/deepsport | CC BY-NC-ND 4.0 | **no (flag)** | no |
| COCO | https://cocodataset.org/#termsofuse | annotations CC BY 4.0; images under Flickr terms | mixed | backbone pretraining only, recorded in THIRD_PARTY.md |
| Cityscapes | https://www.cityscapes-dataset.com/license/ | non-commercial | **no (flag)** | no |
| **Synthetic generator (ours)** | this repo | MIT OR Apache-2.0 | yes | primary training and CI ground truth |
| **Owned venue footage** | outside git (`testdata/real/`) | rights to be confirmed by the owner | to be confirmed | primary real-data source |

| Segmentation model | Link | Licence | Verdict |
|---|---|---|---|
| SAM 2 / 2.1 | https://github.com/facebookresearch/sam2 | Apache-2.0 (code + checkpoints) | OK as an offline labelling tool |
| Detectron2 | https://github.com/facebookresearch/detectron2 | Apache-2.0 (weights' terms unchecked) | OK (code) |
| MMDetection / RTMDet | https://github.com/open-mmlab/mmdetection | Apache-2.0; last commit 2024-02-05 | OK, dormant |
| MODNet | https://github.com/ZHKKKe/MODNet | Apache-2.0; last commit 2022-07-29 | portrait matting; low fit |
| Robust Video Matting | https://github.com/PeterL1n/RobustVideoMatting | **GPL-3.0 (flag)** | no |
| Ultralytics YOLO-seg | https://github.com/ultralytics/ultralytics | **AGPL-3.0 (flag)** | no |

## 3. Rust crates (crates.io API, 2026-11-28)
| Crate | Link | Version (date) | Licence | Releases / 12 mo | Verdict |
|---|---|---|---|---|---|
| wgpu | https://crates.io/crates/wgpu | 30.0.2 (2026-11-12) | MIT OR Apache-2.0 | 9 | **adopt `=30.0.2`**. Vulkan; NV12/P010/16-bit-norm behind features; DMA-BUF import single-plane only, `unsafe`, may be removed (#10705) |
| ort | https://crates.io/crates/ort | 2.0.0-rc.15 (2026-10-19); no stable | MIT OR Apache-2.0 | 5 | **adopt `=2.0.0-rc.15`** (ORT 1.31). Linux prebuilts: CPU, CUDA13+TensorRT, OpenVINO, MIGraphX; x86-64-v3 + libc++. **Upstream ORT GitHub repo removed ~2026-11-17**: pin the artefact hash |
| tract-onnx / candle-core / burn | https://crates.io/crates/tract-onnx | 0.23.11 / 0.11.1 / 0.22.1 | MIT OR Apache-2.0 | 31 / 7 / 19 | fallback CPU inference, unproven |
| gstreamer (+ -app, -video) | https://crates.io/crates/gstreamer | 0.25.4 (2026-09-21) | MIT OR Apache-2.0 (GStreamer C: LGPL) | 9 | **adopt** for file and SDI I/O (dynamic LGPL) |
| gst-plugin-ndi | https://crates.io/crates/gst-plugin-ndi | 0.15.4 (2026-09-22) | MPL-2.0 | 8 | candidate NDI path (runtime libndi) |
| grafton-ndi | https://crates.io/crates/grafton-ndi | 3.0.0 (2026-11-19) | Apache-2.0 AND MIT | 9 | candidate NDI path (runtime NDI 6) |
| decklink | https://crates.io/crates/decklink | 0.1.0 (2023-03-20), only release | MIT/Apache-2.0 | 0 | **reject** (unmaintained) |
| decklink-sys | https://crates.io/crates/decklink-sys | 0.1.0 (2026-11-18) | MIT OR Apache-2.0 | 1 | too new; watch |
| ndi-sdk-sys | https://crates.io/crates/ndi-sdk-sys | 0.1.2 | **GPL-3.0 (flag)** | — | reject |
| nalgebra | https://crates.io/crates/nalgebra | 0.35.0 (2026-05-24) | Apache-2.0 | 3 | adopt (solver math) |
| glam | https://crates.io/crates/glam | 0.34.3 (2026-11-08) | MIT OR Apache-2.0 | 22 | adopt (GPU-facing f32/f64) |
| cgmath | https://crates.io/crates/cgmath | 0.18.0 (2021-01-03) | Apache-2.0 | 0 | reject (RUSTSEC-2026-0197) |
| tiny-solver | https://crates.io/crates/tiny-solver | 0.19.0 (2026-11-17) | MIT OR Apache-2.0 | 11 | candidate robust LM/GN (Huber/Cauchy); wrap behind a trait |
| levenberg-marquardt | https://crates.io/crates/levenberg-marquardt | 0.15.0 (2025-08-03) | MIT | 0 | fallback dense LM |
| argmin | https://crates.io/crates/argmin | 0.11.0 (2025-09-28) | MIT OR Apache-2.0 | 0 | low relevance |
| apex-solver | https://crates.io/crates/apex-solver | 1.6.0 (2026-11-06) | Apache-2.0 | 9 | watch |
| arrsac | https://crates.io/crates/arrsac | 0.11.0 (2025-08-03) | MIT | 0 | small; own RANSAC preferred |
| opencv | https://crates.io/crates/opencv | 0.102.0 (2026-11-08) | MIT (OpenCV ≥4.5: Apache-2.0) | 10 | tools only (system OpenCV + libclang) |
| image | https://crates.io/crates/image | 0.25.10 (2026-03-10) | MIT OR Apache-2.0 | 1 | stills/debug |
| fast_image_resize | https://crates.io/crates/fast_image_resize | 6.2.0 (2026-11-20) | MIT OR Apache-2.0 | 5 | CPU resize |
| yuv | https://crates.io/crates/yuv | 0.8.21 (2026-11-23) | BSD-3-Clause OR Apache-2.0 | 14 | P210/I210 conversions; no v210 |
| ffmpeg-next | https://crates.io/crates/ffmpeg-next | 9.1.0 (2026-11-11) | WTFPL | 3 | candidate (maintenance mode); LGPL FFmpeg build only |
| ffmpeg-the-third | https://crates.io/crates/ffmpeg-the-third | 6.0.0+ffmpeg-9.0 (2026-08-09) | WTFPL | 3 | alternative fork |
| video-rs / ez-ffmpeg / rsmpeg | https://crates.io/crates/video-rs | 0.13.0 / 0.20.0 / 0.18.0 | MIT OR Apache-2.0 / MIT OR Apache-2.0 OR MPL-2.0 / MIT | 3 / 22 / 0 | not needed |
| egui / eframe / egui-wgpu | https://crates.io/crates/egui | 0.37.0 (2026-10-15) | MIT OR Apache-2.0 | 10 | **UI recommendation** (wgpu 30; native texture + paint callbacks) |
| iced | https://crates.io/crates/iced | 0.14.0 (2025-12-07) | MIT | 1 | no (wgpu 27) |
| slint | https://crates.io/crates/slint | 1.19.1 (2026-11-24) | **GPL-3.0-only OR Slint royalty-free OR commercial (flag)** | 10 | **avoid** (licence conflict) |
| libloading | https://crates.io/crates/libloading | 0.9.1 (2026-11-13) | ISC | 1 | runtime loading of NDI and similar libraries |

## 4. Video I/O and vendor SDKs
| Item | Link | Licence | Maintenance | Verdict |
|---|---|---|---|---|
| GStreamer `decklinkvideosrc` / `decklinkvideosink` | https://gstreamer.freedesktop.org/documentation/decklink/ | LGPL; bundles DeckLink SDK **12.2.2** headers | GStreamer 1.28.9 (2026-11-06) | first SDI candidate: 1080p5994, v210, keyer internal/external, hardware clock. Test against Desktop Video 16.x |
| Blackmagic DeckLink SDK / Desktop Video | https://www.blackmagicdesign.com/developer/products/capture-and-playback/sdk-and-software | proprietary EULA (royalty-free); `Include/` headers under a permissive notice | SDK 16.0 (2026-04-08), driver 16.5 (2026-10-30); DKMS, Linux ≥4.18 | fallback: a thin C++ shim. Fetch in bootstrap; never commit the SDK. 10-bit YUVA keying only on 8K Pro G2-class cards |
| AJA libajantv2 (SDK + Linux driver) | https://github.com/aja-video/libajantv2 | **MIT**; driver `Dual MIT/GPL` | ntv2_18_0_0 (2026-05-12); last commit 2026-11-18; 30 open | licence-cleanest SDI alternative; `ajasrc/ajasink` in gst-plugins-bad |
| AJA ntv2-gst | https://github.com/aja-video/ntv2-gst | **GPL-2.0 (flag)** | unmaintained | no |
| Magewell Pro/Eco Capture | https://www.magewell.com/sdk | proprietary; terms not found (flag) | SDK Linux 3.3.1.1515 (2025-07-17) | capture only; not for output |
| NDI SDK | https://ndi.video/for-developers/ | proprietary EULA; MIT headers | 6.4 (2026-11-18) | runtime load only; never in the repo; Advanced SDK for genlock |
| Intel Media Transport Library (ST 2110) | https://github.com/OpenVisualCloud/Media-Transport-Library | BSD-3-Clause | v26.09 (2026-09-30); last commit 2026-11-27 | ST 2110 later: TX/RX with pacing; Rust binding in-repo |
| GStreamer RTP raw / PTP (ST 2110 receive) | https://gstreamer.freedesktop.org/documentation/rtp/rtpvrawpay.html | LGPL / MPL-2.0 (Rust elements) | Rust RX elements targeted at 1.30 | ST 2110 receive candidate |
| NVIDIA Rivermax | https://developer.nvidia.com/networking/rivermax | proprietary (flag) | — | avoid unless the plant standardises on it |
| nmos-cpp | https://github.com/sony/nmos-cpp | Apache-2.0 | last commit 2026-11-19 | NMOS reference |
| FFmpeg | https://ffmpeg.org/legal.html | LGPL-2.1+; GPL if `--enable-gpl` (flag) | — | LGPL build only. 10-bit 4:2:2 file codecs in LGPL: prores_ks, DNxHR HQX, v210, ffv1 |

## 5. Rule-book field dimensions (sources to cite; values are restated in our own words, not copied)
| Code | Edition | Source | Rule references |
|---|---|---|---|
| NCAA | 2026 NCAA Football Rules and Interpretations (May 2026) | https://www.ncaa.org/championships/playing-rules/football-playing-rules | 1-2-1 (lines, numbers, arrows, hash marks, 9-yd marks), 1-2-2, 1-2-3/4 (limit lines, team area), 1-2-5 (goals), 2-12 (definitions), Appendix D |
| NFL | 2026 Official Playing Rules of the NFL | https://operations.nfl.com/the-rules/nfl-rulebook/ | Rule 1 Sections 1-3 + Field Markings notes |
| NFHS | NFHS Football Rules Book (2025-26, sold) | https://www.nfhs.org/ | Rule 1-1-2, 1-2-1 (recommended slope), 1-2-3 (lines, hashes, numbers, try line), 1-2-4, 1-2-5 |

Key values for the field model:
- **Hash marks:** NCAA 60 ft, NFL 70 ft 9 in (to the inbound edge), NFHS 53 ft 4 in from each sideline.
- **Numbers:** NCAA and NFHS have the tops 9 yd from the sideline, at most 6 x 4 ft. The NFL has the bottoms 12 yd from the sideline, 2 yd long.
- **Lines:** 4 in wide. The goal line is 8 in in the NFL and 4 or 8 in in the NCAA.
- **Crown:** none in the NCAA or NFL rules. NFHS recommends ¼ in/ft (20 in rise) on natural grass. NFL guidance (non-binding) is a 0.25-1 % subgrade slope.

All three books are copyrighted. NFHS prohibits Internet republication. We cite edition and rule numbers and do not reproduce text or diagrams.

### Layout values used by the presets (card M1-03)

The three presets in `data/sports/` restate these values in our own numbers; each constant's `basis` says whether the cited rule states it (D, documented) or it was read from a diagram, derived or chosen where the rule is silent (I, inferred). The readings come from the Phase 0 research report (2026-11-28); rule references are as given there. No rule text is reproduced. Inferred values are placeholders until the venue survey (M2-03).

| Value | NCAA (source `ncaa-2026`) | NFL (source `nfl-2026`) | NFHS (source `nfhs-2025`) |
|---|---|---|---|
| Goal-line planes at x = ±50 yd | D, 2-12-2 | D, 1-1-1 | I, 1-1-2 (360 ft overall minus two 30 ft end zones; end-zone depth from the diagram, secondary) |
| End-zone depth 10 yd | D, 2-12-3 | D, 1-1-1 | I, 1-1-2 diagram |
| Half width 80 ft | I, Appendix D (diagram, secondary reading) | D, 1-1-1 | D, 1-1-2 |
| Line width 4 in | D, 1-2-1-a | D, Field Markings note 2 | D, 1-2-3-c |
| Goal-line width | 4 in, D, 1-2-1-a (4 or 8 in allowed; the preset uses 4) | 8 in, D, 1-2-3 and note 2 | 4 in, I, 1-2-3-c (no goal-line-specific width) |
| Boundary (sideline, end line) width | 4 in, D, 1-2-1-a (minimum) | 6 ft, D, 1-1-2 (the solid white border, modelled as the boundary stripe) | 4 in, D, 1-2-3-c (minimum) |
| Yard lines every 5 yd, x = -45..45 yd | span the full width (inset 0, I: no gap stated) | D, 1-2-1; stop 8 in short of the border | D, 1-2-3-b; begin and end 4 in from each sideline |
| Goal-line stripe span across the field | as the yard lines | as the yard lines (I) | as the yard lines (I) |
| Hash marks | inbound edge 60 ft from each sideline (D, 1-2-1-j and 2-12-7; the inbound-edge reading follows the NFL Field Markings note 10, which states the college value), 24 in along y (D, 1-2-1-j), 4 in wide (I), every yard 1..99 from the -x goal line except multiples of 5 (I), both sides | inbound edge 70 ft 9 in from each sideline (D, 1-2-2 and note 10), 2 ft along y by 4 in (D, note 10), every yard (D, 1-2-2 item 2) except multiples of 5 (I), both sides | 53 ft 4 in from each sideline (D, 1-2-3-e), the mark centred there (I), 24 in along x by 4 in, bisected by each 5-yd line (D, 1-2-3-e), both sides; no one-yard marks (I: none required) |
| Sideline ticks (yard-line extensions) | 24 in along y from 4 in inside each sideline (D, 1-2-1-b), 4 in wide, every yard except multiples of 5 (I) | 2 ft along y from 8 in off the border (D, 1-2-2 item 2), 4 in wide, every yard except multiples of 5 (I) | omitted: optional (1-2-3-b note 1) |
| Numerals every 10 yd, x = -40..40 yd, both sides | top 9 yd from the sideline, 6 ft tall, each digit at most 4 ft wide (D, 1-2-1-h) | bottom 12 yd from the sideline (D, 1-2-4 item 1), 2 yd tall (I: the rule's "length" read as the glyph height), digit width 4 ft (I: not stated) | top 9 yd, 6 ft by 4 ft (D, 1-2-3-f; numerals optional, the preset assumes a numbered field) |
| Numeral box | one glyph marking per numeral (label `numeral`, ordinal = yards from the -x goal line, 10..90): a rectangle x = line ± (digit width + half the gap) by the documented y range; near-side numerals have their bottom toward the near sideline, the far side is mirrored. Gap 1 ft, I, "not stated": a placeholder for synthetic rendering, replaced by the venue survey. Same in all three. | | |
| Directional arrows | omitted (placement not stated in 1-2-1-i) | triangle (D, Field Markings note 9): 18 in crossfield base parallel to y, two 36 in sides (apex height sqrt(36² − 9²) in ≈ 34.857 in, I), base starts 15 in below the numeral top toward the near sideline and lies 6 in goalward of the numeral box, apex toward the nearer goal line; every numeral but the 50; both sides | omitted (no geometry in the rules) |
| Nine-yard marks | omitted: not required on a numbered field (1-2-1-k) | none | omitted: not required on a numbered field (1-2-3-f) |
| Try mark | none (8-3-2-c is a snap spot, not a marking) | 1 yd along y centred on y = 0, centre 2 yd into the field from each goal-line plane, 4 in wide (D, 1-2-4 item 2; the centre reading is I) | 24 in along y (minimum, D, 1-2-3-k), 4 in wide, centred on y = 0, 3 yd from each goal-line plane (centre I) |

Labels: `sideline`, `end_line`, `goal_line`, `yard_line`, `hash`, `sideline_tick`, `numeral`, `arrow`, `try_mark`. Classes: the lines are `line`; hashes, ticks and try marks `short_mark`; numerals and arrows `glyph`. Ordinals are yards from the -x goal line (yard lines 5..95, hashes and ticks 1..99, numerals and arrows 10..90); goal lines, end lines, sidelines and try marks are 0 (the -x or -y one) and 1. Marking counts: NCAA 363, NFL 381, NFHS 83.

## 6. Licence fit with MIT OR Apache-2.0
- **Compatible:** all "adopt" crates above, MTL (BSD-3), libajantv2 (MIT), ONNX Runtime (MIT), SAM 2 (Apache-2.0).
- **Compatible with conditions:**
  - GStreamer and FFmpeg: LGPL, dynamic linking, no GPL/nonfree FFmpeg build.
  - MPL-2.0 GStreamer Rust plugins: separate plugin libraries.
  - NDI, DeckLink and CUDA/TensorRT: proprietary runtimes, loaded at run time and never committed.
- **Conflicting (do not use or port):** GPL code (PnLCalib, NBJW, RVM, ndi-sdk-sys, ntv2-gst, sn-gamestate), AGPL (Ultralytics, FULBO), non-commercial code (BroadTrack, sportsfield_release), unlicensed repos and datasets, Slint, and weights trained on non-commercial datasets.
- **Patents:** Apache-2.0's patent grant covers contributors only. The third-party patents in §1.2 are unaffected by our licence.

## 7. Basketball court (D-030; court research report, 2026-12-01)

Restated in our own words from the court research report (2026-12-01; card "basketball court dimensions"), which read the rule books below. No rule text or diagram is reproduced. Basis: **R** the rule text states it; **D** read from the official diagram (NCAA calls its diagram not to scale; NFHS calls its diagram suggestive unless a rule says otherwise); **C** computed from R and D values. FIBA is out of scope. Values feed `data/sports/basketball.toml` (card M2-10), where each constant carries the same citation and a `documented`, `inferred` or `choice` basis (SPEC §9.3.6; a diagram reading or a computation is `inferred`).

### 7.1 Sources

| Code | Edition | Source | Rule references |
|---|---|---|---|
| NCAA | 2026-27 NCAA Men's Basketball Rules (Aug 2026); 2025-26 and 2026-27 Women's Rules (online, updated 2026-11-05) | https://ncaaorg.s3.amazonaws.com/championships/sports/basketball/rules/men/PRMBB_RulesBook.pdf ; https://ncaaorg.s3.amazonaws.com/championships/sports/basketball/rules/women/PRWBB_RulesBook.pdf | Rule 1, Sections 2 to 9, 13, 14, 17; court diagram (book pp. 15 to 17) |
| NFHS | NFHS Basketball Rules Book 2025-26, Rule 1 and Diagram 1 (sold; the 2026-27 change list has no Rule 1 dimension change) | https://www.nfhs.org/ ; court diagram https://assets.nfhs.org/umbraco/media/7213108/basketball-court-diagram.pdf | 1-1 to 1-8, 1-13, 1-17, Table 1 |
| NBA | 2026-27 Official NBA Playing Rules (Oct 2026) | https://official.nba.com/rule-no-1-court-dimensions-equipment/ | Rule No. 1, Sections I and II; court diagram |

All three books are copyrighted; NFHS sells its book. We cite edition and rule number only.

### 7.2 Dimensions

Distances are to the inside edge of the boundary lines unless stated. Lines are 2 in wide in all three books (NFHS: boundary lines at least 2 in).

| Value | NCAA (men and women) | NFHS | NBA |
|---|---|---|---|
| Court | 94 x 50 ft (R, 1-2.2) | at most 94 x 50 ft, 84 x 50 ft ideal (R, 1-1): a **parameter**, default 84 ft | 94 x 50 ft (R, 1-I-a) |
| Basket centre from end line | 63 in: board face 48 in, ring centre 15 in in front of it (D) | 63 in (D) | 63 in (R + D: board 4 ft, ring 18 in inside diameter, 6 in from the face) |
| Lane width, outside to outside | 12 ft (R, 1-6.1) | 12 ft (R, 1-5-1) | 16 ft (D) |
| Free-throw line | far edge 15 ft from the board face, so 19 ft from the end line to its outside edge (R, 1-6.5) | same (R, 1-6) | same (R, 1-I-c) |
| Free-throw circle | radius 6 ft to the outside edge (R) | same (R) | same; the half inside the lane is dashed (D) |
| Centre circle | radius 6 ft to the outside edge (R, 1-4.1) | same; line 1/4 to 2 in (R, 1-3-1, 1-3-3) | outer 6 ft to the outside edge, inner 2 ft to the inside edge (D) |
| Three-point arc radius (basket centre to outside edge) | 265.75 in, 6.750 m (R, 1-7.1) | 237 in, 6.020 m (R, 1-4-1) | 285 in, 7.239 m (R, 1-I-d) |
| Three-point corner (basket centre to outside edge of the straight) | 259.875 in, 6.601 m; 40 1/8 in from the sideline (R, D) | the straights run 63 in from the end line, so the arc is a true semicircle (R + C) | 264 in, 6.706 m: straights 3 ft in from the sideline (R, D) |
| Arc meets straight, from the end line | 118.57 in computed (C); the diagram prints a value about 0.2 in shorter | 63 in (C) | 170.37 in computed (C); the diagram prints a round 14 ft |
| Restricted-area arc | men only: 4 ft to the **inside** edge, straight back to the board face (R, men 1-8); none for women (women 1-8.1) | none (R, absence) | 4 ft to the inside edge (R, 1-I-i) |
| Lane-space marks | marks 2 x 8 in, blocks 12 x 8 in, spaces 36 in (R, 1-6.2, 1-6.4); positions from the diagram, low confidence past the first block | marks 2 x 8 in, three 36 in spaces a side (R, 1-5-2); first mark 7 ft 10 in from the end line (D) | marks 2 x 6 in, neutral zones 1 ft, contrasting the lane lines (R, D); positions low confidence |
| Other marks | 28 ft bench-side mark (D); coaching box to the 38 ft line (R, 1-9); end-line throw-in ticks recommended (R, women 1-3.7); restraining line 6 ft behind each end line (R, 1-3.3) | coaching-box line 28 ft from the end line (R, 1-13-2); broken restraining line at least 6 ft outside the end line, recommended (Table 1) | sideline hashes 28 ft, end-line hashes, lane-side hashes 13 ft (R, 1-I-e to g); stanchion areas (D) |

Modelling rules for the presets (from the report): keep the edge reference of every value explicit (arcs are dimensioned to the outside edge except the restricted area, to the inside edge); build the three-point line from the radius and the corner offset and compute where they meet, never from a diagram's printed junction; allow optional extra line sets (two restricted-area arcs, two three-point lines, secondary-sport lines in a contrasting colour that break at basketball lines).

### 7.3 Floor logos and ads

- **NCAA:** team, conference and association logos are unlimited as long as no required line is hidden (1-17.4); a centre logo may use an alternative circle style where it hides the circle (1-4.1). **At most two commercial logos on the playing court, each within a 10 x 10 ft box placed 8 1/2 ft from the division line and 4 1/2 ft from the sideline, at most one per half** (1-17.5). Ads are also allowed in the strip outside each sideline and between each end line and the restraining line (1-17.6). These regions are the default test-logo positions (M2-10, M2-12, M2-14).
- **NFHS:** no limit on commercial floor logos in Rule 1; a centre logo should not hide the division line or centre circle (1-3-3). **NBA:** no floor-logo rule in the book.
- Lines and logos are painted under the clear finish, so every painted area has the same gloss; painted areas crack along strip joints seasonally (flooring-industry guidance, secondary). For keying this means player reflections show across every colour region, mirrored and darker, and a reference plate goes stale over a season.

### 7.4 Keying prior art and patent notes (engineering notes, not legal advice)

- Off-patent recipes that fit a floor: a low-pass reference image of the insertion region with lines removed, drawn into the live pose, brightness and colour corrected from sensor points, a soft difference key with a cluster filter, mixed with the logo key and a transparency so floor texture shows through (US 5,953,076, expired 2016); the include/exclude colour key (US 6,229,550, expired 2018). Floor ads with colour occlusion were published by 2010 (US 2010/0251287, US 2011/0216167; grant status not checked).
- Reflection removal on shiny indoor floors from chromatic properties: Conte et al., ICIAP 2011 (paper, read at abstract level).
- **US 11,979,620** (ITRI, in force to 2042-12-29): claim 1, as read, chains a trained shot detector, a background mask, trained-model calibration to a field template and ad placement through the mask. Rated high for floor ads. Design-around in D-032. Already tracked: US 10,080,066, US 11,887,289, US 8,599,317 (§1.2, SPEC §18). A family on client-side interactive augmentations (in force to about 2035, in litigation) reads on client-side or data-triggered augmentations, low for a broadcast-side static floor key.

### 7.5 Datasets and code

No commercially usable basketball court-registration or player-mask dataset was found. Not usable: the DeepSport dataset (CC BY-NC-ND 4.0 or BY-NC-SA, non-commercial either way), DeepSportradar Basketball Instants (CC BY-NC-SA 4.0 or BY-NC-ND, non-commercial), the DeepSportradar calibration-challenge code (no licence), the calib3d and deepsport libraries (GPL-3.0 and non-commercial), KaliCalib (CeCILL-2.1 copyleft: paper only), SportsMOT (CC BY-NC 4.0). The DeepSportradar instance-segmentation code is Apache-2.0 but its data is non-commercial: design reference only. Community-labelled court sets on hosted dataset sites have per-set licences that must be checked one by one before any use. Recommendation adopted (D-032 d): synthetic courts from the presets plus Caleb's own footage.

## 8. Baseball (D-072; baseball research report, 2026-12-30)

Restated in our own words from the baseball research report by Robin (Head of Research, 2026-12-30), kept outside this public repo in the org research library as `research/notele-baseball-2026-12.md`; it read the rule books below, the pitch-tracking vendor's public feed documentation and the US patent claims. No rule text or diagram is reproduced, and no school, team, conference or venue is named. Basis: **R** the rule text states it; **D** read from the official diagram; **C** computed from R and D values; **I** inferred (a reading, a derivation or a value the books do not give). Order of the presets mirrors D-036 (b) for basketball: **NCAA first and fully tested, NFHS must work, MLB as data only**. Softball is out of scope (D-072). The values feed `data/sports/baseball.toml` (card MB-02), where each constant carries the same citation and a `documented`, `inferred` or `choice` basis (SPEC §9.3.6).

### 8.1 Sources

| Code | Edition | Source | Rule references |
|---|---|---|---|
| NCAA | 2027-28 NCAA Baseball Rules (Oct 2026 edition; primary). The 2025-26 book (Oct 2024) was used for its diagrams | https://ncaaorg.s3.amazonaws.com/championships/sports/baseball/rules/PRMBA_RulesBook.pdf | Rule 1 (Sections 1-2, 1-3, 1-5, 1-6 to 1-9, 1-18), 2-75 (strike zone) |
| NFHS | NFHS Baseball Rules 2023 (newer editions are sold and were not read; later secondary sources agree with the 2023 numbers) | https://www.nfhs.org/ (publisher; the report read a 2023 copy) | Rule 1-1, 1-2, Diagram 2; 2-7-2, 2-9-3, 2-35 |
| MLB | Official Baseball Rules 2026 | https://mktg.mlbstatic.com/mlb/official-information/2026-official-baseball-rules.pdf | 2.01 to 2.04, Appendix 2 and 3, Definitions ("Strike Zone") |

All three books are copyrighted; NFHS sells its book. We cite edition and rule number only.

### 8.2 Dimensions

| Value | NCAA (2027-28) | NFHS (2023) | MLB (2026) |
|---|---|---|---|
| Home plate | five-sided: a 17 in front edge, two 8 1/2 in sides, two 12 in edges meeting at the back point on the foul lines; flush with the ground (R, 1-6) | same (R, 1-2, Diagram 2) | same: a 17 in square with two corners cut off (R, 2.02) |
| Plate depth, back point to front edge | 17 in (C: the 12 in edges are the hypotenuses of 8 1/2 in legs; 8 1/2 x sqrt 2 = 12.02 in, which the books round to 12 in) | same (C) | same (C) |
| Pitcher's plate | 24 x 6 in (R, 1-8) | same (R) | same (R, 2.04) |
| Front edge of the pitcher's plate to the back point of home plate | 60 ft 6 in (R, 1-8) | same (R) | same (R, 2.04) |
| Mound | an 18 ft diameter circle (D, 1-9); centre 59 ft from the back point of home plate (**I** for NCAA: the NCAA diagram's centre value is not legible; MLB and NFHS give 59 ft) | 18 ft, centre 59 ft (R) | 18 ft, centre 59 ft; front of the pitcher's plate 18 in behind the mound centre (D, Appendix 3) |
| Mound height | top of the pitcher's plate 10 in above home plate (R, 1-9) | 10 in (R) | 10 in (R, 2.01) |
| Level table | 5 ft wide x 34 in deep around the pitcher's plate: 6 in in front of it, 22 in behind it, 18 in to each side (R, 1-9) | — | 5 ft x 34 in (D, Appendix 3) |
| Front slope | 1 in per ft for 6 ft toward home, starting 6 in in front of the pitcher's plate, then blending to grade (R, 1-9) | 1 in per ft (R, 1-2) | 1 in per ft over 6 ft (R, 2.01) |
| Back slope | not dimensioned. If the back edge of the table meets grade at the circle's edge, it drops 10 in over about 5.2 ft, about 1.9 in per ft or **about 9°** (I, research report's arithmetic) | not dimensioned | not dimensioned |
| Base paths | 90 ft square; home to second 127 ft 3 3/8 in (R, 1-2, 1-5) | 90 ft (R) | 90 ft; 127 ft 3 3/8 in (R, 2.01) |
| Bases | 15 in square standard, 18 in permitted (2027-28 change); a double first base required (R, 1-7) | — | 18 in (R, 2.03) |
| Batter's box | 4 x 6 ft, all four sides lined, 6 in from the plate (R, 1-3; D) | 4 x 6 ft (R, 2-7-2) | 4 x 6 ft (D, Appendix 2) |
| Catcher's box | must be lined; **size not dimensioned** in the NCAA book (R, 1-3) | 43 in x 8 ft (R, 2-9-3) | 43 in x 8 ft (D, Appendix 2) |
| Line width | 2 to 3 in, chalk or another non-burning white (R, 1-3) | 2 1/2 in recommended (R) | not given |
| Home plate to backstop | **45 ft recommended** for new fields (R, 1-5-b) | an unlabelled 60 ft on the diagram (D, I) | 60 ft or more recommended (R, 2.01) |
| Backstop height | not given; padding on backstops recommended (R, 1-2-e) | not given | not given (a league field guide describes netting as normally about 80 x 24 ft: a guide, not a rule) |
| Infield grass line | not given (a venue item) | 95 ft radius (D) | 95 ft radius from the centre of the pitcher's plate (R, 2.01) |

Modelling rules for the presets (MB-02): keep every edge reference explicit, as for the court (`_front`, `_back_point`, `_centre`); derive the plate depth and the mound's table and slope positions from the rule values, never from a diagram's printed figure; the mound centre for NCAA is `inferred` and flagged; the catcher's box is a parameter on NCAA with no default length taken from another book (`inferred`, low confidence, never a calibration point); home plate to backstop, backstop height, pad height, net coverage, the infield grass line and every mowed or cut line are **venue** values, not sport data. The batter's-box position along the home-to-second axis is not in the report: MB-02 reads it from the diagrams and marks it `inferred`.

**Softball (not built, one line):** no mound (a flat pitching circle), a shorter pitching distance and base paths, and a backstop much closer to the plate, so it fills more of the frame; a softball file would be another sport file, not engine work.

### 8.3 Strike zone (paraphrased)

| Body | Width | Top | Bottom | Stance |
|---|---|---|---|---|
| NCAA (2027-28, 2-75; unchanged from 2025-26) | over home plate (17 in) | midpoint between the top of the shoulders and the top of the uniform pants | bottom of the kneecaps | as the batter is prepared to swing |
| MLB (2026, Definitions) | over home plate | same midpoint | the hollow just below the kneecap | as prepared to swing |
| NFHS (2023, 2-35) | over home plate | halfway between the shoulders and the waistline | the knees | natural stance; a crouch does not lower it |
| MLB automated-zone convention (2026, operational, not a rule book) | the plate | **53.5 % of the batter's standing height** | **27 % of standing height** | measured standing, without shoes |

For a broadcast box the NCAA and MLB definitions differ by about an inch at the bottom, inside what the box resolves on air. The percentage convention is a documented default that needs only a roster height, which is why the box in this plan is sized from it (D-072).

Pitch-location data: the tracking systems in college parks report where the ball crosses the **front plane of home plate**. The dominant vendor's in-stadium broadcast feed is JSON over UDP, one message per pitch, first message under 300 ms after the ball crosses the plate, with the crossing point and speeds but **no zone bounds**; its licence sits with each school's baseball operation and is limited to coaching use unless amended. That data path is not in this plan's February scope (D-072, Q20). A CC BY 4.0 table of one season's college pitch data (no video) is usable for a feed parser's tests if that card opens.

### 8.4 How broadcasts use baseball virtual graphics (functional descriptions only; no code, assets, UI or names are reused)

- **Two families.** (1) A **strike-zone box over the centre-field pitch shot**, drawn over everything and never keyed under the batter, usually paired with a pitch-location dot from a tracking system. Every documented on-air zone is an overlay on the CF image or a 3D replay; none is keyed. (2) **Virtual signage keyed under the players**: on the wall behind home plate (seen from the CF camera, sometimes also a tighter CF camera), on the batter's eye (seen from high home) and, since 2020 at the professional level, on the back of the mound and in foul-territory grass. Tracers, home-run trajectories, defensive-shift and runner-lead graphics need full ball or player tracking and appear mostly in replays at the national professional level; none was found running live in college.
- **Zone sizing.** Since the first broadcast zone (2001) an operator has set the top and bottom per batter, from a camera on the batter or from presets; the box height varies from hitter to hitter. The expired zone patent (US 7,341,530, expired 2024-04-14) teaches the operator-preset box and an edge-offset correction. The zone is always shown on the CF pitch camera, usually offset from dead centre; no source gives the offset.
- **Behind the plate.** Backstop padding was the original insertion target (expired US 5,953,076 names it). Early systems used a physical blank green or blue panel as a chroma target. A current software-only system at the professional level runs on two cameras (CF and high home) and keys players, umpire, bat and ball in front of the virtual ad. College backstops increasingly carry live LED panels beside the batter; replacing a moving LED board is far harder for a colour keyer than keying a **solid pad**, so the target is solid padding (D-072).
- **College reality.** One graphics product lists "pitcher's mound / virtual backstop" in its collegiate brief (a capability claim, not a named deployment). No public case study of virtual backstop or field-logo insertion in a college broadcast was found. A physical back-of-mound logo became legal for NCAA Division I regular-season and conference play from 2026-08-01 (§8.5).

### 8.5 Field logos and ads

- **NCAA (new for 2027-28, 1-18):** up to four commercial or non-profit logos in foul territory and two in the outfield, recommended up to 15 x 15 ft; the colour must contrast with the ball and must not interfere with field markings; no logos inside the infield **except one on the back of the mound**. Approved for non-championship competition from 2026-08-01. A virtual back-of-mound logo mirrors what is now legal physically.
- **NCAA championships:** the host manual bars unapproved signage, electronic signage included, in preliminary rounds. No NCAA rule on virtual broadcast insertion was found. **Treated as off-limits for sponsor inserts unless the rights holder agrees** (D-072; a business permission, not a code issue).
- **NFHS:** no national field-logo or virtual-ad rule found. **MLB:** any virtual or augmented-reality signage is an advertising enhancement subject to league or club approval (data only here; no MLB-specific work).
- **Rights deals:** whether a college broadcaster may insert virtual sponsors is set by media-rights terms that are not public. It is an open business item for whoever books the show (D-072), not engineering.

### 8.6 Surfaces and keying (engineering notes)

- **Mound geometry (I, research report's geometry).** The back of an NCAA mound faces the CF camera and drops about 10 in over about 5.2 ft (about 9°). From a CF camera 15 to 40 ft up and about 340 to 380 ft from the mound, the ground is seen at only 2.3° to 6.7°, so a logo on the back slope appears **2.3 to 5 times taller than a flat-ground model predicts**. A flat ground with a crown (SPEC §4.2) cannot hold it: the graphic needs its own tilted plane at the venue's slope. Without a survey (Caleb, Q25), the slope is calibrated from the rule-book table and the image (SPEC §21.4); surveyed points are an optional extra.
- **Dirt.** No public engineering source covers cleat marks, raking, watering or the rosin bag. Wet and dry clay differ a lot in luminance, so a fixed colour key on dirt drifts: re-sample the reference between innings or use the clean-plate difference key (SPEC §10.4), with its lighting correction.
- **Net in front of the backstop.** No vendor, paper or patent describes net handling for insertion. On a tight 1080p CF shot the backstop is about 7 to 12 px per inch, so 3 mm twine is about 0.8 to 1.4 px wide: the net reads as a faint semi-transparent veil, not a clean occluder. Workable: render the logo and add back the measured live-minus-clean-plate residual (the R1/R2 approach already screened for floor reflections, inside D-032), or draw a matching synthetic net texture over the logo. A per-strand matte is not practical at that resolution. On many fields the net starts at the top of the wall and covers the seats, not the pad: net coverage is a venue item.

### 8.7 Patent notes (US; engineering notes, not legal advice)

- **Free prior art:** US 7,341,530 (the operator-preset zone box, edge-offset correction, a keyer; expired 2024-04-14); US 5,912,700 (object enhancement in sports video; expired); US 7,116,342 (insertion via a trained view model; expired about 2024); US 5,953,076 (backstop padding as a target, difference key against a reference; expired 2016).
- **Live, avoid the claimed combination:** one family (US 10,076,698 and continuations to US 12,290,737, plus two pending publications; nominal expiry about 2036) claims a zone **determined from images of the batter**, plus **tracking the ball** (two or more cameras in most claims), **deciding ball or strike**, and in later claims **saving the per-batter zone for reuse**. US 12,616,891 (to about 2043) claims zone limits from **batter limb lengths measured in calibrated camera images**. US 9,855,481 (to about 2030-02) claims a **radar-measured trajectory drawn into a camera image**: high for any tracer or trajectory from radar data; a plate-crossing dot alone is lower because no trajectory is drawn (our reading). Also seen, low for this design: a multi-camera plane-crossing patent and an install-cameras-and-auto-umpire patent (both to about 2044; no own tracking here), and a multi-exposure composite patent (only for stroboscopic images).
- **Already tracked (D-032, SPEC §18):** US 10,080,066 and US 11,887,289. The baseball keyers follow the same guard-rails.
- The design rules that follow from these notes are D-072 (c) and SPEC §21.8.

### 8.8 Datasets and code

| Dataset | What | Licence (as stated) | Use here |
|---|---|---|---|
| A published college pitch-tracking table (21 games, 3,344 pitches, no video) | pitch-level data | CC BY 4.0 | **allowed** for a feed parser, unit tests and sign conventions, if the pitch-dot card opens |
| A player and umpire instance-segmentation set (731 professional-league broadcast frames) | masks | MIT stated; footage rights not stated; unverified | evaluation only, at most; never training |
| A baseball computer-vision model and image collection from professional broadcasts | detection models and images | **AGPL-3.0** community edition plus commercial | **not used** (AGPL, D-072) |
| Called-pitch metadata with links to league video; league stat-site data | metadata | MIT on metadata, video is the league's; individual non-commercial use only | field definitions only |
| Activity-clip sets | clips | no licence or non-commercial | not used |

Recommendation adopted (D-072): synthetic ballparks from the presets (MB-03), with an operated-camera motion model (MB-06a), until the CF camera is deployed. After that, footage from the deployed camera (Caleb, Q24, D-072 n). Ordinary school recordings are supported input, with no bit-rate floor (D-051).

### 8.9 Operated cameras and calibration without a survey (D-072 l, m)

- **What the research shows.**
  - The current professional system runs on the game's own CF and high-home cameras, centrally, from the broadcast feed (§8.4). One college-level graphics product says it needs "no additional equipment or encoded cameras", that is, image-based tracking of operated cameras.
  - Neither publishes a method. No public source was found on how such systems register a returning pitch shot, or how they calibrate a venue.
  - So nothing here is borrowed: the design in SPEC §21.4 (re-registration against calibrated reference framings, and calibration from recordings plus the rule-book geometry) is this project's own.
- **Engineering arithmetic, not research** (SPEC §21.4).
  - For a camera on a fixed head 400 ft out, two framings differ by a pure image warp, up to the entrance pupil's parallax: under about 0.3 px between the plate and the pad for an assumed 0.15 to 0.3 m nodal offset.
  - Ground-only calibration on the CF geometry gives a zone-top e95 of about 0.3 to 1.0 in, depending on framing width and marking bias.
  - Both are to be checked against the deployed camera's first clips (MB-06).
