use crate::{Result, fail};
use std::{
    env,
    fs::{self, File, OpenOptions, TryLockError},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime},
};
use tempfile::Builder;

pub struct Store {
    root: PathBuf,
    _lock: File,
}

impl Store {
    pub fn open(cwd: &Path, create: bool, write: bool) -> Result<Self> {
        let root = if let Some(dir) = env::var_os("TICKETS_DIR").filter(|s| !s.is_empty()) {
            cwd.join(dir)
        } else if let Some(dir) = cwd
            .ancestors()
            .map(|p| p.join(".tickets"))
            .find(|p| p.is_dir())
        {
            dir
        } else if create {
            cwd.join(".tickets")
        } else {
            return fail("no .tickets directory; run tk create or set TICKETS_DIR");
        };
        if create {
            fs::create_dir_all(&root)?;
        }
        if !root.is_dir() {
            return fail(format!("missing task store: {}", root.display()));
        }
        let mut options = OpenOptions::new();
        options.read(true);
        let lock = if write {
            options.write(true).create(true).open(root.join(".lock"))?
        } else {
            match options.open(root.join(".lock")) {
                Ok(lock) => lock,
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    options.write(true).create(true).open(root.join(".lock"))?
                }
                Err(e) => return Err(e.into()),
            }
        };
        let started = Instant::now();
        loop {
            match if write {
                lock.try_lock()
            } else {
                lock.try_lock_shared()
            } {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if started.elapsed() < Duration::from_secs(10) => {
                    thread::sleep(Duration::from_millis(25));
                }
                Err(TryLockError::WouldBlock) => {
                    return fail("timed out waiting for ticket store lock");
                }
                Err(TryLockError::Error(e)) => return Err(e.into()),
            }
        }
        if write {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(root.join(".gitignore"))
            {
                Ok(mut file) => file.write_all(b".lock\n*.tmp.*\n")?,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Self { root, _lock: lock })
    }

    pub fn paths(&self) -> Result<Vec<PathBuf>> {
        let mut paths = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with('.')
                && entry.path().extension().is_some_and(|e| e == "md")
                && entry.path().is_file()
            {
                paths.push(entry.path());
            }
        }
        paths.sort();
        Ok(paths)
    }

    pub fn load(&self, id: &str) -> Result<Ticket> {
        if !valid_id(id) {
            return fail("use a full, valid ticket ID");
        }
        let path = self.root.join(format!("{id}.md"));
        if !path.is_file() {
            return fail(format!("unknown ticket: {id}"));
        }
        Ticket::read(path)
    }

    pub fn resolve_parent(&self, id: &str) -> Result<String> {
        let id = id.trim();
        if valid_id(id) && self.root.join(format!("{id}.md")).is_file() {
            return Ok(id.into());
        }
        let mut matches = self.paths()?.into_iter().filter_map(|path| {
            let stem = path.file_stem()?.to_str()?;
            stem.contains(id).then(|| stem.to_owned())
        });
        match (matches.next(), matches.next()) {
            (Some(id), None) => Ok(id),
            (Some(_), Some(_)) => fail(format!("ambiguous ID '{id}' matches multiple tickets")),
            _ => fail(format!("ticket '{id}' not found")),
        }
    }

    pub fn insert(&self, id: &str, text: &str) -> Result<bool> {
        let path = self.root.join(format!("{id}.md"));
        let mut temp = temp_file(&path, true)?;
        temp.write_all(text.as_bytes())?;
        match temp.persist_noclobber(path) {
            Ok(_) => Ok(true),
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e.error.into()),
        }
    }
}

