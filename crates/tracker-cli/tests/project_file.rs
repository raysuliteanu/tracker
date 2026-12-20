//! `.tracker.toml` names the project for commands run in its directory or
//! below (TRK-149, docs/superpowers/specs/2026-12-19-project-per-directory-design.md).
#![allow(clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Fixture {
    temp: tempfile::TempDir,
}

impl Fixture {
    /// A store with the projects `contextus` (CON) and Inbox, and a work
    /// directory `work/sub` whose `work` holds `.tracker.toml` naming
    /// `contextus`.
    fn new() -> Self {
        let fixture = Self {
            temp: tempfile::tempdir().expect("temp directory"),
        };
        std::fs::create_dir_all(fixture.sub()).expect("work directory");
        fixture.write_file("project = \"contextus\"\n");
        let created = fixture.run_in(fixture.temp.path(), &["project", "add", "contextus"]);
        assert!(created.status.success(), "{}", stderr(&created));
        fixture
    }

    fn home(&self) -> PathBuf {
        self.temp.path().join("home")
    }

    fn work(&self) -> PathBuf {
        self.temp.path().join("work")
    }

    fn sub(&self) -> PathBuf {
        self.work().join("sub")
    }

    fn write_file(&self, text: &str) {
        std::fs::write(self.work().join(".tracker.toml"), text).expect("project file");
    }

