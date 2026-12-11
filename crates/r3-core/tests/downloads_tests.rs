//! Where downloads are saved: never over an existing file, and an
//! unfinished download is continued rather than started under a new name.

use r3_core::downloads::{partial_path, pick_destination};

#[test]
fn never_overwrites_and_resumes_unfinished() {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = tmp.path();
    assert_eq!(pick_destination(dir, "a.txt").unwrap(), dir.join("a.txt"));

    std::fs::write(dir.join("a.txt"), b"mine").unwrap();
    assert_eq!(pick_destination(dir, "a.txt").unwrap(), dir.join("a (1).txt"));

    std::fs::write(partial_path(&dir.join("a (1).txt")), b"half").unwrap();
    assert_eq!(pick_destination(dir, "a.txt").unwrap(), dir.join("a (1).txt"));

    std::fs::write(dir.join("noext"), b"x").unwrap();
    assert_eq!(pick_destination(dir, "noext").unwrap(), dir.join("noext (1)"));
}
