use crate::{Result, fail};
use std::path::Path;

#[cfg(not(target_os = "linux"))]
pub fn run(_: Option<&Path>, _: Option<&str>, _: bool) -> Result<()> {
    fail(
        "in-place update is available on Linux only; download the new Windows archive and replace tk.exe when it is not running",
    )
}

#[cfg(target_os = "linux")]
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    process::{Command, Stdio},
};

#[cfg(target_os = "linux")]
pub fn run(artifact: Option<&Path>, checksum: Option<&str>, json: bool) -> Result<()> {
    let (Some(artifact), Some(checksum)) = (artifact, checksum) else {
        return fail(
            "no published ticketz update channel; rebuild from source or supply a trusted ticketz build of tk with --from PATH --sha256 HASH",
        );
    };
    if checksum.len() != 64 || !checksum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return fail("expected a 64-digit SHA-256 checksum");
    }
    let target = env::current_exe()?.canonicalize()?;
    if !fs::metadata(artifact)?.is_file() {
        return fail("update artifact must be a regular file");
    }
    let mut source = File::open(artifact)?;
    let mut magic = [0; 4];
    source.read_exact(&mut magic)?;
    if &magic != b"\x7fELF" {
        return fail("expected a Linux tk executable");
    }
    let mut staged = tempfile::Builder::new()
        .prefix(".ticketz-update-")
        .tempfile_in(
            target
                .parent()
                .ok_or("cannot locate the executable directory")?,
        )?;
    staged.write_all(&magic)?;
    io::copy(&mut source, &mut staged)?;
    let digest = Command::new("sha256sum")
        .arg("--")
        .arg(staged.path())
        .stdin(Stdio::null())
        .output()?;
    if !digest.status.success() {
        return fail("sha256sum could not verify the artifact");
    }
    let digest = digest
        .stdout
        .get(..64)
        .and_then(|bytes| std::str::from_utf8(bytes).ok());
    if !digest.is_some_and(|digest| digest.eq_ignore_ascii_case(checksum)) {
        return fail("update artifact checksum does not match; executable unchanged");
    }
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(
            fs::metadata(&target)?.permissions().mode() & 0o777,
        ))?;
    staged.as_file().sync_all()?;
    staged.persist(&target).map_err(|e| e.error)?;
    if json {
        return super::print_json(&serde_json::json!({"updated":target}));
    }
    println!("Updated {}", target.display());
    Ok(())
}
