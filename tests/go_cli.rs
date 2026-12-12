use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use tempfile::TempDir;

const RUST_TK: &str = env!("CARGO_BIN_EXE_tk");

struct Store(TempDir);

impl Store {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn path(&self) -> &Path {
        self.0.path()
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(RUST_TK);
        cmd.current_dir(self.path())
            .env("TICKETS_DIR", self.path().join("tickets"))
            .env_remove("TASK_ACTOR")
            .env_remove("PAGER")
            .env_remove("TICKET_PAGER")
            .arg("--compat=go")
            .args(args);
        cmd
    }
    fn text(&self, args: &[&str]) -> String {
        text(self.cmd(args).output().unwrap())
    }
    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.text(args)).unwrap()
    }
    fn reject(&self, args: &[&str], reason: &str) {
        let out = self.cmd(args).output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(reason),
            "{args:?}: {out:?}"
        );
    }
    fn seed(&self, tickets: Value) {
        fs::write(self.path().join("seed.json"), tickets.to_string()).unwrap();
        self.text(&["import", "seed.json"]);
    }
}

fn text(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn go_filters_search_metrics_and_bulk() {
    let t = Store::new();
    t.seed(json!([
        {"ID":"tic-aaaa","Title":"Zebra","Type":"bug","Priority":2,"Tags":["UI"],"Assignee":"alice","Created":"2026-01-03T02:03:04Z"},
        {"ID":"tic-bbbb","Title":"Alpha","Description":"A spectral fix, with context","Priority":0,"Assignee":"alice","Deps":["tic-aaaa"],"Created":"2026-01-02T03:04:05Z"},
        {"ID":"tic-cccc","Title":"Gamma","Priority":3,"Status":"in_progress","Created":"2026-01-01T04:05:06Z"}
    ]));
    assert_eq!(
        t.json(&["ls", "-t", "bug", "-T", "ui", "--json"])[0]["ID"],
        "tic-aaaa"
    );
    let sorted = t.json(&["--json", "list", "--sort=title", "-r"]);
    assert_eq!(sorted[0]["ID"], "tic-aaaa");
    assert_eq!(sorted[2]["ID"], "tic-bbbb");
    assert_eq!(
        t.json(&["ready", "--assignee=alice", "--json"])[0]["ID"],
        "tic-aaaa"
    );
    assert!(t.text(&["ready"]).contains("tic-cccc"));
    assert_eq!(t.json(&["blocked", "--json"])[0]["ID"], "tic-bbbb");
    assert_eq!(
        t.json(&["search", "Spectral", "--json"])[0]["Context"],
        "A spectral fix, with context"
    );
    assert!(
        t.json(&["search", "Spectral", "--case-sensitive", "--json"])
            .is_null()
    );
    assert_eq!(
        t.json(&["stats", "--json"]),
        json!({
            "total":3,"by_status":{"open":2,"in_progress":1},"by_type":{"bug":1,"task":2},"by_assignee":{"alice":2,"unassigned":1}
        })
    );
    assert_eq!(
        t.json(&[
            "bulk",
            "--assignee",
            "alice",
            "close",
            "--dry-run",
            "--json"
        ])
        .as_array()
        .unwrap()
        .len(),
        2
    );
    assert!(t.json(&["closed", "--json"]).is_null());
    t.text(&["bulk", "close", "--assignee=alice"]);
    assert_eq!(
        t.json(&["closed", "--limit", "1", "--json"])[0]["ID"],
        "tic-aaaa"
    );
    t.text(&["bulk", "reopen", "--status", "closed"]);
    t.text(&["bulk", "start", "-T", "ui"]);
    assert_eq!(t.json(&["show", "aaaa", "--json"])["Status"], "in_progress");
    assert_eq!(
        t.text(&[
            "query",
            "[.[] | select(.Status==\"open\") | .ID] | join(\",\")"
        ])
        .trim_end(),
        "\"tic-bbbb\""
    );
    assert_eq!(t.text(&["query", "--", "-1"]).trim_end(), "-1");
}

#[test]
fn go_mutations_and_relationships() {
    let t = Store::new();
    let one = t.json(&[
        "create",
        "Parent",
        "--type=epic",
        "--priority",
        "0",
        "-a",
        "one",
        "--design",
        "Architecture",
        "--acceptance",
        "Works",
        "--pr",
        "!12",
        "--json",
    ]);
    let a = one["ID"].as_str().unwrap();
    let b = t.text(&[
        "create",
        "Child",
        "--parent",
        &a[4..],
        "--external-ref",
        "GH-123",
    ]);
    let b = b.trim();
    let c = t.text(&["create", "Another"]);
    let c = c.trim();
    assert_eq!(t.json(&["pr", a, "--json"])["PR"], "");
    assert_eq!(
        t.json(&["external-ref", b, "BUG-45", "--json"])["ExternalRef"],
        "BUG-45"
    );
    assert_eq!(t.json(&["show", a, "--json"])["Design"], "Architecture");
    assert_eq!(t.json(&["show", b, "--json"])["Parent"], a);
    t.text(&["dep", "add", b, a]);
    t.reject(&["dep", "add", a, b], "would create a cycle");
    assert_eq!(t.json(&["dep", "check", "--json"])["count"], 0);
    assert!(
        t.text(&["dep", "tree", "--full"])
            .contains(&format!("└── [ ] {a}"))
    );
    t.text(&["dep", "rm", b, a]);
    t.text(&["dep", "add", b, a]);
    t.text(&["undep", b, a]);
    assert_eq!(
        t.json(&["link", a, b, c, "--json"])[0]["Links"],
        json!([b, c])
    );
    assert_eq!(t.json(&["unlink", a, b, "--json"])[1]["Links"], json!([c]));
    assert!(t.text(&["show", a]).contains(&format!("Children: {b}")));
    assert_eq!(
        t.json(&["start", &a[4..], "--json"])["Status"],
        "in_progress"
    );
    t.reject(&["start", a], "already claimed");
    t.text(&["close", a]);
    t.text(&["reopen", a]);
    assert_eq!(
        t.json(&["status", a, "closed", "--json"])["Status"],
        "closed"
    );
    let mut child = t
        .cmd(&["add-note", b])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"First line\nSecond line\n")
        .unwrap();
    text(child.wait_with_output().unwrap());
    assert_eq!(
        t.json(&["show", b, "--json"])["Notes"][0]["Content"],
        "First line\nSecond line"
    );
    #[cfg(unix)]
    text(t.cmd(&["edit", b]).env("EDITOR", "true").output().unwrap());
    assert!(t.text(&["completion", "bash"]).contains("complete "));
    assert!(t.json(&["version", "--json"])["version"].is_string());
}

