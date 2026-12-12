use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
#[cfg(target_os = "linux")]
use std::{
    fs::File,
    io::{BufRead, BufReader},
    thread,
    time::Duration,
};
use tempfile::TempDir;

const RUST_TK: &str = env!("CARGO_BIN_EXE_tk");

struct Fixture {
    root: TempDir,
    store: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("ticketz-test-")
            .tempdir()
            .unwrap();
        let store = root.path().join("isolated-store");
        Self { root, store }
    }

    fn command(&self, bin: &str, actor: &str, args: &[&str]) -> Command {
        let mut cmd = Command::new(bin);
        cmd.current_dir(self.root.path())
            .env("TICKETS_DIR", &self.store)
            .env("TASK_ACTOR", actor)
            .args(args);
        cmd
    }

    fn run(&self, bin: &str, actor: &str, args: &[&str]) -> String {
        success(self.command(bin, actor, args).output().unwrap())
    }

    fn z(&self, args: &[&str]) -> String {
        self.run(RUST_TK, "alice", args)
    }

    fn reject(&self, actor: &str, args: &[&str], expected: &str) {
        let out = self.command(RUST_TK, actor, args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(expected),
            "{out:?}"
        );
    }

    fn ticket(&self, id: &str) -> String {
        fs::read_to_string(self.store.join(format!("{id}.md"))).unwrap()
    }
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn lifecycle_and_views() {
    let t = Fixture::new();
    let parent = t.z(&[
        "create",
        "Parent",
        "-t",
        "epic",
        "--design",
        "Architecture",
        "--acceptance",
        "It passes",
    ]);
    let parent = parent.trim();
    let child = t.z(&[
        "create",
        "Child",
        "--parent",
        parent,
        "-p",
        "0",
        "-a",
        "alice",
        "--tags",
        "ui,test",
        "--external-ref",
        "gh-2",
        "-d",
        "Body",
    ]);
    let child = child.trim();
    t.z(&["dep", child, parent]);
    assert!(t.z(&["ready"]).contains(parent));
    assert!(!t.z(&["ready"]).contains(child));
    assert!(t.z(&["blocked", "-T", "ui"]).contains(child));
    assert!(
        t.z(&["list", "--status=open", "--assignee=alice", "--tag=ui"])
            .contains(child)
    );
    assert!(t.z(&["show", child]).contains("  # Parent"));
    assert!(t.z(&["show", child]).contains("## Blockers"));
    assert!(t.z(&["show", parent]).contains("## Children"));
    assert!(t.z(&["show", parent]).contains("## Blocking"));
    assert!(
        t.z(&["dep", "tree", "--full", child])
            .contains(&format!("└── {parent}"))
    );
    assert_eq!(t.z(&["dep", "cycle"]), "No dependency cycles found\n");
    t.z(&["dep", parent, child]);
    assert!(t.z(&["dep", "cycle"]).contains("Cycle 1:"));
    t.z(&["undep", parent, child]);
    t.reject("alice", &["claim", child], "blocked by");
    t.reject("alice", &["show", "../outside"], "full, valid ticket ID");
    t.reject("", &["start", parent], "set TASK_ACTOR");
    t.z(&["start", parent]);
    t.reject("bob", &["close", parent, "checks"], "only the owner");
    t.reject(
        "alice",
        &["close", parent, "  "],
        "provide verification evidence",
    );
    t.reject(
        "bob",
        &["add-note", parent, "note"],
        "already claimed by alice",
    );
    assert!(!t.z(&["ready"]).contains(parent));
    t.z(&["close", parent, "checks", "passed"]);
    assert!(t.z(&["closed", "--limit=1"]).contains(parent));
    assert!(t.z(&["ready"]).contains(child));
    t.z(&["claim", child]);
    t.z(&["release", child, "handoff"]);
    assert!(t.ticket(child).contains("Released (alice): handoff"));
    t.reject("alice", &["release", child, "again"], "only the owner");
    t.run(RUST_TK, "bob", &["claim", child]);
    assert!(
        t.ticket(parent)
            .contains("Verification (alice): checks passed")
    );
    t.z(&["reopen", parent]);
    t.reject("bob", &["close", child, "checks"], "blocked by");
    t.run(RUST_TK, "bob", &["undep", child, parent]);
    t.run(RUST_TK, "bob", &["close", child, "checks"]);
    let query = t.z(&[
        "query",
        ".status == \"closed\" and (.tags | index(\"ui\")) != null",
    ]);
    assert!(query.contains(&format!("\"id\":\"{child}\"")));
}

