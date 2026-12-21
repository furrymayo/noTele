//! Image loading off the frame path (SPEC §9.4): when a scene snapshot
//! first names an image, a loader thread reads, hash-checks and decodes it
//! and builds its texels; the render thread only uploads the finished
//! texels between frames. Until an image is loaded its graphics stay
//! undrawn, and a refused image (missing, wrong hash, wrong size, not a
//! PNG this build decodes, over budget) leaves them undrawn with an alarm:
//! nothing fails open.
//!
//! [`ImageLoader::with_delay`] adds a scripted delay to every load, so the
//! acceptance test can show that a slow load never holds up a frame.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use notele_core::scene::{ImageId, SceneImage};

use crate::image::{ImageTexels, load_scene_image};

/// One finished load.
#[derive(Debug)]
pub enum Loaded {
    Ready {
        id: ImageId,
        sha256: [u8; 32],
        texels: Box<ImageTexels>,
    },
    Refused {
        id: ImageId,
        sha256: [u8; 32],
        reason: String,
    },
}

struct Request {
    image: SceneImage,
    path: PathBuf,
}

/// The loader thread and the requests in flight.
pub struct ImageLoader {
    tx: Option<Sender<Request>>,
    rx: Receiver<Loaded>,
    thread: Option<JoinHandle<()>>,
    /// Requested and not yet finished, by id: the hash asked for.
    pending: BTreeMap<ImageId, [u8; 32]>,
    base: Option<PathBuf>,
    delay: Duration,
}

impl ImageLoader {
    /// A loader resolving relative scene paths against `base`.
    pub fn new(base: Option<PathBuf>) -> Result<ImageLoader, String> {
        ImageLoader::with_delay(base, Duration::ZERO)
    }

