//! Bake the deployment's explicit revision or the local checkout's HEAD into the binary.

use std::path::{Path, PathBuf};
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn git_path(name: &str) -> Option<PathBuf> {
    git(&["rev-parse", "--git-path", name]).map(PathBuf::from)
}

fn watch(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
}

fn local_sha() -> Option<String> {
    // Linked checkouts have a per-worktree HEAD and may share refs elsewhere.
    let head = git_path("HEAD")?;
    if head.is_file() {
        watch(&head);
    }
    if git(&["rev-parse", "--show-ref-format"]).as_deref() == Some("reftable") {
        // HEAD is stored in the worktree's table, branches in the common one.
        let directories = git(&["rev-parse", "--git-dir", "--git-common-dir"])?;
        for directory in directories.lines() {
            let manifest = Path::new(directory).join("reftable/tables.list");
            if manifest.is_file() {
                watch(&manifest);
            }
        }
    } else if let Some(branch) = git(&["symbolic-ref", "--quiet", "HEAD"])
        && let Some(reference) = git_path(&branch)
    {
        // A commit on the same branch updates its ref without touching HEAD.
        // When packed, also detect the creation of a loose override.
        if let Some(existing) = reference.ancestors().find(|path| path.exists()) {
            watch(existing);
        }
        if !reference.is_file()
            && let Some(packed) = git_path("packed-refs").filter(|path| path.is_file())
        {
            watch(&packed);
        }
    }
    git(&["rev-parse", "--short=8", "HEAD"])
}

fn main() {
    println!("cargo:rerun-if-env-changed=COSTTORCH_GIT_SHA");
    let sha = std::env::var("COSTTORCH_GIT_SHA")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(local_sha)
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=COSTTORCH_GIT_SHA={sha}");
}
