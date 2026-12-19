use std::{fs, io};

use super::{rename_legacy_manifest, test_support::supports_exclusive_rename, test_tree::Tree};

#[test]
fn migration_requires_the_exact_name_of_a_regular_file_or_link_to_one() {
    let tree = Tree::new("manifest-type");
    tree.mkdir("dir/stav.pkg");
    tree.write("dir/stav.pkg/content", "keep");
    tree.mkdir("linked-dir");
    tree.symlink("../dir/stav.pkg", "linked-dir/stav.pkg");
    tree.mkdir("pipe");
    tree.fifo("pipe/stav.pkg");
    tree.mkdir("dangling");
    tree.symlink("absent", "dangling/stav.pkg");
    tree.write("different/STAV.PKG", "keep");

    for (name, stored) in [
        ("dir", "stav.pkg"),
        ("linked-dir", "stav.pkg"),
        ("pipe", "stav.pkg"),
        ("dangling", "stav.pkg"),
        ("different", "STAV.PKG"),
    ] {
        let dir = tree.path().join(name);
        assert!(rename_legacy_manifest(&dir).is_err(), "{name}");
        assert!(dir.join(stored).symlink_metadata().is_ok(), "{name}");
        assert_eq!(
            dir.join("stav.pkg.stav")
                .symlink_metadata()
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound,
            "{name}"
        );
    }
    assert_eq!(
        fs::read(tree.path().join("dir/stav.pkg/content")).unwrap(),
        b"keep"
    );
}

#[test]
fn migration_preserves_existing_files_and_dangling_destination_links() {
    let tree = Tree::new("manifest-conflict");
    let file = tree.write("file/stav.pkg.stav", "keep");
    tree.mkdir("link");
    let link = tree.symlink("absent", "link/stav.pkg.stav");
    let supported = supports_exclusive_rename(tree.path());
    for name in ["file", "link"] {
        let source = tree.write(&format!("{name}/stav.pkg"), "legacy");
        let dir = tree.path().join(name);
        let error = rename_legacy_manifest(&dir).unwrap_err();
        if supported {
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        }
        assert_eq!(fs::read(source).unwrap(), b"legacy");
    }
    assert_eq!(fs::read(file).unwrap(), b"keep");
    assert_eq!(fs::read_link(link).unwrap(), std::path::Path::new("absent"));
}

#[test]
fn migration_moves_regular_files_and_preserves_relative_symlinks() {
    let tree = Tree::new("manifest-rename");
    tree.write("file/stav.pkg", b"\xff");
    tree.write("link/data", b"\xff");
    tree.symlink("data", "link/stav.pkg");
    let supported = supports_exclusive_rename(tree.path());
    for name in ["file", "link"] {
        let dir = tree.path().join(name);
        let result = rename_legacy_manifest(&dir);
        let (present, absent) = if supported {
            result.unwrap();
            ("stav.pkg.stav", "stav.pkg")
        } else {
            result.unwrap_err();
            ("stav.pkg", "stav.pkg.stav")
        };
        assert_eq!(fs::read(dir.join(present)).unwrap(), b"\xff");
        if name == "link" {
            assert_eq!(
                fs::read_link(dir.join(present)).unwrap(),
                std::path::Path::new("data")
            );
        }
        assert_eq!(
            dir.join(absent).symlink_metadata().unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }
}
