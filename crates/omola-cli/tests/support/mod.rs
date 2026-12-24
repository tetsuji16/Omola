//! Shared RAII scratch directories for CLI integration tests.
use std::{
    fs, io,
    ops::Deref,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct TestDir(PathBuf);

impl TestDir {
    pub fn new(kind: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self::reserve_in(&std::env::temp_dir(), kind, stamp, &NEXT)
            .expect("reserve a private integration-test directory")
    }

    // A clock tick is not an identity: Windows may return the same time on
    // parallel calls. Sequence numbers distinguish calls within a process;
    // atomic create_dir also handles pre-existing directories or PID reuse.
    pub fn reserve_in(root: &Path, kind: &str, stamp: u128, next: &AtomicU64) -> io::Result<Self> {
        loop {
            let sequence = next.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!(
                "omola-{kind}-{}-{stamp}-{sequence}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        self.as_ref()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
