//! THROWAWAY Phase 0 stack spike (card P0-C, brief §9.4). Not engine code.
//!
//! `gen`: render a synthetic 1080p59.94 field clip on the GPU (10-bit 4:2:2).
//! `run`: file in -> decode -> GPU upload -> project + draw two ground-plane
//! lines -> key over the video in Y'CbCr -> readback -> encode -> file out,
//! optionally with one ONNX model per frame. Prints per-stage timings.

mod camera;
mod gpu;
mod io;
mod model;

use std::fmt::Write as _;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};

use crate::camera::Camera;
use crate::gpu::{Gpu, Layer, MODEL_LEN};
use crate::io::{Codec, FfmpegReader, FfmpegWriter, FrameReader, FrameWriter};

const W: u32 = 1920;
const H: u32 = 1080;
const POOL: usize = 4;
const WARMUP: usize = 5;
const REALTIME_FPS: f64 = 60000.0 / 1001.0;

struct Args {
    cmd: String,
    input: Option<String>,
    output: Option<String>,
    frames: u32,
    codec: Codec,
    io: String,
    model: Option<String>,
    model_mode: String,
    ep: String,
    threads: usize,
    verify: bool,
    report: Option<String>,
    host: String,
}

fn parse_args() -> Result<Args> {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().unwrap_or_else(|| "help".to_string());
    let mut a = Args {
        cmd,
        input: None,
        output: None,
        frames: 600,
        codec: Codec::Prores,
        io: "ffmpeg".to_string(),
        model: None,
        model_mode: "serial".to_string(),
        ep: "cpu".to_string(),
        threads: 4,
        verify: false,
        report: None,
        host: "unlabelled host".to_string(),
    };
    while let Some(flag) = it.next() {
        let mut val = || it.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--in" => a.input = Some(val()?),
            "--out" => a.output = Some(val()?),
            "--frames" => a.frames = val()?.parse()?,
            "--codec" => a.codec = Codec::parse(&val()?)?,
            "--io" => a.io = val()?,
            "--model" => a.model = Some(val()?),
            "--model-mode" => a.model_mode = val()?,
            "--ep" => a.ep = val()?,
            "--threads" => a.threads = val()?.parse()?,
            "--verify" => a.verify = true,
            "--report" => a.report = Some(val()?),
            "--host" => a.host = val()?,
            other => bail!("unknown flag {other}"),
        }
    }
    Ok(a)
}

const USAGE: &str = "notele-spike (THROWAWAY Phase 0 spike)
  info
  gen --out FILE [--frames N] [--codec prores|ffv1] [--io ffmpeg|gst]
  run --in FILE --out FILE [--frames N] [--codec prores|ffv1] [--io ffmpeg|gst]
      [--model FILE.onnx] [--model-mode serial|async] [--ep cpu|cuda|tensorrt]
      [--threads N] [--verify] [--report FILE.md] [--host LABEL]
  model-bench --model FILE.onnx [--frames N] [--ep cpu|cuda|tensorrt] [--threads N]";

