use crate::{Result, fail, views::Tickets};
use std::collections::{BTreeMap, BTreeSet};

type Edges<'a> = BTreeMap<&'a str, Vec<&'a str>>;

fn edges<'a>(tickets: &Tickets<'a>, open_only: bool) -> Edges<'a> {
    let mut edges = Edges::new();
    for (&id, t) in tickets {
        if open_only && t.field("status") == "closed" {
            continue;
        }
        let deps = t
            .list("deps")
            .iter()
            .filter_map(|dep| tickets.get_key_value(dep.as_str()))
            .filter(|(_, t)| !open_only || t.field("status") != "closed")
            .map(|(&id, _)| id)
            .collect();
        edges.insert(id, deps);
    }
    edges
}

pub fn tree(tickets: &Tickets<'_>, args: &[String]) -> Result<()> {
    let full = args.iter().any(|arg| arg == "--full");
    let pattern = args
        .iter()
        .rfind(|arg| *arg != "--full")
        .filter(|arg| !arg.is_empty())
        .ok_or("usage: tk dep tree [--full] <id>")?;
    let mut matches = tickets.keys().copied().filter(|id| id.contains(pattern));
    let root = matches
        .next()
        .ok_or_else(|| format!("ticket {pattern} not found"))?;
    if matches.next().is_some() {
        return fail(format!("ambiguous ID {pattern}"));
    }
    let edges = edges(tickets, false);
    let mut max_depth = BTreeMap::new();
    let mut subtree_depth = BTreeMap::new();
    let mut path = vec![];
    // Visit each simple path: a shared prerequisite is printed at its deepest occurrence.
    let mut stack = vec![(root, false)];
    while let Some((id, exit)) = stack.pop() {
        if exit {
            path.pop();
            continue;
        }
        if path.contains(&id) {
            continue;
        }
        let depth = path.len();
        path.push(id);
        note_depth(&mut max_depth, id, depth);
        for &ancestor in &path {
            note_depth(&mut subtree_depth, ancestor, depth);
        }
        stack.push((id, true));
        stack.extend(edges[id].iter().rev().map(|&id| (id, false)));
    }
    let mut seen = BTreeSet::new();
    let mut path = vec![];
    let mut stack = vec![(root, String::new(), "", false)];
    while let Some((id, prefix, connector, exit)) = stack.pop() {
        if exit {
            path.pop();
            continue;
        }
        if !full && !seen.insert(id) {
            continue;
        }
        let t = tickets[id];
        println!(
            "{prefix}{connector}{id} [{}] {}",
            t.field("status"),
            t.title()
        );
        let next_prefix = prefix
            + match connector {
                "" => "",
                "└── " => "    ",
                _ => "│   ",
            };
        let depth = path.len();
        path.push(id);
        stack.push((id, String::new(), "", true));
        let mut children: Vec<_> = edges[id]
            .iter()
            .copied()
            .filter(|c| {
                !path.contains(c) && (full || (!seen.contains(c) && max_depth[c] == depth + 1))
            })
            .collect();
        children.sort_by_key(|c| (subtree_depth[c], *c));
        if let Some((last, rest)) = children.split_last() {
            stack.push((last, next_prefix.clone(), "└── ", false));
            stack.extend(
                rest.iter()
                    .rev()
                    .map(|&c| (c, next_prefix.clone(), "├── ", false)),
            );
        }
    }
    Ok(())
}

fn note_depth<'a>(depths: &mut BTreeMap<&'a str, usize>, id: &'a str, depth: usize) {
    let best = depths.entry(id).or_insert(depth);
    *best = (*best).max(depth);
}

pub fn cycles(tickets: &Tickets<'_>) {
    let edges = edges(tickets, true);
    let mut seen = BTreeSet::new();
    let mut found = BTreeSet::new();
    let mut active = BTreeMap::new();
    let mut path = vec![];
    for &root in edges.keys() {
        let mut stack = vec![(root, false)];
        while let Some((id, exit)) = stack.pop() {
            if exit {
                active.remove(id);
                path.pop();
            } else if let Some(&start) = active.get(id) {
                let mut cycle: Vec<&str> = path[start..].to_vec();
                let first = cycle
                    .iter()
                    .enumerate()
                    .min_by_key(|&(_, id)| id)
                    .unwrap()
                    .0;
                cycle.rotate_left(first);
                found.insert(cycle);
            } else if seen.insert(id) {
                active.insert(id, path.len());
                path.push(id);
                stack.push((id, true));
                stack.extend(edges[id].iter().rev().map(|&id| (id, false)));
            }
        }
    }
    if found.is_empty() {
        println!("No dependency cycles found");
    }
    for (i, cycle) in found.into_iter().enumerate() {
        if i > 0 {
            println!();
        }
        println!("Cycle {}: {} -> {}", i + 1, cycle.join(" -> "), cycle[0]);
        for id in cycle {
            let t = tickets[id];
            println!("  {id:<8} [{}] {}", t.field("status"), t.title());
        }
    }
}
