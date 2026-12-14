use super::*;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};

static SERIAL: AtomicU64 = AtomicU64::new(0);

pub(super) fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub fn atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = parent_dir(path);
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let temp = parent.join(format!(
        ".plate-{}-{}.tmp",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|e| e.to_string())?;
        f.write_all(bytes)
            .and_then(|_| f.sync_all())
            .map_err(|e| e.to_string())?;
        std::fs::rename(&temp, path).map_err(|e| format!("{}: {e}", path.display()))
    })();
    let _ = std::fs::remove_file(temp);
    result
}

fn names(header: &Path) -> Result<(u32, PathBuf, String), String> {
    let stem = header
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("plate header has no UTF-8 name")?;
    let id = stem
        .strip_prefix("plate-")
        .ok_or("plate header must be named plate-<graphic_id>.toml")?
        .parse::<u32>()
        .map_err(|_| "plate header has invalid graphic_id")?;
    if header.extension().is_none_or(|e| e != "toml") || stem != format!("plate-{id}") {
        return Err("plate header must be named plate-<graphic_id>.toml".into());
    }
    let data_name = format!("plate-{id}.bin");
    Ok((id, header.with_extension("bin"), data_name))
}

pub fn load(header: &Path) -> Result<Plate, String> {
    let (id, data, expected_name) = names(header)?;
    let text = std::fs::read_to_string(header).map_err(|e| format!("{}: {e}", header.display()))?;
    let bytes = std::fs::read(&data).map_err(|e| format!("{}: {e}", data.display()))?;
    let (plate, info) =
        Plate::parse(&text, &bytes).map_err(|e| format!("{}: {e}", header.display()))?;
    if info.data_name != expected_name {
        return Err(format!(
            "{}: data must be {expected_name}",
            header.display()
        ));
    }
    if plate.region().graphic_id != id {
        return Err(format!(
            "{}: graphic_id differs from header name",
            header.display()
        ));
    }
    if crate::fileio::sha256(&data)? != info.data_sha256 {
        return Err(format!(
            "{}: data_sha256 differs from binary bytes",
            header.display()
        ));
    }
    Ok(plate)
}

pub fn next_revision(header: &Path, requested: Option<u64>) -> Result<u64, String> {
    let old = match std::fs::symlink_metadata(header) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!("{}: refusing symlink", header.display()));
        }
        Ok(_) => load(header)?.revision(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => return Err(format!("{}: {e}", header.display())),
    };
    let revision = match requested {
        Some(n) => n,
        None => old.checked_add(1).ok_or("plate revision overflow")?,
    };
    if revision <= old || revision == 0 {
        return Err(format!(
            "{}: revision {revision} must exceed existing {old}",
            header.display()
        ));
    }
    Ok(revision)
}

struct Lock(PathBuf);
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn save(dir: &Path, plate: &Plate) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let id = plate.region().graphic_id;
    let header = dir.join(format!("plate-{id}.toml"));
    let data = header.with_extension("bin");
    let lock_path = dir.join(format!(".plate-{id}.capture-lock"));
    let _file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .map_err(|e| {
            format!(
                "{}: concurrent capture or stale lock: {e}",
                lock_path.display()
            )
        })?;
    let _lock = Lock(lock_path);
    next_revision(&header, Some(plate.revision()))?;
    if std::fs::symlink_metadata(&data).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("plate binary: refusing symlink".into());
    }
    let bytes = plate.data_bytes();
    // Hash the exact staged bytes through the common tools SHA-256 path.
    let staged = dir.join(format!(".plate-{id}-{}.bin", std::process::id()));
    atomic(&staged, &bytes)?;
    let result = (|| {
        let sha = crate::fileio::sha256(&staged)?;
        let text = plate
            .header_toml(&format!("plate-{id}.bin"), &sha)
            .map_err(|e| e.to_string())?;
        let old = std::fs::read(&data).ok();
        std::fs::rename(&staged, &data).map_err(|e| format!("{}: {e}", data.display()))?;
        if let Err(e) = atomic(&header, text.as_bytes()) {
            if let Some(old) = old {
                atomic(&data, &old)?;
            } else {
                let _ = std::fs::remove_file(&data);
            }
            return Err(e);
        }
        Ok(header.clone())
    })();
    let _ = std::fs::remove_file(staged);
    result
}

pub fn protect_source(source: &Path, output: &Path) -> Result<(), String> {
    let source = std::fs::canonicalize(parent_dir(source)).map_err(|e| e.to_string())?;
    let absolute = if output.is_absolute() {
        output.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(output)
    };
    // Resolve symlinks and .. in path order, including after missing components,
    // without creating an ancestor inside the protected input tree.
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            std::path::Component::CurDir => continue,
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            _ => resolved.push(component.as_os_str()),
        }
        match std::fs::symlink_metadata(&resolved) {
            Ok(_) => resolved = std::fs::canonicalize(&resolved).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(format!("{}: {e}", resolved.display())),
        }
    }
    if resolved.starts_with(&source) {
        return Err("plate output must not be inside the input clip".into());
    }
    Ok(())
}
