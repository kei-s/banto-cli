//! The throwaway folders of the unit tests (built only with `cfg(test)`): `<system temp>/bnt-<tag>-<pid>-<n>`, removed
//! on drop, so also when the test fails (a panic unwinds and drops it). The integration tests use `common::test_tmp()`
//! instead (`docs/contributing/testing.md`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::names;

pub struct TestDir(PathBuf);

impl TestDir {
    /// A new empty folder whose name starts with `bnt-<tag>-`.
    pub fn new(tag: &str) -> TestDir {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "{}-{tag}-{}-{}",
            names::BIN,
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TestDir(p)
    }
}

impl std::ops::Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
