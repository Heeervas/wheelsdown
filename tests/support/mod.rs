//! Temp repositories with a bare `origin`, driven through the real binary.

#![allow(dead_code)]

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

pub struct Fixture {
    _temp: TempDir,
    /// Holds check scripts, markers and logs; outside every repository.
    pub root: PathBuf,
    /// The main worktree, with `main` checked out.
    pub repo: PathBuf,
    pub remote: PathBuf,
    home: PathBuf,
}

const IDENTITY: &[(&str, &str)] = &[
    ("GIT_AUTHOR_NAME", "Test"),
    ("GIT_AUTHOR_EMAIL", "test@example.invalid"),
    ("GIT_COMMITTER_NAME", "Test"),
    ("GIT_COMMITTER_EMAIL", "test@example.invalid"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("LANG", "C"),
];

impl Fixture {
    /// A repository whose `main` commits `config` as wheelsdown.toml (unless `None`).
    /// `{root}` in the config is replaced by the fixture root. `check.sh` in the root is the
    /// check most tests run; write it with [`Fixture::script`].
    pub fn new(config: Option<&str>) -> Fixture {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().unwrap();
        let home = root.join("home");
        let repo = root.join("repo");
        let remote = root.join("origin.git");
        fs::create_dir_all(&home).unwrap();
        let fixture = Fixture {
            _temp: temp,
            root: root.clone(),
            repo: repo.clone(),
            remote: remote.clone(),
            home,
        };
        fixture.script("exit 0");
        fixture.git(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        fixture.git(&root, &["init", "-q", "-b", "main", "repo"]);
        fs::write(repo.join("README.md"), "hello\n").unwrap();
        if let Some(config) = config {
            let text = config.replace("{root}", &root.to_string_lossy());
            fs::write(repo.join("wheelsdown.toml"), text).unwrap();
        }
        fixture.git(&repo, &["add", "."]);
        fixture.git(&repo, &["commit", "-qm", "initial"]);
        fixture.git(
            &repo,
            // Relative on purpose: Git resolves it against the working directory.
            &["remote", "add", "origin", "../origin.git"],
        );
        fixture.git(&repo, &["push", "-q", "origin", "main"]);
        fixture
    }

    /// Replaces `check.sh` in the fixture root.
    pub fn script(&self, body: &str) {
        fs::write(self.root.join("check.sh"), format!("set -e\n{body}\n")).unwrap();
    }

    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(self.base_env())
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    pub fn rev(&self, revision: &str) -> String {
        self.git(&self.repo, &["rev-parse", revision])
    }

    pub fn remote_main(&self) -> String {
        self.git(&self.remote, &["rev-parse", "main"])
    }

    pub fn is_ancestor(&self, ancestor: &str, descendant: &str) -> bool {
        Command::new("git")
            .args(["merge-base", "--is-ancestor", ancestor, descendant])
            .current_dir(&self.repo)
            .env_clear()
            .envs(self.base_env())
            .status()
            .unwrap()
            .success()
    }

    /// Creates `branch` from `main` with one commit writing `file`, without touching the
    /// main worktree. Returns the commit id.
    pub fn branch(&self, branch: &str, file: &str, content: &str) -> String {
        let worktree = self.root.join(format!("wt-{branch}"));
        let path = worktree.to_string_lossy().to_string();
        self.git(
            &self.repo,
            &["worktree", "add", "-q", "-b", branch, &path, "main"],
        );
        self.commit(branch, file, content)
    }

    /// Adds a commit to an existing branch created by [`Fixture::branch`].
    pub fn commit(&self, branch: &str, file: &str, content: &str) -> String {
        let worktree = self.root.join(format!("wt-{branch}"));
        fs::write(worktree.join(file), content).unwrap();
        self.git(&worktree, &["add", "-f", file]);
        self.git(&worktree, &["commit", "-qm", &format!("{branch}: {file}")]);
        self.git(&worktree, &["rev-parse", "HEAD"])
    }

    fn base_env(&self) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = IDENTITY
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        env.push(("PATH".into(), std::env::var("PATH").unwrap_or_default()));
        env.push(("HOME".into(), self.home.to_string_lossy().into()));
        env
    }

    /// The wheelsdown binary, run from the main worktree in an isolated environment.
    pub fn wheelsdown(&self, args: &[&str]) -> Command {
        self.program(Path::new(env!("CARGO_BIN_EXE_wheelsdown")), args)
    }

    /// Any program, run from the main worktree in the fixture's isolated environment.
    pub fn program(&self, program: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&self.repo)
            .env_clear()
            .envs(self.base_env())
            .stdin(Stdio::null());
        command
    }

    pub fn run(&self, args: &[&str]) -> Outcome {
        Outcome::from(self.wheelsdown(args).output().expect("wheelsdown runs"))
    }

    pub fn spawn(&self, args: &[&str], extra: &[(&str, &str)]) -> Child {
        let mut command = self.wheelsdown(args);
        command.envs(extra.iter().copied());
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        command.spawn().expect("wheelsdown starts")
    }

    pub fn marker(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    pub fn wait_for(&self, name: &str) {
        let path = self.marker(name);
        let deadline = Instant::now() + Duration::from_secs(60);
        while !path.exists() {
            assert!(Instant::now() < deadline, "timed out waiting for {name}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Polls `condition` for up to a minute.
    pub fn wait_until(&self, what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The ticket's JSON as `status --json` reports it (queue or recent).
    pub fn ticket(&self, id: &str) -> Value {
        let status = self.run(&["status", "--json", "--limit", "100"]).json;
        let lists = [&status["queue"], &status["recent"]];
        lists
            .iter()
            .flat_map(|list| list.as_array().cloned().unwrap_or_default())
            .find(|ticket| ticket["id"] == id)
            .unwrap_or(Value::Null)
    }

    pub fn lock_holders(&self) -> usize {
        let status = self.run(&["status", "--json"]).json;
        status["lock_holders"].as_array().map_or(0, Vec::len)
    }

    pub fn touch(&self, name: &str) {
        fs::write(self.marker(name), "").unwrap();
    }
}

pub struct Outcome {
    pub code: i32,
    pub json: Value,
    pub stderr: String,
}

impl From<Output> for Outcome {
    fn from(output: Output) -> Self {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let json = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
        Outcome {
            code: output.status.code().unwrap_or(-1),
            json,
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        }
    }
}

impl Outcome {
    pub fn field(&self, name: &str) -> &str {
        self.json[name].as_str().unwrap_or_default()
    }
}

/// A config that runs `check.sh` from the fixture root and pushes to `origin`.
pub const CHECKED: &str = r#"target = "main"
remote = "origin"

[[checks]]
name = "check"
command = "sh {root}/check.sh"
"#;
