use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use mkv_core::fonts::{
    find_fonts_dir, hash_file, scan_fonts, FontClaimsGuard, FontPromotion, FontRegistry,
};
use tempfile::{tempdir, TempDir};

fn fresh_registry() -> (TempDir, PathBuf, FontRegistry) {
    let tmp = tempdir().unwrap();
    let fonts_dir = tmp.path().join("fonts");
    let registry = FontRegistry::new(fonts_dir.clone());
    (tmp, fonts_dir, registry)
}

fn existing_fonts_dir() -> (TempDir, PathBuf) {
    let tmp = tempdir().unwrap();
    let fonts_dir = tmp.path().join("fonts");
    fs::create_dir_all(&fonts_dir).unwrap();
    (tmp, fonts_dir)
}

fn saved_path(promotion: FontPromotion) -> Option<PathBuf> {
    match promotion {
        FontPromotion::Promoted(path) => Some(path),
        FontPromotion::Duplicate | FontPromotion::Failed(_) => None,
    }
}

fn failure_reason(promotion: FontPromotion) -> String {
    match promotion {
        FontPromotion::Failed(reason) => reason,
        other => panic!("expected a failed promotion, got {other:?}"),
    }
}

#[test]
fn test_hash_file() {
    let tmp = tempdir().unwrap();
    let p = tmp.path().join("sample.txt");
    fs::write(&p, b"test").unwrap();
    let h = hash_file(&p).unwrap();
    assert_eq!(h.len(), 128);
    assert!(h.starts_with("a71079d42853dea2"));
}

#[test]
fn test_claim_promote_and_release() {
    let (_tmp, fonts_dir, mgr) = fresh_registry();

    let mut claim = mgr.claim("Arial.ttf", 100).unwrap();
    assert_eq!(claim.name(), "Arial.ttf");
    assert!(mgr.claim("Arial.ttf", 100).is_none());
    assert!(mgr.claim("Arial.ttf", 200).is_some());

    fs::write(&claim.staging_path, b"unique font content 1").unwrap();
    let FontPromotion::Promoted(promoted) = mgr.promote(&mut claim) else {
        panic!("promote should return path");
    };
    assert_eq!(promoted, fonts_dir.join("Arial.ttf"));
    assert_eq!(fs::read(&promoted).unwrap(), b"unique font content 1");
    assert!(!claim.staging_path.exists());

    let mut released = mgr.claim("Temp.ttf", 50).unwrap();
    fs::write(&released.staging_path, b"temp").unwrap();
    mgr.release(&mut released);
    assert!(!released.staging_path.exists());
    assert!(mgr.claim("Temp.ttf", 50).is_some());
}

#[test]
fn test_promote_failure_releases_claim() {
    let (_tmp, _fonts_dir, mgr) = fresh_registry();

    let mut empty = mgr.claim("Empty.ttf", 100).unwrap();
    fs::write(&empty.staging_path, b"").unwrap();
    assert_eq!(
        failure_reason(mgr.promote(&mut empty)),
        "the extracted file is empty"
    );
    assert!(mgr.claim("Empty.ttf", 100).is_some());

    let mut missing = mgr.claim("Missing.ttf", 100).unwrap();
    assert!(failure_reason(mgr.promote(&mut missing)).starts_with("could not read it: "));
}

#[test]
fn test_promote_hash_deduplication_and_collision_safe_naming() {
    let (_tmp, fonts_dir) = existing_fonts_dir();
    let existing_font = fonts_dir.join("Arial.ttf");
    fs::write(&existing_font, b"existing content").unwrap();
    let size = fs::metadata(&existing_font).unwrap().len();

    let mgr = FontRegistry::new(fonts_dir.clone());
    assert!(mgr.claim("Arial.ttf", size).is_none());

    // Different name, same content as seeded font -> Duplicate.
    let mut dup = mgr.claim("Other.ttf", 50).unwrap();
    fs::write(&dup.staging_path, b"existing content").unwrap();
    assert_eq!(mgr.promote(&mut dup), FontPromotion::Duplicate);
    assert!(mgr.claim("Other.ttf", 50).is_none());

    // Same filename, different content and size -> disambiguated sibling.
    let mut different = mgr.claim("Arial.ttf", 999).unwrap();
    fs::write(&different.staging_path, b"new different content").unwrap();
    let promoted = saved_path(mgr.promote(&mut different)).unwrap();
    assert_ne!(promoted, existing_font);
    assert!(promoted
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("Arial_"));
    assert_eq!(fs::read(&promoted).unwrap(), b"new different content");
    assert_eq!(fs::read(&existing_font).unwrap(), b"existing content");
}