#[test]
fn go_import_export_and_yaml_preservation() {
    let t = Store::new();
    t.seed(json!([{"ID":"tic-first","Title":"Comma, and \"quotes\"","Created":"2026-01-01T00:00:00Z"}]));
    let input = t.path().join("tickets/tic-first.md");
    let source = fs::read_to_string(&input).unwrap().replacen(
        "---\n",
        "---\ncustom-field: preserved\nowner: opaque\n",
        1,
    ) + "## Custom section\n\nKeep this.\n";
    fs::write(&input, source.replace('\n', "\r\n")).unwrap();
    t.text(&["status", "first", "closed"]);
    let after = fs::read_to_string(&input).unwrap();
    assert!(after.contains("custom-field: preserved"));
    assert!(after.contains("owner: opaque"));
    assert!(after.contains("## Custom section\n\nKeep this."));
    let csv = t.text(&["export", "--format", "csv"]);
    assert!(csv.contains("\"Comma, and \"\"quotes\"\"\""));
    t.text(&["export", "--output", "export.json"]);
    t.reject(&["import", "export.json"], "already exists");
    assert!(
        t.text(&["import", "export.json", "--skip-existing"])
            .contains("skipped 1 existing")
    );
    let dst = Store::new();
    let exported = fs::read(t.path().join("export.json")).unwrap();
    let mut import = dst
        .cmd(&["import", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    import.stdin.take().unwrap().write_all(&exported).unwrap();
    text(import.wait_with_output().unwrap());
    assert_eq!(t.json(&["export"]), dst.json(&["export"]));
    fs::write(
        dst.path().join("bad.json"),
        r#"[{"ID":"tic-valid"},{"ID":"../outside"}]"#,
    )
    .unwrap();
    dst.reject(&["import", "bad.json"], "invalid ticket ID");
    assert!(!dst.path().join("tickets/tic-valid.md").exists());
    t.seed(json!([{"ID":"other-first","Title":"Ambiguous sibling"}]));
    t.reject(&["show", "first"], "ambiguous ID");
}

#[test]
fn go_cycle_check_handles_preexisting_cycles() {
    let t = Store::new();
    t.seed(json!([
        {"ID":"tic-a","Deps":["tic-b"],"Title":"A"},
        {"ID":"tic-b","Deps":["tic-a"],"Title":"B","Status":"closed"}
    ]));
    assert_eq!(
        t.json(&["dep", "check", "--json"]),
        json!({"count":1,"cycles":[["tic-a","tic-b"]]})
    );
    t.reject(&["dep", "check"], "dependency cycles detected");
    assert!(
        t.text(&["dep", "tree", "tic-a"])
            .contains("tic-a - (cycle)")
    );
}

#[test]
fn concurrent_go_start_has_one_winner() {
    let t = Store::new();
    let id = t.text(&["create", "Claim race"]);
    let start = || {
        t.cmd(&["start", id.trim()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let (a, b) = (start(), start());
    let codes = [a, b].map(|p| p.wait_with_output().unwrap().status.code());
    assert!(matches!(codes, [Some(0), Some(1)] | [Some(1), Some(0)]));
}

#[cfg(target_os = "linux")]
#[test]
fn go_update_only_replaces_disposable_copy_after_digest_check() {
    let t = Store::new();
    let executable = t.path().join("tk-copy");
    let artifact = t.path().join("tk-artifact");
    fs::copy(RUST_TK, &executable).unwrap();
    fs::copy(RUST_TK, &artifact).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&artifact)
        .unwrap()
        .write_all(b"test artifact marker")
        .unwrap();
    let digest = Command::new("sha256sum").arg(&artifact).output().unwrap();
    assert!(digest.status.success());
    let digest = std::str::from_utf8(&digest.stdout[..64]).unwrap();
    let update = |checksum: &str| {
        Command::new(&executable)
            .args(["--compat=go", "update", "--from"])
            .arg(&artifact)
            .args(["--sha256", checksum])
            .output()
            .unwrap()
    };
    let out = update(&"0".repeat(64));
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("executable unchanged"));
    assert_ne!(
        fs::metadata(&executable).unwrap().len(),
        fs::metadata(&artifact).unwrap().len()
    );
    text(update(digest));
    assert_eq!(fs::read(&executable).unwrap(), fs::read(&artifact).unwrap());
    text(
        Command::new(&executable)
            .args(["--compat=go", "version"])
            .output()
            .unwrap(),
    );
}
