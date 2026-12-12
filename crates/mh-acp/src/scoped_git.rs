//! Keep a worker's private Git view for managed paths, even if target parsing fails.
use std::{
    ffi::{OsStr, OsString},
    io,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

use mh_core::{normalize_for_create, normalize_path, scoped_file};

const WRAPPER: &[u8] = b"#!/bin/sh\nexec \"$MH_SCOPED_GIT_RUNNER\" --mh-scoped-git \"$@\"\n";
const PRIVATE_GIT_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_QUARANTINE_PATH",
    "GIT_PREFIX",
    "GIT_IMPLICIT_WORK_TREE",
];

pub(crate) fn configure(
    command: &mut Command,
    git: &crate::worktree::worker_git::WorkerGitPolicy,
) -> io::Result<()> {
    let bin = git.git_dir().join("mh-bin");
    let script = bin.join("git");
    scoped_file::replace(&script, WRAPPER)?;
    scoped_file::open_write(&script)?.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    let path = command
        .get_envs()
        .find_map(|(name, value)| (name == "PATH").then_some(value).flatten())
        .map(OsStr::to_owned)
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))
        .map_err(io::Error::other)?;
    command
        .env("PATH", path)
        .env("MH_SCOPED_GIT_RUNNER", std::env::current_exe()?)
        .env("MH_SCOPED_GIT_WORKTREE", git.worktree())
        .env("MH_SCOPED_GIT_PRIVATE", git.git_dir());
    Ok(())
}

#[doc(hidden)]
pub fn exec(args: &[OsString]) -> io::Error {
    let git = match which::which_in("git", Some("/usr/bin:/bin"), "/") {
        Ok(git) => git,
        Err(error) => return io::Error::other(error),
    };
    let mut command = Command::new(git);
    command.args(args);
    if let (Ok(cwd), Some(worktree), Some(private)) = (
        std::env::current_dir(),
        std::env::var_os("MH_SCOPED_GIT_WORKTREE"),
        std::env::var_os("MH_SCOPED_GIT_PRIVATE"),
    ) && clearly_outside(args, cwd, Path::new(&worktree), Path::new(&private))
    {
        for key in PRIVATE_GIT_ENV {
            command.env_remove(key);
        }
    }
    command.exec()
}

fn clearly_outside(args: &[OsString], cwd: PathBuf, worktree: &Path, private: &Path) -> bool {
    targets(args, cwd).is_some_and(|targets| {
        targets
            .iter()
            .all(|target| !target.starts_with(worktree) && !target.starts_with(private))
    })
}

fn targets(args: &[OsString], mut cwd: PathBuf) -> Option<Vec<PathBuf>> {
    let mut explicit = Vec::new();
    let mut args = args.iter();
    let subcommand = loop {
        let Some(arg) = args.next() else {
            return Some(vec![cwd]);
        };
        let value = arg.to_str()?;
        match value {
            "-C" => {
                let dir = args.next()?;
                if !dir.is_empty() {
                    cwd = normalize_path(&cwd.join(dir)).ok()?;
                }
            }
            "-c" | "--config-env" | "--namespace" | "--super-prefix" => {
                args.next()?;
            }
            "--git-dir" | "--work-tree" => explicit.push(PathBuf::from(args.next()?)),
            _ if value.starts_with("--git-dir=") || value.starts_with("--work-tree=") => {
                explicit.push(PathBuf::from(value.split_once('=')?.1));
            }
            _ if value.starts_with("--config-env=")
                || value.starts_with("--namespace=")
                || value.starts_with("--super-prefix=")
                || matches!(
                    value,
                    "--bare"
                        | "--no-pager"
                        | "--paginate"
                        | "-p"
                        | "-P"
                        | "--no-replace-objects"
                        | "--no-lazy-fetch"
                        | "--no-optional-locks"
                        | "--literal-pathspecs"
                        | "--glob-pathspecs"
                        | "--noglob-pathspecs"
                        | "--icase-pathspecs"
                ) => {}
            _ if value.starts_with('-') => return None,
            _ => break value,
        }
    };
    if explicit.is_empty() {
        if matches!(subcommand, "clone" | "init")
            && let Some(destination) = destination(subcommand, args.as_slice())?
        {
            return Some(vec![normalize_for_create(&cwd.join(destination)).ok()?]);
        }
        return Some(vec![cwd]);
    }
    explicit
        .iter()
        .map(|target| normalize_for_create(&cwd.join(target)).ok())
        .collect()
}

