//! Temporary git repositories for the `plugin:git` and `git.auto_commit`
//! tests. Included with `#[path]` by the tests that use it.

use std::path::{Path, PathBuf};

/// Runs git for a test's own setup and checks; gives its stdout, trimmed.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git is installed");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A new repository in `dir` on branch `main`, with a user to commit as; no
/// hooks or signing from the machine's settings.
pub fn repo(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "--quiet", "-b", "main"]);
    for (k, v) in [
        ("user.name", "Thymbra Test"),
        ("user.email", "test@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", "no-hooks"),
    ] {
        git(dir, &["config", k, v]);
    }
    dir.to_path_buf()
}
