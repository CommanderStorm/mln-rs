//! Git worktree preparation, harness overlay, Cargo builds, file locking, and
//! kept-sample storage for benchmark comparisons.

use std::ffi::OsString;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::Samples;
use super::format::short;
use crate::runner::check_build;

/// Returns the already-built benchmark binary when this process was built with
/// `profile.toml` in an optimized profile, avoiding a redundant `cargo build`;
/// otherwise builds this checkout.
pub(super) fn current_binary(root: &Path) -> Result<PathBuf, String> {
    if !cfg!(debug_assertions) && check_build().is_ok() {
        return std::env::current_exe().map_err(|error| error.to_string());
    }
    eprintln!("mln-bench: building this checkout");
    build(root, &root.join("Cargo.toml"), None, None)
}

/// Builds the harness of the workspace `manifest` with the benchmark profile
/// of this checkout, with this checkout's toolchain, and the harness's
/// `features`, and returns the binary.
pub(super) fn build(
    root: &Path,
    manifest: &Path,
    target_dir: Option<&Path>,
    features: Option<&str>,
) -> Result<PathBuf, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let mut command = Command::new(cargo);
    // The checkout's directory, whose rust-toolchain.toml rustup reads.
    command
        .current_dir(root)
        .args(["build", "--profile", "benchmark", "--config"])
        .arg(root.join("tools/bench/profile.toml"))
        .args(["-p", "mln-rs-bench", "--bin", "mln-bench", "--message-format", "json-render-diagnostics"])
        .arg("--manifest-path")
        .arg(manifest);
    if let Some(dir) = target_dir {
        // A base's build, the only one in a directory of its own. Its code
        // can go unused under this checkout's harness, such as a `bench`
        // hook that its libraries don't call, and its warnings are no one's
        // to fix, even in CI, which denies them.
        command.arg("--target-dir").arg(dir).env("CARGO_BUILD_WARNINGS", "allow");
    }
    if let Some(features) = features {
        command.args(["--features", features]);
    }
    let output = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cargo: {error}"))?;
    if !output.status.success() {
        return Err(format!("building {} failed", manifest.display()));
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact" && message["target"]["name"] == "mln-bench")
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
        .ok_or_else(|| format!("building {} gave no mln-bench binary", manifest.display()))
}

/// Copies the binary `built` to `kept`, unless it holds the same already,
/// and returns `kept`.
pub(super) fn keep_binary(built: &Path, kept: &Path) -> Result<PathBuf, String> {
    if let Some(dir) = kept.parent() {
        std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    write_if_changed(kept, &read(built)?)?;
    let permissions = std::fs::metadata(built).map_err(|error| format!("{}: {error}", built.display()))?.permissions();
    std::fs::set_permissions(kept, permissions).map_err(|error| format!("{}: {error}", kept.display()))?;
    Ok(kept.to_owned())
}

/// Whether the harness of the checkout at `tree` has the `layout-probe`
/// feature.
pub(super) fn has_layout_probe(tree: &Path) -> bool {
    std::fs::read_to_string(tree.join("tools/bench/Cargo.toml")).is_ok_and(|manifest| manifest.contains("layout-probe"))
}

/// Checks `commit` out at `tree`, a worktree of the checkout's repository,
/// with `tools/bench` a member of its workspace, and with `overlay` lays
/// this checkout's harness over it: `tools/bench`, and each library's
/// `bench` module, in place of the commit's. A file is written only where
/// its contents differ, so that Cargo builds again only what changed since
/// the last comparison.
pub(super) fn prepare_tree(root: &Path, tree: &Path, commit: &str, overlay: bool) -> Result<(), String> {
    if tree.join(".git").exists() {
        // With the overlay, the tree keeps the harness of the last
        // comparison when it has the commit already. Without, it goes back
        // to the commit's: checking out writes only the files that differ.
        if !overlay || git(tree, &["rev-parse", "HEAD"]).ok().as_deref() != Some(commit) {
            git(tree, &["checkout", "-q", "--force", "--detach", commit])?;
            git(tree, &["clean", "-q", "-d", "--force"])?;
        }
    } else {
        if tree.exists() {
            std::fs::remove_dir_all(tree).map_err(|error| format!("{}: {error}", tree.display()))?;
        }
        let path = tree.to_str().ok_or("a path that isn't UTF-8")?;
        git(root, &["worktree", "add", "-q", "--force", "--detach", path, commit])?;
    }
    if overlay {
        sync_dir(&root.join("tools/bench"), &tree.join("tools/bench"))?;
        let modules = bench_modules(root)?;
        for module in &modules {
            let path = tree.join(module);
            if !path.parent().is_some_and(Path::is_dir) {
                return Err(format!(
                    "{} has no {}, so this checkout's harness, which calls its {}, can't build against it: compare \
                     with each side's own harness instead (--own-harness)",
                    short(commit),
                    module.parent().unwrap_or(module).display(),
                    module.display()
                ));
            }
            write_if_changed(&path, &read(&root.join(module))?)?;
        }
        // A module that only the commit has goes back to the commit's.
        for module in bench_modules(tree)? {
            if !modules.contains(&module) {
                let path = module.to_str().ok_or("a path that isn't UTF-8")?.replace('\\', "/");
                if git(tree, &["checkout", "-q", commit, "--", &path]).is_err() {
                    let path = tree.join(&module);
                    std::fs::remove_file(&path).map_err(|error| format!("{}: {error}", path.display()))?;
                }
            }
        }
    }
    let manifest_path = tree.join("Cargo.toml");
    let manifest = std::fs::read_to_string(&manifest_path).map_err(|error| error.to_string())?;
    write_if_changed(&manifest_path, with_member(&manifest)?.as_bytes())
}

/// The libraries' `bench` modules in the checkout at `root`, which belong to
/// the harness: `crates/**/src/bench.rs` and `ffi/*/src/bench.rs`, relative
/// to `root`.
fn bench_modules(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut modules = Vec::new();
    for top in ["crates", "ffi"] {
        let dir = root.join(top);
        if dir.is_dir() {
            collect_bench_modules(root, &dir, &mut modules)?;
        }
    }
    modules.sort();
    Ok(modules)
}

fn collect_bench_modules(root: &Path, dir: &Path, modules: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))? {
        let path = entry.map_err(|error| error.to_string())?.path();
        if !path.is_dir() {
            continue;
        }
        let module = path.join("src/bench.rs");
        if module.is_file() {
            modules.push(module.strip_prefix(root).map_err(|error| error.to_string())?.to_path_buf());
        } else if !path.join("Cargo.toml").is_file() {
            collect_bench_modules(root, &path, modules)?;
        }
    }
    Ok(())
}

