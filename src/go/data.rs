use super::{STATUSES, Store, TYPES, Ticket, nullable, print_json, record};
use crate::{Result, fail};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    process::{Command, Stdio},
};

pub fn query(store: &Store, filter: Option<&str>) -> Result<()> {
    let tickets = store.list()?;
    let json = serde_json::to_string(&nullable(&tickets))?;
    if let Some(filter) = filter {
        // jq 1.6 does not accept `--` before a program. Prefix with whitespace
        // so a program beginning with `-` is not interpreted as an option.
        let program = format!(" {filter}");
        let child = Command::new("jq")
            .arg(program)
            .stdin(Stdio::piped())
            .spawn();
        match child {
            Ok(mut child) => {
                let written = child.stdin.take().unwrap().write_all(json.as_bytes());
                let status = child.wait()?;
                if !status.success() {
                    return fail(format!("jq failed: {status}"));
                }
                if let Err(e) = written
                    && e.kind() != ErrorKind::BrokenPipe
                {
                    return Err(e.into());
                }
                return Ok(());
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (), // Match upstream's unfiltered fallback.
            Err(e) => return Err(e.into()),
        }
    }
    println!("{json}");
    Ok(())
}

pub fn export(store: &Store, format: &str, output: Option<&str>) -> Result<()> {
    let tickets = store.list()?;
    let mut out: Box<dyn Write> = match output {
        Some(path) => Box::new(File::create(path)?),
        None => Box::new(io::stdout().lock()),
    };
    if format == "json" {
        serde_json::to_writer_pretty(&mut out, &nullable(&tickets))?;
        writeln!(out)?;
    } else {
        csv_row(
            &mut out,
            &[
                "ID",
                "Status",
                "Type",
                "Priority",
                "Assignee",
                "Parent",
                "ExternalRef",
                "PR",
                "Tags",
                "Deps",
                "Links",
                "Created",
                "Title",
                "Description",
                "Design",
                "Acceptance",
            ],
        )?;
        for t in &tickets {
            csv_row(
                &mut out,
                &[
                    &t.id,
                    &t.status,
                    &t.kind,
                    &t.priority.to_string(),
                    &t.assignee,
                    &t.parent,
                    &t.external_ref,
                    &t.pr,
                    &t.tags().join(";"),
                    &t.deps().join(";"),
                    &t.links().join(";"),
                    &record::format_time(&t.created),
                    &t.title,
                    &t.description,
                    &t.design,
                    &t.acceptance,
                ],
            )?;
        }
    }
    out.flush()?;
    Ok(())
}

fn csv_row(out: &mut dyn Write, fields: &[&str]) -> io::Result<()> {
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            write!(out, ",")?;
        }
        if *field == "\\."
            || field.starts_with(char::is_whitespace)
            || field.contains([',', '"', '\n', '\r'])
        {
            write!(out, "\"{}\"", field.replace('"', "\"\""))?;
        } else {
            write!(out, "{field}")?;
        }
    }
    writeln!(out)
}

pub fn import(store: &Store, file: &str, skip_existing: bool, json: bool) -> Result<()> {
    let bytes = if file == "-" {
        let mut buf = Vec::new();
        io::stdin().read_to_end(&mut buf)?;
        buf
    } else {
        fs::read(file)?
    };
    let tickets: Option<Vec<Ticket>> = serde_json::from_slice(&bytes)?;
    store.ensure()?;
    let _lock = store.transaction()?;
    let mut imported = Vec::new();
    let mut ids = BTreeSet::new();
    let (mut skipped, mut generated) = (0, 0);
    // Preflight the full batch so an invalid record doesn't partially import earlier ones.
    for mut t in tickets.unwrap_or_default() {
        if t.id.is_empty() {
            t.id = store.new_id(|id| ids.contains(id))?;
            generated += 1;
        }
        if store.exists(&t.id)? || !ids.insert(t.id.clone()) {
            if skip_existing {
                skipped += 1;
                continue;
            }
            return fail(format!(
                "ticket {} already exists (use --skip-existing to skip)",
                t.id
            ));
        }
        if t.status.is_empty() {
            t.status = "open".into();
        }
        if t.kind.is_empty() {
            t.kind = "task".into();
        }
        if !STATUSES.contains(&t.status.as_str()) {
            return fail(format!("invalid status: {}", t.status));
        }
        if !TYPES.contains(&t.kind.as_str()) {
            return fail(format!("invalid type: {}", t.kind));
        }
        if t.created == record::zero_time() {
            t.created = record::now();
        }
        t.notes.get_or_insert_default();
        imported.push(t);
    }
    for t in &imported {
        store.insert(t)?;
    }
    if json {
        return print_json(&nullable(&imported));
    }
    print!("Imported {} ticket(s)", imported.len());
    if skipped > 0 {
        print!(", skipped {skipped} existing");
    }
    if generated > 0 {
        print!(", generated {generated} ID(s)");
    }
    println!();
    Ok(())
}
