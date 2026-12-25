//! Crash-safe receive checkpoints. The checkpoint is separate from final files.
use anyhow::{ensure, Context, Result};
use landrop_protocol::FileEntry;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResumeCheckpoint {
    pub transfer_id: Uuid,
    pub manifest_hash: [u8; 32],
    pub files: Vec<ResumeFile>,
    pub updated_unix: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResumeFile {
    pub relative_path: String,
    pub size: u64,
    pub offset: u64,
}

impl ResumeCheckpoint {
    pub fn new(transfer_id: Uuid, entries: &[FileEntry]) -> Result<Self> {
        ensure!(
            entries.iter().all(|f| !f.relative_path.is_empty()),
            "恢复清单包含空路径"
        );
        Ok(Self {
            transfer_id,
            manifest_hash: manifest_hash(entries),
            files: entries
                .iter()
                .map(|f| ResumeFile {
                    relative_path: f.relative_path.clone(),
                    size: f.size,
                    offset: 0,
                })
                .collect(),
            updated_unix: now(),
        })
    }
    pub fn matches(&self, transfer_id: Uuid, entries: &[FileEntry]) -> bool {
        self.transfer_id == transfer_id
            && self.manifest_hash == manifest_hash(entries)
            && self.files.len() == entries.len()
            && self
                .files
                .iter()
                .zip(entries)
                .all(|(old, new)| old.relative_path == new.relative_path && old.size == new.size)
    }
    pub fn set_offset(&mut self, index: usize, offset: u64) -> Result<()> {
        let file = self.files.get_mut(index).context("恢复文件编号无效")?;
        ensure!(
            offset >= file.offset && offset <= file.size,
            "恢复偏移不正确"
        );
        file.offset = offset;
        self.updated_unix = now();
        Ok(())
    }
    pub fn load(path: &Path) -> Result<Self> {
        let value: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        ensure!(
            value.files.iter().all(|f| f.offset <= f.size),
            "恢复状态偏移越界"
        );
        Ok(value)
    }
    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        let parent = path.parent().context("恢复状态缺少父目录")?;
        std::fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(tmp.as_file_mut(), self)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)
            .map_err(|e| e.error)
            .context("恢复状态替换失败")?;
        Ok(())
    }
    pub fn checkpoint_path(root: &Path, id: Uuid) -> PathBuf {
        root.join(format!(".landrop-resume-{id}.json"))
    }
}

/// Stable, dependency-free manifest identity used only to bind a resume file
/// to the exact path/size list. It is not a cryptographic authentication tag;
/// pairing and the transport still provide the trust boundary.
pub fn manifest_hash(entries: &[FileEntry]) -> [u8; 32] {
    use std::hash::{Hash, Hasher};
    let mut out = [0u8; 32];
    for lane in 0..4u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        lane.hash(&mut h);
        for e in entries {
            e.relative_path.hash(&mut h);
            e.size.hash(&mut h);
            e.modified_unix.hash(&mut h);
            e.is_dir.hash(&mut h);
        }
        out[(lane as usize) * 8..(lane as usize + 1) * 8]
            .copy_from_slice(&h.finish().to_be_bytes());
    }
    out
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checkpoint_is_atomic_and_offsets_are_monotonic() {
        let d = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let e = vec![FileEntry {
            relative_path: "folder/a.bin".into(),
            size: 10,
            modified_unix: 0,
            is_dir: false,
        }];
        let mut c = ResumeCheckpoint::new(id, &e).unwrap();
        let p = ResumeCheckpoint::checkpoint_path(d.path(), id);
        c.set_offset(0, 4).unwrap();
        c.save_atomic(&p).unwrap();
        assert_eq!(ResumeCheckpoint::load(&p).unwrap().files[0].offset, 4);
        assert!(c.set_offset(0, 3).is_err());
        assert!(c.set_offset(0, 11).is_err());
    }
    #[test]
    fn malformed_checkpoint_is_rejected_without_touching_previous_state() {
        let d = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        let p = ResumeCheckpoint::checkpoint_path(d.path(), id);
        let c = ResumeCheckpoint::new(id, &[]).unwrap();
        c.save_atomic(&p).unwrap();
        std::fs::write(p.with_extension("json.tmp"), b"{").unwrap();
        assert_eq!(ResumeCheckpoint::load(&p).unwrap(), c);
        std::fs::write(&p,br#"{"transfer_id":"00000000-0000-0000-0000-000000000000","files":[{"relative_path":"x","size":1,"offset":2}],"updated_unix":0}"#).unwrap();
        assert!(ResumeCheckpoint::load(&p).is_err());
    }
}
