//! Only the desktop can edit these values. Do not expose profile paths to HTTP.
use super::files::Limits;
use anyhow::{ensure, Context, Result};
use landrop_core::Core;
use serde::{Deserialize, Serialize};
use std::{env, fs, path::PathBuf};

const GIB: u64 = 1 << 30;
const KEYS: [&str; 3] = [
    "LANDROP_MAX_FILE_GIB",
    "LANDROP_MAX_BATCH_GIB",
    "LANDROP_MAX_FILES",
];

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacity {
    pub file_gib: u64,
    pub batch_gib: u64,
    pub files: usize,
}
impl From<Limits> for Capacity {
    fn from(l: Limits) -> Self {
        Self {
            file_gib: l.file / GIB,
            batch_gib: l.total / GIB,
            files: l.files,
        }
    }
}
impl Default for Capacity {
    fn default() -> Self {
        Limits::default().into()
    }
}
impl Capacity {
    pub const MAX_GIB: u64 = 1 << 20;
    pub const MAX_FILES: usize = 16384;

    pub fn from_environment() -> bool {
        KEYS.iter().any(|key| env::var_os(key).is_some())
    }
    pub fn validate(self) -> Result<()> {
        ensure!(
            (1..=Self::MAX_GIB).contains(&self.file_gib)
                && (1..=Self::MAX_GIB).contains(&self.batch_gib),
            "单文件和每批容量应为 1 至 {} GiB 的整数",
            Self::MAX_GIB
        );
        ensure!(
            self.file_gib <= self.batch_gib,
            "单文件上限不能大于每批容量上限"
        );
        ensure!(
            (1..=Self::MAX_FILES).contains(&self.files),
            "每批文件数应为 1 至 {} 的整数",
            Self::MAX_FILES
        );
        Ok(())
    }
    pub(super) fn checked(self) -> Result<Limits> {
        self.validate()?;
        Ok(Limits {
            file: self.file_gib * GIB,
            total: self.batch_gib * GIB,
            files: self.files,
            ..Default::default()
        })
    }
    fn location(core: &Core) -> Result<PathBuf> {
        Ok(core
            .profile_dir()
            .context("只有电脑端可保存传输上限")?
            .join("web-limits.json"))
    }
    pub(super) fn load(core: &Core) -> Result<Self> {
        let defaults = Self::default();
        if Self::from_environment() {
            // Scripted launches should not depend on previous GUI settings.
            fn read<T: std::str::FromStr>(key: &str, fallback: T) -> Result<T> {
                match env::var_os(key) {
                    None => Ok(fallback),
                    Some(v) => v
                        .to_str()
                        .and_then(|s| s.parse().ok())
                        .with_context(|| format!("{key} 需要正整数")),
                }
            }
            return Ok(Self {
                file_gib: read(KEYS[0], defaults.file_gib)?,
                batch_gib: read(KEYS[1], defaults.batch_gib)?,
                files: read(KEYS[2], defaults.files)?,
            });
        }
        match fs::read(Self::location(core)?) {
            Ok(data) => serde_json::from_slice(&data)
                .context("无法读取 web-limits.json，请检查或移走这份设置"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(defaults),
            Err(e) => Err(e.into()),
        }
    }
    pub(super) fn save(&self, core: &Core) -> Result<()> {
        ensure!(
            !Self::from_environment(),
            "本次上限由环境变量指定，不能保存更改"
        );
        let path = Self::location(core)?;
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("配置目录不存在")?)?;
        serde_json::to_writer_pretty(tmp.as_file_mut(), self)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checked_capacity_is_exact_at_large_values() {
        let mut c = Capacity {
            file_gib: Capacity::MAX_GIB,
            batch_gib: Capacity::MAX_GIB,
            files: Capacity::MAX_FILES,
        };
        let limits = c.checked().unwrap();
        assert_eq!(limits.file, 1 << 50);
        assert_eq!(limits.total, 1 << 50);
        assert_eq!(limits.files, 16384);
        c.file_gib = u64::MAX;
        assert!(c.checked().is_err());
        c.file_gib = 20;
        c.batch_gib = 19;
        assert!(c.checked().is_err());
        c.batch_gib = 20;
        for n in [0, 16385] {
            c.files = n;
            assert!(c.checked().is_err());
        }
    }
}
