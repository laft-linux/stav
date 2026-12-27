use super::*;

#[test]
fn a_reserved_short_name_selects_its_expanded_filename() {
    for (requested, expanded, expected) in [
        (
            "stav.pkg",
            "ordinary.config.stav",
            Some("ordinary.config.stav"),
        ),
        (
            "STAV.PKG",
            "ordinary.config.stav",
            Some("ordinary.config.stav"),
        ),
        ("STAV~1.STA", "stav.pkg.stav", Some("stav.pkg.stav")),
        ("STAV~1.PKG", "stav.pkg", Some("stav.pkg")),
        ("STAV~1.STA", "stav.lock.stav", Some("stav.lock.stav")),
        ("STAV~1.LOC", "stav.lock", Some("stav.lock")),
        (
            "stav.lock",
            "ordinary.config.stav",
            Some("ordinary.config.stav"),
        ),
        ("ORDINA~1.STA", "ordinary.config.stav", None),
    ] {
        assert_eq!(
            expanded_reserved_name(
                OsStr::new(requested),
                Some(OsStr::new(expanded)),
                RESERVED_NAMES
            ),
            expected.map(OsStr::new)
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn only_procfs_links_treat_a_pipe_display_as_an_anonymous_stream() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::symlink;

    let (pipe, _writer) = std::io::pipe().unwrap();
    let fd = PathBuf::from(format!("/proc/thread-self/fd/{}", pipe.as_raw_fd()));
    let display = fd.read_link().unwrap();
    assert!(matches!(
        read_link(&fd, &fd, true).unwrap(),
        FileLink::AnonymousFile
    ));

    let ordinary = std::env::temp_dir().join(format!("stav-pipe-display-{}", std::process::id()));
    symlink(&display, &ordinary).unwrap();
    let result = read_link(&ordinary, &ordinary, false);
    fs::remove_file(&ordinary).unwrap();
    assert!(matches!(result.unwrap(), FileLink::Path(target) if target == display));
}

#[cfg(target_os = "linux")]
#[test]
fn named_descriptor_displays_must_identify_the_open_file_or_directory() {
    use std::os::fd::AsRawFd;

    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .canonicalize()
        .unwrap();
    for (opened, other) in [
        (root.join("Cargo.toml"), root.join("src/lib.rs")),
        (root.join("src"), root.clone()),
    ] {
        let file = File::open(&opened).unwrap();
        let fd = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        assert!(matches!(
            read_link(&fd, &fd, true).unwrap(),
            FileLink::Path(target) if target == opened
        ));
        // Supply the displays a hidden or replaced entry could produce. The
        // descriptor path itself is a symlink that resolves to the right inode.
        for display in [other, root.join("missing-display"), fd.clone()] {
            let Err(error) = proc_link_target(&fd, display, &fd) else {
                panic!("an unverifiable descriptor display was accepted");
            };
            assert!(error.to_string().contains("no verifiable filename"));
            assert!(error.to_string().contains(fd.to_string_lossy().as_ref()));
        }
    }
}

#[cfg(unix)]
#[test]
fn a_path_below_a_root_is_found_without_listing_each_directory() {
    let base = std::env::temp_dir().join(format!("stav-listing-{}", std::process::id()));
    fs::create_dir_all(base.join("app/sub")).unwrap();
    let root = base.canonicalize().unwrap().join("app");
    let (upper, file) = (root.join("SUB"), root.join("sub/main.stav"));
    fs::write(&file, "").unwrap();
    let ignores_case = upper.exists();
    let (relative, listings) = crate::work::measured(|| relative_to_directory(&file, &root));
    let aliased = relative_to_directory(&upper.join("main.stav"), &root);
    fs::remove_dir_all(&base).unwrap();
    assert_eq!(relative.as_deref(), Some(Path::new("sub/main.stav")));
    assert_eq!(listings, if ignores_case { 2 } else { 0 });
    if ignores_case {
        assert_eq!(aliased, relative);
    }
}
