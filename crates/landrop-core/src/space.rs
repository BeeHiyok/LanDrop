//! Keep enough free space on the receiving volume, also when an upload
//! and a LAN receive are in flight concurrently. This is accounting, not
//! preallocation: the OS can still report a later write failure.
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const MARGIN: u64 = 64 * 1024 * 1024;
static PENDING: LazyLock<Mutex<HashMap<PathBuf, u64>>> = LazyLock::new(Mutex::default);

#[derive(Debug)]
pub struct Reservation {
    root: PathBuf,
    remaining: u64,
}

fn check(available: u64, requested: u64) -> Result<()> {
    ensure!(
        requested <= available,
        "接收目录空间不足：本批需要 {:.2} GiB，当前可用 {:.2} GiB。请释放空间或分批发送。",
        requested as f64 / 1073741824.,
        available as f64 / 1073741824.
    );
    Ok(())
}

pub fn usable_bytes(root: &Path) -> Result<u64> {
    let available = fs2::available_space(root).context("无法检查接收目录的可用空间")?;
    let reserved = PENDING.lock().get(root).copied().unwrap_or(0);
    Ok(available.saturating_sub(MARGIN).saturating_sub(reserved))
}

impl Reservation {
    pub async fn new(root: PathBuf, size: u64) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            let available = fs2::available_space(&root).context("无法检查接收目录的可用空间")?;
            let mut holds = PENDING.lock();
            let pending = holds.get(&root).copied().unwrap_or(0);
            check(
                available.saturating_sub(MARGIN).saturating_sub(pending),
                size,
            )?;
            holds.insert(root.clone(), pending + size);
            Ok(Self {
                root,
                remaining: size,
            })
        })
        .await?
    }
    pub fn remaining(&self) -> u64 {
        self.remaining
    }
    /// Already written bytes now count towards the OS's own space usage.
    pub fn written(&mut self, n: u64) {
        let amount = self.remaining.min(n);
        let mut holds = PENDING.lock();
        if let Some(pending) = holds.get_mut(&self.root) {
            *pending -= amount;
            if *pending == 0 {
                holds.remove(&self.root);
            }
        }
        self.remaining -= amount;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.written(self.remaining);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn competing_reservations_are_released_even_if_interrupted() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_owned();
        let before = usable_bytes(&path).unwrap();
        let mut space = Reservation::new(path.clone(), before / 2).await.unwrap();
        assert!(Reservation::new(path.clone(), before * 3 / 4)
            .await
            .is_err());
        space.written(1 << 20);
        assert_eq!(PENDING.lock()[&path], before / 2 - (1 << 20));
        drop(space);
        assert!(!PENDING.lock().contains_key(&path));
        assert!(Reservation::new(path, u64::MAX).await.is_err());
    }
}
