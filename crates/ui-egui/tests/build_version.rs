#[path = "../build_version.rs"]
mod build_version;

use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "tag.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn repository() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    fs::write(dir.path().join("tracked"), "original").unwrap();
    git(dir.path(), &["add", "tracked"]);
    git(dir.path(), &["commit", "-m", "initial"]);
    dir
}

fn check(root: &Path, distance: &str, suffix: &str) {
    let sha = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(
        build_version::resolve(root, "1.2.3"),
        format!("1.2.3+{distance}g{}{suffix}", &sha[..8])
    );
}

#[test]
fn counts_from_nearest_reachable_release_tag_and_tracks_dirty_files() {
    let dir = repository();
    let root = dir.path();
    git(root, &["tag", "v1.2.3-rc1"]);
    check(root, "1.", "");
    git(root, &["tag", "-a", "v1.0.0", "-m", "release"]);
    check(root, "0.", "");
    git(root, &["commit", "--allow-empty", "-m", "change"]);
    git(root, &["tag", "v1.2.3.4"]);
    check(root, "1.", "");
    git(root, &["tag", "v1.1.0"]);
    check(root, "0.", "");
    git(root, &["checkout", "--detach", "HEAD~1"]);
    git(root, &["commit", "--allow-empty", "-m", "branch"]);
    git(root, &["commit", "--allow-empty", "-m", "another change"]);
    fs::write(root.join("untracked"), "").unwrap();
    check(root, "2.", "");
    fs::write(root.join("tracked"), "changed").unwrap();
    check(root, "2.", ".dirty");
    git(root, &["add", "tracked"]);
    check(root, "2.", ".dirty");
    git(root, &["restore", "--staged", "--worktree", "tracked"]);
    check(root, "2.", "");
}

#[test]
fn shallow_checkout_omits_count() {
    let dir = repository();
    git(
        dir.path(),
        &["clone", "--depth=1", "--no-local", ".", "shallow"],
    );
    check(&dir.path().join("shallow"), "", "");
}

#[test]
fn source_archive_ignores_parent_checkout_and_validates_metadata() {
    let dir = repository();
    let root = dir.path().join("archive");
    fs::create_dir(&root).unwrap();
    let version = || build_version::resolve(&root, "1.2.3");
    assert_eq!(version(), "1.2.3");
    let file = root.join("BUILD_VERSION");
    for invalid in [
        "1.2.4+1.gabcd1234",
        "1.2.3+x.gabcd1234",
        "1.2.3+1.gabc",
        "1.2.3+1.gabcd1234\nother",
    ] {
        fs::write(&file, invalid).unwrap();
        assert_eq!(version(), "1.2.3");
    }
    fs::write(&file, "1.2.3+0.gabcd1234\n").unwrap();
    assert_eq!(version(), "1.2.3+0.gabcd1234");
}
