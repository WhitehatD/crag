//! `crag check --page`: everything a repository has decided about its files, as one
//! page for somebody who opens a file and types nothing.
//!
//! It is a file and not a website because no server can read the notes. Everything
//! is in it: it has no script, and tells the browser to load nothing and to use no
//! style but its own. The words of a note are somebody else's, and [`text_of`] is the
//! one way they get into it.

use super::compare::Repo;
use super::print::{put_here, signed};
use anyhow::{ensure, Context, Result};
use crag_core::check::{each_once, names, Settings, Who, SETTINGS};
use crag_core::clock::{date, long_date};
use crag_core::paths::slash;
use crag_core::private_file::{self, Guard};
use crag_core::record::{Decision, NamedFile, Topic, Topics};
use crag_core::store::stamp::iso_of_micros;
use crag_core::words::{clip, many, one_line, printable, visible};
use crag_crypto::encoding::base64;
use crag_crypto::Sha256;
use std::path::{Path, PathBuf};

/// What a page is made of.
pub struct Page<'a> {
    pub topics: &'a Topics,
    pub settings: &'a Settings,
    /// What the core is called.
    pub core: &'a str,
    /// What the repository is called in it.
    pub project: &'a str,
    /// Whether the numbers of notes are those of a ledger people use.
    pub is_numbered: bool,
    /// What the reader has to know about the record itself.
    pub remarks: &'a [String],
    /// Now, in microseconds since the epoch.
    pub made: u64,
}

/// How every page starts. A file that starts otherwise is not one, and is not written
/// over.
const START: &str = "<!doctype html>\n<!-- crag check page -->\n";

const STYLE: &str = include_str!("page.css");

/// A crab with both claws raised, as in `assets/logo-mark.svg`.
const MARK: &str = "\
<svg viewBox=\"0 0 16 12\" aria-hidden=\"true\"><path d=\"M0 0h2v2h-2zM4 0h2v2h-2zM10 0h2v2h-2z\
M14 0h2v2h-2zM0 2h6v1h-6zM10 2h6v1h-6zM1 3h4v1h-4zM11 3h4v1h-4zM2 4h2v1h-2zM12 4h2v1h-2z\
M2 5h12v1h-12zM1 6h14v1h-14zM0 7h3v2h-3zM5 7h6v2h-6zM13 7h3v2h-3zM0 9h16v1h-16zM1 10h14v1h-14z\
M1 11h2v1h-2zM4 11h2v1h-2zM10 11h2v1h-2zM13 11h2v1h-2z\"/></svg>";

/// How many files of a note are shown before the rest is folded away.
const FILES: usize = 6;

/// The longest that a note is shown as a headline. The rest of it is under it.
const WORDS: usize = 300;