fn main() -> Result<()> {
    let a = parse_args()?;
    match a.cmd.as_str() {
        "info" => info(),
        "gen" => generate(&a),
        "run" => run(&a),
        "model-bench" => model_bench(&a),
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}

fn info() -> Result<()> {
    let gpu = Gpu::new(W, H)?;
    println!("{}", adapter_line(&gpu));
    Ok(())
}

/// Inference alone (no video pipeline competing for the CPU): N runs on a
/// constant mid-grey input.
fn model_bench(a: &Args) -> Result<()> {
    let path = a.model.as_deref().context("--model FILE")?;
    let t = Instant::now();
    let mut m = model::Model::load(path, &a.ep, a.threads)?;
    let load = ms(t);
    let input = vec![0.5f32; MODEL_LEN];
    let mut s = Series::default();
    for _ in 0..a.frames {
        let t = Instant::now();
        std::hint::black_box(m.infer(&input)?);
        s.0.push(ms(t));
    }
    let mut rep = String::new();
    let _ = writeln!(
        rep,
        "host: {} | model {} | ep {} | threads {} | load {load:.0} ms",
        a.host,
        short(path),
        a.ep,
        a.threads
    );
    let _ = writeln!(
        rep,
        "| stage | mean ms | p50 | p95 | max | n |\n|---|---|---|---|---|---|"
    );
    row(&mut rep, "inference alone", &s);
    print!("{rep}");
    Ok(())
}

fn adapter_line(gpu: &Gpu) -> String {
    let i = &gpu.info;
    format!(
        "adapter: {} | backend {:?} | type {:?} | driver {} {}",
        i.name, i.backend, i.device_type, i.driver, i.driver_info
    )
}

fn open_reader(io: &str, path: &str) -> Result<Box<dyn FrameReader>> {
    match io {
        "ffmpeg" => Ok(Box::new(FfmpegReader::open(path, W, H)?)),
        #[cfg(feature = "gst")]
        "gst" => Ok(Box::new(io::gst::GstReader::open(path, W, H)?)),
        other => bail!("io backend {other:?} not built in"),
    }
}

fn open_writer(io: &str, path: &str, codec: Codec) -> Result<Box<dyn FrameWriter>> {
    match io {
        "ffmpeg" => Ok(Box::new(FfmpegWriter::create(path, W, H, codec)?)),
        #[cfg(feature = "gst")]
        "gst" => Ok(Box::new(io::gst::GstWriter::create(path, W, H, codec)?)),
        other => bail!("io backend {other:?} not built in"),
    }
}

/// Encoder thread: writes frames, times each write (blocking = encode cost
/// plus pipe backpressure), recycles buffers.
fn spawn_writer(
    mut writer: Box<dyn FrameWriter>,
    rx: Receiver<Vec<u8>>,
    recycle: SyncSender<Vec<u8>>,
) -> thread::JoinHandle<Result<Vec<f64>>> {
    thread::spawn(move || {
        let mut times = Vec::new();
        for buf in rx {
            let t = Instant::now();
            writer.write_frame(&buf)?;
            times.push(ms(t));
            // The pool may already be dropped at shutdown; that is fine.
            let _ = recycle.send(buf);
        }
        writer.finish()?;
        Ok(times)
    })
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

#[derive(Default)]
struct Series(Vec<f64>);

impl Series {
    fn summary(&self) -> Option<(f64, f64, f64, f64)> {
        let v: Vec<f64> = self.0.iter().skip(WARMUP).copied().collect();
        if v.is_empty() {
            return None;
        }
        let mut s = v.clone();
        s.sort_by(f64::total_cmp);
        let pct = |p: f64| s[((s.len() - 1) as f64 * p).round() as usize];
        Some((
            v.iter().sum::<f64>() / v.len() as f64,
            pct(0.5),
            pct(0.95),
            s[s.len() - 1],
        ))
    }
}

fn row(out: &mut String, name: &str, s: &Series) {
    match s.summary() {
        Some((mean, p50, p95, max)) => {
            let _ = writeln!(
                out,
                "| {name} | {mean:.2} | {p50:.2} | {p95:.2} | {max:.2} | {} |",
                s.0.len()
            );
        }
        None => {
            let _ = writeln!(out, "| {name} | not measured | | | | 0 |");
        }
    }
}

fn generate(a: &Args) -> Result<()> {
    let out = a.output.as_deref().context("--out FILE")?;
    let gpu = Gpu::new(W, H)?;
    println!("{}", adapter_line(&gpu));
    let writer = open_writer(&a.io, out, a.codec)?;
    let (out_tx, out_rx) = sync_channel::<Vec<u8>>(POOL);
    let (free_tx, free_rx) = sync_channel::<Vec<u8>>(POOL);
    for _ in 0..POOL {
        free_tx.send(vec![0u8; gpu.frame_bytes()])?;
    }
    let enc = spawn_writer(writer, out_rx, free_tx);
    let mut truth = String::from("frame,pan_rad,tilt_rad,focal_px,cx,cy,k1,cam_x,cam_y,cam_z\n");
    let (mut render, mut readback) = (Series::default(), Series::default());
    let t0 = Instant::now();
    for i in 0..a.frames {
        let cam = Camera::spike_trajectory(i, W, H);
        let _ = writeln!(
            truth,
            "{i},{:.9},{:.9},{:.6},{:.3},{:.3},{:.6},{:.4},{:.4},{:.4}",
            cam.pan,
            cam.tilt,
            cam.focal_px,
            cam.principal.x,
            cam.principal.y,
            cam.k1,
            cam.position.x,
            cam.position.y,
            cam.position.z
        );
        let t = Instant::now();
        gpu.render(&cam.uniform(i), Layer::Field, false)?;
        render.0.push(ms(t));
        let mut buf = free_rx.recv()?;
        let t = Instant::now();
        gpu.readback(&mut buf, None)?;
        readback.0.push(ms(t));
        out_tx.send(buf)?;
    }
    drop(out_tx);
    let enc_times = enc
        .join()
        .map_err(|_| anyhow!("encoder thread panicked"))??;
    let wall = t0.elapsed().as_secs_f64();
    std::fs::write(format!("{out}.camera.csv"), truth)?;
    let mut rep = String::new();
    let _ = writeln!(
        rep,
        "gen: {} frames in {wall:.2} s = {:.1} fps",
        a.frames,
        f64::from(a.frames) / wall
    );
    let _ = writeln!(
        rep,
        "| stage | mean ms | p50 | p95 | max | n |\n|---|---|---|---|---|---|"
    );
    row(&mut rep, "render field + Y'CbCr", &render);
    row(&mut rep, "readback", &readback);
    row(&mut rep, "encode (write)", &Series(enc_times));
    print!("{rep}");
    Ok(())
}

#[derive(Default)]
struct Verify {
    frames: u32,
    luma_changed: u64,
    luma_changed_outside: u64,
    chroma_changed_outside: u64,
    layer_px: u64,
}

/// Bit-exact passthrough check: a sample may change only where the graphics
/// layer has alpha != 0 (chroma: at its own or a neighbouring luma column).
fn verify_frame(v: &mut Verify, mask: &[bool], src: &[u8], dst: &[u8]) {
    let s16 = |b: &[u8], i: usize| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]);
    let (w, h) = (W as usize, H as usize);
    v.frames += 1;
    v.layer_px += mask.iter().filter(|m| **m).count() as u64;
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if s16(src, i) != s16(dst, i) {
                v.luma_changed += 1;
                if !mask[i] {
                    v.luma_changed_outside += 1;
                }
            }
        }
        for c in 0..w / 2 {
            let x = 2 * c;
            let near = mask[y * w + x]
                || mask[y * w + (x + 1).min(w - 1)]
                || (x > 0 && mask[y * w + x - 1]);
            for plane in 0..2 {
                let i = w * h + plane * (w * h / 2) + y * (w / 2) + c;
                if s16(src, i) != s16(dst, i) && !near {
                    v.chroma_changed_outside += 1;
                }
            }
        }
    }
}

