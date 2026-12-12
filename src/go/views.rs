use super::{List, STATUSES, Store, TYPES, Ticket, matches_value, nullable, print_json};
use crate::Result;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fmt::Write as _,
    io::{self, ErrorKind, Write},
    process::{Command, Stdio},
};

pub enum ListMode {
    All,
    Ready,
    Blocked,
    Closed(i64),
}

pub fn list(store: &Store, args: List, mode: ListMode, json: bool) -> Result<()> {
    let tickets = store.list()?;
    let open: BTreeSet<_> = if matches!(mode, ListMode::Ready | ListMode::Blocked) {
        tickets
            .iter()
            .filter(|t| t.status != "closed")
            .map(|t| t.id.as_str())
            .collect()
    } else {
        BTreeSet::new()
    };
    let mut selected: Vec<_> = tickets
        .iter()
        .filter(|t| {
            args.filters.matches(t)
                && matches_value(&args.kind, &t.kind)
                && match mode {
                    ListMode::All => true,
                    ListMode::Closed(_) => t.status == "closed",
                    ListMode::Ready | ListMode::Blocked => {
                        t.status != "closed"
                            && t.deps().iter().any(|d| open.contains(d.as_str()))
                                == matches!(mode, ListMode::Blocked)
                    }
                }
        })
        .collect();
    let recent = matches!(mode, ListMode::Closed(_)) && args.sort.is_none();
    let sort = args
        .sort
        .as_deref()
        .unwrap_or(if recent { "created" } else { "priority" });
    let reverse = args.reverse || recent;
    selected.sort_by(|a, b| {
        let order = match sort {
            "created" => a.created.cmp(&b.created),
            "status" => a.status.cmp(&b.status),
            "title" => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
            _ => a.priority.cmp(&b.priority),
        }
        .then_with(|| a.id.cmp(&b.id));
        if reverse { order.reverse() } else { order }
    });
    if let ListMode::Closed(limit) = mode
        && limit > 0
    {
        selected.truncate(limit as usize);
    }
    if json {
        return print_json(&nullable(&selected));
    }
    page(|out| {
        for t in selected {
            writeln!(out, "{}", line(t))?;
        }
        Ok(())
    })
}

fn line(t: &Ticket) -> String {
    format!("{} [P{}][{}] - {}", t.id, t.priority, t.status, t.title)
}

pub fn show(store: &Store, id: &str, json: bool) -> Result<()> {
    let id = store.resolve(id)?;
    let t = store.read(&id)?;
    if json {
        return print_json(&t);
    }
    let all = store.list()?;
    let mut relations = String::new();
    let blocking = all
        .iter()
        .filter(|other| other.id != id && other.deps().contains(&id))
        .map(|t| t.id.as_str())
        .collect::<Vec<_>>();
    let children = all
        .iter()
        .filter(|other| other.id != id && other.parent == id)
        .map(|t| t.id.as_str())
        .collect::<Vec<_>>();
    for (name, ids) in [
        ("Blockers", t.deps().iter().map(String::as_str).collect()),
        ("Blocking", blocking),
        ("Children", children),
        ("Links", t.links().iter().map(String::as_str).collect()),
    ] {
        if !ids.is_empty() {
            writeln!(relations, "{name}: {}", ids.join(", "))?;
        }
    }
    let mut rendered = t.render(true)?;
    if let Some(parent) = all.iter().find(|p| p.id == t.parent && !p.title.is_empty())
        && let Some(start) = rendered.find("\nparent: ")
        && let Some(end) = rendered[start + 1..].find('\n')
    {
        // Keep the annotation on one display line, never in the store.
        rendered.insert_str(start + 1 + end, &format!("  # {}", parent.title));
    }
    page(|out| {
        write!(out, "{rendered}")?;
        if !relations.is_empty() {
            if !rendered.ends_with('\n') {
                writeln!(out)?;
            }
            write!(out, "---\n{relations}")?;
        }
        Ok(())
    })
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SearchMatch<'a> {
    ticket: &'a Ticket,
    context: String,
}

