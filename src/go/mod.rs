mod data;
mod graph;
mod record;
mod update;
mod views;

use crate::{Result, fail};
use clap::{Args, CommandFactory, Parser, Subcommand};
use clap_complete::Shell;
use record::{STATUSES, Store, TYPES, Ticket};
use serde::Serialize;
use std::{
    io::{self, IsTerminal, Read, Write},
    process::Command,
};

#[derive(Parser)]
#[command(
    name = "tk",
    bin_name = "tk --compat=go",
    disable_version_flag = true,
    about = "radutopala/ticket (Go) compatibility mode"
)]
struct Cli {
    #[arg(
        long,
        global = true,
        help = "Use structured JSON output where supported",
        action = clap::ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value_t = false
    )]
    json: bool,
    #[arg(long = "compat", value_parser = ["go"], hide = true)]
    _compat: Option<String>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Create a ticket
    Create(Create),
    /// Show a ticket
    Show { id: String },
    /// Open a ticket in $EDITOR (default vi)
    Edit { id: String },
    /// Set or clear an external reference
    ExternalRef {
        id: String,
        reference: Option<String>,
    },
    /// Set or clear a pull/merge request reference
    Pr {
        id: String,
        reference: Option<String>,
    },
    /// Claim an open ticket using its file lock
    Start { id: String },
    /// Set a ticket's status to closed
    Close { id: String },
    /// Set a ticket's status to open
    Reopen { id: String },
    /// Set the ticket's status
    Status {
        id: String,
        #[arg(value_parser = STATUSES)]
        status: String,
    },
    /// List tickets
    #[command(visible_alias = "ls")]
    List(List),
    /// List active tickets with resolved dependencies
    Ready(List),
    /// List active tickets with unresolved dependencies
    Blocked(List),
    /// List recently closed tickets
    Closed {
        #[command(flatten)]
        list: List,
        #[arg(long, default_value_t = 20, allow_negative_numbers = true)]
        limit: i64,
    },
    /// Manage dependencies
    Dep {
        #[command(subcommand)]
        action: Dep,
    },
    /// Remove a dependency
    Undep { id: String, dependency: String },
    /// Link two or more tickets symmetrically
    Link {
        #[arg(num_args = 2..)]
        ids: Vec<String>,
    },
    /// Remove a symmetric link
    Unlink { id: String, target: String },
    /// Add a timestamped note (text or stdin)
    AddNote { id: String, text: Vec<String> },
    /// Emit a JSON array, optionally piped through jq
    Query { filter: Option<String> },
    /// Search ticket titles and descriptions
    Search {
        query: String,
        #[arg(long, action = clap::ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value_t = false)]
        case_sensitive: bool,
        #[arg(long)]
        status: Option<String>,
    },
    /// Calculate ticket counts by status, type and assignee
    Stats,
    /// Export tickets to JSON or CSV
    Export {
        #[arg(long, default_value = "json", value_parser = ["json", "csv"])]
        format: String,
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Import a JSON array from a file or stdin (-)
    Import {
        file: String,
        #[arg(long, action = clap::ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value_t = false)]
        skip_existing: bool,
    },
    /// Update multiple tickets selected by filters
    Bulk {
        #[command(subcommand)]
        action: Bulk,
        #[command(flatten)]
        filters: BulkFilters,
    },
    /// Print the ticketz build version
    Version,
    /// Replace this tk executable with a verified local release artifact
    Update {
        #[arg(long, requires = "sha256")]
        from: Option<std::path::PathBuf>,
        #[arg(long, requires = "from")]
        sha256: Option<String>,
    },
    /// Generate shell completions
    Completion { shell: Shell },
}

