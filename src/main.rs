mod go;
mod graph;
mod store;
mod views;

use std::{
    env,
    io::{self, IsTerminal, Read},
    path::Path,
    process::{self, Command},
};
use store::{Store, Ticket, valid_id};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(message.into().into())
}

const HELP: &str =
    "tk (ticketz): Markdown tickets, local filesystem locks, and explicit agent ownership.
  create <title> [-d/--description TEXT] [--design TEXT] [--acceptance TEXT]
                 [-t/--type TYPE] [-p/--priority N] [-a/--assignee NAME]
                 [--external-ref REF] [--parent ID] [--tags TAGS]
  ready / blocked / closed         Query work (--assignee=NAME, --tag=TAG)
  closed [--limit=N]               List recently closed tickets
  ls / list [--status=X]           List tickets (also -a, -T)
  query [filter]                   JSON metadata (jq filter)
  show <id>                        Inspect a ticket
  claim / start <id>               Claim open, unblocked work
  close <id> <evidence>            Record verification and close owned work
  release <id> <reason>            Release owned unfinished work
  reopen <id>                      Reopen closed work
  dep / undep <id> <prerequisite>  Add or remove a dependency
  dep tree [--full] <id>           Inspect dependencies
  dep cycle                        Find dependency cycles
  add-note <id> [text]              Append note (or read text from stdin)
Set TASK_ACTOR to a unique agent name before claiming or updating owned work.
Store: nearest .tickets/ or explicit TICKETS_DIR. Use full ticket IDs.
For radutopala/ticket (Go) compatibility: tk --compat=go --help
";

