//! `crag core show`: what stands in a core, subject by subject, now or on a date.

use super::*;
use crag_core::record::past;
use crag_core::words::{clip, one_line};

/// How much of a note is shown beside the others.
const SAID: usize = 300;

impl Here<'_> {
    pub(super) fn show(&self, args: &[String]) -> Result<String> {
        let shape = "show <name> [<subject>] [--at <date>]";
        let given = Given::read(args, &["--at"], shape)?;
        let (name, subject) = match given.words[..] {
            [name] => (name, None),
            [name, subject] => (name, Some(subject)),
            _ => bail!("crag core {shape}\n\n{USAGE}"),
        };
        let conn = self.open_to_sign()?;
        let core = self.core(&conn, name)?;
        let name = cores::name_of(&conn, core)?;
        let Some(at) = &given.date else {
            let shown = standing(&conn, core, subject, &|id| Ok(Some(id)))?;
            return Ok(format!("{name}, now\n{shown}"));
        };
        // What waits for a signature is in no copy of a core.
        self.sign(&conn, Scope::Core(core))?;
        let past = past::as_of(&conn, core, at.end_micros())?;
        let number = |id: i64| -> Result<Option<i64>> {
            let signed = record::about(&past.conn, id)?.signed;
            match signed {
                Some(signed) => Ok(record::note_named(&conn, &signed.entry)?),
                None => Ok(None),
            }
        };
        let shown = standing(&past.conn, past.core, subject, &number)?;
        let what = wrapped(
            0,
            "These notes stood then, by the clocks of the computers that signed them. The record \
             does not say whether an agent read one. `crag core prove` makes a page of a note for \
             somebody else.",
        );
        Ok(format!(
            "{name}, as it was on {}\n{shown}\n{what}",
            at.words()
        ))
    }
}

/// Every subject with what stands on it, or one of them with whole notes. `number` is what
/// this ledger calls a note.
fn standing(
    conn: &Connection,
    core: i64,
    only: Option<&str>,
    number: &dyn Fn(i64) -> Result<Option<i64>>,
) -> Result<String> {
    let only = only.map(|only| crag_core::subject::normalise(only).map_err(|why| anyhow!(why)));
    let only = only.transpose()?;
    let mut out = String::new();
    for (project, subject) in past::subjects(conn, core)? {
        if only.as_ref().is_some_and(|only| *only != subject) {
            continue;
        }
        let heads = crag_core::subject::heads(conn, core, Some(&project), &subject)?;
        let of = match project.as_str() {
            "" => String::new(),
            project => format!(", in {}", printable(project)),
        };
        let open = match heads.len() {
            1 => String::new(),
            n => format!(": {n} answers, and nobody has said which holds"),
        };
        writeln!(out, "\n{}{of}{open}", printable(&subject))?;
        for id in heads {
            let story = "SELECT content FROM insights WHERE id = ?1";
            let story: String = conn.query_row(story, [id], |r| r.get(0))?;
            match only {
                Some(_) => story
                    .lines()
                    .try_for_each(|line| writeln!(out, "  {}", printable(line)))?,
                None => out += &wrapped(2, &clip(&one_line(&story), SAID)),
            }
            out += &wrapped(4, &whose(conn, id, number(id)?)?);
        }
    }
    if out.is_empty() {
        return Ok(match only {
            Some(only) => format!("\nNo note stands on {only}.\n"),
            None => "\nNo note stands on a subject.\n".into(),
        });
    }
    let without = past::without_subject(conn, core)?;
    if only.is_none() && without > 0 {
        writeln!(out, "\n{} on no subject.", many(without, "more note"))?;
    }
    Ok(out)
}

/// `#12, saved 2027-03-04 14:05 by josh-laptop for Josh Miller, written by codex`.
fn whose(conn: &Connection, id: i64, number: Option<i64>) -> Result<String> {
    let number = match number {
        Some(number) => format!("#{number}, "),
        None => String::new(),
    };
    let Some(signed) = record::about(conn, id)?.signed else {
        return Ok(format!("{number}not signed yet"));
    };
    let mut out = format!(
        "{number}saved {}",
        minute(signed.saved_at.unwrap_or(signed.at))
    );
    if let Some(label) = &signed.label {
        write!(out, " by {}", printable(label))?;
    }
    if let Some(name) = signed.person.and_then(|person| person.name) {
        write!(out, " for {}", printable(&name))?;
    }
    let agent = signed.says.iter().find(|link| link.kind == "agent");
    if let Some(agent) = agent {
        write!(out, ", written by {}", printable(&agent.name))?;
    }
    Ok(out)
}
