//! Which PCs are trusted, and how that is kept.

use r3_core::{
    known::KnownServers,
    tls::{format_fingerprint, Fingerprint},
};

#[test]
fn a_pc_is_known_by_its_certificate_at_any_address() {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = tmp.path();
    let (a, b): (Fingerprint, Fingerprint) = ([1; 32], [2; 32]);
    // A file as 0.3 wrote it.
    let old = format!("{{\"10.0.0.2:7878\":\"{}\"}}", format_fingerprint(&a));
    std::fs::write(dir.join("known_servers.json"), old).unwrap();
    let mut k = KnownServers::load(dir).unwrap();
    assert!(k.trusts(&a) && !k.trusts(&b));
    // Another PC, trusted at the same address: both are known now.
    k.insert("10.0.0.2:7878", &b);
    k.save().unwrap();
    let mut k = KnownServers::load(dir).unwrap();
    assert!(k.trusts(&a) && k.trusts(&b));
    assert_eq!(k.get("10.0.0.2:7878"), Some(b));
    // Forgetting one leaves the other.
    k.insert("10.0.0.9:7878", &b);
    assert!(k.remove("10.0.0.2:7878"));
    assert!(k.trusts(&a) && !k.trusts(&b) && k.get("10.0.0.9:7878").is_none());
}
