//! Tests of the directory capability.

use std::io;
use std::time::{Duration, Instant};

use stav::{CallCx, Limits};

use super::*;
use crate::test_tree::Tree;

#[test]
fn a_file_is_read() {
    let tree = Tree::new("read");
    tree.write("index.md", "the index\n");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    assert_eq!(
        dir.read(&cx, "index.md").expect("the file is read"),
        "the index\n"
    );
}

#[test]
fn a_missing_file_is_not_found() {
    let tree = Tree::new("missing");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    let error = dir.read(&cx, "gone.md").expect_err("the file is missing");
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(
        error.to_string().contains("gone.md"),
        "the message names it"
    );
}

#[test]
fn a_name_that_leaves_the_directory_is_refused() {
    let tree = Tree::new("leaves");
    let outside = Tree::new("outside");
    outside.write("secret", "not for the program");
    tree.mkdir("sub");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    for name in ["../secret", "sub/../../secret", "/etc/hostname"] {
        let error = dir.read(&cx, name).expect_err("the name leaves the tree");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{name}");
        assert!(error.to_string().contains("leaves the directory"), "{name}");
    }
}

#[test]
fn a_link_that_leaves_the_directory_is_refused() {
    let tree = Tree::new("link-out");
    let outside = Tree::new("link-out-outside");
    let secret = outside.write("secret", "not for the program");
    tree.symlink(&secret.to_string_lossy(), "link");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    let error = dir.read(&cx, "link").expect_err("the link leaves the tree");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn a_link_inside_the_directory_is_followed() {
    let tree = Tree::new("link");
    tree.write("index.md", "the index\n");
    tree.symlink("index.md", "link");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    assert_eq!(
        dir.read(&cx, "link").expect("the link stays inside"),
        "the index\n"
    );
}

#[test]
fn a_fifo_is_refused_without_waiting() {
    let tree = Tree::new("fifo");
    tree.fifo("pipe");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    let started = Instant::now();
    let error = dir.read(&cx, "pipe").expect_err("a pipe has no contents");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the read waited for a writer"
    );
    assert!(error.to_string().contains("regular file"), "{error}");
}

#[test]
fn a_device_file_is_refused() {
    let dir = Dir::open("/dev").expect("the device directory opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    let error = dir.read(&cx, "null").expect_err("a device is not a file");
    assert!(error.to_string().contains("regular file"), "{error}");
}

#[test]
fn a_file_larger_than_one_string_is_refused_before_it_is_read() {
    let tree = Tree::new("large");
    tree.write("large.md", "x".repeat(100));
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let cx = CallCx::detached(10);
    let error = dir
        .read(&cx, "large.md")
        .expect_err("the file is too large");
    let message = error.to_string();
    assert!(message.contains("large.md"), "{message}");
    assert!(message.contains("10 bytes"), "{message}");
}

#[test]
fn a_file_that_is_not_utf8_is_refused() {
    let tree = Tree::new("utf8");
    tree.write("bytes", [0xff, 0xfe]);
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    let error = dir.read(&cx, "bytes").expect_err("the file is not text");
    assert!(error.to_string().contains("UTF-8"), "{error}");
}

#[test]
fn a_directory_is_not_read() {
    let tree = Tree::new("read-dir");
    tree.mkdir("sub");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    let error = dir.read(&cx, "sub").expect_err("a directory holds no text");
    assert!(error.to_string().contains("regular file"), "{error}");
}

#[test]
fn a_directory_is_listed_in_order() {
    let tree = Tree::new("list");
    tree.write("b.md", "b");
    tree.write("a.md", "a");
    tree.mkdir("c");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    assert_eq!(
        dir.list().expect("the directory is listed"),
        ["a.md", "b.md", "c"]
    );
}

#[test]
fn an_empty_directory_is_listed_as_nothing() {
    let tree = Tree::new("list-empty");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    assert!(dir.list().expect("the directory is listed").is_empty());
}

#[test]
fn a_subdirectory_is_a_narrower_capability() {
    let tree = Tree::new("sub");
    tree.write("one/two/index.md", "inner\n");
    tree.write("elsewhere.md", "outer\n");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let one = dir.sub("one").expect("the directory opens");
    let two = one.sub("two").expect("the directory opens");
    let cx = CallCx::detached(Limits::default().string_bytes);
    assert_eq!(
        two.read(&cx, "index.md").expect("the file is read"),
        "inner\n"
    );
    let error = two
        .read(&cx, "../../../elsewhere.md")
        .expect_err("the name leaves the subdirectory");
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(one.list().expect("the directory is listed"), ["two"]);
}

#[test]
fn a_file_is_not_a_subdirectory() {
    let tree = Tree::new("sub-file");
    tree.write("index.md", "text");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    let error = dir.sub("index.md").expect_err("a file is not a directory");
    assert!(error.to_string().contains("index.md"), "{error}");
}

#[test]
fn exists_tells_an_entry_from_a_missing_name() {
    let tree = Tree::new("exists");
    tree.write("index.md", "text");
    tree.mkdir("sub");
    let dir = Dir::open(tree.path()).expect("the tree opens");
    assert!(dir.exists("index.md").expect("the name is checked"));
    assert!(dir.exists("sub").expect("the name is checked"));
    assert!(!dir.exists("gone").expect("the name is checked"));
    assert!(!dir.exists("../gone").expect("the name is checked"));
}

#[test]
fn a_directory_that_does_not_exist_cannot_be_opened() {
    let tree = Tree::new("open-missing");
    let error = Dir::open(tree.path().join("gone")).expect_err("the tree is missing");
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[test]
fn a_file_cannot_be_opened_as_a_directory() {
    let tree = Tree::new("open-file");
    let file = tree.write("index.md", "text");
    let error = Dir::open(&file).expect_err("a file is not a directory");
    assert!(
        error.kind() == io::ErrorKind::NotADirectory || error.to_string().contains("directory"),
        "{error}"
    );
}
