use crate::{
    Result, fail, graph,
    store::{Store, Ticket},
};
use std::{
    collections::BTreeMap,
    io::{ErrorKind, Write},
    process::{Command, Stdio},
};

pub type Tickets<'a> = BTreeMap<&'a str, &'a Ticket>;

pub fn read(store: &Store, cmd: &str, args: &[String]) -> Result<u8> {
    let target = if cmd == "show" {
        if args.len() != 1 {
            return fail("usage: tk show <id>");
        }
        Some(store.load(&args[0])?)
    } else {
        None
    };
    let tickets: Vec<_> = store
        .paths()?
        .into_iter()
        .map(Ticket::read)
        .collect::<Result<_>>()?;
    if tickets.is_empty() && target.is_none() {
        return Ok(0);
    }
    let by_id: Tickets = tickets
        .iter()
        .map(|t| (t.field("id"), t))
        .filter(|(id, _)| !id.is_empty())
        .collect();
    match cmd {
        "query" => return query(&tickets, args.first().map_or("", String::as_str)),
        "show" => show(&target.unwrap(), &args[0], &by_id),
        "dep" if args[0] == "tree" => graph::tree(&by_id, &args[1..])?,
        "dep" => graph::cycles(&by_id),
        _ => list(&tickets, &by_id, cmd, args)?,
    }
    Ok(0)
}

fn blockers(t: &Ticket, by_id: &Tickets<'_>) -> Vec<String> {
    t.list("deps")
        .into_iter()
        .filter(|id| {
            by_id
                .get(id.as_str())
                .is_none_or(|t| t.field("status") != "closed")
        })
        .collect()
}

fn show(target: &Ticket, id: &str, by_id: &Tickets<'_>) {
    let mut front = false;
    for line in target.text.lines() {
        if line == "---" {
            front = !front;
        }
        if front
            && let Some(parent) = line.strip_prefix("parent:")
            && let Some(p) = by_id.get(parent.trim_start_matches(' '))
        {
            println!("{line}  # {}", p.title());
        } else {
            println!("{line}");
        }
    }
    section(
        "Blockers",
        blockers(target, by_id).iter().map(String::as_str),
        by_id,
    );
    section(
        "Blocking",
        by_id
            .iter()
            .filter(|(_, t)| {
                t.field("status") != "closed" && t.list("deps").iter().any(|d| d == id)
            })
            .map(|(&id, _)| id),
        by_id,
    );
    section(
        "Children",
        by_id
            .iter()
            .filter(|(_, t)| t.field("parent") == id)
            .map(|(&id, _)| id),
        by_id,
    );
    section(
        "Linked",
        target.list("links").iter().map(String::as_str),
        by_id,
    );
}

fn section<'a>(name: &str, ids: impl Iterator<Item = &'a str>, by_id: &Tickets<'_>) {
    for (i, id) in ids.enumerate() {
        if i == 0 {
            println!("\n## {name}\n");
        }
        let t = by_id.get(id);
        println!(
            "- {id} [{}] {}",
            t.map_or("", |t| t.field("status")),
            t.map_or("", |t| t.title())
        );
    }
}

