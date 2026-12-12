use super::{Store, Ticket, nullable, print_json, print_ticket};
use crate::{Result, fail};
use std::collections::{BTreeMap, BTreeSet};

type Graph<'a> = BTreeMap<&'a str, &'a Ticket>;

fn map(tickets: &[Ticket]) -> Graph<'_> {
    tickets.iter().map(|t| (t.id.as_str(), t)).collect()
}

pub fn change_dep(store: &Store, id: &str, dep: &str, add: bool, json: bool) -> Result<()> {
    let _lock = store.transaction()?;
    let id = store.resolve(id)?;
    let dep = store.resolve(dep)?;
    if add && id == dep {
        return fail("ticket cannot depend on itself");
    }
    let tickets = if add { store.list()? } else { Vec::new() };
    let graph = map(&tickets);
    let t = store.change(&id, |t| {
        let deps = t.deps.get_or_insert_default();
        if add {
            if deps.contains(&dep) {
                return fail(format!("dependency {dep} already exists"));
            }
            let mut seen = BTreeSet::new();
            let mut stack = vec![dep.as_str()];
            while let Some(node) = stack.pop() {
                if node == id {
                    return fail(format!(
                        "adding dependency would create a cycle: {id} -> {dep}"
                    ));
                }
                if seen.insert(node)
                    && let Some(t) = graph.get(node)
                {
                    stack.extend(t.deps().iter().map(String::as_str));
                }
            }
            deps.push(dep.clone());
        } else {
            let len = deps.len();
            deps.retain(|d| d != &dep);
            if len == deps.len() {
                return fail(format!("dependency {dep} not found on {id}"));
            }
        }
        Ok(())
    })?;
    print_ticket(
        &t,
        || {
            if add {
                format!("Added dependency: {id} -> {dep}")
            } else {
                format!("Removed dependency: {id} -> {dep}")
            }
        },
        json,
    )
}

pub fn tree(store: &Store, id: Option<&str>, full: bool) -> Result<()> {
    let tickets = store.list()?;
    let graph = map(&tickets);
    let deps: BTreeSet<_> = tickets.iter().flat_map(|t| t.deps()).collect();
    let roots = match id.filter(|_| !full) {
        Some(id) => vec![store.resolve(id)?],
        None => tickets
            .iter()
            .filter(|t| t.status != "closed" && !deps.contains(&t.id))
            .map(|t| t.id.clone())
            .collect(),
    };
    for root in &roots {
        let mut path = BTreeSet::new();
        let mut stack = vec![(root.as_str(), String::new(), "", false)];
        while let Some((id, prefix, connector, exit)) = stack.pop() {
            if exit {
                path.remove(id);
                continue;
            }
            let Some(t) = graph.get(id) else {
                println!("{prefix}{connector}[?] {id} - (not found)");
                continue;
            };
            if !path.insert(id) {
                println!("{prefix}{connector}[?] {id} - (cycle)");
                continue;
            }
            let indicator = match t.status.as_str() {
                "open" => "[ ]",
                "in_progress" => "[~]",
                "closed" => "[x]",
                _ => "[?]",
            };
            println!("{prefix}{connector}{indicator} {id} - {}", t.title);
            let prefix = prefix
                + match connector {
                    "" => "",
                    "└── " => "    ",
                    _ => "│   ",
                };
            stack.push((id, String::new(), "", true));
            if let Some((last, rest)) = t.deps().split_last() {
                stack.push((last, prefix.clone(), "└── ", false));
                stack.extend(
                    rest.iter()
                        .rev()
                        .map(|dep| (dep.as_str(), prefix.clone(), "├── ", false)),
                );
            }
        }
    }
    Ok(())
}

pub fn check(store: &Store, json: bool) -> Result<()> {
    let tickets = store.list()?;
    let graph = map(&tickets);
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    let mut visiting = BTreeMap::new();
    let mut path = Vec::new();
    for &root in graph.keys() {
        let mut stack = vec![(root, false)];
        while let Some((id, exit)) = stack.pop() {
            if exit {
                path.pop();
                visiting.remove(id);
            } else if let Some(&start) = visiting.get(id) {
                found.push(path[start..].to_vec());
            } else if seen.insert(id)
                && let Some(t) = graph.get(id)
            {
                visiting.insert(id, path.len());
                path.push(id);
                stack.push((id, true));
                stack.extend(t.deps().iter().rev().map(|dep| (dep.as_str(), false)));
            }
        }
    }
    if json {
        return print_json(&serde_json::json!({"cycles":nullable(&found),"count":found.len()}));
    }
    if found.is_empty() {
        println!("No cycles detected");
        return Ok(());
    }
    println!("Found {} cycle(s):", found.len());
    for (i, cycle) in found.iter().enumerate() {
        println!("  {}: {}", i + 1, cycle.join(" -> "));
    }
    fail("dependency cycles detected")
}

pub fn link(store: &Store, ids: &[String], json: bool) -> Result<()> {
    let _lock = store.transaction()?;
    let ids = ids
        .iter()
        .map(|id| store.resolve(id))
        .collect::<Result<Vec<_>>>()?;
    let mut seen = BTreeSet::new();
    for id in &ids {
        if !seen.insert(id) {
            return fail(format!("duplicate ticket ID: {id}"));
        }
    }
    // Validate all participants before writing any.
    for id in &ids {
        store.read(id)?;
    }
    let mut linked = Vec::new();
    for id in &ids {
        let t = store.change(id, |t| {
            let links = t.links.get_or_insert_default();
            for other in &ids {
                if other != id && !links.contains(other) {
                    links.push(other.clone());
                }
            }
            Ok(())
        })?;
        linked.push(t);
    }
    if json {
        return print_json(&linked);
    }
    println!("Linked: [{}]", ids.join(" "));
    Ok(())
}

pub fn unlink(store: &Store, id: &str, target: &str, json: bool) -> Result<()> {
    let _lock = store.transaction()?;
    let id = store.resolve(id)?;
    let target = store.resolve(target)?;
    let a = store.read(&id)?;
    let b = store.read(&target)?;
    if !a.links().contains(&target) && !b.links().contains(&id) {
        return fail(format!("no link found between {id} and {target}"));
    }
    let a = store.change(&id, |t| {
        t.links.get_or_insert_default().retain(|x| x != &target);
        Ok(())
    })?;
    let b = store.change(&target, |t| {
        t.links.get_or_insert_default().retain(|x| x != &id);
        Ok(())
    })?;
    if json {
        return print_json(&[a, b]);
    }
    println!("Unlinked: {id} and {target}");
    Ok(())
}
