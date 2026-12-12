use crate::{
    Result, fail,
    store::{normalize_lines, valid_id},
};
use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
};

pub const STATUSES: [&str; 3] = ["open", "in_progress", "closed"];
pub const TYPES: [&str; 5] = ["task", "bug", "feature", "epic", "chore"];

// The Go CLI uses lowercase/kebab-case YAML keys but exported PascalCase JSON.
const KEYS: [(&str, &str); 12] = [
    ("id", "ID"),
    ("status", "Status"),
    ("type", "Type"),
    ("priority", "Priority"),
    ("assignee", "Assignee"),
    ("parent", "Parent"),
    ("external-ref", "ExternalRef"),
    ("pr", "PR"),
    ("tags", "Tags"),
    ("deps", "Deps"),
    ("links", "Links"),
    ("created", "Created"),
];

pub fn zero_time() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339("0001-01-01T00:00:00Z").unwrap()
}

pub fn now() -> DateTime<FixedOffset> {
    Utc::now().fixed_offset()
}

pub fn format_time(time: &DateTime<FixedOffset>) -> String {
    use chrono::SecondsFormat::{Nanos, Secs};
    if time.timestamp_subsec_nanos() == 0 {
        return time.to_rfc3339_opts(Secs, true);
    }
    let mut stamp = time.to_rfc3339_opts(Nanos, true);
    let fraction = stamp.find('.').unwrap() + 1;
    let end = fraction + 9;
    let keep = stamp[fraction..end].trim_end_matches('0').len();
    stamp.drain(fraction + keep..end);
    stamp
}