impl Page<'_> {
    /// Writes the page to `file`, into it when it is a folder, or into `home`. Says
    /// where it is and who can read it.
    pub fn write(&self, file: Option<PathBuf>, home: &Path) -> Result<String> {
        let name = self.file_name();
        let file = match file {
            None => home.join(name),
            Some(folder) if folder.is_dir() => folder.join(name),
            Some(file) => file,
        };
        let shown = slash(&file);
        if file.exists() {
            let there = std::fs::read(&file).with_context(|| format!("reading {shown}"))?;
            ensure!(
                there.starts_with(START.as_bytes()),
                "{shown} is there already and is no page of crag. Give the page another name"
            );
        }
        let guard = private_file::write(&file, &self.html());
        let guard = guard.with_context(|| format!("writing {shown}"))?;
        let (settled, open) = self.counts();
        let decisions = many(settled, "decision");
        let questions = many(open, "open question");
        let what = match (settled, open) {
            (0, 0) => format!("No note about {} names a file yet. The page", self.project),
            (_, 0) => format!("{decisions} about files of {}", self.project),
            (0, _) => format!("{questions} about files of {}", self.project),
            _ => format!(
                "{decisions} and {questions} about files of {}",
                self.project
            ),
        };
        let is = if self.topics.all.len() > 1 {
            "are"
        } else {
            "is"
        };
        let reads = match guard {
            Guard::Itself => "Only this account can read the file.",
            Guard::Folder => "The file is as private as the folder it is in.",
        };
        let mut said = format!(
            "{} {is} in {shown}\nOpen it with a double click. It needs no internet.\n{reads} \
             Whoever you give it to can read everything in it.\n",
            printable(&what)
        );
        let folder = file.parent().and_then(|folder| Repo::open(folder).ok());
        if folder.is_some_and(|repo| !repo.ignores(&shown)) {
            said.push_str("It is inside a git repository. Leave it out of your commits.\n");
        }
        for remark in self.remarks {
            said.push_str(&format!("{remark}\n"));
        }
        Ok(said)
    }

    fn file_name(&self) -> String {
        let is_plain = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        let name: String = self.project.chars().filter(is_plain).take(60).collect();
        match name.trim_matches('.') {
            "" => "crag-decisions.html".into(),
            name => format!("crag-decisions-{name}.html"),
        }
    }

    fn html(&self) -> String {
        let project = text_of(&printable(self.project));
        let mut hash = Sha256::external();
        hash.update(STYLE.as_bytes());
        let style = base64(&hash.finish());
        format!(
            "{START}<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
             <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; \
             style-src 'sha256-{style}'; base-uri 'none'; form-action 'none'\">\n\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
             <meta name=\"color-scheme\" content=\"light dark\">\n\
             <meta name=\"referrer\" content=\"no-referrer\">\n\
             <meta name=\"robots\" content=\"noindex\">\n\
             <title>What was decided about {project}</title>\n<style>{STYLE}</style>\n</head>\n\
             <body>\n<div class=\"page\">\n{}{}{}</div>\n</body>\n</html>\n",
            self.head(&project),
            self.decisions(),
            self.legend(),
        )
    }

    fn open(&self) -> impl Iterator<Item = &Topic> {
        self.topics.all.iter().filter(|topic| is_open(topic))
    }

    /// How much is decided, and how much is still open.
    fn counts(&self) -> (usize, usize) {
        let open = self.open().count();
        (self.topics.all.len() - open, open)
    }

    fn head(&self, project: &str) -> String {
        let (settled, open) = self.counts();
        let stand = if settled == 1 { "stands" } else { "stand" };
        let count = match (settled, open) {
            (0, 0) => "No note names a file yet. A decision is here once it does.".into(),
            (0, _) => String::new(),
            _ => format!("{} {stand}.", many(settled, "decision")),
        };
        let is = if open == 1 { "is" } else { "are" };
        let open = match open {
            0 => String::new(),
            n => format!(" {} {is} still open.", many(n, "question")),
        };
        let count = format!("{count}{open}");
        let left_out = self.topics.without_files;
        let more = if self.topics.all.is_empty() {
            "note"
        } else {
            "more note"
        };
        let (name, them, are) = match left_out {
            1 => ("names", "it", "It is"),
            _ => ("name", "them", "They are"),
        };
        let left_out = match left_out {
            0 => String::new(),
            n => format!(
                "<p class=\"quiet\">{} {name} no file, so no pull request shows {them}. {are} not \
                 here.</p>\n",
                many(n, more)
            ),
        };
        let remarks = self.remarks.iter();
        let remarks: String = remarks
            .map(|remark| format!("<p class=\"quiet\">{}</p>\n", text_of(remark)))
            .collect();
        format!(
            "<header>\n<p class=\"brand\">{MARK}crag</p>\n\
             <h1>What was decided <span>about {project}</span></h1>\n\
             <p class=\"count\">{}</p>\n{left_out}{remarks}\
             <p class=\"quiet\">Made on {} from the notes in {}. It does not change by itself. \
             Ask your agent for a new one.</p>\n\
             <p class=\"keep\">Whoever has this file can read everything in it.</p>\n</header>\n",
            count.trim(),
            long_date(self.made),
            text_of(self.core),
        )
    }

    fn decisions(&self) -> String {
        let topics = |all: &mut dyn Iterator<Item = &Topic>| -> String {
            all.map(|topic| self.topic(topic)).collect()
        };
        let open = topics(&mut self.open());
        let settled = topics(&mut self.topics.all.iter().filter(|topic| !is_open(topic)));
        let mut out = String::from("<main>\n");
        if !open.is_empty() {
            out.push_str(&format!(
                "<section class=\"open\">\n<h2>Still open</h2>\n<p>Nobody has said which of these \
                 answers holds. The next note about it settles that.</p>\n{open}</section>\n"
            ));
        }
        if !settled.is_empty() {
            out.push_str(&format!(
                "<section>\n<h2>Decided</h2>\n{settled}</section>\n"
            ));
        }
        out + "</main>\n"
    }

    fn topic(&self, topic: &Topic) -> String {
        let answers = topic.answers.iter();
        let answers: String = answers.map(|answer| self.note(answer, true)).collect();
        let earlier: Vec<String> = topic
            .earlier
            .iter()
            .map(|earlier| self.note(earlier, false))
            .collect();
        let earlier = match &earlier[..] {
            [] => String::new(),
            [last, before @ ..] => {
                let more = match before.len() {
                    0 => String::new(),
                    n => format!(
                        "<details><summary>{} before that</summary>\n{}</details>\n",
                        many(n, "more note"),
                        before.concat()
                    ),
                };
                format!("<div class=\"earlier\">\n<p>What stood before</p>\n{last}{more}</div>\n")
            }
        };
        let title = match topic.answers.len() {
            1 => String::new(),
            n => format!(
                "<p class=\"asked\">{} to one question</p>\n",
                many(n, "answer")
            ),
        };
        let first = self.first(topic);
        format!("<article class=\"topic\">\n{first}{title}{answers}{earlier}</article>\n")
    }

    /// Who wants to be asked before this changes.
    fn first(&self, topic: &Topic) -> String {
        let askers = topic.askers.iter();
        let who: Vec<Who> = askers.map(|asker| self.settings.who(&asker.name)).collect();
        match who.is_empty() {
            true => String::new(),
            false => format!(
                "<p class=\"first\">Ask {} first</p>\n",
                text_of(&names(&each_once(who.iter())))
            ),
        }
    }

    /// One note: what stands now, or what stood before.
    fn note(&self, decision: &Decision, is_now: bool) -> String {
        let who = decision.writer.as_ref().map(|w| self.settings.who(w));
        let mut parts = vec![who_line(decision, who.as_ref())];
        let headline = decision
            .headline
            .as_deref()
            .filter(|h| !h.trim().is_empty());
        let words = one_line(&visible(headline.unwrap_or(&decision.story)));
        let words = clip(&words, WORDS);
        let shown = text_of(&words);
        parts.push(match is_now {
            true => format!("<h3 dir=\"auto\">{shown}</h3>"),
            false => format!("<h3 dir=\"auto\"><del>{shown}</del></h3>"),
        });
        let story = visible(&decision.story);
        if one_line(&story) != words {
            parts.push(format!(
                "<details><summary>Read the whole note</summary><p class=\"story\" \
                 dir=\"auto\">{}</p></details>",
                text_of(story.trim())
            ));
        }
        if is_now {
            parts.push(files_of(&decision.files));
        }
        let mut said: Vec<String> = put_here(decision, who.as_ref()).into_iter().collect();
        if is_now && decision.are_files_earlier {
            said.push("It names no file. The note before it does.".into());
        }
        let members = &self.topics.members;
        let writer = decision.writer.as_ref();
        let has_left = writer.is_some_and(|writer| self.settings.has_left(writer, members));
        if let (true, true, Some(who)) = (is_now, has_left, &who) {
            said.push(format!("The seat of {} has ended.", who.name));
        }
        if !said.is_empty() {
            parts.push(format!(
                "<p class=\"said\">{}</p>",
                text_of(&said.join(" "))
            ));
        }
        if self.is_numbered {
            parts.push(format!(
                "<p class=\"foot\"><span>Note #{}</span></p>",
                decision.note
            ));
        }
        let class = if is_now { "note now" } else { "note" };
        let parts = parts.iter().filter(|part| !part.is_empty());
        let parts: String = parts.map(|part| format!("{part}\n")).collect();
        format!("<div class=\"{class}\">\n{parts}</div>\n")
    }

    /// What the words beside a name mean. Only those that are on the page.
    fn legend(&self) -> String {
        if self.topics.all.is_empty() {
            return String::new();
        }
        let all = self.topics.all.iter();
        let all = all.flat_map(|topic| topic.answers.iter().chain(&topic.earlier));
        let states: Vec<&str> = all.map(signed).collect();
        let meaning = [
            (
                "Signed",
                "A computer that was let in under that name signed the note.",
            ),
            (
                "Signed later",
                "It was signed like that some time after it was saved.",
            ),
            ("Not signed", "crag cannot be sure who wrote it."),
        ];
        let is_used = |(state, _): &&(&str, &str)| states.contains(state);
        let meaning: String = meaning
            .iter()
            .filter(is_used)
            .map(|(state, means)| format!("<p><b>{state}</b> {means}</p>\n"))
            .collect();
        format!(
            "<footer>\n<p>To change a decision, tell your agent what holds now. It saves a newer \
             note, and the older one moves under it.</p>\n{meaning}<p>Names come from <code>\
             {SETTINGS}</code>. Somebody who is not in it has the name the owner of the notes \
             gave them.</p>\n</footer>\n"
        )
    }
}

