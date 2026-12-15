use larp_core::{PolicyError, ensure_outside_repo};

#[test]
fn marker_protects_moved_source_trees_including_new_cache_paths() {
    let scratch = std::env::temp_dir().join(format!("larp-policy-{}", std::process::id()));
    std::fs::create_dir(&scratch).unwrap();
    let checkout = scratch.join("moved source");
    std::fs::create_dir(&checkout).unwrap();
    std::fs::write(checkout.join(".larp-root"), b"").unwrap();
    let cache = checkout.join("new/cache");
    assert!(matches!(
        ensure_outside_repo(&cache),
        Err(PolicyError::InsideRepo { root, .. }) if root == checkout.canonicalize().unwrap()
    ));
    assert!(!cache.exists());
    ensure_outside_repo(&scratch.join("sibling/cache")).unwrap();
    std::fs::remove_file(checkout.join(".larp-root")).unwrap();
    std::fs::remove_dir(checkout).unwrap();
    std::fs::remove_dir(scratch).unwrap();
}
