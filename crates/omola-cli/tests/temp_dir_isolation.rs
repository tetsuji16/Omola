mod support;

use std::{
    collections::HashSet,
    fs,
    sync::{atomic::AtomicU64, Barrier},
};
use support::TestDir;

#[test]
fn identical_clock_ticks_and_existing_names_do_not_share_scratch_directories() {
    let root = TestDir::new("allocator-regression");
    let next = AtomicU64::new(0);
    let existing = root.join(format!("omola-fixed-{}-42-0", std::process::id()));
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("marker"), b"original").unwrap();
    let barrier = Barrier::new(16);
    let reserved = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    TestDir::reserve_in(&root, "fixed", 42, &next).unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    let paths: HashSet<_> = reserved.iter().map(|d| d.to_path_buf()).collect();
    assert_eq!(paths.len(), 16);
    assert!(!paths.contains(&existing));
    assert_eq!(fs::read(existing.join("marker")).unwrap(), b"original");
    drop(reserved);
    assert!(paths.iter().all(|p| !p.exists()));
    assert!(existing.is_dir());
}

#[test]
fn errors_other_than_name_collisions_are_not_retried() {
    let root = TestDir::new("allocator-error");
    let absent = root.join("missing-parent");
    let next = AtomicU64::new(0);
    let result = TestDir::reserve_in(&absent, "fixed", 42, &next);
    assert!(matches!(result, Err(error) if error.kind() == std::io::ErrorKind::NotFound));
}
