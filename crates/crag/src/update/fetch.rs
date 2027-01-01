//! Fetching a release. Nothing that comes from here is believed: where it came from
//! says nothing, and what it has to show is checked by [`crag_release`].
//!
//! What a server learns is that somebody at this address has crag, since a request
//! names the program and nothing else: no version, no number of this computer.

use anyhow::{bail, ensure, Context, Result};
use crag_core::Deadline;
use crag_crypto::encoding::hex;
use crag_crypto::Sha256;
use crag_release::{Program, LONGEST};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

/// The longest the file of a program may take.
const PROGRAM: Duration = Duration::from_secs(1800);

fn get(url: &str) -> Result<Option<ureq::Response>> {
    let agent = ureq::AgentBuilder::new()
        .user_agent("crag")
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .timeout_write(Duration::from_secs(10))
        .build();
    match agent.get(url).call() {
        Ok(answer) => Ok(Some(answer)),
        Err(ureq::Error::Status(404, _)) => Ok(None),
        Err(ureq::Error::Status(code, _)) => bail!("{url} answers {code}"),
        // The whole of it can be a line long, with an address in it.
        Err(ureq::Error::Transport(e)) => bail!("{url} cannot be reached: {}", e.kind()),
    }
}

/// One of the small files of a release, or `None` when it has none of that name.
pub fn small(url: &str) -> Result<Option<Vec<u8>>> {
    let Some(answer) = get(url)? else {
        return Ok(None);
    };
    let mut text = Vec::new();
    let most = LONGEST as u64 + 1;
    let read = answer.into_reader().take(most).read_to_end(&mut text);
    read.with_context(|| format!("reading {url}"))?;
    Ok(Some(text))
}

/// Whatever goes through it is counted and hashed.
struct Seen<T> {
    of: T,
    hash: Sha256,
    bytes: u64,
    until: Deadline,
}

impl<T> Seen<T> {
    fn new(of: T, until: Deadline) -> Seen<T> {
        Seen {
            of,
            hash: Sha256::external(),
            bytes: 0,
            until,
        }
    }

    fn take(&mut self, bytes: &[u8]) {
        self.hash.update(bytes);
        self.bytes += bytes.len() as u64;
    }

    fn is(self, bytes: u64, sha256: &str) -> bool {
        self.bytes == bytes && hex(&self.hash.finish()) == sha256
    }
}

impl<T: Read> Read for Seen<T> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.until.passed() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let n = self.of.read(into)?;
        self.take(&into[..n]);
        Ok(n)
    }
}

impl<T: Write> Write for Seen<T> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let n = self.of.write(bytes)?;
        self.take(&bytes[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.of.flush()
    }
}

/// Fetches a program to `to`, unpacked as it comes. What is there afterwards is the
/// program that was signed, to the byte, or nothing. Only then may it be run.
pub fn program(url: &str, program: &Program, to: &Path) -> Result<()> {
    let _ = std::fs::remove_file(to);
    let fetched = fetched(url, program, to);
    if fetched.is_err() {
        let _ = std::fs::remove_file(to);
    }
    fetched
}

fn fetched(url: &str, program: &Program, to: &Path) -> Result<()> {
    let Some(answer) = get(url)? else {
        bail!("{url} is not there");
    };
    let until = Deadline::within(PROGRAM);
    // One byte more than was said would show in the count.
    let packed = answer.into_reader().take(program.size + 1);
    let packed = Seen::new(packed, until);
    let reading = || format!("reading {url}");
    let mut packed = zstd::stream::read::Decoder::new(packed).with_context(reading)?;
    let mut how = std::fs::File::options();
    how.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
    let file = how.open(to);
    let file = file.with_context(|| format!("writing {}", to.display()))?;
    let mut unpacked = Seen::new(file, Deadline::never());
    std::io::copy(
        &mut (&mut packed).take(program.program_size + 1),
        &mut unpacked,
    )
    .with_context(reading)?;
    // What stands behind the program is part of what was signed.
    let mut packed = packed.finish();
    std::io::copy(&mut packed, &mut std::io::sink()).with_context(reading)?;
    let packed = packed.into_inner();
    ensure!(
        packed.is(program.size, &program.sha256),
        "{url} is not the file that was signed"
    );
    unpacked.of.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let may_run = std::fs::Permissions::from_mode(0o755);
        unpacked.of.set_permissions(may_run)?;
    }
    ensure!(
        unpacked.is(program.program_size, &program.program_sha256),
        "{url} does not hold the program that was signed"
    );
    Ok(())
}