fn run(a: &Args) -> Result<()> {
    let input = a.input.clone().context("--in FILE")?;
    let out = a.output.as_deref().context("--out FILE")?;
    let t0 = Instant::now();
    let gpu = Gpu::new(W, H)?;
    let gpu_init_ms = ms(t0);
    let mut model = match &a.model {
        Some(p) => {
            let t = Instant::now();
            let m = model::Model::load(p, &a.ep, a.threads)?;
            println!("model loaded in {:.0} ms (ep {})", ms(t), m.ep);
            Some(m)
        }
        None => None,
    };
    let fb = gpu.frame_bytes();

    // Decoder thread.
    let (free_in_tx, free_in_rx) = sync_channel::<Vec<u8>>(POOL);
    let (full_tx, full_rx) = sync_channel::<(Vec<u8>, f64)>(POOL);
    for _ in 0..POOL {
        free_in_tx.send(vec![0u8; fb])?;
    }
    let io_kind = a.io.clone();
    let max_frames = a.frames;
    let t_start = Instant::now();
    let dec = thread::spawn(move || -> Result<u32> {
        let mut reader = open_reader(&io_kind, &input)?;
        let mut n = 0;
        while n < max_frames {
            let Ok(mut buf) = free_in_rx.recv() else {
                break;
            };
            let t = Instant::now();
            if !reader.read_frame(&mut buf)? {
                break;
            }
            if full_tx.send((buf, ms(t))).is_err() {
                break;
            }
            n += 1;
        }
        Ok(n)
    });

    // Encoder thread.
    let writer = open_writer(&a.io, out, a.codec)?;
    let (out_tx, out_rx) = sync_channel::<Vec<u8>>(POOL);
    let (free_out_tx, free_out_rx) = sync_channel::<Vec<u8>>(POOL);
    for _ in 0..POOL {
        free_out_tx.send(vec![0u8; fb])?;
    }
    let enc = spawn_writer(writer, out_rx, free_out_tx);

    // Async model thread (analysis must never hold up the output, brief §2.2).
    let async_model = a.model_mode == "async";
    let (m_tx, m_handle) = if async_model {
        let mut m = model.take().context("--model-mode async needs --model")?;
        let (tx, rx) = sync_channel::<Vec<f32>>(1);
        let h = thread::spawn(move || -> Result<Series> {
            let mut s = Series::default();
            for input in rx {
                let t = Instant::now();
                std::hint::black_box(m.infer(&input)?);
                s.0.push(ms(t));
            }
            Ok(s)
        });
        (Some(tx), Some(h))
    } else {
        (None, None)
    };

    let mut s_dec = Series::default();
    let mut s_up = Series::default();
    let mut s_render = Series::default();
    let mut s_read = Series::default();
    let mut s_infer = Series::default();
    let mut s_gpu_total = Series::default();
    let mut s_wait = Series::default();
    let mut skipped = 0u32;
    let mut model_in = vec![0f32; MODEL_LEN];
    let want_model = model.is_some() || async_model;
    let mut ver = Verify::default();
    let mut i = 0u32;
    while let Ok((buf, dec_ms)) = full_rx.recv() {
        s_dec.0.push(dec_ms);
        let tf = Instant::now();
        let t = Instant::now();
        gpu.upload(&buf)?;
        s_up.0.push(ms(t));
        let cam = Camera::spike_trajectory(i, W, H);
        let t = Instant::now();
        gpu.render(&cam.uniform(i), Layer::Lines, want_model)?;
        s_render.0.push(ms(t));
        let gpu_so_far = ms(tf);
        let t = Instant::now();
        let mut obuf = free_out_rx.recv()?;
        s_wait.0.push(ms(t));
        let t = Instant::now();
        gpu.readback(&mut obuf, want_model.then_some(&mut model_in[..]))?;
        let read_ms = ms(t);
        s_read.0.push(read_ms);
        s_gpu_total.0.push(gpu_so_far + read_ms);
        if a.verify && i.is_multiple_of(60) {
            let mask = gpu.layer_mask()?;
            verify_frame(&mut ver, &mask, &buf, &obuf);
        }
        if let Some(m) = model.as_mut() {
            let t = Instant::now();
            std::hint::black_box(m.infer(&model_in)?);
            s_infer.0.push(ms(t));
        } else if let Some(tx) = &m_tx {
            match tx.try_send(model_in.clone()) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => skipped += 1,
                Err(TrySendError::Disconnected(_)) => bail!("model thread died"),
            }
        }
        out_tx.send(obuf)?;
        // The decoder may have stopped already; dropping the buffer is fine.
        let _ = free_in_tx.send(buf);
        i += 1;
    }
    drop(out_tx);
    drop(m_tx);
    let n_dec = dec
        .join()
        .map_err(|_| anyhow!("decoder thread panicked"))??;
    let enc_times = enc
        .join()
        .map_err(|_| anyhow!("encoder thread panicked"))??;
    let wall = t_start.elapsed().as_secs_f64();
    if let Some(h) = m_handle {
        s_infer = h.join().map_err(|_| anyhow!("model thread panicked"))??;
    }
    if n_dec != i {
        bail!("decoded {n_dec} frames but processed {i}");
    }
    let fps = f64::from(i) / wall;

    let mut rep = String::new();
    let _ = writeln!(rep, "host: {}", a.host);
    let _ = writeln!(rep, "{}", adapter_line(&gpu));
    let _ = writeln!(
        rep,
        "io {} | codec {:?} | model {} | mode {} | ep {} | threads {} | gpu init {gpu_init_ms:.0} ms",
        a.io,
        a.codec,
        a.model.as_deref().map(short).unwrap_or("none"),
        if want_model {
            a.model_mode.as_str()
        } else {
            "-"
        },
        a.ep,
        a.threads
    );
    let _ = writeln!(
        rep,
        "end to end: {i} frames in {wall:.2} s = {fps:.1} fps = {:.2}x real time (59.94) -> {}",
        fps / REALTIME_FPS,
        if fps > REALTIME_FPS {
            "FASTER than real time"
        } else {
            "SLOWER than real time"
        }
    );
    let _ = writeln!(
        rep,
        "per-stage wall ms, first {WARMUP} frames excluded from stats:"
    );
    let _ = writeln!(
        rep,
        "| stage | mean ms | p50 | p95 | max | n |\n|---|---|---|---|---|---|"
    );
    row(&mut rep, "decode (read, decoder thread)", &s_dec);
    row(&mut rep, "upload", &s_up);
    row(&mut rep, "render + composite (+ model prep)", &s_render);
    row(&mut rep, "readback", &s_read);
    row(
        &mut rep,
        "GPU stages total (upload+render+readback)",
        &s_gpu_total,
    );
    row(
        &mut rep,
        "wait for free output buffer (encoder backpressure)",
        &s_wait,
    );
    row(
        &mut rep,
        if async_model {
            "inference (model thread)"
        } else {
            "inference (main thread)"
        },
        &s_infer,
    );
    row(
        &mut rep,
        "encode (write, encoder thread)",
        &Series(enc_times),
    );
    if async_model {
        let _ = writeln!(
            rep,
            "async model: {} inferences, {skipped} frames skipped (model busy)",
            s_infer.0.len()
        );
    }
    let mut verify_failed = false;
    if a.verify {
        let _ = writeln!(
            rep,
            "verify ({} frames): layer covers {:.3}% of pixels; luma samples changed {}; \
             changed OUTSIDE layer: luma {}, chroma {} (want 0, 0)",
            ver.frames,
            100.0 * ver.layer_px as f64 / (f64::from(ver.frames.max(1)) * f64::from(W * H)),
            ver.luma_changed,
            ver.luma_changed_outside,
            ver.chroma_changed_outside
        );
        verify_failed = ver.luma_changed_outside != 0 || ver.chroma_changed_outside != 0;
    }
    print!("{rep}");
    if let Some(p) = &a.report {
        std::fs::write(p, &rep)?;
    }
    if verify_failed {
        bail!("passthrough is not bit-exact outside the graphics layer");
    }
    Ok(())
}