fn main() -> process::ExitCode {
    match run() {
        Ok(code) => process::ExitCode::from(code),
        Err(error) => {
            eprintln!("Error: {error}");
            process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<u8> {
    let args = env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| "arguments must be UTF-8"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if args.first().is_some_and(|s| s == "--compat=go") {
        return go::run(&args[1..]);
    }
    let cmd = args.first().map_or("help", String::as_str);
    let mut args = args.get(1..).unwrap_or_default().to_vec();
    let graph_view =
        cmd == "dep" && matches!(args.first().map(String::as_str), Some("tree" | "cycle"));
    let write = match cmd {
        "" | "help" | "--help" | "-h" => {
            print!("{HELP}");
            return Ok(0);
        }
        "create" | "claim" | "start" | "close" | "release" | "reopen" | "undep" | "add-note" => {
            true
        }
        "dep" => !graph_view,
        "ready" | "blocked" | "closed" | "show" | "ls" | "list" | "query" => false,
        _ => return fail(format!("unsupported command: {cmd} (run tk help)")),
    };
    let cwd = env::current_dir()?;
    let logical = env::var_os("PWD").map(std::path::PathBuf::from);
    let cwd = logical
        .as_deref()
        .filter(|p| p.is_absolute() && p.canonicalize().ok().as_ref() == Some(&cwd))
        .unwrap_or(&cwd);
    // Don't hold a store lock while a pipe producer is preparing a note.
    if cmd == "add-note" {
        if args.is_empty() {
            return fail("usage: tk add-note <id> [text]");
        }
        if args.len() == 1 {
            if io::stdin().is_terminal() {
                return fail("provide a note argument or pipe text on stdin");
            }
            let mut note = String::new();
            io::stdin().read_to_string(&mut note)?;
            args.push(note.trim_end_matches('\n').to_owned());
        }
    }
    let store = Store::open(cwd, cmd == "create", write)?;
    if write {
        mutate(&store, cwd, cmd, &args)?;
        Ok(0)
    } else {
        views::read(&store, cmd, &args)
    }
}

fn actor() -> Result<String> {
    env::var("TASK_ACTOR")
        .ok()
        .filter(|s| valid_id(s))
        .ok_or_else(|| "set TASK_ACTOR to a unique agent name".into())
}

fn check_owner(ticket: &Ticket) -> Result<()> {
    let owner = ticket.field("owner");
    let status = ticket.field("status");
    if status != "closed" && (!owner.is_empty() || status == "in_progress") && actor()? != owner {
        return fail(format!(
            "already claimed by {}",
            if owner.is_empty() {
                "unknown owner"
            } else {
                owner
            }
        ));
    }
    Ok(())
}

fn check_dependencies(store: &Store, ticket: &Ticket) -> Result<()> {
    for id in ticket.dependencies()? {
        if store.load(&id)?.field("status") != "closed" {
            return fail(format!("blocked by {id}"));
        }
    }
    Ok(())
}

fn timestamp() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn mutate(store: &Store, cwd: &Path, cmd: &str, args: &[String]) -> Result<()> {
    let id = args.first().map_or("", String::as_str);
    match cmd {
        "create" => create(store, cwd, args),
        "claim" | "start" => {
            if args.len() != 1 {
                return fail("usage: tk claim <id>");
            }
            let actor = actor()?;
            let mut ticket = store.load(id)?;
            if ticket.field("status") != "open" || !ticket.field("owner").is_empty() {
                return fail("task is not open and unclaimed");
            }
            check_dependencies(store, &ticket)?;
            ticket.set("owner", &actor)?;
            ticket.set("assignee", &actor)?;
            update_status(ticket, id, "in_progress", false)
        }
        "close" | "release" => {
            if args.len() < 2 {
                return fail(format!("usage: tk {cmd} <id> <evidence/reason>"));
            }
            let actor = actor()?;
            let evidence = args[1..].join(" ");
            if evidence.trim().is_empty() {
                return fail("provide verification evidence or a release reason");
            }
            let mut ticket = store.load(id)?;
            if ticket.field("owner") != actor {
                return fail("only the owner can close or release work");
            }
            let (action, status) = if cmd == "close" {
                if ticket.field("status") != "in_progress" {
                    return fail("claim before closing");
                }
                check_dependencies(store, &ticket)?;
                ("Verification", "closed")
            } else {
                if !matches!(ticket.field("status"), "open" | "in_progress") {
                    return fail("only unfinished work can be released");
                }
                ticket.set("owner", "")?;
                ticket.set("assignee", "")?;
                ("Released", "open")
            };
            ticket.note(&timestamp(), &format!("{action} ({actor}): {evidence}"));
            update_status(ticket, id, status, true)
        }
        "reopen" => {
            if args.len() != 1 {
                return fail("usage: tk reopen <id>");
            }
            let mut ticket = store.load(id)?;
            if ticket.field("status") != "closed" {
                return fail("only closed work can be reopened; use release for owned work");
            }
            ticket.set("owner", "")?;
            ticket.set("assignee", "")?;
            update_status(ticket, id, "open", false)
        }
        "dep" | "undep" => {
            if args.len() != 2 {
                return fail(format!("usage: tk {cmd} <id> <prerequisite-id>"));
            }
            let mut ticket = store.load(id)?;
            check_owner(&ticket)?;
            let prerequisite = &args[1];
            store.load(prerequisite)?;
            if id == prerequisite {
                return fail("a task cannot depend on itself");
            }
            let mut deps = ticket.dependencies()?;
            if cmd == "undep" {
                if !deps.contains(prerequisite) {
                    return fail(format!("dependency not present: {prerequisite}"));
                }
                deps.retain(|d| d != prerequisite);
            } else if !deps.contains(prerequisite) {
                deps.push(prerequisite.clone());
            }
            ticket.set("deps", &format!("[{}]", deps.join(", ")))?;
            ticket.save()?;
            println!("Dependencies updated: {id}");
            Ok(())
        }
        "add-note" => {
            let mut ticket = store.load(id)?;
            check_owner(&ticket)?;
            ticket.note(&timestamp(), &args[1..].join(" "));
            ticket.save()?;
            println!("Note added to {id}");
            Ok(())
        }
        _ => unreachable!(),
    }
}

fn update_status(mut ticket: Ticket, id: &str, status: &str, note_added: bool) -> Result<()> {
    ticket.set("status", status)?;
    ticket.save()?;
    if note_added {
        println!("Note added to {id}");
    }
    println!("Updated {id} -> {status}");
    Ok(())
}

fn create(store: &Store, cwd: &Path, args: &[String]) -> Result<()> {
    let mut title = "Untitled";
    let mut desc = "";
    let mut design = "";
    let mut acceptance = "";
    let mut issue_type = "task";
    let mut priority = "2";
    let default_assignee = Command::new("git")
        .args(["config", "user.name"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim_end_matches('\n')
                .to_owned()
        })
        .unwrap_or_default();
    let mut assignee = default_assignee.as_str();
    let mut external_ref = "";
    let mut parent = "";
    let mut tags = "";
    let mut iter = args.iter().map(String::as_str);
    while let Some(arg) = iter.next() {
        let dest = match arg {
            "-d" | "--description" => &mut desc,
            "--design" => &mut design,
            "--acceptance" => &mut acceptance,
            "-t" | "--type" => &mut issue_type,
            "-p" | "--priority" => &mut priority,
            "-a" | "--assignee" => &mut assignee,
            "--external-ref" => &mut external_ref,
            "--parent" => &mut parent,
            "--tags" => &mut tags,
            _ if arg.starts_with('-') => return fail(format!("Unknown option: {arg}")),
            _ => {
                title = if arg.is_empty() { "Untitled" } else { arg };
                continue;
            }
        };
        *dest = iter
            .next()
            .ok_or_else(|| format!("missing value for {arg}"))?;
        if !matches!(arg, "-d" | "--description" | "--design" | "--acceptance")
            && dest.contains(['\n', '\r'])
        {
            return fail(format!("{arg} must be a single line"));
        }
    }
    let parent = if parent.is_empty() {
        String::new()
    } else {
        store.resolve_parent(parent)?
    };
    let mut body = format!(
        "status: open\ndeps: []\nlinks: []\ncreated: {}\ntype: {issue_type}\npriority: {priority}\n",
        timestamp()
    );
    for (key, value) in [
        ("assignee", assignee.lines().next().unwrap_or("")),
        ("external-ref", external_ref),
        ("parent", &parent),
    ] {
        if !value.is_empty() {
            body.push_str(&format!("{key}: {value}\n"));
        }
    }
    if !tags.is_empty() {
        body.push_str(&format!("tags: [{}]\n", tags.replace(',', ", ")));
    }
    body.push_str(&format!("---\n# {title}\n\n"));
    if !desc.is_empty() {
        body.push_str(&format!("{desc}\n\n"));
    }
    if !design.is_empty() {
        body.push_str(&format!("## Design\n\n{design}\n\n"));
    }
    if !acceptance.is_empty() {
        body.push_str(&format!("## Acceptance Criteria\n\n{acceptance}\n\n"));
    }
    let basename = cwd.file_name().unwrap_or_default().to_string_lossy();
    let mut prefix: String = basename
        .split(['-', '_'])
        .flat_map(str::split_whitespace)
        .filter_map(|s| s.chars().next())
        .collect();
    if prefix.chars().count() < 2 {
        prefix = basename.chars().take(3).collect();
    }
    if !valid_id(&prefix) {
        prefix = "tk".to_owned();
    }
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    for _ in 0..100 {
        let mut suffix = String::new();
        while suffix.len() < 4 {
            let mut random = [0; 8];
            getrandom::fill(&mut random)?;
            for b in random
                .into_iter()
                .filter(|b| *b < 252)
                .take(4 - suffix.len())
            {
                suffix.push(char::from(ALPHABET[b as usize % ALPHABET.len()]));
            }
        }
        let id = format!("{prefix}-{suffix}");
        if store.insert(&id, &format!("---\nid: {id}\n{body}"))? {
            println!("{id}");
            return Ok(());
        }
    }
    fail("could not generate a unique ticket ID")
}