    fn run_in(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_tracker"))
            .args(args)
            .current_dir(dir)
            .env("TRACKER_HOME", self.home())
            .env_remove("TRACKER_NO_PROJECT_FILE")
            .output()
            .expect("tracker should run")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_in(&self.sub(), args)
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn add_uses_the_nearest_project_file_before_default_project() {
    let fixture = Fixture::new();
    let set = fixture.run_in(
        fixture.temp.path(),
        &["config", "set", "default_project", "Inbox"],
    );
    assert!(set.status.success(), "{}", stderr(&set));

    let added = fixture.run(&["add", "From the work tree"]);
    assert!(added.status.success(), "{}", stderr(&added));
    assert_eq!(stdout(&added), "added CON-1\n");

    // Outside the tree, default_project applies again.
    let outside = fixture.run_in(fixture.temp.path(), &["add", "Elsewhere"]);
    assert_eq!(stdout(&outside), "added INBOX-1\n");
}

#[test]
fn project_option_wins_over_the_file() {
    let fixture = Fixture::new();
    let added = fixture.run(&["add", "Inbox anyway", "--project", "Inbox"]);
    assert!(added.status.success(), "{}", stderr(&added));
    assert_eq!(stdout(&added), "added INBOX-1\n");
}

#[test]
fn read_commands_show_the_file_s_project_unless_all_projects() {
    let fixture = Fixture::new();
    fixture.run(&["add", "Ours"]);
    fixture.run(&["add", "Theirs", "--project", "Inbox"]);

    let next = stdout(&fixture.run(&["next"]));
    assert!(next.contains("Ours") && !next.contains("Theirs"), "{next}");
    let all = stdout(&fixture.run(&["next", "--all-projects"]));
    assert!(all.contains("Ours") && all.contains("Theirs"), "{all}");

    let projects = stdout(&fixture.run(&["project", "list"]));
    let con = projects
        .lines()
        .find(|line| line.starts_with("CON"))
        .expect("CON listed");
    assert!(con.ends_with("(default)"), "{projects}");
}

#[test]
fn a_missing_project_names_the_file() {
    let fixture = Fixture::new();
    fixture.write_file("project = \"nowhere\"\n");
    let added = fixture.run(&["add", "Lost"]);
    assert_eq!(added.status.code(), Some(3), "{}", stderr(&added));
    let message = stderr(&added);
    assert!(
        message.contains("\"nowhere\"")
            && message.contains(&fixture.work().join(".tracker.toml").display().to_string()),
        "{message}"
    );
}

#[test]
fn an_unknown_key_names_the_file() {
    let fixture = Fixture::new();
    fixture.write_file("project = \"contextus\"\ncolour = \"blue\"\n");
    let added = fixture.run(&["add", "Lost"]);
    assert!(!added.status.success());
    let message = stderr(&added);
    assert!(message.contains(".tracker.toml"), "{message}");
}

#[test]
fn config_path_reports_the_project_file() {
    let fixture = Fixture::new();
    // The working directory as the process sees it: /private/var on macOS.
    let file = fixture
        .work()
        .canonicalize()
        .expect("work directory")
        .join(".tracker.toml")
        .display()
        .to_string();
    let text = stdout(&fixture.run(&["config", "path"]));
    assert!(
        text.contains(&format!("project file: {file} (project contextus)")),
        "{text}"
    );

    let json: serde_json::Value =
        serde_json::from_slice(&fixture.run(&["--json", "config", "path"]).stdout).expect("JSON");
    assert_eq!(json["result"]["data"]["project_file"], file.as_str());
    assert_eq!(json["result"]["data"]["project"], "contextus");

    let outside: serde_json::Value = serde_json::from_slice(
        &fixture
            .run_in(fixture.temp.path(), &["--json", "config", "path"])
            .stdout,
    )
    .expect("JSON");
    assert!(outside["result"]["data"].get("project_file").is_none());
    assert!(outside["result"]["data"].get("project").is_none());
}

#[test]
fn tracker_no_project_file_ignores_it() {
    let fixture = Fixture::new();
    let added = Command::new(env!("CARGO_BIN_EXE_tracker"))
        .args(["add", "Ignored file"])
        .current_dir(fixture.sub())
        .env("TRACKER_HOME", fixture.home())
        .env("TRACKER_NO_PROJECT_FILE", "1")
        .output()
        .expect("tracker should run");
    assert_eq!(stdout(&added), "added INBOX-1\n", "{}", stderr(&added));
}

/// TRK-179: bare `tracker project` prints the project in effect.
#[test]
fn bare_project_prints_the_project_in_effect() {
    let fixture = Fixture::new();
    let here = fixture.run_in(&fixture.sub(), &["project"]);
    assert!(here.status.success(), "{}", stderr(&here));
    assert_eq!(String::from_utf8_lossy(&here.stdout), "contextus\n");

    // Outside the file's tree, with no default_project: the Inbox.
    let elsewhere = fixture.run_in(fixture.temp.path(), &["project"]);
    assert_eq!(String::from_utf8_lossy(&elsewhere.stdout), "Inbox\n");

    let json = fixture.run_in(&fixture.sub(), &["--json", "project"]);
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).expect("JSON");
    assert_eq!(json["result"]["kind"], "project");
    assert_eq!(json["result"]["data"]["name"], "contextus");

    fixture.write_file("project = \"missing\"\n");
    let missing = fixture.run_in(&fixture.sub(), &["project"]);
    assert_eq!(missing.status.code(), Some(3));
    assert!(
        stderr(&missing).contains(".tracker.toml"),
        "{}",
        stderr(&missing)
    );
}

/// TRK-180: `tracker project key` prints a key unless given a new one.
#[test]
fn project_key_prints_the_key_without_a_new_one() {
    let fixture = Fixture::new();
    let here = fixture.run_in(&fixture.sub(), &["project", "key"]);
    assert!(here.status.success(), "{}", stderr(&here));
    assert_eq!(stdout(&here), "CON\n");

    let named = fixture.run_in(&fixture.sub(), &["project", "key", "Inbox"]);
    assert_eq!(stdout(&named), "INBOX\n");

    let json = fixture.run_in(&fixture.sub(), &["--json", "project", "key"]);
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).expect("JSON");
    assert_eq!(json["result"]["data"]["key"], "CON");

    let set = fixture.run_in(&fixture.sub(), &["project", "key", "contextus", "CTX"]);
    assert!(set.status.success(), "{}", stderr(&set));
    assert_eq!(
        stdout(&fixture.run_in(&fixture.sub(), &["project", "key"])),
        "CTX\n"
    );
}