fn short(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{FIELD_WIDTH, YARD};
    use glam::Vec3;

    /// GPU line placement agrees with the CPU reference projection (pinhole +
    /// k1) to within a pixel, and the layer is empty a few pixels away.
    /// Needs a GPU adapter (Metal on macOS, lavapipe in the Linux container).
    #[test]
    fn gpu_line_matches_cpu_projection() {
        let gpu = Gpu::new(W, H).unwrap();
        for frame in [0u32, 150, 300] {
            let cam = Camera::spike_trajectory(frame, W, H);
            gpu.render(&cam.uniform(frame), Layer::Lines, false)
                .unwrap();
            let mask = gpu.layer_mask().unwrap();
            let mut checked = 0;
            for k in 1..10 {
                let y = FIELD_WIDTH * k as f32 / 10.0;
                let Some(px) = cam.project(Vec3::new(35.0 * YARD, y, 0.0)) else {
                    continue;
                };
                let (x, yy) = (px.x.floor() as i64, px.y.floor() as i64);
                if !(8..i64::from(W) - 8).contains(&x) || !(0..i64::from(H)).contains(&yy) {
                    continue;
                }
                let at = |x: i64| {
                    (0..i64::from(W)).contains(&x) && mask[(yy * i64::from(W) + x) as usize]
                };
                assert!(
                    at(x) || at(x - 1) || at(x + 1),
                    "frame {frame}: no layer at {px:?}"
                );
                // The midpoint of the layer's run along this row lies on the
                // projected centre line (the band is locally straight).
                let start = if at(x) {
                    x
                } else if at(x - 1) {
                    x - 1
                } else {
                    x + 1
                };
                let (mut l, mut r) = (start, start);
                while at(l - 1) {
                    l -= 1;
                }
                while at(r + 1) {
                    r += 1;
                }
                let mid = (l + r + 1) as f32 / 2.0;
                assert!(
                    (mid - px.x).abs() < 1.5 && r - l < 80,
                    "frame {frame}: run {l}..={r} (mid {mid}) vs CPU {px:?}"
                );
                checked += 1;
            }
            assert!(checked >= 3, "frame {frame}: line mostly off-screen");
        }
    }

    /// Keying in Y'CbCr leaves every sample outside the layer bit-exact, and
    /// does change samples under it. Input: a full-range 10-bit ramp.
    #[test]
    fn passthrough_is_bit_exact_outside_layer() {
        let gpu = Gpu::new(W, H).unwrap();
        let n = gpu.frame_bytes() / 2;
        let src: Vec<u8> = (0..n)
            .flat_map(|i| (64 + (i * 7 % 877) as u16).to_le_bytes())
            .collect();
        let mut dst = vec![0u8; src.len()];
        gpu.upload(&src).unwrap();
        let cam = Camera::spike_trajectory(42, W, H);
        gpu.render(&cam.uniform(42), Layer::Lines, false).unwrap();
        gpu.readback(&mut dst, None).unwrap();
        let mask = gpu.layer_mask().unwrap();
        let mut v = Verify::default();
        verify_frame(&mut v, &mask, &src, &dst);
        assert!(v.layer_px > 1000, "layer too small: {}", v.layer_px);
        assert!(v.luma_changed > 1000, "composite did nothing");
        assert_eq!((v.luma_changed_outside, v.chroma_changed_outside), (0, 0));
    }
}