#[test]
fn discovery_and_piped_notes() {
    let t = Fixture::new();
    let create = success(
        t.command(RUST_TK, "alice", &["create", "A"])
            .env_remove("TICKETS_DIR")
            .output()
            .unwrap(),
    );
    let id = create.trim();
    let nested = t.root.path().join("subfolder");
    fs::create_dir(&nested).unwrap();
    let mut child = t
        .command(RUST_TK, "alice", &["add-note", id])
        .env("TICKETS_DIR", "")
        .current_dir(nested)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"a note\nsecond line\n\n")
        .unwrap();
    success(child.wait_with_output().unwrap());
    let ticket =
        fs::read_to_string(t.root.path().join(".tickets").join(format!("{id}.md"))).unwrap();
    assert!(ticket.ends_with("a note\nsecond line\n"));
    assert!(!t.store.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn shares_flock_with_shell_clients() {
    let t = Fixture::new();
    let id = t.z(&["create", "A"]);
    let id = id.trim();
    let mut lock = Command::new("flock")
        .args(["-s"])
        .arg(t.store.join(".lock"))
        .args(["sh", "-c", "printf 'locked\\n'; read finish"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(lock.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line, "locked\n");
    let mut writer = t
        .command(RUST_TK, "alice", &["claim", id])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(100));
    let before_release = writer.try_wait().unwrap();
    let read = t.z(&["ready"]);
    lock.stdin.take().unwrap().write_all(b"release\n").unwrap();
    assert!(lock.wait().unwrap().success());
    assert!(before_release.is_none());
    assert!(read.contains(id));
    success(writer.wait_with_output().unwrap());
    assert!(t.ticket(id).contains("status: in_progress"));
    let native_lock = File::open(t.store.join(".lock")).unwrap();
    native_lock.lock_shared().unwrap();
    let out = Command::new("flock")
        .args(["-xn"])
        .arg(t.store.join(".lock"))
        .arg("true")
        .status()
        .unwrap();
    assert_eq!(out.code(), Some(1));
}

#[test]
fn installed_wrapper_interop_when_requested() {
    let Ok(tk) = std::env::var("TICKETZ_SHELL_TK") else {
        return;
    };
    assert!(Path::new(&tk).is_absolute());
    let t = Fixture::new();
    let base = t.run(&tk, "alice", &["create", "Base", "--tags", "sample"]);
    let base = base.trim();
    let child = t.z(&["create", "Child", "--parent", base]);
    let child = child.trim();
    t.run(&tk, "alice", &["dep", child, base]);
    for args in [
        vec!["ls"],
        vec!["ready"],
        vec!["blocked"],
        vec!["dep", "tree", child],
        vec!["dep", "cycle"],
        vec!["show", child],
        vec!["query"],
        vec!["query", ".status == \"open\""],
    ] {
        assert_eq!(t.run(&tk, "alice", &args), t.z(&args), "{args:?}");
    }
    t.z(&["claim", base]);
    t.run(&tk, "alice", &["close", base, "checked with tk"]);
    t.run(&tk, "bob", &["start", child]);
    t.run(RUST_TK, "bob", &["close", child, "checked with ticketz"]);
    assert_eq!(t.z(&["closed"]), t.run(&tk, "alice", &["closed"]));
    assert!(
        t.ticket(base)
            .contains("Verification (alice): checked with tk")
    );
    assert!(
        t.ticket(child)
            .contains("Verification (bob): checked with ticketz")
    );
}