#[derive(Args)]
struct Create {
    title: Option<String>,
    #[arg(short, long)]
    description: Option<String>,
    #[arg(long)]
    design: Option<String>,
    #[arg(long)]
    acceptance: Option<String>,
    #[arg(short = 't', long = "type", default_value = "task", value_parser = TYPES)]
    kind: String,
    #[arg(short, long, default_value_t = 2, value_parser = clap::value_parser!(i64).range(0..=4))]
    priority: i64,
    #[arg(short, long)]
    assignee: Option<String>,
    #[arg(long)]
    external_ref: Option<String>,
    #[arg(long)]
    pr: Option<String>,
    #[arg(long)]
    parent: Option<String>,
    #[arg(long, value_delimiter = ',')]
    tags: Vec<String>,
}

#[derive(Args, Default)]
struct Filters {
    #[arg(long)]
    status: Option<String>,
    #[arg(short, long)]
    assignee: Option<String>,
    #[arg(short = 'T', long)]
    tag: Option<String>,
}

impl Filters {
    fn matches(&self, t: &Ticket) -> bool {
        matches_value(&self.status, &t.status)
            && matches_value(&self.assignee, &t.assignee)
            && self.tag.as_ref().is_none_or(|tag| {
                tag.is_empty()
                    || t.tags()
                        .iter()
                        .any(|x| x.to_lowercase() == tag.to_lowercase())
            })
    }
}

fn matches_value(filter: &Option<String>, value: &str) -> bool {
    filter.as_ref().is_none_or(|s| s.is_empty() || s == value)
}

#[derive(Args, Default)]
struct List {
    #[command(flatten)]
    filters: Filters,
    #[arg(short = 't', long = "type")]
    kind: Option<String>,
    #[arg(short, long, value_parser = ["priority", "created", "status", "title"])]
    sort: Option<String>,
    #[arg(short, long, action = clap::ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value_t = false)]
    reverse: bool,
}

#[derive(Args)]
struct BulkFilters {
    #[arg(long, global = true)]
    status: Option<String>,
    #[arg(short, long, global = true)]
    assignee: Option<String>,
    #[arg(short = 'T', long, global = true)]
    tag: Option<String>,
    #[arg(long, global = true, action = clap::ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value_t = false)]
    dry_run: bool,
}

#[derive(Subcommand, Clone, Copy)]
enum Bulk {
    Close,
    Reopen,
    Start,
}

#[derive(Subcommand)]
enum Dep {
    /// Add a dependency, rejecting cycles
    Add { id: String, dependency: String },
    /// Remove a dependency
    #[command(visible_alias = "rm")]
    Remove { id: String, dependency: String },
    /// Display a dependency tree
    Tree {
        id: Option<String>,
        #[arg(long, action = clap::ArgAction::Set, num_args = 0..=1, require_equals = true, default_missing_value = "true", default_value_t = false)]
        full: bool,
    },
    /// Check for dependency cycles
    Check,
}

