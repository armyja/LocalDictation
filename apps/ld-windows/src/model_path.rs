//! Pure path resolution for the local X-ASR model directory.
//!
//! Resolution order (deterministic, cwd-independent, bounded local scope):
//!
//! 1. the explicit `--model-dir` value, when given (must be an existing
//!    directory; it wins even when it differs from every candidate);
//! 2. `models/<MODEL_DIR_NAME>` next to the executable;
//! 3. a bounded ancestor walk of the executable directory — each ancestor's
//!    `models/<MODEL_DIR_NAME>`, nearest first, at most
//!    [`MAX_ANCESTOR_LEVELS`] levels. This covers packaged layouts such as an
//!    exe in `repo/target/<profile>/release` with the models in
//!    `repo/models/...`;
//! 4. `models/<MODEL_DIR_NAME>` under the current working directory, kept as
//!    dev-mode compatibility.
//!
//! No whole-disk or system-wide search is performed. The release build does
//! **not** carry the models: the user must place them in one of the searched
//! locations or pass `--model-dir`.
//!
//! Every function is pure with respect to the process environment: callers
//! supply `exe_dir`/`cwd` (the binary reads `current_exe`/`current_dir` once
//! and passes the results in), so all logic is unit-testable with temp dirs.
//! The only file-system access is the existence check of each candidate.

use std::path::{Path, PathBuf};

/// Name of the X-ASR model directory looked for under every `models/` root.
pub const MODEL_DIR_NAME: &str =
    "sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05";

/// How many ancestor levels above the executable directory are searched,
/// nearest first. Six levels cover `repo/target/<profile>/release` (three
/// levels up) with margin for deeper packaging layouts; beyond that the walk
/// stops — the search never escapes the local package tree.
pub const MAX_ANCESTOR_LEVELS: usize = 6;

/// Candidate model directories in resolution order, without touching the
/// file system: `models/<MODEL_DIR_NAME>` next to the exe, then each ancestor
/// of the exe directory (nearest first, bounded by [`MAX_ANCESTOR_LEVELS`]),
/// then `models/<MODEL_DIR_NAME>` under `cwd` (dev compatibility).
pub fn candidate_dirs(exe_dir: &Path, cwd: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::with_capacity(MAX_ANCESTOR_LEVELS + 2);
    candidates.push(exe_dir.join("models").join(MODEL_DIR_NAME));
    let mut ancestor = exe_dir;
    for _ in 0..MAX_ANCESTOR_LEVELS {
        let Some(parent) = ancestor.parent() else {
            break;
        };
        candidates.push(parent.join("models").join(MODEL_DIR_NAME));
        ancestor = parent;
    }
    candidates.push(cwd.join("models").join(MODEL_DIR_NAME));
    candidates
}