fn list(tickets: &[Ticket], by_id: &Tickets<'_>, cmd: &str, args: &[String]) -> Result<()> {
    let (mut status, mut assignee, mut tag, mut limit) = ("", "", "", "20");
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "-a" => assignee = args.next().ok_or("missing value for -a")?,
            "-T" => tag = args.next().ok_or("missing value for -T")?,
            _ => match arg.split_once('=') {
                Some(("--assignee", s)) => assignee = s,
                Some(("--tag", s)) => tag = s,
                Some(("--status", s)) if matches!(cmd, "ls" | "list") => status = s,
                Some(("--limit", s)) if cmd == "closed" => limit = s,
                _ => (),
            },
        }
    }
    let matches = |t: &Ticket| {
        !t.field("id").is_empty()
            && (status.is_empty() || t.field("status") == status)
            && (assignee.is_empty() || t.field("assignee") == assignee)
            && (tag.is_empty() || t.list("tags").iter().any(|x| x == tag))
    };
    if cmd == "closed" {
        let mut recent = tickets
            .iter()
            .map(|t| Ok((t.modified()?, t)))
            .collect::<Result<Vec<_>>>()?;
        recent.sort_by(|(a, _), (b, _)| b.cmp(a));
        let recent: Vec<_> = recent
            .into_iter()
            .take(100)
            .map(|(_, t)| t)
            .filter(|t| matches(t) && matches!(t.field("status"), "closed" | "done"))
            .collect();
        let count = if let Some(n) = limit.strip_prefix('-') {
            recent.len().saturating_sub(n.parse()?)
        } else {
            limit.parse()?
        };
        for t in recent.into_iter().take(count) {
            println!(
                "{:<8} [{}] - {}",
                t.field("id"),
                t.field("status"),
                t.title()
            );
        }
    } else if matches!(cmd, "ls" | "list") {
        for t in tickets.iter().filter(|t| matches(t)) {
            println!(
                "{:<8} [{}] - {}{}",
                t.field("id"),
                t.field("status"),
                t.title(),
                suffix(&t.list("deps"))
            );
        }
    } else {
        let priority = |t: &Ticket| {
            if t.field("priority").is_empty() {
                "2".to_owned()
            } else {
                t.field("priority").to_owned()
            }
        };
        let mut active: Vec<_> = by_id
            .values()
            .copied()
            .filter(|t| matches(t) && matches!(t.field("status"), "open" | "in_progress"))
            .collect();
        active.sort_by(|a, b| {
            let (p, q) = (priority(a), priority(b));
            match (p.parse::<i64>(), q.parse::<i64>()) {
                (Ok(p), Ok(q)) => p.cmp(&q),
                // Keep numeric priorities in one group so mixed values still have a total order.
                (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                _ => p.cmp(&q),
            }
            .then_with(|| a.field("id").cmp(b.field("id")))
        });
        for t in active {
            let deps = blockers(t, by_id);
            let state = t.field("status");
            if (cmd == "ready" && state == "open" && t.field("owner").is_empty() && deps.is_empty())
                || (cmd == "blocked" && !deps.is_empty())
            {
                println!(
                    "{:<8} [P{}][{state}] - {}{}",
                    t.field("id"),
                    priority(t),
                    t.title(),
                    suffix(&deps)
                );
            }
        }
    }
    Ok(())
}

fn suffix(deps: &[String]) -> String {
    if deps.is_empty() {
        String::new()
    } else {
        format!(" <- [{}]", deps.join(", "))
    }
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            c if c < '\u{20}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn query(tickets: &[Ticket], filter: &str) -> Result<u8> {
    let mut child = if filter.is_empty() {
        None
    } else {
        Some(
            Command::new("jq")
                .args(["-c", &format!("select({filter})")])
                .stdin(Stdio::piped())
                .spawn()?,
        )
    };
    let mut out: Box<dyn Write> = match &mut child {
        Some(child) => Box::new(child.stdin.take().unwrap()),
        None => Box::new(std::io::stdout().lock()),
    };
    let result = (|| {
        for ticket in tickets {
            let mut fields = ticket
                .fields()
                .filter(|(k, _)| k.starts_with(|c: char| c.is_ascii_alphabetic()))
                .peekable();
            if fields.peek().is_none() {
                continue;
            }
            write!(out, "{{")?;
            for (i, (key, value)) in fields.enumerate() {
                if i > 0 {
                    write!(out, ",")?;
                }
                write!(out, "{}:", json_string(key))?;
                let value = value.trim_matches(' ');
                if let Some(items) = value.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                    let items: Vec<_> = items
                        .split(',')
                        .map(|s| s.trim_matches(' '))
                        .filter(|s| !s.is_empty())
                        .map(json_string)
                        .collect();
                    write!(out, "[{}]", items.join(","))?;
                } else {
                    write!(out, "{}", json_string(value))?;
                }
            }
            writeln!(out, "}}")?;
        }
        out.flush()
    })();
    drop(out);
    if let Some(mut child) = child {
        let code = child.wait()?.code().unwrap_or(1) as u8;
        if code != 0 {
            return Ok(code);
        }
    }
    if let Err(e) = result
        && e.kind() != ErrorKind::BrokenPipe
    {
        return Err(e.into());
    }
    Ok(0)
}
