//! Where downloads are saved: never over an existing file, and an unfinished
//! download is continued only by a download of the very same file.

use std::path::{Path, PathBuf};

use r3_core::downloads::{info_path, partial_path, pick_destination, PartInfo};

fn pick(dir: &Path, name: &str, source: &str) -> PathBuf {
    pick_destination(dir, name, source, |_| false).unwrap()
}

fn unfinished(dest: &Path, source: &str) {
    let info = PartInfo { source: source.into(), total: Some(9), modified: None };
    std::fs::write(partial_path(dest), b"half").unwrap();
    std::fs::write(info_path(dest), serde_json::to_vec(&info).unwrap()).unwrap();
}

#[test]
fn never_overwrites_and_resumes_unfinished() {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = tmp.path();
    assert_eq!(pick(dir, "a.txt", "A"), dir.join("a.txt"));

    std::fs::write(dir.join("a.txt"), b"mine").unwrap();
    assert_eq!(pick(dir, "a.txt", "A"), dir.join("a (1).txt"));

    unfinished(&dir.join("a (1).txt"), "A");
    assert_eq!(pick(dir, "a.txt", "A"), dir.join("a (1).txt"));

    std::fs::write(dir.join("noext"), b"x").unwrap();
    assert_eq!(pick(dir, "noext", "A"), dir.join("noext (1)"));
}

#[test]
fn another_file_with_the_same_name_gets_its_own_name() {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = tmp.path();
    let first = dir.join("Episode 01.mkv");
    unfinished(&first, "season 1");
    assert_eq!(pick(dir, "Episode 01.mkv", "season 2"), dir.join("Episode 01 (1).mkv"));
    assert_eq!(pick(dir, "Episode 01.mkv", "season 1"), first);
    // One that is only just starting has no part yet.
    let busy = pick_destination(dir, "b.txt", "B", |p| p == dir.join("b.txt")).unwrap();
    assert_eq!(busy, dir.join("b (1).txt"));
}