/// Parse only options with known operand counts. Unknown flags retain the private environment.
fn destination<'a>(subcommand: &str, args: &'a [OsString]) -> Option<Option<&'a OsStr>> {
    let mut args = args.iter();
    let mut positional = Vec::new();
    let mut options = true;
    while let Some(arg) = args.next() {
        let value = arg.to_str()?;
        if options && value == "--" {
            options = false;
        } else if options && value.starts_with('-') {
            if value.len() > 2
                && ["-b", "-o", "-c", "-j", "-u"]
                    .iter()
                    .any(|short| value.starts_with(short))
            {
                continue;
            }
            let (flag, attached) = value
                .split_once('=')
                .map_or((value, false), |(flag, _)| (flag, true));
            if matches!(
                flag,
                "--separate-git-dir" | "--reference" | "--reference-if-able"
            ) {
                // These can direct writes or reads to another repository as well.
                return None;
            }
            if matches!(
                flag,
                "-b" | "--branch"
                    | "-o"
                    | "--origin"
                    | "-c"
                    | "--config"
                    | "-j"
                    | "--jobs"
                    | "-u"
                    | "--upload-pack"
                    | "--depth"
                    | "--shallow-since"
                    | "--shallow-exclude"
                    | "--filter"
                    | "--template"
                    | "--initial-branch"
                    | "--object-format"
                    | "--ref-format"
            ) {
                if !attached {
                    args.next()?;
                }
            } else if !matches!(
                flag,
                "--bare"
                    | "--mirror"
                    | "-q"
                    | "--quiet"
                    | "-v"
                    | "--verbose"
                    | "--progress"
                    | "-n"
                    | "--no-checkout"
                    | "--checkout"
                    | "--local"
                    | "--no-local"
                    | "-l"
                    | "--shared"
                    | "-s"
                    | "--no-hardlinks"
                    | "--dissociate"
                    | "--single-branch"
                    | "--no-single-branch"
                    | "--no-tags"
                    | "--tags"
                    | "--recurse-submodules"
                    | "--recursive"
                    | "--no-recurse-submodules"
            ) {
                return None;
            }
        } else {
            positional.push(arg.as_os_str());
        }
    }
    let maximum = if subcommand == "clone" { 2 } else { 1 };
    (positional.len() <= maximum).then(|| positional.get(maximum - 1).copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_drops_private_metadata_for_a_resolved_external_target() {
        let temp = tempfile::tempdir().unwrap();
        let root = normalize_path(temp.path()).unwrap();
        let worktree = root.join("managed");
        let outside = root.join("outside");
        let private = root.join("private");
        for path in [&worktree, &outside, &private] {
            std::fs::create_dir(path).unwrap();
        }
        std::os::unix::fs::symlink(&worktree, outside.join("managed-link")).unwrap();
        for (args, expected) in [
            (vec!["status"], false),
            (vec!["-C", "../outside", "fetch"], true),
            (
                vec!["-C", "../outside", "-C", "managed-link", "fetch"],
                false,
            ),
            (vec!["--git-dir=../private", "status"], false),
            (vec!["--git-dir", "../outside/.git", "status"], true),
            (
                vec!["--git-dir", "../outside/.git", "--work-tree", ".", "status"],
                false,
            ),
            (vec!["clone", "--depth=1", "source", "../outside/new"], true),
            (
                vec!["clone", "--unknown", "source", "../outside/new"],
                false,
            ),
            (vec!["init", "../outside/new"], true),
        ] {
            assert_eq!(
                clearly_outside(
                    &args.iter().map(OsString::from).collect::<Vec<_>>(),
                    worktree.clone(),
                    &worktree,
                    &private
                ),
                expected,
                "{args:?}"
            );
        }
    }
}
