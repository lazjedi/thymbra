//! Which folder is open, and whether it is a workspace (`docs/spec/ui.md`,
//! *Workspace*).

use std::path::{Component, Path, PathBuf};

use serde::Serialize;

/// The file that makes a folder a workspace (`docs/spec/workspace.md`).
pub const CONFIG_FILE: &str = "thymbra.toml";

/// A folder as the UI shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceInfo {
    /// Absolute, as the user chose it (not resolved through links).
    pub root: PathBuf,
    /// The folder's own name, for the top bar.
    pub name: String,
    pub exists: bool,
    /// It has `thymbra.toml`.
    pub is_workspace: bool,
}

pub fn inspect(dir: &Path) -> WorkspaceInfo {
    let root = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string());
    WorkspaceInfo {
        exists: root.is_dir(),
        is_workspace: root.join(CONFIG_FILE).is_file(),
        name,
        root,
    }
}

/// `rel` inside `root`, for opening a file of the workspace in the user's
/// editor. `None` for an absolute path or one that leaves `root` (`..`).
pub fn inside(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    let plain = rel
        .components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
    (plain && !rel.as_os_str().is_empty()).then(|| root.join(rel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_with_thymbra_toml_is_a_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let w = inspect(dir.path());
        assert!(w.exists && !w.is_workspace);
        assert!(w.root.is_absolute());
        std::fs::write(dir.path().join(CONFIG_FILE), "").unwrap();
        assert!(inspect(dir.path()).is_workspace);

        let gone = inspect(&dir.path().join("missing"));
        assert_eq!(
            (gone.exists, gone.is_workspace, gone.name.as_str()),
            (false, false, "missing")
        );
    }

    #[test]
    fn only_paths_inside_the_workspace_are_opened() {
        let root = Path::new("ws");
        assert_eq!(
            inside(root, "procedures/a.md"),
            Some(root.join("procedures/a.md"))
        );
        assert_eq!(
            inside(root, "./procedures"),
            Some(root.join("./procedures"))
        );
        assert_eq!(inside(root, "../secret"), None);
        assert_eq!(inside(root, "procedures/../../x"), None);
        assert_eq!(inside(root, ""), None);
        let absolute = if cfg!(windows) { "C:\\x" } else { "/x" };
        assert_eq!(inside(root, absolute), None);
    }
}
