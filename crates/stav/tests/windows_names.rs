//! Package roles follow the directory entry selected by a Windows short name.

#![cfg(windows)]

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf, Prefix};

use normpath::PathExt;
use stav::packages::{
    check_manifest, exact_entry_metadata, manifest_path, relative_to_directory, reserved_path,
    stored_path,
};

#[test]
fn short_names_select_stored_document_and_ordinary_hard_link_roles() -> io::Result<()> {
    let cache = std::env::temp_dir().join(format!("stav-name-test-{}", std::process::id()));
    fs::create_dir(&cache)?;
    let tree_name = format!("b3-{}", "a".repeat(64));
    let tree = cache.join(&tree_name);
    fs::create_dir(&tree)?;
    let manifest = tree.join("stav.pkg.stav");
    let ordinary = tree.join("Démo.config.stav");
    fs::write(&manifest, "")?;
    fs::hard_link(&manifest, &ordinary)?;
    let lock = tree.join("stav.lock.stav");
    fs::hard_link(&manifest, &lock)?;

    let short_tree = tree.shorten()?;
    let stored_tree = stored_path(&cache).join(&tree_name);
    let canonical_cache = cache.canonicalize()?;
    let mut components = canonical_cache.components();
    if let Some(Component::Prefix(prefix)) = components.next()
        && let Prefix::VerbatimDisk(drive) = prefix.kind()
    {
        let disk = PathBuf::from(format!("{}:", char::from(drive.to_ascii_lowercase())));
        let ordinary_cache = disk.join(components.as_path());
        for (selected, root) in [
            (&ordinary_cache, &canonical_cache),
            (&canonical_cache, &ordinary_cache),
        ] {
            let entry = selected.join(&tree_name).join("stav.pkg.stav");
            assert_eq!(
                relative_to_directory(&entry, &root.join(&tree_name)).as_deref(),
                Some(Path::new("stav.pkg.stav"))
            );
            assert_eq!(relative_to_directory(&entry, &root.join("other")), None);
        }
    }
    let tree_alias = short_tree.file_name().expect("the tree has a filename");
    let parents = [
        (short_tree.to_path_buf(), stored_tree),
        (
            canonical_cache.join(tree_alias),
            stored_path(&canonical_cache).join(&tree_name),
        ),
    ];
    for file in [&manifest, &lock, &ordinary] {
        let short = file.shorten()?;
        let alias = short.file_name().expect("the short path has a filename");
        let stored = file.file_name().expect("the stored path has a filename");
        for (parent, expected) in &parents {
            for spelling in [stored, alias] {
                let selected = parent.join(spelling);
                assert_eq!(
                    manifest_path(&selected).unwrap(),
                    (file == &manifest).then(|| parent.join(stored))
                );
                assert_eq!(
                    reserved_path(&selected)?,
                    (file != &ordinary).then(|| parent.join(stored))
                );
                assert_eq!(stored_path(&selected), expected.join(stored));
                assert_eq!(exact_entry_metadata(&selected).is_ok(), spelling == stored);
            }
        }
    }
    let source = "name = \"a\"\nversion = \"1\"\ndeps.b.path = \"../b\"\n";
    let errors = check_manifest(&manifest.shorten()?, source, Some(&cache)).unwrap_err();
    assert!(errors.to_string().contains("E0726"), "{errors}");
    fs::remove_dir_all(cache)
}

#[test]
fn drive_and_share_roots_compare_across_windows_prefix_forms() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    // Only volume roots are compared, so no directory entry or share is opened.
    for (left, right) in [
        (r"C:\", r"\\?\c:\"),
        (r"\\server\share", r"\\?\UNC\server\share"),
        (r"\\server\share", r"\\?\UNC\server\share\"),
        (r"\\Server\SHARE", r"\\?\UNC\SERVER\Share"),
        (r"\\server\Équipe", r"\\?\UNC\SERVER\équipe"),
        (r"\\HÔTE\share", r"\\?\UNC\hôte\SHARE"),
        (r"\\Server\SHARE", r"\\SERVER\Share"),
        (r"\\?\UNC\Server\SHARE", r"\\?\UNC\SERVER\Share"),
    ] {
        for (entry, root) in [(left, right), (right, left)] {
            assert_eq!(
                relative_to_directory(Path::new(entry), Path::new(root)).as_deref(),
                Some(Path::new("")),
                "{entry}, {root}"
            );
        }
    }
    for (left, right) in [
        (r"C:\", r"\\?\D:\"),
        (r"\\server\share", r"\\?\UNC\other\SHARE"),
        (r"\\server\share", r"\\?\UNC\SERVER\other"),
        (r"\\server\Équipe", r"\\?\UNC\SERVER\Equipe"),
        (r"\\server\équipe", "\\\\?\\UNC\\SERVER\\e\u{301}quipe"),
        (r"\\Straße\share", r"\\?\UNC\STRASSE\SHARE"),
        (r"\\server\share", r"\\other\SHARE"),
        (r"\\?\UNC\server\share", r"\\?\UNC\SERVER\other"),
    ] {
        for (entry, root) in [(left, right), (right, left)] {
            assert_eq!(
                relative_to_directory(Path::new(entry), Path::new(root)),
                None,
                "{entry}, {root}"
            );
        }
    }
    let mut invalid = OsString::from(r"\\server\");
    invalid.push(OsString::from_wide(&[0xd800]));
    let invalid = Path::new(&invalid);
    let replacement = Path::new(r"\\?\UNC\SERVER\�");
    for (entry, root) in [(invalid, replacement), (replacement, invalid)] {
        assert_eq!(relative_to_directory(entry, root), None);
    }
}
