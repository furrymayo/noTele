//! The preset store (SPEC §10.2; D-026 item 6): a directory, per venue
//! (callers put it under the venue's data directory, outside git, for
//! example `$NOTELE_DATA/venues/<venue>/keyer/`), holding
//! `<camera>/<lighting>/v<NNNNNN>.toml`.
//!
//! `save` writes the next revision and never overwrites (the file is
//! linked into place with a create-new semantics, so two writers cannot
//! both claim one number); the saved file's `revision` equals its number.
//! `latest` and `load` read presets back; a corrupt file gives a located
//! error, never a panic.

use crate::KeyerPreset;
use crate::palette::{PaletteError, is_slug};
use crate::preset::{self, PresetErrors};
use std::fmt;
use std::path::{Path, PathBuf};

/// Digits of a revision file name (`v000001.toml`).
pub const REVISION_DIGITS: usize = 6;
/// Attempts to claim a revision number before giving up.
const CLAIM_ATTEMPTS: u64 = 64;

#[derive(Clone, Debug, PartialEq)]
pub enum StoreError {
    /// `camera` or `lighting` is not a slug (it would be a path component).
    Slug {
        field: &'static str,
        value: String,
    },
    /// The preset fails [`KeyerPreset::check`].
    Invalid(PaletteError),
    /// A preset file is unreadable or malformed (located errors).
    Preset(PresetErrors),
    /// No such revision.
    Missing {
        camera: String,
        lighting: String,
        revision: u64,
    },
    Io(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Slug { field, value } => write!(f, "{field}: '{value}' is not [a-z0-9-]+"),
            StoreError::Invalid(e) => write!(f, "invalid preset: {e}"),
            StoreError::Preset(e) => write!(f, "{e}"),
            StoreError::Missing {
                camera,
                lighting,
                revision,
            } => write!(f, "{camera}/{lighting}: no revision {revision}"),
            StoreError::Io(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for StoreError {}

/// One `(camera, lighting)` of a store with its revisions, ascending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreEntry {
    pub camera: String,
    pub lighting: String,
    pub revisions: Vec<u64>,
}

/// A preset store rooted at one directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetStore {
    root: PathBuf,
}

/// `v000012.toml` -> 12.
pub fn revision_of_name(name: &str) -> Option<u64> {
    let digits = name.strip_prefix('v')?.strip_suffix(".toml")?;
    if digits.len() != REVISION_DIGITS || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// 12 -> `v000012.toml`.
pub fn revision_name(revision: u64) -> String {
    format!("v{revision:0REVISION_DIGITS$}.toml")
}

fn io(e: std::io::Error, p: &Path) -> StoreError {
    StoreError::Io(format!("{}: {e}", p.display()))
}

fn slugs(camera: &str, lighting: &str) -> Result<(), StoreError> {
    if !is_slug(camera) {
        return Err(StoreError::Slug {
            field: "camera",
            value: camera.to_owned(),
        });
    }
    if !is_slug(lighting) {
        return Err(StoreError::Slug {
            field: "lighting",
            value: lighting.to_owned(),
        });
    }
    Ok(())
}

impl PresetStore {
    pub fn new(root: impl Into<PathBuf>) -> PresetStore {
        PresetStore { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/<camera>/<lighting>`.
    pub fn dir(&self, camera: &str, lighting: &str) -> PathBuf {
        self.root.join(camera).join(lighting)
    }

    /// Path of one revision file.
    pub fn path(&self, camera: &str, lighting: &str, revision: u64) -> PathBuf {
        self.dir(camera, lighting).join(revision_name(revision))
    }

    /// Revisions present for `(camera, lighting)`, ascending (empty when the
    /// directory does not exist).
    pub fn revisions(&self, camera: &str, lighting: &str) -> Result<Vec<u64>, StoreError> {
        slugs(camera, lighting)?;
        let dir = self.dir(camera, lighting);
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io(e, &dir)),
        };
        let mut out = Vec::new();
        for e in rd {
            let e = e.map_err(|e| io(e, &dir))?;
            if let Some(r) = revision_of_name(&e.file_name().to_string_lossy()) {
                out.push(r);
            }
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// Every `(camera, lighting)` with at least one revision, sorted.
    pub fn list(&self) -> Result<Vec<StoreEntry>, StoreError> {
        let mut out = Vec::new();
        let cams = match std::fs::read_dir(&self.root) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(io(e, &self.root)),
        };
        for c in cams {
            let c = c.map_err(|e| io(e, &self.root))?;
            let camera = c.file_name().to_string_lossy().into_owned();
            if !is_slug(&camera) || !c.path().is_dir() {
                continue;
            }
            let lights = std::fs::read_dir(c.path()).map_err(|e| io(e, &c.path()))?;
            for l in lights {
                let l = l.map_err(|e| io(e, &c.path()))?;
                let lighting = l.file_name().to_string_lossy().into_owned();
                if !is_slug(&lighting) || !l.path().is_dir() {
                    continue;
                }
                let revisions = self.revisions(&camera, &lighting)?;
                if !revisions.is_empty() {
                    out.push(StoreEntry {
                        camera: camera.clone(),
                        lighting,
                        revisions,
                    });
                }
            }
        }
        out.sort_by(|a, b| (&a.camera, &a.lighting).cmp(&(&b.camera, &b.lighting)));
        Ok(out)
    }

    /// Saves `p` as the next revision of its `(camera, lighting)` and
    /// returns `(revision, path)`. The stored copy's `revision` field is
    /// that number; `p` itself is not changed. Never overwrites a file.
    pub fn save(&self, p: &KeyerPreset) -> Result<(u64, PathBuf), StoreError> {
        p.check().map_err(StoreError::Invalid)?;
        slugs(&p.camera, &p.lighting)?;
        let dir = self.dir(&p.camera, &p.lighting);
        std::fs::create_dir_all(&dir).map_err(|e| io(e, &dir))?;
        let mut next = self
            .revisions(&p.camera, &p.lighting)?
            .last()
            .map_or(1, |r| r + 1);
        let tmp = dir.join(format!(".save.{}.tmp", std::process::id()));
        let mut copy = p.clone();
        for _ in 0..CLAIM_ATTEMPTS {
            copy.revision = next;
            let text = preset::to_toml(&copy);
            std::fs::write(&tmp, text).map_err(|e| io(e, &tmp))?;
            let target = dir.join(revision_name(next));
            // hard_link fails with AlreadyExists when another writer took
            // the number first: never an overwrite.
            match std::fs::hard_link(&tmp, &target) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Ok((next, target));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => next += 1,
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(io(e, &target));
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);
        Err(StoreError::Io(format!(
            "{}: could not claim a revision number after {CLAIM_ATTEMPTS} attempts",
            dir.display()
        )))
    }

    /// Loads one revision.
    pub fn load(
        &self,
        camera: &str,
        lighting: &str,
        revision: u64,
    ) -> Result<KeyerPreset, StoreError> {
        slugs(camera, lighting)?;
        let path = self.path(camera, lighting, revision);
        if !path.is_file() {
            return Err(StoreError::Missing {
                camera: camera.to_owned(),
                lighting: lighting.to_owned(),
                revision,
            });
        }
        let p = preset::load_file(&path).map_err(StoreError::Preset)?;
        p.check().map_err(StoreError::Invalid)?;
        Ok(p)
    }

    /// The newest revision, or `None` when there is none. A corrupt newest
    /// file is an error with its location, not a fallback to an older one.
    pub fn latest(
        &self,
        camera: &str,
        lighting: &str,
    ) -> Result<Option<(u64, KeyerPreset)>, StoreError> {
        let Some(&r) = self.revisions(camera, lighting)?.last() else {
            return Ok(None);
        };
        Ok(Some((r, self.load(camera, lighting, r)?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::tests::sample;

    fn temp(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("notele-matte-store-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn revisions_are_monotonic_and_files_are_never_overwritten() {
        let root = temp("mono");
        let s = PresetStore::new(&root);
        assert_eq!(s.list().unwrap(), vec![]);
        assert_eq!(s.latest("synth", "day").unwrap(), None);
        let p = sample();
        let (r1, p1) = s.save(&p).unwrap();
        let (r2, _) = s.save(&p).unwrap();
        assert_eq!((r1, r2), (1, 2));
        assert_eq!(p1, root.join("synth/day/v000001.toml"));
        assert_eq!(s.load("synth", "day", 1).unwrap().revision, 1);
        assert_eq!(s.load("synth", "day", 2).unwrap().revision, 2);
        // A foreign file holding a later number is never overwritten and
        // pushes the next save past it.
        let foreign = s.path("synth", "day", 5);
        std::fs::write(&foreign, "not a preset\n").unwrap();
        let (r3, _) = s.save(&p).unwrap();
        assert_eq!(r3, 6);
        assert_eq!(std::fs::read_to_string(&foreign).unwrap(), "not a preset\n");
        assert_eq!(s.revisions("synth", "day").unwrap(), vec![1, 2, 5, 6]);
        let mut night = p.clone();
        night.lighting = "night".into();
        s.save(&night).unwrap();
        let list = s.list().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].lighting, "day");
        assert_eq!(
            list[1],
            StoreEntry {
                camera: "synth".into(),
                lighting: "night".into(),
                revisions: vec![1],
            }
        );
        // No temp file left in the directory.
        let names: Vec<String> = std::fs::read_dir(root.join("synth/day"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|n| revision_of_name(n).is_some()),
            "{names:?}"
        );
        assert_eq!(revision_of_name("v000012.toml"), Some(12));
        assert_eq!(revision_of_name("v12.toml"), None);
        assert_eq!(revision_of_name("x000012.toml"), None);
        assert_eq!(revision_name(7), "v000007.toml");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_latest_is_a_located_error() {
        let root = temp("corrupt");
        let s = PresetStore::new(&root);
        s.save(&sample()).unwrap();
        let bad = s.path("synth", "day", 2);
        std::fs::write(&bad, "schema_version = 1\nname = \"x\"\nrevision = 2\ncamera = \"synth\"\nlighting = \"day\"\n[[include]]\nlabel = \"a\"\ncentre = [1, 2, 3]\ninner = [1.0, 1.0, 1.0]\nouter = [0.5, 1.0, 1.0]\n").unwrap();
        let e = s.latest("synth", "day").unwrap_err();
        let StoreError::Preset(errs) = &e else {
            panic!("{e}");
        };
        assert_eq!(errs.errors.len(), 1);
        assert_eq!((errs.errors[0].line, errs.errors[0].col), (10, 10));
        assert!(
            e.to_string()
                .contains("v000002.toml:10:10: include[0].outer[0]"),
            "{e}"
        );
        // Unreadable TOML too.
        std::fs::write(&bad, "= =\n").unwrap();
        let e = s.latest("synth", "day").unwrap_err();
        assert!(matches!(e, StoreError::Preset(_)), "{e}");
        assert!(matches!(
            s.load("synth", "day", 9),
            Err(StoreError::Missing { revision: 9, .. })
        ));
        assert!(matches!(
            s.load("../x", "day", 1),
            Err(StoreError::Slug {
                field: "camera",
                ..
            })
        ));
        let mut p = sample();
        p.camera = "Cam".into();
        assert!(matches!(s.save(&p), Err(StoreError::Invalid(_))));
        let _ = std::fs::remove_dir_all(&root);
    }
}
