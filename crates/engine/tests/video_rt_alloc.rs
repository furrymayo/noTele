//! The allocation-counting test (DESIGN §10.4; SPEC §3.4 "no allocation on
//! real-time threads"). A test-only counting allocator wraps `System` and
//! counts every allocation and deallocation made on a thread that called
//! `video::rt::mark_current_thread_rt()`; a full RealTime run with the test
//! render, audio, ancillary data, the check sink and a control client must
//! leave both counts at zero. A negative control proves the counter moves.
//!
//! This file is the second `unsafe` exception of the workspace (the first is
//! `notele_ipc::sys`, D-033): test code only, delegating to `System`.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use notele_engine::video::rt::is_rt_thread;

static RT_ALLOCS: AtomicU64 = AtomicU64::new(0);
static RT_DEALLOCS: AtomicU64 = AtomicU64::new(0);

/// Test-only counting allocator; delegates to `System`. `is_rt_thread` is a
/// thread-local read with no allocation, so it is safe to call here.
struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_rt_thread() {
            RT_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: the same contract as the caller's; `System` is the real
        // allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if is_rt_thread() {
            RT_DEALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if is_rt_thread() {
            RT_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: as `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if is_rt_thread() {
            RT_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: `ptr` came from `System` with `layout`; `new_size` is the
        // caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// The two tests share the counters: one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod video {
    use super::{RT_ALLOCS, RT_DEALLOCS, SERIAL};
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use notele_core::geometry::ImageSize;
    use notele_core::video::PixelLayout;
    use notele_engine::video::config::{Config, LayerSource, OutputKind};
    use notele_engine::video::control::{self, command, result};
    use notele_engine::video::core::{VideoCore, counter, io_from_config};
    use notele_engine::video::rt::{mark_current_thread_rt, rt_threads_marked};
    use notele_ipc::msg::Msg;
    use notele_ipc::{Conn, MsgKind};

    fn prefix(test: &str) -> String {
        let mut h = DefaultHasher::new();
        test.hash(&mut h);
        format!(
            "a{:04}{:03}",
            h.finish() % 10_000,
            std::process::id() % 1000
        )
    }

    fn counts() -> (u64, u64) {
        (
            RT_ALLOCS.load(Ordering::SeqCst),
            RT_DEALLOCS.load(Ordering::SeqCst),
        )
    }

    fn request(conn: &mut Conn, id: u32, cmd: u8) -> control::Reply {
        conn.send(
            MsgKind::VCORE_REQUEST,
            &control::encode_request(id, cmd, None),
        )
        .unwrap();
        let t = Instant::now();
        let mut msgs: Vec<Msg> = Vec::new();
        loop {
            conn.flush().unwrap();
            msgs.clear();
            conn.recv(&mut msgs).unwrap();
            if let Some(m) = msgs.iter().find(|m| m.kind == MsgKind::VCORE_REPLY) {
                let r = control::decode_reply(&m.payload).unwrap();
                assert_eq!(r.request_id, id);
                return r;
            }
            assert!(t.elapsed() < Duration::from_secs(3), "no reply to {id}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn rt_threads_do_not_allocate() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let name = "rt_threads_do_not_allocate";
        let mut cfg = Config {
            shm_prefix: prefix(name),
            frames: 300,
            ..Config::default()
        };
        cfg.input.layout = PixelLayout::Planar16;
        cfg.input.raster = ImageSize {
            width: 384,
            height: 288,
        };
        cfg.input.audio_channels = 16;
        cfg.input.anc = true;
        cfg.output.kind = OutputKind::Check;
        cfg.layers.source = LayerSource::Test;
        cfg.test_render.late_every = 5;
        cfg.test_render.die_at_frame = Some(200);
        let sock =
            std::env::temp_dir().join(format!("{}-{}.sock", prefix(name), std::process::id()));
        cfg.control.socket = Some(sock.clone());
        cfg.validate("alloc").unwrap();
        let io = io_from_config(&cfg).unwrap();
        let marked_before = rt_threads_marked();
        let before = counts();
        let core = VideoCore::start(&cfg, io).unwrap();
        let client = std::thread::spawn(move || {
            let t = Instant::now();
            let mut c = loop {
                match Conn::connect(&sock) {
                    Ok(c) => break c,
                    Err(e) => {
                        assert!(t.elapsed() < Duration::from_secs(5), "{e}");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            };
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(request(&mut c, 1, command::STATUS).result, result::OK);
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(request(&mut c, 2, command::MIX_DISABLE).result, result::OK);
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(request(&mut c, 3, command::MIX_ENABLE).result, result::OK);
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(request(&mut c, 4, command::STATUS).result, result::OK);
        });
        let s = core.wait().unwrap();
        client.join().unwrap();
        let after = counts();
        eprintln!("{}", s.text());
        assert!(rt_threads_marked() >= marked_before + 3);
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 300, "{}", s.text());
        let c = s.check.as_ref().unwrap();
        assert_eq!(c.frames_bad, 0, "{c}");
        assert_eq!(
            after.0 - before.0,
            0,
            "allocations on real-time threads (SPEC §3.4)"
        );
        assert_eq!(
            after.1 - before.1,
            0,
            "deallocations on real-time threads (SPEC §3.4)"
        );
    }

    /// Negative control: the counter moves when an RT thread allocates, so
    /// the zero above means something.
    #[test]
    fn counting_allocator_sees_rt_allocations() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let before = counts();
        std::thread::spawn(|| {
            mark_current_thread_rt();
            let v: Vec<u8> = vec![7u8; 4096];
            let mut w = v.clone();
            w.push(1);
            assert_eq!(w.len(), 4097);
        })
        .join()
        .unwrap();
        let after = counts();
        assert!(after.0 > before.0, "allocations counted: {after:?}");
        assert!(after.1 > before.1, "deallocations counted: {after:?}");
    }
}