fn is_open(topic: &Topic) -> bool {
    topic.answers.len() > 1
}

fn who_line(decision: &Decision, who: Option<&Who>) -> String {
    let mut parts = Vec::new();
    if let Some(who) = who {
        parts.push(format!("<b>{}</b>", text_of(&who.name)));
    }
    parts.push(match decision.saved_at {
        Some(at) => format!(
            "<time datetime=\"{}\">{}</time>",
            date(&iso_of_micros(at)),
            long_date(at)
        ),
        None => "<span>No date</span>".into(),
    });
    let class = if decision.entry.is_some() {
        "seal is"
    } else {
        "seal"
    };
    parts.push(format!(
        "<span class=\"{class}\">{}</span>",
        signed(decision)
    ));
    format!("<p class=\"who\">{}</p>", parts.join(" "))
}

fn files_of(files: &[NamedFile]) -> String {
    let item = |file: &NamedFile| {
        let path = |path: &str| format!("<code>{}</code>", text_of(&one_line(&visible(path))));
        match &file.now {
            Some(now) => format!("<li>{} was {}</li>", path(now), path(&file.path)),
            None => format!("<li>{}</li>", path(&file.path)),
        }
    };
    let mut items: Vec<String> = files.iter().map(item).collect();
    if files.len() > FILES + 1 {
        let rest = items.split_off(FILES);
        items.push(format!(
            "<li><details><summary>{}</summary><ul>{}</ul></details></li>",
            many(rest.len(), "more file"),
            rest.concat()
        ));
    }
    match items.is_empty() {
        true => "<p class=\"said\">It names no file.</p>".into(),
        false => format!(
            "<ul class=\"files\" aria-label=\"Files\">{}</ul>",
            items.concat()
        ),
    }
}

/// `text` for the page, where it shows as it is and does nothing.
fn text_of(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in visible(text).chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_no_markup() {
        let text = "</style><script>alert('x')</script> & <img src=x onerror=\"y\"> \u{202e}!--";
        let shown = text_of(text);
        assert!(
            !shown.contains(['<', '>', '"', '\'', '\u{202e}']),
            "{shown}"
        );
        assert!(shown.starts_with("&lt;/style&gt;&lt;script&gt;alert(&#39;x&#39;)"));
        assert!(shown.contains(" &amp; ") && shown.ends_with(" !--"));
        assert_eq!(text_of("one\n  two"), "one\n  two");
    }
}
