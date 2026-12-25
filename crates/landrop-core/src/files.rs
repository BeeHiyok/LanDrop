use anyhow::{anyhow, ensure, Context, Result};
use landrop_protocol::FileEntry;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

pub(crate) const MAX_ENTRIES: usize = 32768;
pub(crate) const MAX_MANIFEST_BYTES: usize = 16 * 1024 * 1024;

/// Enforce the same portable path grammar on every OS. In particular,
/// backslashes, device names, alternate data streams and Windows aliases
/// must not be accepted by a non-Windows staging server either.
pub fn validate_relative(relative: &str) -> Result<PathBuf> {
    ensure!(
        !relative.is_empty() && relative.len() <= 1024,
        "文件路径为空或过长"
    );
    let mut out = PathBuf::new();
    for (depth, part) in relative.split('/').enumerate() {
        ensure!(
            depth < 64
                && !part.is_empty()
                && part.len() <= 255
                && !part.ends_with(['.', ' '])
                && !part
                    .chars()
                    .any(|c| c.is_control() || "<>:\"\\|?*".contains(c)),
            "文件路径无效"
        );
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let numbered = stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s));
        ensure!(
            !numbered
                && !matches!(
                    stem.as_str(),
                    "AUX" | "CON" | "PRN" | "NUL" | "CONOUT$" | "CONIN$"
                ),
            "不支持系统保留文件名"
        );
        out.push(part);
    }
    Ok(out)
}

pub fn validate_manifest(files: &[FileEntry]) -> Result<u64> {
    ensure!(
        !files.is_empty() && files.len() <= MAX_ENTRIES,
        "文件清单为空或过长"
    );
    let mut names = HashSet::new();
    let mut plain = HashSet::new();
    let mut total = 0u64;
    let mut length = 0;
    for f in files {
        validate_relative(&f.relative_path)?;
        length += f.relative_path.len() + 32;
        ensure!(length <= MAX_MANIFEST_BYTES, "文件清单过大");
        let key = f.relative_path.to_lowercase();
        ensure!(
            names.insert(key.clone()),
            "出现重名文件：{}",
            f.relative_path
        );
        if f.is_dir {
            ensure!(f.size == 0, "目录的文件大小应为零");
        } else {
            plain.insert(key);
            total = total.checked_add(f.size).context("文件总大小溢出")?;
        }
    }
    for name in names {
        for (i, _) in name.match_indices('/') {
            ensure!(!plain.contains(&name[..i]), "文件与目录重名");
        }
    }
    Ok(total)
}

pub(crate) struct Manifest {
    pub entries: Vec<FileEntry>,
    pub sources: Vec<PathBuf>,
    pub total: u64,
}

fn check_source(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path).context("无法读取源文件")?;
    ensure!(
        !meta.is_symlink() && (meta.is_file() || meta.is_dir()),
        "不发送符号链接和特殊文件"
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "不发送目录联接或重解析点"
        );
    }
    Ok(meta)
}

impl Manifest {
    fn add(&mut self, root: &Path, path: &Path, cancel: &CancellationToken) -> Result<()> {
        ensure!(!cancel.is_cancelled(), "已停止收集文件");
        ensure!(
            self.entries.len() < MAX_ENTRIES,
            "单次最多发送 {MAX_ENTRIES} 项"
        );
        let meta = check_source(path)?;
        let relative_path = path
            .strip_prefix(root)?
            .to_str()
            .context("文件名不是有效的 Unicode")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        validate_relative(&relative_path)?;
        self.entries.push(FileEntry {
            relative_path,
            size: if meta.is_file() { meta.len() } else { 0 },
            modified_unix: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs()),
            is_dir: meta.is_dir(),
        });
        self.sources.push(path.to_owned());
        if meta.is_dir() {
            for item in fs::read_dir(path).context("无法读取源目录")? {
                self.add(root, &item?.path(), cancel)?;
            }
        }
        Ok(())
    }
    pub fn collect(
        paths: Vec<PathBuf>,
        cancel: CancellationToken,
        keep_folder: bool,
    ) -> Result<Self> {
        let mut m = Self {
            entries: Vec::new(),
            sources: Vec::new(),
            total: 0,
        };
        for path in paths {
            let parent = path.parent().context("请选择具体文件或文件夹")?;
            if !keep_folder && check_source(&path)?.is_dir() {
                let before = m.entries.len();
                for item in fs::read_dir(&path).context("无法读取源目录")? {
                    m.add(&path, &item?.path(), &cancel)?;
                }
                if m.entries.len() == before {
                    m.add(parent, &path, &cancel)?;
                }
            } else {
                m.add(parent, &path, &cancel)?;
            }
        }
        m.total = validate_manifest(&m.entries)?;
        Ok(m)
    }
}

/// Removing a cancelled or forwarded 10,000-item batch can take seconds on
/// Windows. Do it outside the IO workers and finish before reporting done.
pub(crate) async fn discard(directory: TempDir) -> Result<()> {
    tokio::task::spawn_blocking(move || directory.close())
        .await?
        .context("清理传输临时目录失败")
}

/// Commit only complete transfers. Never traverse or merge an existing
/// user directory. A top-level name conflict gets a new container instead.
pub(crate) fn publish(directory: TempDir, root: &Path) -> Result<()> {
    static COMMIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _lock = COMMIT.lock().unwrap_or_else(|p| p.into_inner());
    let items: Vec<_> = fs::read_dir(directory.path())?.collect::<Result<_, _>>()?;
    if items
        .iter()
        .any(|e| fs::symlink_metadata(root.join(e.file_name())).is_ok())
    {
        let new_path = root.join(format!("LanDrop-{}", uuid::Uuid::new_v4().simple()));
        fs::rename(directory.path(), new_path).context("无法保存重名文件")?;
        return Ok(());
    }
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    for item in items {
        let dest = root.join(item.file_name());
        let src = item.path();
        if let Err(err) = fs::rename(&src, &dest) {
            for (original, saved) in moved.iter().rev() {
                let _ = fs::rename(saved, original);
            }
            return Err(anyhow!("保存接收文件失败：{err}"));
        }
        moved.push((src, dest));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_aliases_and_conflicts() {
        for bad in [
            "a\\b", "a/../b", "./f", "a//b", "/tmp/e", "C:ab", "x.txt:a", "a.", "a ", "com1.txt",
            "PRN", "aux.txt", "conin$", "a\nx",
        ] {
            assert!(validate_relative(bad).is_err(), "{bad}");
        }
        let file = |name: &str, size| FileEntry {
            relative_path: name.into(),
            size,
            modified_unix: 0,
            is_dir: false,
        };
        for pair in [
            [file("aa", 1), file("AA", 2)],
            [file("x/y", 1), file("X", 0)],
            [file("1", u64::MAX), file("2", 1)],
        ] {
            assert!(validate_manifest(&pair).is_err());
        }
    }
    #[test]
    fn commit_never_overwrites_existing_files() {
        let root = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir_in(root.path()).unwrap();
        fs::write(stage.path().join("同名.txt"), b"new").unwrap();
        fs::write(root.path().join("同名.txt"), b"mine").unwrap();
        publish(stage, root.path()).unwrap();
        assert_eq!(fs::read(root.path().join("同名.txt")).unwrap(), b"mine");
        let folder = fs::read_dir(root.path())
            .unwrap()
            .filter_map(|x| x.ok())
            .find(|x| x.path().is_dir())
            .unwrap();
        assert_eq!(fs::read(folder.path().join("同名.txt")).unwrap(), b"new");
    }
}
