//! One JSON value per line, read as a stream: a session's file can be over a
//! hundred megabytes and one line of it several. Compressed files (zstd) are
//! read the same way.

use super::Readout;
use anyhow::{Context, Result};
use ruzstd::decoding::{FrameDecoder, StreamingDecoder};
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

/// The longest line that is read. A longer one is pictures or a dump: it is
/// counted as broken, never held in memory.
pub const LINE_MAX: usize = 32 * 1024 * 1024;

const BUFFER: usize = 256 * 1024;

/// `path` opened for reading, decompressed when its name ends in `.zst`.
pub fn open(path: &Path) -> Result<Box<dyn BufRead>> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let file = BufReader::with_capacity(BUFFER, file);
    if path.extension().is_some_and(|e| e == "zst") {
        let frames = Frames(Some(Frame::Between(file)));
        return Ok(Box::new(BufReader::with_capacity(BUFFER, frames)));
    }
    Ok(Box::new(file))
}

/// A zstd file as the bytes in it: one frame after another, since a file
/// added to after it was compressed has more than one.
struct Frames(Option<Frame>);

enum Frame {
    Between(BufReader<File>),
    In(Box<StreamingDecoder<BufReader<File>, FrameDecoder>>),
}

impl Read for Frames {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            match self.0.take() {
                None => return Ok(0),
                Some(Frame::Between(mut file)) => {
                    if file.fill_buf()?.is_empty() {
                        return Ok(0);
                    }
                    let frame = StreamingDecoder::new(file)
                        .map_err(|e| std::io::Error::other(e.to_string()))?;
                    self.0 = Some(Frame::In(Box::new(frame)));
                }
                Some(Frame::In(mut frame)) => {
                    let n = frame.read(buf)?;
                    if n > 0 {
                        self.0 = Some(Frame::In(frame));
                        return Ok(n);
                    }
                    self.0 = Some(Frame::Between(frame.into_inner()));
                }
            }
        }
    }
}

/// Every line of `path` parsed, given to `each` with its number from 0.
/// Split on `\n` only: text holds other line separators unescaped. A line
/// that is not JSON is counted; one `skip` accepts is passed unparsed.
pub fn each(
    path: &Path,
    skip: &dyn Fn(&[u8]) -> bool,
    each: &mut dyn FnMut(usize, Value) -> Result<()>,
) -> Result<Readout> {
    let mut from = open(path)?;
    let mut got = Readout::default();
    let mut line = Vec::new();
    for n in 0.. {
        line.clear();
        match Read::take(&mut from, LINE_MAX as u64).read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            // The rest of a damaged file cannot be read; what came before
            // stands.
            Err(_) => {
                got.broken += 1;
                break;
            }
        }
        if line.len() == LINE_MAX && line.last() != Some(&b'\n') {
            got.broken += 1;
            pass_line(&mut *from);
            continue;
        }
        let bytes = whole(&line);
        if bytes.is_empty() || skip(bytes) {
            continue;
        }
        match serde_json::from_slice::<Value>(bytes) {
            Ok(v) => {
                got.records += 1;
                each(n, v)?;
            }
            Err(_) => got.broken += 1,
        }
    }
    Ok(got)
}

/// A line without the zero bytes a write torn by a crash leaves before it.
fn whole(line: &[u8]) -> &[u8] {
    let start = line.iter().position(|b| *b != 0).unwrap_or(line.len());
    line[start..].trim_ascii()
}

/// Read past the rest of an overlong line.
fn pass_line(from: &mut dyn BufRead) {
    loop {
        let (used, end) = match from.fill_buf() {
            Ok([]) | Err(_) => return,
            Ok(b) => match b.iter().position(|c| *c == b'\n') {
                Some(i) => (i + 1, true),
                None => (b.len(), false),
            },
        };
        from.consume(used);
        if end {
            return;
        }
    }
}

/// The object a session's file starts with: the whole of a `.json` file, which
/// is one object over many lines, any of which may be a value by itself; the
/// first line of any other. `Null` where there is none.
pub fn first(path: &Path) -> Value {
    let v = if path.extension().is_some_and(|e| e == "json") {
        json(path)
    } else {
        head(path, 1).pop()
    };
    v.filter(Value::is_object).unwrap_or(Value::Null)
}

/// The first `n` lines of `path` that are objects, for a look at what it is.
pub fn head(path: &Path, n: usize) -> Vec<Value> {
    let Ok(from) = open(path) else {
        return Vec::new();
    };
    let mut from = from.take(1024 * 1024);
    let mut out = Vec::new();
    let mut line = Vec::new();
    while out.len() < n {
        line.clear();
        match from.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        match serde_json::from_slice::<Value>(whole(&line)) {
            Ok(v) if v.is_object() => out.push(v),
            _ => {}
        }
    }
    out
}

/// A whole file as one JSON value, when it is one.
pub fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The start of a text file an agent moved a long result into: far more
/// than crag keeps, so what is cut is cut by crag's own cap.
pub fn spilled(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(4 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}