fn temp_file(path: &Path, new_ticket: bool) -> Result<tempfile::NamedTempFile> {
    let prefix = format!(
        "{}.tmp.",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    let mut builder = Builder::new();
    builder.prefix(&prefix);
    #[cfg(unix)]
    if new_ticket {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    #[cfg(not(unix))]
    let _ = new_ticket;
    Ok(builder.tempfile_in(path.parent().unwrap_or(Path::new(".")))?)
}

pub fn valid_id(s: &str) -> bool {
    #[cfg(windows)]
    {
        let stem = s.split('.').next().unwrap_or_default().to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ["COM", "LPT"].iter().any(|&prefix| {
                stem.strip_prefix(prefix).is_some_and(|suffix| {
                    suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit()
                })
            })
        {
            return false;
        }
    }
    let mut bytes = s.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn normalize_lines(text: String) -> String {
    if text.contains("\r\n") {
        text.replace("\r\n", "\n")
    } else {
        text
    }
}

pub struct Ticket {
    pub path: PathBuf,
    pub text: String,
}

impl Ticket {
    pub fn read(path: PathBuf) -> Result<Self> {
        let text = normalize_lines(fs::read_to_string(&path)?);
        Ok(Self { path, text })
    }

    fn parts(&self) -> Option<(&str, &str, &str)> {
        let after = self.text.strip_prefix("---\n")?;
        let mut offset = 0;
        for line in after.split_inclusive('\n') {
            if matches!(line, "---\n" | "---") {
                return Some((&after[..offset], line, &after[offset + line.len()..]));
            }
            offset += line.len();
        }
        None
    }

    pub fn fields(&self) -> impl Iterator<Item = (&str, &str)> {
        self.parts()
            .map_or("", |(front, _, _)| front)
            .lines()
            .filter_map(|s| {
                let (key, value) = s.split_once(':')?;
                Some((key, value.trim_start_matches(' ')))
            })
    }

    pub fn field(&self, key: &str) -> &str {
        self.fields()
            .find(|(k, _)| *k == key)
            .map_or("", |(_, v)| v)
    }

    pub fn set(&mut self, key: &str, value: &str) -> Result<()> {
        let (front, delimiter, body) = self.parts().ok_or("invalid ticket frontmatter")?;
        let mut text = String::from("---\n");
        let mut found = false;
        for line in front.split_inclusive('\n') {
            if line.split_once(':').is_some_and(|(k, _)| k == key) {
                text.push_str(&format!("{key}: {value}\n"));
                found = true;
            } else {
                text.push_str(line);
            }
        }
        if !found {
            text.push_str(&format!("{key}: {value}\n"));
        }
        text.push_str(delimiter);
        text.push_str(body);
        self.text = text;
        Ok(())
    }

    pub fn title(&self) -> &str {
        self.parts()
            .map_or(self.text.as_str(), |(_, _, body)| body)
            .lines()
            .find_map(|s| s.strip_prefix("# ").filter(|s| !s.is_empty()))
            .unwrap_or("")
    }

    pub fn dependencies(&self) -> Result<Vec<String>> {
        let raw = self.field("deps");
        let value = raw
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .ok_or("invalid dependency metadata")?;
        let value = value.replace(' ', "");
        let ids: Vec<_> = value.split_terminator(',').map(str::to_owned).collect();
        if ids.iter().any(|id| !valid_id(id)) {
            return fail("invalid dependency ID");
        }
        Ok(ids)
    }

    pub fn list(&self, field: &str) -> Vec<String> {
        self.field(field)
            .replace(['[', ']', ' '], "")
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }

    pub fn modified(&self) -> Result<SystemTime> {
        Ok(fs::metadata(&self.path)?.modified()?)
    }

    pub fn note(&mut self, timestamp: &str, note: &str) {
        if !self.text.lines().any(|line| line.starts_with("## Notes")) {
            self.text.push_str("\n## Notes\n");
        }
        self.text
            .push_str(&format!("\n**{timestamp}**\n\n{note}\n"));
    }

    pub fn save(&self) -> Result<()> {
        let mut temp = temp_file(&self.path, false)?;
        temp.write_all(self.text.as_bytes())?;
        temp.as_file()
            .set_permissions(fs::metadata(&self.path)?.permissions())?;
        temp.persist(&self.path).map_err(|e| e.error)?;
        Ok(())
    }
}
