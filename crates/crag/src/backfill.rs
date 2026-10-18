//! `crag backfill <answers.jsonl> [--out results.jsonl] [--url URL]`: submit
//! answers written by an agent that cannot reach crag's tools (a subagent),
//! one `propose` body per line: `{"source_id": N, "section": "<hash>",
//! "verdicts": [...]}`. Every line goes through the daemon's `/propose`, the
//! same door as the MCP tool, so a backfilled check is grounded and
//! admitted exactly as an agent's own would be. One result line per input
//! line, in order: what was admitted, or why it was refused.

use anyhow::{Context, Result};
use std::io::{BufRead, Write};

pub fn run(args: &[String]) -> Result<i32> {
    let Some(input) = args.first().filter(|a| !a.starts_with("--")) else {
        eprintln!("usage: crag backfill <answers.jsonl> [--out results.jsonl] [--url URL]");
        return Ok(2);
    };
    let url = crate::flag(args, "--url").unwrap_or_else(|| crate::DAEMON_URL.to_string());
    let file = std::fs::File::open(input).with_context(|| format!("opening {input}"))?;
    let mut out: Box<dyn Write> = match crate::flag(args, "--out") {
        Some(p) => Box::new(std::fs::File::create(&p).with_context(|| format!("creating {p}"))?),
        None => Box::new(std::io::stdout()),
    };
    let (mut ok, mut refused, mut admitted) = (0usize, 0usize, 0usize);
    for (n, line) in std::io::BufReader::new(file).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let result = match serde_json::from_str::<serde_json::Value>(&line) {
            Err(e) => {
                serde_json::json!({ "line": n + 1, "ok": false, "error": format!("not JSON: {e}") })
            }
            Ok(body) => submit(&url, &body, n + 1),
        };
        if result["ok"].as_bool().unwrap_or(false) {
            ok += 1;
            admitted += result["admitted"].as_array().map_or(0, Vec::len);
        } else {
            refused += 1;
        }
        writeln!(out, "{result}")?;
    }
    eprintln!("backfill: {ok} sections answered ({admitted} checks admitted), {refused} refused");
    Ok(if refused == 0 { 0 } else { 1 })
}

fn submit(url: &str, body: &serde_json::Value, line: usize) -> serde_json::Value {
    let source = body["source_id"].clone();
    let section = body["section"].clone();
    let reply = ureq::post(&format!("{url}/propose"))
        .timeout(std::time::Duration::from_secs(60))
        .send_json(body);
    let v: serde_json::Value = match reply {
        Ok(r) => r
            .into_json()
            .unwrap_or_else(|e| serde_json::json!({ "ok": false, "error": e.to_string() })),
        Err(ureq::Error::Status(_, r)) => r
            .into_json()
            .unwrap_or_else(|e| serde_json::json!({ "ok": false, "error": e.to_string() })),
        Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
    };
    let mut out = serde_json::json!({
        "line": line, "source_id": source, "section": section, "ok": v["ok"],
    });
    for k in [
        "admitted",
        "born_failing",
        "retired",
        "coverage",
        "error",
        "inadequate",
        "missing_statements",
        "reasonless_statements",
        "rejected_lines",
    ] {
        if !v[k].is_null() {
            out[k] = v[k].clone();
        }
    }
    out
}