pub fn search(
    store: &Store,
    query: &str,
    case_sensitive: bool,
    status: &Option<String>,
    json: bool,
) -> Result<()> {
    let tickets = store.list()?;
    let mut found = Vec::new();
    let query_folded = if case_sensitive {
        query.to_owned()
    } else {
        query.to_lowercase()
    };
    let matches = |s: &str| {
        if case_sensitive {
            s.find(query)
        } else {
            s.to_lowercase().find(&query_folded)
        }
    };
    for t in tickets.iter().filter(|t| matches_value(status, &t.status)) {
        if matches(&t.title).is_some() {
            found.push(SearchMatch {
                ticket: t,
                context: String::new(),
            });
        } else if let Some(index) = matches(&t.description) {
            found.push(SearchMatch {
                ticket: t,
                context: context(&t.description, index, query.len()),
            });
        }
    }
    found.sort_by_key(|m| (m.ticket.priority, &m.ticket.id));
    if json {
        return print_json(&nullable(&found));
    }
    page(|out| {
        for m in found {
            writeln!(out, "{}", line(m.ticket))?;
            if !m.context.is_empty() {
                writeln!(out, "  ...{}...", m.context)?;
            }
        }
        Ok(())
    })
}

fn context(text: &str, index: usize, len: usize) -> String {
    let mut start = index.saturating_sub(40).min(text.len());
    let mut end = (index + len + 40).min(text.len());
    while start > 0 && !matches!(text.as_bytes().get(start), Some(b' ' | b'\n')) {
        start -= 1;
    }
    while end < text.len() && !matches!(text.as_bytes()[end], b' ' | b'\n') {
        end += 1;
    }
    text[start..end].trim().replace('\n', " ")
}

pub fn stats(store: &Store, json: bool) -> Result<()> {
    let tickets = store.list()?;
    let (mut status, mut kind, mut assigned) = (
        BTreeMap::<&str, usize>::new(),
        BTreeMap::<&str, usize>::new(),
        BTreeMap::<&str, usize>::new(),
    );
    for t in &tickets {
        *status.entry(&t.status).or_default() += 1;
        if !t.kind.is_empty() {
            *kind.entry(&t.kind).or_default() += 1;
        }
        *assigned
            .entry(if t.assignee.is_empty() {
                "unassigned"
            } else {
                &t.assignee
            })
            .or_default() += 1;
    }
    if json {
        return print_json(
            &serde_json::json!({"total":tickets.len(),"by_status":status,"by_type":kind,"by_assignee":assigned}),
        );
    }
    page(|out| {
        writeln!(out, "Total: {} tickets\n\nBy Status:", tickets.len())?;
        for s in STATUSES {
            writeln!(
                out,
                "  {:<12} {}",
                format!("{s}:"),
                status.get(s).copied().unwrap_or(0)
            )?;
        }
        writeln!(out, "\nBy Type:")?;
        for k in TYPES {
            if let Some(n) = kind.get(k) {
                writeln!(out, "  {:<8} {n}", format!("{k}:"))?;
            }
        }
        writeln!(out, "\nBy Assignee:")?;
        let width = assigned
            .keys()
            .map(|s| s.chars().count())
            .max()
            .unwrap_or(0)
            + 1;
        for (a, n) in assigned {
            writeln!(out, "  {:<width$} {n}", format!("{a}:"))?;
        }
        Ok(())
    })
}

fn page(write: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> Result<()> {
    let pager = env::var_os("TICKET_PAGER")
        .filter(|p| !p.is_empty())
        .or_else(|| env::var_os("PAGER").filter(|p| !p.is_empty()));
    let child = pager.and_then(|pager| {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            Command::new("cmd.exe")
                .args(["/d", "/c"])
                .raw_arg(pager)
                .stdin(Stdio::piped())
                .spawn()
                .ok()
        }
        #[cfg(not(windows))]
        Command::new("sh")
            .arg("-c")
            .arg(pager)
            .stdin(Stdio::piped())
            .spawn()
            .ok()
    });
    let result = if let Some(mut child) = child {
        let result = write(&mut child.stdin.take().unwrap());
        child.wait()?;
        result
    } else {
        write(&mut io::stdout().lock())
    };
    if let Err(e) = result
        && e.kind() != ErrorKind::BrokenPipe
    {
        return Err(e.into());
    }
    Ok(())
}