/// The workspace manifest `manifest` with `tools/bench` among its members.
fn with_member(manifest: &str) -> Result<String, String> {
    if manifest.contains("\"tools/bench\"") {
        return Ok(manifest.to_owned());
    }
    let members = "members = [";
    let at = manifest.find(members).ok_or("the base's Cargo.toml lists no workspace members")? + members.len();
    Ok(format!("{}\n  \"tools/bench\",{}", &manifest[..at], &manifest[at..]))
}

/// Makes the directory `to` hold what `from` holds, leaving out build
/// output, and writes only the files whose contents differ.
fn sync_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|error| format!("{}: {error}", to.display()))?;
    let mut names = Vec::new();
    for entry in std::fs::read_dir(from).map_err(|error| format!("{}: {error}", from.display()))? {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        if entry.file_name() == "target" {
            continue;
        }
        if path.is_dir() {
            sync_dir(&path, &to.join(entry.file_name()))?;
        } else {
            write_if_changed(&to.join(entry.file_name()), &read(&path)?)?;
        }
        names.push(entry.file_name());
    }
    for entry in std::fs::read_dir(to).map_err(|error| format!("{}: {error}", to.display()))? {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry.file_name() == "target" || names.contains(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        let removed = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        removed.map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

pub(super) fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Writes `contents` to `path` unless it holds them already.
fn write_if_changed(path: &Path, contents: &[u8]) -> Result<(), String> {
    if std::fs::read(path).is_ok_and(|current| current == contents) {
        return Ok(());
    }
    std::fs::write(path, contents).map_err(|error| format!("{}: {error}", path.display()))
}

/// Holds the comparison's lock in `work` until it drops, so that two
/// comparisons from one checkout take turns with its worktree.
pub(super) fn lock(work: &Path) -> Result<File, String> {
    let path = work.join("lock");
    let file = File::create(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    if file.try_lock().is_err() {
        eprintln!("mln-bench: waiting for another comparison in this checkout");
        file.lock().map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(file)
}

pub(super) fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|error| format!("git: {error}"))?;
    if !output.status.success() {
        return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The file of the base's kept runs: by commit, and by `profile`, the
/// `profile.toml` that both sides build with, which the base's harness id
/// covers only when the harness is this checkout's.
pub(super) fn samples_name(commit: &str, profile: &[u8]) -> String {
    // FNV-1a, which every build of the tool computes the same way.
    let hash = profile
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3));
    format!("{commit}-{hash:016x}.json")
}

/// The base's kept runs, or none when there are none or they don't read.
pub(super) fn read_samples(path: &Path) -> Samples {
    std::fs::read_to_string(path).ok().and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()
}

pub(super) fn write_samples(path: &Path, samples: &Samples) -> Result<(), String> {
    let dir = path.parent().ok_or("the samples' directory")?;
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let json = serde_json::to_string(samples).map_err(|error| error.to_string())?;
    std::fs::write(path, json).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `git args` in `dir`, as a committer of its own.
    fn git_in(dir: &Path, args: &[&str]) -> String {
        let identity =
            ["-c", "user.name=mln-bench", "-c", "user.email=mln-bench@localhost", "-c", "commit.gpgsign=false"];
        let output = Command::new("git").arg("-C").arg(dir).args(identity).args(args).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn write(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn contents(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn prepares_the_refs_tree_with_this_checkouts_harness_or_its_own() {
        let (repository, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, tree) = (repository.path(), work.path().join("tree"));
        git_in(root, &["init", "-q"]);
        write(&root.join("Cargo.toml"), "[workspace]\nmembers = [\n  \"crates/*\",\n]\n");
        write(&root.join("crates/lib/src/bench.rs"), "the ref's");
        write(&root.join("tools/bench/src/main.rs"), "the ref's");
        git_in(root, &["add", "-A"]);
        git_in(root, &["commit", "-q", "-m", "the ref"]);
        let commit = git_in(root, &["rev-parse", "HEAD"]);
        write(&root.join("crates/lib/src/bench.rs"), "this checkout's");
        write(&root.join("tools/bench/src/main.rs"), "this checkout's");
        write(&root.join("tools/bench/src/new.rs"), "this checkout's");

        let (module, harness, new) = (
            tree.join("crates/lib/src/bench.rs"),
            tree.join("tools/bench/src/main.rs"),
            tree.join("tools/bench/src/new.rs"),
        );
        prepare_tree(root, &tree, &commit, false).unwrap();
        assert_eq!((contents(&module), contents(&harness)), ("the ref's".to_owned(), "the ref's".to_owned()));
        assert!(!new.exists());
        assert!(contents(&tree.join("Cargo.toml")).contains("\"tools/bench\""));

        prepare_tree(root, &tree, &commit, true).unwrap();
        assert_eq!(
            (contents(&module), contents(&harness)),
            ("this checkout's".to_owned(), "this checkout's".to_owned())
        );
        assert!(new.exists());

        // The tree of the same commit, used again without the overlay, goes
        // back to the ref's harness.
        prepare_tree(root, &tree, &commit, false).unwrap();
        assert_eq!((contents(&module), contents(&harness)), ("the ref's".to_owned(), "the ref's".to_owned()));
        assert!(!new.exists());
    }

    #[test]
    fn the_overlay_of_a_module_whose_crate_the_ref_lacks_points_to_the_refs_own_harness() {
        let (repository, work) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (root, tree) = (repository.path(), work.path().join("tree"));
        git_in(root, &["init", "-q"]);
        write(&root.join("Cargo.toml"), "[workspace]\nmembers = [\n  \"crates/*\",\n]\n");
        write(&root.join("crates/lib/src/bench.rs"), "the ref's");
        write(&root.join("tools/bench/src/main.rs"), "the ref's");
        git_in(root, &["add", "-A"]);
        git_in(root, &["commit", "-q", "-m", "the ref"]);
        let commit = git_in(root, &["rev-parse", "HEAD"]);
        write(&root.join("crates/new/src/bench.rs"), "this checkout's");

        let error = prepare_tree(root, &tree, &commit, true).unwrap_err();
        assert!(error.contains("--own-harness"), "{error}");
        prepare_tree(root, &tree, &commit, false).unwrap();
    }

    #[test]
    fn keeps_the_bases_runs_by_commit_and_profile() {
        let name = samples_name("abc", b"codegen-units = 1");
        assert_eq!(name, samples_name("abc", b"codegen-units = 1"));
        assert_ne!(name, samples_name("abc", b"codegen-units = 16"));
        assert_ne!(name, samples_name("abd", b"codegen-units = 1"));
    }

    #[test]
    fn adds_the_harness_to_the_workspace_once() {
        let manifest = "[workspace]\nmembers = [\n  \"crates/*\",\n]\n";
        let with = with_member(manifest).unwrap();
        assert!(with.contains("\"tools/bench\""));
        assert_eq!(with_member(&with).unwrap(), with);
    }
}