#[test]
fn test_concurrent_promotes_deduplicate_seeded_fonts() {
    const THREADS: usize = 8;
    let (_tmp, fonts_dir) = existing_fonts_dir();
    let contents: [&[u8]; 2] = [b"seeded content A", b"seeded content B"];
    fs::write(fonts_dir.join("A.otf"), contents[0]).unwrap();
    fs::write(fonts_dir.join("B.otf"), contents[1]).unwrap();

    let mgr = Arc::new(FontRegistry::new(fonts_dir));
    let barrier = Arc::new(std::sync::Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|i| {
            let mgr = Arc::clone(&mgr);
            let barrier = Arc::clone(&barrier);
            let content = contents[i % 2];
            thread::spawn(move || {
                let mut claim = mgr
                    .claim(&format!("Copy_{i}.otf"), content.len() as u64)
                    .unwrap();
                fs::write(&claim.staging_path, content).unwrap();
                barrier.wait();
                mgr.promote(&mut claim)
            })
        })
        .collect();

    for h in handles {
        assert_eq!(h.join().unwrap(), FontPromotion::Duplicate);
    }
    assert_eq!(mgr.claimed_hashes().len(), 2);
}

#[test]
fn test_cleanup_staging() {
    let (_tmp, fonts_dir, mgr) = fresh_registry();
    let mut claim = mgr.claim("Test.ttf", 100).unwrap();
    fs::write(&claim.staging_path, b"abc").unwrap();
    saved_path(mgr.promote(&mut claim)).unwrap();

    mgr.cleanup_staging();
    assert!(!fonts_dir.join(".font_staging").exists());
}

#[test]
fn test_scan_fonts_and_find_fonts_dir() {
    let (_tmp, fonts_dir) = existing_fonts_dir();
    fs::write(fonts_dir.join("b_font.ttf"), b"b").unwrap();
    fs::write(fonts_dir.join("a_font.otf"), b"a").unwrap();
    fs::write(fonts_dir.join("readme.txt"), b"ignore").unwrap();

    let info = scan_fonts(&fonts_dir, &mut HashMap::new());
    assert_eq!(info.count, 2);
    assert_eq!(info.args[0], "--attachment-mime-type");
    assert_eq!(info.args[1], "application/vnd.ms-opentype");
    assert!(info.args[3].ends_with("a_font.otf"));

    let tmp = tempdir().unwrap();
    let input_dir = tmp.path().join("release");
    let fonts = input_dir.join("fonts");
    fs::create_dir_all(&fonts).unwrap();
    fs::create_dir_all(input_dir.join("attachments")).unwrap();
    let mut cache = HashMap::new();
    assert_eq!(find_fonts_dir(&input_dir, &mut cache), fonts);

    let alt_dir = tmp.path().join("alt");
    fs::create_dir_all(alt_dir.join("FONT")).unwrap();
    fs::write(alt_dir.join("Attachments"), b"file").unwrap();
    assert_eq!(find_fonts_dir(&alt_dir, &mut cache), alt_dir.join("FONT"));

    let bare_dir = tmp.path().join("bare");
    fs::create_dir_all(&bare_dir).unwrap();
    assert_eq!(
        find_fonts_dir(&bare_dir, &mut cache),
        bare_dir.join("fonts")
    );
}

#[test]
fn test_font_claims_guard_drop_releases_unpopped_claims() {
    let (_tmp, _fonts_dir, mgr) = fresh_registry();
    let dropped_staging;
    let (_, kept) = {
        let mut guard = FontClaimsGuard::new(&mgr);

        let claim1 = mgr.claim("Dropped.ttf", 500).unwrap();
        dropped_staging = claim1.staging_path.clone();
        fs::write(&dropped_staging, b"font 1").unwrap();
        guard.push(1, claim1);

        let claim2 = mgr.claim("Popped.otf", 300).unwrap();
        fs::write(&claim2.staging_path, b"font 2").unwrap();
        guard.push(2, claim2);
        guard.pop().unwrap()
    };

    assert!(mgr.claim("Dropped.ttf", 500).is_some());
    assert!(!dropped_staging.exists());
    assert!(mgr.claim("Popped.otf", 300).is_none());
    assert!(kept.staging_path.exists());
}
