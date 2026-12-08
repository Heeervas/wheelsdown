//! `wheelsdown guard`: an opt-in pre-push hook that refuses direct pushes to the target.

use crate::admit::admission_config;
use crate::repo::{Repo, local_git};
use crate::report::CliError;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Second line of the hook, with the writing wheelsdown's version. Our hook is recognised by
/// its exact generated content, never by this line alone.
const VERSION_PREFIX: &str = "# wheelsdown guard v1 (wheelsdown ";
const TARGET_PREFIX: &str = "target='";

/// A target that is plain data in shell source: `[A-Za-z0-9._/-]+`, no leading `-`, no `..`.
fn plain_ref(target: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-');
    !target.is_empty()
        && target.chars().all(allowed)
        && !target.starts_with('-')
        && !target.contains("..")
}

/// The hook text. `target` must satisfy [`plain_ref`]; it is embedded single-quoted.
fn hook_script(target: &str, version: &str) -> String {
    format!(
        r#"#!/bin/sh
{VERSION_PREFIX}{version})
# Refuses direct pushes to the target; wheelsdown's own pushes set WHEELSDOWN_PUSH=1.
# Installed by `wheelsdown guard install`; remove with `wheelsdown guard uninstall`.
{TARGET_PREFIX}{target}'
[ "$WHEELSDOWN_PUSH" = 1 ] && exit 0
while read local_ref local_oid remote_ref remote_oid; do
  if [ "$remote_ref" = "refs/heads/$target" ]; then
    echo "wheelsdown guard: direct push to $target refused; land with: wheelsdown land <branch>" >&2
    echo "  (to push anyway, once: WHEELSDOWN_PUSH=1 git push ...)" >&2
    exit 1
  fi
done
exit 0
"#
    )
}

/// `pre-push` in the hooks directory Git actually uses (honours `core.hooksPath`).
fn hook_path() -> Result<PathBuf, CliError> {
    let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
    let hooks = local_git().run(
        &cwd,
        &["rev-parse", "--path-format=absolute", "--git-path", "hooks"],
    )?;
    Ok(PathBuf::from(hooks).join("pre-push"))
}

enum Installed {
    Absent,
    Ours(String),
    Foreign,
}

/// Ours only when the file is byte for byte a hook some wheelsdown version generated.
fn installed(path: &Path) -> Installed {
    // A symlink is never ours: removing or rewriting it would act on its target.
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
        return Installed::Foreign;
    }
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error)
            if error.kind() == ErrorKind::NotFound && fs::symlink_metadata(path).is_err() =>
        {
            return Installed::Absent;
        }
        Err(_) => return Installed::Foreign,
    };
    let mut lines = text.lines();
    let version = lines
        .nth(1)
        .and_then(|line| line.strip_prefix(VERSION_PREFIX))
        .and_then(|rest| rest.strip_suffix(')'));
    let target = text
        .lines()
        .find_map(|line| line.strip_prefix(TARGET_PREFIX))
        .and_then(|rest| rest.strip_suffix('\''));
    match (version, target) {
        (Some(version), Some(target))
            if plain_ref(target) && hook_script(target, version) == text =>
        {
            Installed::Ours(target.to_string())
        }
        _ => Installed::Foreign,
    }
}

fn install(path: &Path, target: &str) -> Result<(), CliError> {
    if !plain_ref(target) {
        return Err(CliError::new(
            format!(
                "the target `{target}` is not a plain branch name; refusing to write it into a hook"
            ),
            "use a target of letters, digits, `.`, `_`, `/` and `-` in wheelsdown.toml",
        ));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(anyhow::Error::from)?;
    }
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            return Err(CliError::new(
                format!(
                    "{} appeared while installing; leaving it alone",
                    path.display()
                ),
                "inspect it, then run `wheelsdown guard install` again",
            ));
        }
        Err(error) => return Err(anyhow::Error::from(error).into()),
    };
    let script = hook_script(target, env!("CARGO_PKG_VERSION"));
    file.write_all(script.as_bytes())
        .map_err(anyhow::Error::from)?;
    Ok(())
}

pub fn guard(action: &str) -> Result<i32, CliError> {
    let path = hook_path()?;
    let shown = path.display().to_string();
    match (action, installed(&path)) {
        ("install", Installed::Absent) => {
            let cwd = std::env::current_dir().map_err(anyhow::Error::from)?;
            let repo = Repo::discover(&cwd)?;
            let git = local_git();
            let head = git.resolve(&repo.main, "HEAD")?.unwrap_or_default();
            let target = admission_config(&git, &repo, &head, false, None)?.target;
            install(&path, &target)?;
            println!("installed {shown}: direct pushes to `{target}` are refused");
            Ok(0)
        }
        ("install", Installed::Ours(target)) => {
            println!("already installed at {shown} (guards `{target}`)");
            Ok(0)
        }
        ("install" | "uninstall", Installed::Foreign) => Err(CliError::new(
            format!("{shown} exists and was not written by wheelsdown; leaving it alone"),
            "add the guard to your hook by hand, or move it away and run `wheelsdown guard install`",
        )),
        ("uninstall", Installed::Ours(_)) => {
            fs::remove_file(&path).map_err(anyhow::Error::from)?;
            println!("removed {shown}");
            Ok(0)
        }
        ("uninstall", Installed::Absent) => {
            println!("not installed ({shown} does not exist)");
            Ok(0)
        }
        (_, Installed::Ours(target)) => {
            println!("installed at {shown}: guards `{target}`");
            Ok(0)
        }
        (_, Installed::Foreign) => {
            println!("not installed: {shown} is a hook wheelsdown did not write");
            Ok(0)
        }
        (_, Installed::Absent) => {
            println!("not installed ({shown} does not exist)");
            Ok(0)
        }
    }
}