    /// [`ImageLoader::new`] with a scripted `delay` before every load.
    pub fn with_delay(base: Option<PathBuf>, delay: Duration) -> Result<ImageLoader, String> {
        let (tx, req_rx) = channel::<Request>();
        let (done_tx, rx) = channel::<Loaded>();
        let thread = std::thread::Builder::new()
            .name("notele-render-images".into())
            .spawn(move || {
                while let Ok(r) = req_rx.recv() {
                    if !delay.is_zero() {
                        std::thread::sleep(delay);
                    }
                    let id = r.image.id;
                    let sha256 = r.image.sha256;
                    let out = match load_scene_image(&r.image, &r.path) {
                        Ok(d) => Loaded::Ready {
                            id,
                            sha256,
                            texels: Box::new(ImageTexels::from_decoded(&d)),
                        },
                        Err(e) => Loaded::Refused {
                            id,
                            sha256,
                            reason: e.to_string(),
                        },
                    };
                    if done_tx.send(out).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("spawning the image loader: {e}"))?;
        Ok(ImageLoader {
            tx: Some(tx),
            rx,
            thread: Some(thread),
            pending: BTreeMap::new(),
            base,
            delay,
        })
    }

    /// The scripted delay of every load, `None` when there is none.
    pub fn scripted_delay(&self) -> Option<Duration> {
        (!self.delay.is_zero()).then_some(self.delay)
    }

    /// Where a scene image's file is: its path, relative paths under the
    /// loader's base directory.
    pub fn resolve(&self, image: &SceneImage) -> PathBuf {
        match &self.base {
            Some(b) if image.path.is_relative() => b.join(&image.path),
            _ => image.path.clone(),
        }
    }

    /// Asks for `image` unless the same id and hash is already in flight.
    /// Never blocks.
    pub fn request(&mut self, image: &SceneImage) -> Result<(), String> {
        if self.pending.get(&image.id) == Some(&image.sha256) {
            return Ok(());
        }
        let path = self.resolve(image);
        let tx = self.tx.as_ref().ok_or("image loader stopped")?;
        tx.send(Request {
            image: image.clone(),
            path,
        })
        .map_err(|_| "image loader thread gone".to_owned())?;
        self.pending.insert(image.id, image.sha256);
        Ok(())
    }

    /// Whether `id` with `sha256` is in flight.
    pub fn is_pending(&self, id: ImageId, sha256: &[u8; 32]) -> bool {
        self.pending.get(&id) == Some(sha256)
    }

    /// Finished loads since the last call. Never blocks. A result for a
    /// request that was superseded (same id, other hash) is dropped.
    pub fn poll(&mut self) -> Vec<Loaded> {
        let mut out = Vec::new();
        while let Ok(l) = self.rx.try_recv() {
            let (id, sha) = match &l {
                Loaded::Ready { id, sha256, .. } | Loaded::Refused { id, sha256, .. } => {
                    (*id, *sha256)
                }
            };
            if self.pending.get(&id) == Some(&sha) {
                self.pending.remove(&id);
                out.push(l);
            }
        }
        out
    }

    /// Requests in flight.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    pub fn base(&self) -> Option<&Path> {
        self.base.as_deref()
    }
}

impl Drop for ImageLoader {
    fn drop(&mut self) {
        // Closing the channel ends the thread after its current load.
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn write_png(dir: &Path, name: &str, seed: u64) -> (PathBuf, [u8; 32], u32, u32) {
        let img = crate::testimage::TestImage::generate(seed, 64, 32);
        let path = dir.join(name);
        let bytes = img.png();
        std::fs::write(&path, &bytes).unwrap();
        let d = img.decoded();
        (path, notele_core::hash::sha256(&bytes), d.width, d.height)
    }

    fn scene_image(id: u32, path: PathBuf, sha256: [u8; 32], w: u32, h: u32) -> SceneImage {
        SceneImage {
            id: ImageId(id),
            path,
            sha256,
            width: w,
            height: h,
        }
    }

    fn wait(l: &mut ImageLoader, n: usize, limit: Duration) -> Vec<Loaded> {
        let t0 = Instant::now();
        let mut got = Vec::new();
        while got.len() < n && t0.elapsed() < limit {
            got.extend(l.poll());
            std::thread::sleep(Duration::from_millis(2));
        }
        got
    }

    #[test]
    fn loads_off_thread_and_refuses_a_wrong_hash() {
        let dir = std::env::temp_dir().join(format!("notele-img-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (p, sha, w, h) = write_png(&dir, "a.png", 3);
        let mut l = ImageLoader::new(Some(dir.clone())).unwrap();
        l.request(&scene_image(1, "a.png".into(), sha, w, h))
            .unwrap();
        let mut bad = sha;
        bad[0] ^= 1;
        l.request(&scene_image(2, p, bad, w, h)).unwrap();
        let got = wait(&mut l, 2, Duration::from_secs(10));
        assert_eq!(got.len(), 2);
        assert!(got.iter().any(|g| matches!(g, Loaded::Ready { id, texels, .. } if *id == ImageId(1) && texels.width == w)));
        assert!(
            got.iter()
                .any(|g| matches!(g, Loaded::Refused { id, .. } if *id == ImageId(2)))
        );
        assert_eq!(l.pending(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_slow_load_never_blocks_the_caller() {
        let dir = std::env::temp_dir().join(format!("notele-img-slow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (p, sha, w, h) = write_png(&dir, "b.png", 4);
        let mut l = ImageLoader::with_delay(None, Duration::from_millis(400)).unwrap();
        let t0 = Instant::now();
        l.request(&scene_image(5, p, sha, w, h)).unwrap();
        assert!(l.poll().is_empty());
        assert!(
            t0.elapsed() < Duration::from_millis(100),
            "request and poll return at once"
        );
        assert!(l.is_pending(ImageId(5), &sha));
        let got = wait(&mut l, 1, Duration::from_secs(10));
        assert_eq!(got.len(), 1);
        assert!(t0.elapsed() >= Duration::from_millis(400));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