pub fn run(args: &[String]) -> Result<u8> {
    let cli =
        match Cli::try_parse_from(std::iter::once("tk").chain(args.iter().map(String::as_str))) {
            Ok(cli) => cli,
            Err(e) => {
                e.print()?;
                return Ok(u8::from(e.exit_code() != 0));
            }
        };
    let Some(action) = cli.action else {
        Cli::command().print_help()?;
        return Ok(0);
    };
    let json = cli.json;
    let store = Store::discover()?;
    match action {
        Action::Create(args) => create(&store, args, json)?,
        Action::Show { id } => views::show(&store, &id, json)?,
        Action::Edit { id } => record::editor(&store.path(&store.resolve(&id)?)?)?,
        Action::ExternalRef { id, reference } => {
            set_reference(&store, &id, reference, false, json)?
        }
        Action::Pr { id, reference } => set_reference(&store, &id, reference, true, json)?,
        Action::Start { id } => status(&store, &id, "in_progress", true, json)?,
        Action::Close { id } => status(&store, &id, "closed", false, json)?,
        Action::Reopen { id } => status(&store, &id, "open", false, json)?,
        Action::Status { id, status: value } => status(&store, &id, &value, false, json)?,
        Action::List(args) => views::list(&store, args, views::ListMode::All, json)?,
        Action::Ready(args) => views::list(&store, args, views::ListMode::Ready, json)?,
        Action::Blocked(args) => views::list(&store, args, views::ListMode::Blocked, json)?,
        Action::Closed { list, limit } => {
            views::list(&store, list, views::ListMode::Closed(limit), json)?
        }
        Action::Dep {
            action: Dep::Add { id, dependency },
        } => graph::change_dep(&store, &id, &dependency, true, json)?,
        Action::Dep {
            action: Dep::Remove { id, dependency },
        }
        | Action::Undep { id, dependency } => {
            graph::change_dep(&store, &id, &dependency, false, json)?
        }
        Action::Dep {
            action: Dep::Tree { id, full },
        } => graph::tree(&store, id.as_deref(), full)?,
        Action::Dep { action: Dep::Check } => graph::check(&store, json)?,
        Action::Link { ids } => graph::link(&store, &ids, json)?,
        Action::Unlink { id, target } => graph::unlink(&store, &id, &target, json)?,
        Action::AddNote { id, text } => note(&store, &id, text, json)?,
        Action::Query { filter } => data::query(&store, filter.as_deref())?,
        Action::Search {
            query,
            case_sensitive,
            status,
        } => views::search(&store, &query, case_sensitive, &status, json)?,
        Action::Stats => views::stats(&store, json)?,
        Action::Export { format, output } => data::export(&store, &format, output.as_deref())?,
        Action::Import {
            file,
            skip_existing,
        } => data::import(&store, &file, skip_existing, json)?,
        Action::Bulk { action, filters } => bulk(&store, action, filters, json)?,
        Action::Version => version(json)?,
        Action::Update { from, sha256 } => update::run(from.as_deref(), sha256.as_deref(), json)?,
        Action::Completion { shell } => {
            let mut command = Cli::command().bin_name("tk");
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut command, "tk", &mut script);
            if let Err(e) = io::stdout().write_all(&script)
                && e.kind() != io::ErrorKind::BrokenPipe
            {
                return Err(e.into());
            }
        }
    }
    Ok(0)
}

fn print_json(data: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(data)?);
    Ok(())
}

// A nil Go slice appears as JSON null, not an empty array.
fn nullable<T>(slice: &[T]) -> Option<&[T]> {
    (!slice.is_empty()).then_some(slice)
}

fn print_ticket(t: &Ticket, text: impl FnOnce() -> String, json: bool) -> Result<()> {
    if json {
        return print_json(t);
    }
    println!("{}", text());
    Ok(())
}