fn serialize_time<S: serde::Serializer>(
    time: &DateTime<FixedOffset>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(&format_time(time))
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Ticket {
    #[serde(rename = "ID")]
    pub id: String,
    pub status: String,
    #[serde(rename = "Type")]
    pub kind: String,
    pub priority: i64,
    pub assignee: String,
    pub parent: String,
    pub external_ref: String,
    #[serde(rename = "PR")]
    pub pr: String,
    pub tags: Option<Vec<String>>,
    pub deps: Option<Vec<String>>,
    pub links: Option<Vec<String>>,
    #[serde(default = "zero_time", serialize_with = "serialize_time")]
    pub created: DateTime<FixedOffset>,
    pub title: String,
    pub description: String,
    pub design: String,
    pub acceptance: String,
    pub notes: Option<Vec<Note>>,
    #[serde(skip)]
    extra: Mapping,
    #[serde(skip)]
    body: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Note {
    #[serde(default = "zero_time", serialize_with = "serialize_time")]
    pub timestamp: DateTime<FixedOffset>,
    #[serde(default)]
    pub content: String,
}

impl Ticket {
    fn parse(text: &str) -> Result<Self> {
        let (front, body) = text
            .strip_prefix("---\n")
            .and_then(|s| s.split_once("\n---\n"))
            .ok_or("invalid frontmatter delimiters")?;
        let mut extra: Mapping = serde_yaml::from_str(front)?;
        let mut meta = Mapping::new();
        for (yaml, json) in KEYS {
            if let Some(value) = extra.remove(yaml)
                && !value.is_null()
            {
                // Go yaml.v3 accepts plain scalars for string fields, e.g. numeric assignees.
                let value = match value {
                    Value::Number(n) if yaml != "priority" => Value::String(n.to_string()),
                    Value::Bool(b) if yaml != "priority" => Value::String(b.to_string()),
                    value => value,
                };
                meta.insert(Value::from(json), value);
            }
        }
        let mut t: Self = serde_yaml::from_value(Value::Mapping(meta))?;
        t.extra = extra;
        t.parse_body(body);
        t.body = Some(body.to_owned());
        Ok(t)
    }

    fn parse_body(&mut self, body: &str) {
        #[derive(Clone, Copy)]
        enum Section {
            Description,
            Design,
            Acceptance,
            Notes,
        }
        let flush = |t: &mut Self, section, text: &mut String| {
            let value = text.trim();
            if !value.is_empty() {
                match section {
                    Section::Description => t.description = value.to_owned(),
                    Section::Design => t.design = value.to_owned(),
                    Section::Acceptance => t.acceptance = value.to_owned(),
                    Section::Notes => {
                        let (mut current, mut content) = (None, String::new());
                        let mut notes = Vec::new();
                        for line in value.lines() {
                            let time = line
                                .strip_prefix("### ")
                                .or_else(|| {
                                    line.strip_prefix("**").and_then(|s| s.strip_suffix("**"))
                                })
                                .and_then(|s| DateTime::parse_from_rfc3339(s).ok());
                            if let Some(time) = time {
                                if let Some(timestamp) = current.replace(time) {
                                    notes.push(Note {
                                        timestamp,
                                        content: content.trim().to_owned(),
                                    });
                                }
                                content.clear();
                            } else if current.is_some() {
                                content.push_str(line);
                                content.push('\n');
                            }
                        }
                        if let Some(timestamp) = current {
                            notes.push(Note {
                                timestamp,
                                content: content.trim().to_owned(),
                            });
                        }
                        if !notes.is_empty() {
                            t.notes.get_or_insert_default().extend(notes);
                        }
                    }
                }
            }
            text.clear();
        };
        let mut section = Section::Description;
        let mut text = String::new();
        for line in body.lines() {
            if let Some(title) = line.strip_prefix("# ") {
                flush(self, section, &mut text);
                self.title = title.into();
                section = Section::Description;
            } else if let Some(heading) = line.strip_prefix("## ") {
                flush(self, section, &mut text);
                section = match heading.to_ascii_lowercase().as_str() {
                    "design" => Section::Design,
                    "acceptance criteria" => Section::Acceptance,
                    "notes" => Section::Notes,
                    _ => {
                        text.push_str(line);
                        text.push('\n');
                        Section::Description
                    }
                };
            } else {
                text.push_str(line);
                text.push('\n');
            }
        }
        flush(self, section, &mut text);
    }

    pub fn render(&self, preserve_body: bool) -> Result<String> {
        let data = serde_yaml::to_value(self)?;
        let mut front = Mapping::new();
        for (yaml, json) in KEYS {
            let v = &data[json];
            if !matches!(yaml, "id" | "status" | "created")
                && (v.is_null()
                    || v.as_str() == Some("")
                    || v.as_i64() == Some(0)
                    || v.as_sequence().is_some_and(Vec::is_empty))
            {
                continue;
            }
            front.insert(Value::from(yaml), v.clone());
        }
        front.extend(self.extra.clone());
        let mut out = format!("---\n{}---\n", serde_yaml::to_string(&front)?);
        if let Some(body) = &self.body
            && preserve_body
        {
            out.push_str(body);
            return Ok(out);
        }
        if !self.title.is_empty() {
            out.push_str(&format!("# {}\n\n", self.title));
        }
        for (heading, text) in [
            ("", &self.description),
            ("## Design\n\n", &self.design),
            ("## Acceptance Criteria\n\n", &self.acceptance),
        ] {
            if !text.is_empty() {
                out.push_str(&format!("{heading}{text}\n\n"));
            }
        }
        if let Some(notes) = &self.notes
            && !notes.is_empty()
        {
            out.push_str("## Notes\n\n");
            for note in notes {
                out.push_str(&note.markdown());
            }
        }
        Ok(out)
    }

    pub fn deps(&self) -> &[String] {
        self.deps.as_deref().unwrap_or_default()
    }
    pub fn links(&self) -> &[String] {
        self.links.as_deref().unwrap_or_default()
    }
    pub fn tags(&self) -> &[String] {
        self.tags.as_deref().unwrap_or_default()
    }

    pub fn add_note(&mut self, content: String) {
        let note = Note {
            timestamp: now(),
            content,
        };
        if let Some(body) = &mut self.body {
            let heading = body
                .match_indices("## ")
                .filter(|(index, _)| *index == 0 || body.as_bytes()[index - 1] == b'\n')
                .map(|(index, _)| index);
            let mut headings = heading.peekable();
            let mut insert_at = None;
            while let Some(index) = headings.next() {
                if body[index..]
                    .lines()
                    .next()
                    .is_some_and(|s| s.eq_ignore_ascii_case("## Notes"))
                {
                    insert_at = Some(headings.peek().copied().unwrap_or(body.len()));
                }
            }
            let (at, header) = insert_at.map_or((body.len(), "## Notes\n\n"), |at| (at, ""));
            body.insert_str(at, &format!("\n{header}{}", note.markdown()));
        }
        self.notes.get_or_insert_default().push(note);
    }
}

impl Note {
    fn markdown(&self) -> String {
        format!(
            "### {}\n\n{}\n\n",
            self.timestamp
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            self.content
        )
    }
}

pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn discover() -> Result<Self> {
        let cwd = env::current_dir()?;
        let root = env::var_os("TICKETS_DIR")
            .filter(|s| !s.is_empty())
            .map(|s| cwd.join(s))
            .or_else(|| {
                cwd.ancestors()
                    .map(|p| p.join(".tickets"))
                    .find(|p| p.is_dir())
            })
            .unwrap_or_else(|| cwd.join(".tickets"));
        Ok(Self { root })
    }

    pub fn ensure(&self) -> Result<()> {
        Ok(fs::create_dir_all(&self.root)?)
    }

    // Serialize multi-ticket mutations within ticketz. The Go client only locks
    // claims (at the ticket inode), so its other writers don't join this lock.
    pub fn transaction(&self) -> Result<Option<File>> {
        #[cfg(not(windows))]
        let opened = File::open(&self.root);
        #[cfg(windows)]
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join(".ticketz-lock"));
        let file = match opened {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        file.lock()?;
        Ok(Some(file))
    }

    pub fn path(&self, id: &str) -> Result<PathBuf> {
        if !valid_id(id) {
            return fail(format!("invalid ticket ID: {id}"));
        }
        Ok(self.root.join(format!("{id}.md")))
    }

    fn ids(&self) -> Result<Vec<String>> {
        let read = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e.into()),
        };
        let mut ids = Vec::new();
        for entry in read {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|s| s == "md")
                && entry.file_type()?.is_file()
                && let Some(id) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|id| valid_id(id))
            {
                ids.push(id.to_owned());
            }
        }
        ids.sort_unstable();
        Ok(ids)
    }

    pub fn resolve(&self, partial: &str) -> Result<String> {
        let matches: Vec<String> = self
            .ids()?
            .into_iter()
            .filter(|id| id.contains(partial))
            .collect();
        match &matches[..] {
            [id] => Ok(id.clone()),
            [] => fail(format!("ticket not found: {partial}")),
            _ => fail(format!(
                "ambiguous ID {partial} matches: {}",
                matches.join(", ")
            )),
        }
    }

    pub fn exists(&self, id: &str) -> Result<bool> {
        Ok(self.path(id)?.symlink_metadata().is_ok())
    }

    pub fn new_id(&self, reserved: impl Fn(&str) -> bool) -> Result<String> {
        for _ in 0..100 {
            let mut bytes = [0; 2];
            getrandom::fill(&mut bytes)?;
            let id = format!("tic-{:04x}", u16::from_be_bytes(bytes));
            if !reserved(&id) && !self.exists(&id)? {
                return Ok(id);
            }
        }
        fail("could not generate a unique ticket ID")
    }

    pub fn list(&self) -> Result<Vec<Ticket>> {
        self.ids()?.iter().map(|id| self.read(id)).collect()
    }

    fn read_locked(mut file: &File, id: &str) -> Result<Ticket> {
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        let t = Ticket::parse(&normalize_lines(text)).map_err(|e| format!("{id}: {e}"))?;
        if t.id != id {
            return fail(format!(
                "ticket {id}: frontmatter ID {} does not match filename",
                t.id
            ));
        }
        Ok(t)
    }

    pub fn read(&self, id: &str) -> Result<Ticket> {
        let file = File::open(self.path(id)?)?;
        file.lock_shared()?;
        Self::read_locked(&file, id)
    }

    pub fn change(
        &self,
        id: &str,
        change: impl FnOnce(&mut Ticket) -> Result<()>,
    ) -> Result<Ticket> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.path(id)?)?;
        file.lock()?;
        let mut t = Self::read_locked(&file, id)?;
        change(&mut t)?;
        let content = t.render(true)?;
        // Rewrite the locked inode, like Go's atomic claim. Renaming it races
        // with Go claimants already waiting on that inode's flock.
        file.rewind()?;
        file.set_len(0)?;
        file.write_all(content.as_bytes())?;
        Ok(t)
    }

    pub fn insert(&self, t: &Ticket) -> Result<()> {
        let path = self.path(&t.id)?;
        let mut temp = tempfile::Builder::new()
            .prefix(".ticketz-new-")
            .tempfile_in(&self.root)?;
        temp.write_all(t.render(true)?.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp.as_file()
                .set_permissions(fs::Permissions::from_mode(0o644))?;
        }
        temp.persist_noclobber(path).map_err(|e| e.error)?;
        Ok(())
    }
}

pub fn editor(path: &Path) -> Result<()> {
    let editor = env::var_os("EDITOR")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| if cfg!(windows) { "notepad.exe" } else { "vi" }.into());
    let status = std::process::Command::new(editor).arg(path).status()?;
    if !status.success() {
        return fail(format!("editor failed: {status}"));
    }
    Ok(())
}