/// Resolve the model directory from an explicit `--model-dir` value (if any),
/// the executable directory and the working directory. Returns the first
/// candidate that is an existing directory. Error messages mirror the ones
/// `main.rs` used before this module existed.
pub fn resolve_model_dir(
    explicit: Option<&Path>,
    exe_dir: &Path,
    cwd: &Path,
) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        if !path.is_dir() {
            return Err(format!(
                "X-ASR model directory does not exist: {}",
                path.display()
            ));
        }
        return Ok(path.to_path_buf());
    }
    candidate_dirs(exe_dir, cwd)
        .into_iter()
        .find(|path| path.is_dir())
        .ok_or_else(|| {
            format!(
                "找不到本地 X-ASR 模型目录；请通过 --model-dir 指定 {}",
                MODEL_DIR_NAME
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Unique scratch root under the system temp dir; removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir()
                .join(format!("ld-model-path-{label}-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("scratch root");
            Self(path)
        }

        fn mkdir(&self, relative: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(&path).expect("mkdir");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Create `<root>/models/<MODEL_DIR_NAME>` and return it.
    fn model_under(root: &Path) -> PathBuf {
        let path = root.join("models").join(MODEL_DIR_NAME);
        fs::create_dir_all(&path).expect("model dir");
        path
    }

    #[test]
    fn candidate_order_is_exe_then_bounded_ancestors_then_cwd() {
        // Deep enough that the ancestor walk hits the cap exactly.
        let exe = Path::new("/a/b/c/d/e/f/g/h/exe");
        let cwd = Path::new("/somewhere/else");
        let candidates = candidate_dirs(exe, cwd);
        assert_eq!(candidates.len(), MAX_ANCESTOR_LEVELS + 2);
        let expected = [
            "/a/b/c/d/e/f/g/h/exe",
            "/a/b/c/d/e/f/g/h",
            "/a/b/c/d/e/f/g",
            "/a/b/c/d/e/f",
            "/a/b/c/d/e",
            "/a/b/c/d",
            "/a/b/c",
        ];
        for (candidate, expected) in candidates.iter().zip(&expected) {
            assert_eq!(
                candidate,
                &Path::new(expected).join("models").join(MODEL_DIR_NAME)
            );
        }
        // The last candidate is the cwd fallback, never an ancestor search
        // beyond the cap (e.g. "/a" or "/").
        assert_eq!(
            candidates[candidates.len() - 1],
            cwd.join("models").join(MODEL_DIR_NAME)
        );
    }

    #[test]
    fn shallow_exe_walks_stops_at_root() {
        let candidates = candidate_dirs(Path::new("/exe"), Path::new("/cwd"));
        // /exe has one ancestor (/), then the walk ends; cwd fallback last.
        assert_eq!(candidates.len(), 3);
        assert_eq!(candidates[0], Path::new("/exe/models").join(MODEL_DIR_NAME));
        assert_eq!(candidates[1], Path::new("/models").join(MODEL_DIR_NAME));
        assert_eq!(candidates[2], Path::new("/cwd/models").join(MODEL_DIR_NAME));
    }

    #[test]
    fn explicit_valid_directory_wins_over_all_candidates() {
        let scratch = Scratch::new("explicit-valid");
        let exe_dir = scratch.mkdir("release");
        let sibling = model_under(&exe_dir);
        let explicit = scratch.mkdir("chosen");
        let cwd = scratch.mkdir("cwd");
        // Even with a valid sibling and cwd candidate, the explicit path wins.
        let resolved = resolve_model_dir(Some(&explicit), &exe_dir, &cwd).expect("explicit");
        assert_eq!(resolved, explicit);
        assert_ne!(resolved, sibling);
    }

    #[test]
    fn explicit_invalid_directory_errors() {
        let scratch = Scratch::new("explicit-invalid");
        let exe_dir = scratch.mkdir("release");
        let cwd = scratch.mkdir("cwd");
        let missing = scratch.0.join("not-there");
        let error =
            resolve_model_dir(Some(&missing), &exe_dir, &cwd).expect_err("missing explicit");
        assert_eq!(
            error,
            format!(
                "X-ASR model directory does not exist: {}",
                missing.display()
            )
        );
        // A file (not a directory) is equally invalid.
        let file = scratch.0.join("file.toml");
        fs::write(&file, b"x").expect("write");
        let error = resolve_model_dir(Some(&file), &exe_dir, &cwd).expect_err("file explicit");
        assert_eq!(
            error,
            format!("X-ASR model directory does not exist: {}", file.display())
        );
    }

    #[test]
    fn exe_sibling_model_is_found_first() {
        let scratch = Scratch::new("sibling");
        let exe_dir = scratch.mkdir("release");
        let sibling = model_under(&exe_dir);
        // An ancestor-level model must lose to the sibling.
        let ancestor_model = model_under(&scratch.0);
        let cwd = scratch.mkdir("cwd");
        let resolved = resolve_model_dir(None, &exe_dir, &cwd).expect("sibling");
        assert_eq!(resolved, sibling);
        assert_ne!(resolved, ancestor_model);
    }

    #[test]
    fn release_ancestor_layout_is_found() {
        // The reported failure: exe in repo/target/canonical-gate/release,
        // models in repo/models/... — three ancestor levels up.
        let scratch = Scratch::new("release-ancestor");
        let exe_dir = scratch.mkdir("target/canonical-gate/release");
        let repo_model = model_under(&scratch.0);
        let cwd = scratch.mkdir("cwd");
        let resolved = resolve_model_dir(None, &exe_dir, &cwd).expect("ancestor model");
        assert_eq!(resolved, repo_model);
    }

    #[test]
    fn nearest_ancestor_wins() {
        let scratch = Scratch::new("nearest-ancestor");
        let exe_dir = scratch.mkdir("target/canonical-gate/release");
        let target_model = model_under(&scratch.mkdir("target"));
        let repo_model = model_under(&scratch.0);
        let cwd = scratch.mkdir("cwd");
        let resolved = resolve_model_dir(None, &exe_dir, &cwd).expect("nearest");
        assert_eq!(resolved, target_model);
        assert_ne!(resolved, repo_model);
    }

    #[test]
    fn cwd_models_remain_dev_compatibility_fallback() {
        let scratch = Scratch::new("cwd-fallback");
        // exe directory with no model beside it; no ancestor carries one.
        let exe_dir = scratch.mkdir("exe");
        let cwd = scratch.mkdir("cwd");
        let cwd_model = model_under(&cwd);
        let resolved = resolve_model_dir(None, &exe_dir, &cwd).expect("cwd fallback");
        assert_eq!(resolved, cwd_model);
    }

    #[test]
    fn no_local_model_reports_actionable_error() {
        let scratch = Scratch::new("no-model");
        let exe_dir = scratch.mkdir("release");
        let cwd = scratch.mkdir("cwd");
        let error = resolve_model_dir(None, &exe_dir, &cwd).expect_err("no model");
        assert_eq!(
            error,
            format!(
                "找不到本地 X-ASR 模型目录；请通过 --model-dir 指定 {}",
                MODEL_DIR_NAME
            )
        );
    }

    #[test]
    fn ancestor_cap_stops_the_search() {
        // The model sits seven ancestor levels up — beyond the cap, so the
        // search must report the error instead of finding it.
        let scratch = Scratch::new("cap");
        let exe_dir = scratch.mkdir("d1/d2/d3/d4/d5/d6/d7/exe");
        let far_model = model_under(&scratch.0);
        let cwd = scratch.mkdir("cwd");
        let candidates = candidate_dirs(&exe_dir, &cwd);
        assert_eq!(candidates.len(), MAX_ANCESTOR_LEVELS + 2);
        assert!(!candidates.contains(&far_model));
        let error = resolve_model_dir(None, &exe_dir, &cwd).expect_err("beyond cap");
        assert!(error.contains(MODEL_DIR_NAME));
    }
}