fn create(store: &Store, args: Create, json: bool) -> Result<()> {
    store.ensure()?;
    let _lock = store.transaction()?;
    let mut t = Ticket::default();
    t.id = store.new_id(|_| false)?;
    t.status = "open".into();
    t.kind = args.kind;
    t.priority = args.priority;
    t.assignee = args.assignee.filter(|s| !s.is_empty()).unwrap_or_else(|| {
        Command::new("git")
            .args(["config", "user.name"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    });
    t.parent = args
        .parent
        .filter(|s| !s.is_empty())
        .map(|p| store.resolve(&p))
        .transpose()?
        .unwrap_or_default();
    t.external_ref = args.external_ref.unwrap_or_default();
    t.pr = args.pr.unwrap_or_default();
    t.tags = (!args.tags.is_empty()).then_some(args.tags);
    t.created = record::now();
    t.title = args.title.unwrap_or_default();
    t.description = args.description.unwrap_or_default();
    t.design = args.design.unwrap_or_default();
    t.acceptance = args.acceptance.unwrap_or_default();
    store.insert(&t)?;
    print_ticket(&t, || t.id.clone(), json)
}

fn status(store: &Store, id: &str, value: &str, claim: bool, json: bool) -> Result<()> {
    let _lock = store.transaction()?;
    let id = store.resolve(id)?;
    let t = store.change(&id, |t| {
        if claim && t.status != "open" {
            return fail(format!("ticket already claimed: status is {}", t.status));
        }
        t.status = value.into();
        Ok(())
    })?;
    let verb = if claim { "Claimed" } else { "Updated" };
    print_ticket(&t, || format!("{verb} {id} -> {value}"), json)
}

fn set_reference(
    store: &Store,
    id: &str,
    reference: Option<String>,
    pr: bool,
    json: bool,
) -> Result<()> {
    let _lock = store.transaction()?;
    let id = store.resolve(id)?;
    let reference = reference.unwrap_or_default();
    let t = store.change(&id, |t| {
        if pr {
            t.pr.clone_from(&reference);
        } else {
            t.external_ref.clone_from(&reference);
        }
        Ok(())
    })?;
    let label = if pr { "PR" } else { "external-ref" };
    print_ticket(
        &t,
        || {
            if reference.is_empty() {
                format!("Cleared {label} on {id}")
            } else {
                format!("Updated {id} {label} -> {reference}")
            }
        },
        json,
    )
}

fn note(store: &Store, id: &str, text: Vec<String>, json: bool) -> Result<()> {
    let content = if text.is_empty() && !io::stdin().is_terminal() {
        let mut input = String::new();
        io::stdin().read_to_string(&mut input)?;
        input.lines().collect::<Vec<_>>().join("\n")
    } else {
        text.join(" ")
    };
    if content.is_empty() {
        return fail("no note text provided");
    }
    let _lock = store.transaction()?;
    let id = store.resolve(id)?;
    let t = store.change(&id, |t| {
        t.add_note(content);
        Ok(())
    })?;
    print_ticket(&t, || format!("Added note to {id}"), json)
}

fn bulk(store: &Store, action: Bulk, flags: BulkFilters, json: bool) -> Result<()> {
    let (value, verb, past) = match action {
        Bulk::Close => ("closed", "close", "closed"),
        Bulk::Reopen => ("open", "reopen", "reopened"),
        Bulk::Start => ("in_progress", "start", "started"),
    };
    let _lock = if flags.dry_run {
        None
    } else {
        store.transaction()?
    };
    let filters = Filters {
        status: flags.status,
        assignee: flags.assignee,
        tag: flags.tag,
    };
    let tickets: Vec<_> = store
        .list()?
        .into_iter()
        .filter(|t| filters.matches(t))
        .collect();
    if tickets.is_empty() {
        if json {
            return print_json(&tickets);
        }
        println!("No tickets match the specified filters");
        return Ok(());
    }
    if flags.dry_run {
        if json {
            return print_json(&tickets);
        }
        println!("Dry run: would {verb} {} ticket(s):", tickets.len());
        for t in tickets {
            println!("  {} [{}] - {}", t.id, t.status, t.title);
        }
        return Ok(());
    }
    let mut updated = Vec::new();
    for t in tickets.into_iter().filter(|t| t.status != value) {
        let t = store.change(&t.id, |t| {
            t.status = value.into();
            Ok(())
        })?;
        if !json {
            println!("{past} {}", t.id);
        }
        updated.push(t);
    }
    if json {
        return print_json(&nullable(&updated));
    }
    if updated.is_empty() {
        println!("No tickets needed updating (all already {value})");
    } else {
        println!("Successfully {past} {} ticket(s)", updated.len());
    }
    Ok(())
}

fn version(json: bool) -> Result<()> {
    let version = env!("CARGO_PKG_VERSION");
    let commit = option_env!("TICKETZ_BUILD_COMMIT").unwrap_or("unknown");
    let date = option_env!("TICKETZ_BUILD_DATE").unwrap_or("unknown");
    if json {
        return print_json(&serde_json::json!({"version":version,"commit":commit,"date":date}));
    }
    println!("tk (ticketz) {version}\n  commit: {commit}\n  built:  {date}");
    Ok(())
}
