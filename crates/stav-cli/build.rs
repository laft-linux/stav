//! Stamps the version `stav --version` reports.

fn main() {
    println!("cargo:rerun-if-env-changed=STAV_BUILD_SHA");
    let commit = std::env::var("STAV_BUILD_SHA")
        .ok()
        .filter(|sha| !sha.is_empty())
        .or_else(packaged_commit)
        .or_else(checkout_commit);
    let version = std::env::var("CARGO_PKG_VERSION").expect("cargo sets the package version");
    let version = match &commit {
        Some(sha) => format!("{version} ({})", &sha[..sha.len().min(7)]),
        None => version,
    };
    println!("cargo:rustc-env=STAV_VERSION={version}");
}

/// The commit `cargo publish` recorded, for a build from crates.io.
fn packaged_commit() -> Option<String> {
    let info = std::fs::read_to_string(".cargo_vcs_info.json").ok()?;
    let rest = &info[info.find("\"sha1\"")? + 6..];
    let rest = &rest[rest.find('"')? + 1..];
    Some(rest[..rest.find('"')?].to_owned())
}

/// The commit a git checkout is at, which in a colocated jj repository is
/// the last commit. The script reruns when `HEAD` moves, so a new commit
/// restamps without a clean build.
fn checkout_commit() -> Option<String> {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git").args(args).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let dir = git(&["rev-parse", "--absolute-git-dir"])?;
    println!("cargo:rerun-if-changed={dir}/HEAD");
    if let Some(head) = git(&["symbolic-ref", "-q", "HEAD"]) {
        println!("cargo:rerun-if-changed={dir}/{head}");
        println!("cargo:rerun-if-changed={dir}/packed-refs");
    }
    git(&["rev-parse", "HEAD"]).filter(|sha| !sha.is_empty())
}
