//! The files a command line names.
//!
//! Read off the command as its shell would read it, as far as a file's name
//! needs: quoting, `cd`, and the variables it sets itself. Nothing is guessed:
//! a word is a file's name when that file is on the disk now, and not otherwise.

use super::disk::Disk;
use std::collections::HashMap;

/// The most words of one command that are looked up on the disk.
const LOOKS: usize = 32;

/// How deep text inside a quoted word is read (`bash -c "python -c 'open(...)'"`).
const DEPTH: u8 = 3;

/// The longest word that is taken for a path.
const LONGEST: usize = 400;

/// Whether `path` says where it is by itself: from a root, a drive or a share.
pub fn rooted(path: &str) -> bool {
    path.starts_with(['/', '\\']) || drive(path).is_some()
}

/// The letter of the drive `path` starts with.
fn drive(path: &str) -> Option<char> {
    match path.as_bytes() {
        [letter, b':'] | [letter, b':', b'/' | b'\\', ..] if letter.is_ascii_alphabetic() => {
            Some(*letter as char)
        }
        _ => None,
    }
}

/// `path` whole: from `folder` where it does not say where it is, with forward
/// slashes and no `.`, `..` or doubled slash. The disk is not asked.
pub fn full(path: &str, folder: &str) -> String {
    let path = crate::paths::slash(path);
    let path = match rooted(&path) {
        true => path,
        // `/` already ends in the slash: two of them would name another computer.
        false => match crate::paths::slash(folder).as_str() {
            "/" => format!("/{path}"),
            folder => format!("{folder}/{path}"),
        },
    };
    let path = match path.len() {
        2 if drive(&path).is_some() => format!("{path}/"),
        _ => path,
    };
    let root = match path.as_bytes() {
        [b'/', b'/', ..] => "//",
        [b'/', ..] => "/",
        _ if drive(&path).is_some() => &path[..3],
        _ => "",
    };
    let mut names: Vec<&str> = Vec::new();
    for name in path[root.len()..].split('/') {
        match name {
            "" | "." => {}
            ".." => {
                names.pop();
            }
            _ => names.push(name),
        }
    }
    format!("{root}{}", names.join("/"))
}

/// The files `command` names that are on this machine's disk now, whole, in the
/// order it names them, at most `most`. `folder` is where it was run, `home` what
/// `~` stands for.
///
/// A program it runs is not one of them, and neither is a name with neither a
/// slash nor an extension (`Makefile`): too many words of a command look like one.
pub fn in_command(
    command: &str,
    folder: &str,
    home: Option<&str>,
    disk: &mut Disk,
    most: usize,
) -> Vec<String> {
    let mut read = Reading {
        here: Some(full(folder, "")),
        home,
        set: HashMap::new(),
        disk,
        looks: LOOKS,
        most,
        found: Vec::new(),
    };
    // A tool that was given a path and nothing else.
    if read.keep(command.trim()) {
        return read.found;
    }
    for step in steps(command, false) {
        read.step(&step);
        if read.done() {
            break;
        }
    }
    read.found
}

/// The folder `command` does its work in: where it is run, or where it goes first
/// (`cd`, `git -C`). `None` when it does not say where that is.
pub fn run_in(command: &str, folder: &str, home: Option<&str>) -> Option<String> {
    let mut disk = Disk::default();
    let mut read = Reading {
        here: Some(full(folder, "")),
        home,
        set: HashMap::new(),
        disk: &mut disk,
        looks: 0,
        most: 0,
        found: Vec::new(),
    };
    for step in steps(command, false) {
        let mut words = step.iter().skip_while(|w| assignment(w).is_some());
        match words.next().map(String::as_str) {
            Some("git") if words.next().is_some_and(|w| w == "-C") => {
                let to = words.next().and_then(|to| read.meant(to))?;
                return read.whole(&to);
            }
            Some(program) if !goes(program) => return read.here,
            _ => read.step(&step),
        }
    }
    read.here
}

/// Whether `program` is the shell's word for going to another folder.
fn goes(program: &str) -> bool {
    ["cd", "pushd", "set-location"].contains(&program.to_ascii_lowercase().as_str())
}

/// What a call's arguments, kept as JSON, give for `name`: a string, and not an
/// empty one. They may have been cut short, so it is looked for by its name.
pub fn argument(json: &str, name: &str) -> Option<String> {
    let (_, after) = json.split_once(&format!("\"{name}\":"))?;
    let mut values = serde_json::Deserializer::from_str(after).into_iter::<serde_json::Value>();
    let value = values.next()?.ok()?;
    value.as_str().filter(|v| !v.is_empty()).map(str::to_string)
}

struct Reading<'a> {
    /// The folder a relative path is in; `None` after a `cd` nobody can follow.
    here: Option<String>,
    home: Option<&'a str>,
    /// The variables the command has set.
    set: HashMap<String, String>,
    disk: &'a mut Disk,
    looks: usize,
    most: usize,
    found: Vec<String>,
}

impl Reading<'_> {
    fn done(&self) -> bool {
        self.looks == 0 || self.found.len() >= self.most
    }

    /// One command of the line: what it sets, what it runs, and what it is given.
    fn step(&mut self, words: &[String]) {
        let mut words = words.iter();
        let program = loop {
            let Some(word) = words.next() else { return };
            let Some((name, value)) = assignment(word) else {
                break word;
            };
            if let Some(value) = self.meant(value) {
                self.set.insert(name.to_string(), value);
            }
            self.word(value, DEPTH);
        };
        if goes(program) {
            let to = words.rfind(|w| !w.starts_with('-') && !w.eq_ignore_ascii_case("/d"));
            let to = to.map_or(self.home.map(str::to_string), |w| self.meant(w));
            self.here = to.and_then(|to| self.whole(&to));
            return;
        }
        for word in words {
            self.word(word, DEPTH);
        }
    }

    /// `word` when it is a file, else the files in it.
    fn word(&mut self, word: &str, depth: u8) {
        if self.done() || depth == 0 {
            return;
        }
        if self.meant(word).is_some_and(|w| self.file(&w)) {
            return;
        }
        let inside = |c: char| c.is_whitespace() || "'\"`()[]{},;|&<>=".contains(c);
        if word.contains(inside) {
            for inner in steps(word, true).iter().flatten() {
                self.word(inner, depth - 1);
            }
        }
    }

    /// Keep `word` if it is a file: as it is, without the line it points to
    /// (`a.rs:12`), or without the commit it is of (`HEAD:src/a.rs`).
    fn file(&mut self, word: &str) -> bool {
        let word = word.trim_end_matches(['.', ',', ':', ';']);
        let word = word.strip_prefix('@').unwrap_or(word);
        let after_drive = drive(word).map_or(0, |_| 2);
        let Some(colon) = word[after_drive..].find(':') else {
            return self.keep(word);
        };
        let (before, after) = word.split_at(after_drive + colon);
        let after = &after[1..];
        if after.starts_with(|c: char| c.is_ascii_digit()) {
            return self.keep(before);
        }
        // `host:/etc/hosts` is another machine's, `https://a/b.html` nobody's.
        !rooted(after) && !before.contains(['@', '/', '\\']) && self.keep(after)
    }

    fn keep(&mut self, path: &str) -> bool {
        if !like_a_file(path) {
            return false;
        }
        let Some(path) = self.whole(path) else {
            return false;
        };
        if self.found.contains(&path) {
            return true;
        }
        if self.done() {
            return false;
        }
        self.looks -= 1;
        let is = self.disk.is_file(&path);
        if is && !a_program(&path) {
            self.found.push(path);
        }
        is
    }

    /// `path` from the folder the command stands in; `None` where that is not
    /// known, and for a path only its own shell can place.
    fn whole(&self, path: &str) -> Option<String> {
        if !rooted(path) {
            return Some(full(path, self.here.as_deref()?));
        }
        let on_windows = self.here.as_deref().is_some_and(|h| drive(h).is_some());
        if drive(path).is_some() || !on_windows {
            return Some(full(path, ""));
        }
        // Git Bash writes `C:/a` as `/c/a`.
        match path.as_bytes() {
            [b'/', letter, b'/', ..] if letter.is_ascii_alphabetic() => {
                let drive = letter.to_ascii_uppercase() as char;
                Some(full(&format!("{drive}:{}", &path[2..]), ""))
            }
            _ => None,
        }
    }

    /// `word` with `~` and every variable replaced by what it stands for; `None`
    /// when the command does not say what one stands for.
    fn meant(&self, word: &str) -> Option<String> {
        let mut out = String::new();
        let mut rest = word;
        if let Some(under) = word.strip_prefix('~') {
            if under.is_empty() || under.starts_with(['/', '\\']) {
                out.push_str(self.home?);
                rest = under;
            }
        }
        while let Some((before, after)) = rest.split_once('$') {
            out.push_str(before);
            let (name, left) = match after.strip_prefix('{') {
                Some(braced) => braced.split_once('}')?,
                None => {
                    let of_a_name = |c: char| c == '_' || c.is_ascii_alphanumeric();
                    after.split_at(after.find(|c| !of_a_name(c)).unwrap_or(after.len()))
                }
            };
            match self.set.get(name) {
                Some(value) => out.push_str(value),
                None if name == "HOME" => out.push_str(self.home?),
                None => return None,
            }
            rest = left;
        }
        out.push_str(rest);
        Some(out)
    }
}

/// `NAME=value`.
fn assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    // PowerShell's are `$name = value`, which is not one word.
    let first = name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic());
    let rest = name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric());
    (first && rest).then_some((name, value))
}

/// Whether a word could be a file's name: it says a folder or has an extension,
/// and holds nothing only a shell, an address or a message would.
fn like_a_file(word: &str) -> bool {
    let odd = |c: char| c.is_control() || "*?<>|\"$…".contains(c);
    if word.len() > LONGEST || word.starts_with('-') || word.contains(odd) {
        return false;
    }
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let extension = name
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.contains(|c: char| c.is_ascii_alphabetic()));
    !name.is_empty() && (extension || name.len() < word.len())
}

/// Whether the file is a program: nobody opens one to read what it says.
fn a_program(path: &str) -> bool {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let in_bin = folder.ends_with("/bin") || folder.ends_with("/sbin");
    name.to_ascii_lowercase().ends_with(".exe") || (in_bin && !name.contains('.'))
}

/// A command line as its commands, each as its words, without their quotes. What
/// a shell would have to run is not run. `inside` a word, what a list or an
/// argument is written with parts words too.
fn steps(text: &str, inside: bool) -> Vec<Vec<String>> {
    let mut out = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            // A backslash before anything else is a Windows path's.
            (Some('"'), '\\') if matches!(chars.peek(), Some('"')) => {
                word.get_or_insert_default().extend(chars.next());
            }
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, '\\') if chars.peek().is_some_and(|n| " '\"()&;".contains(*n)) => {
                word.get_or_insert_default().extend(chars.next());
            }
            // The command goes on in the next line.
            (None, '\\') if chars.peek() == Some(&'\n') => {
                chars.next();
            }
            (None, '\n' | ';' | '|' | '&' | '(' | ')' | '`') => {
                out.last_mut().unwrap().extend(word.take());
                out.push(Vec::new());
            }
            (None, c) if c.is_whitespace() || "<>".contains(c) => {
                out.last_mut().unwrap().extend(word.take());
            }
            (None, c) if inside && "[]{},=".contains(c) => {
                out.last_mut().unwrap().extend(word.take());
            }
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    out.last_mut().unwrap().extend(word);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::slash;

    #[test]
    fn a_path_is_whole_on_either_system_whichever_it_is_read_on() {
        for (path, folder, want) in [
            (r"src\a b.rs", r"D:\w\shop", "D:/w/shop/src/a b.rs"),
            ("./src/../lib.rs", "/w/shop/", "/w/shop/lib.rs"),
            ("/w/a.rs", "D:/w", "/w/a.rs"),
            (r"D:\w\\a.rs", "/w", "D:/w/a.rs"),
            (r"\\server\share\a.rs", "/w", "//server/share/a.rs"),
            ("../../../a.rs", "/w", "/a.rs"),
            ("/", "", "/"),
            ("D:", "", "D:/"),
            ("a.rs", "D:", "D:/a.rs"),
            // Where macOS says that `/var` leads.
            ("private/var", "/", "/private/var"),
        ] {
            assert_eq!(full(path, folder), want, "{path}");
        }
        assert!(rooted("D:/a") && rooted(r"C:\a") && rooted("/a") && rooted(r"\\s\a"));
        assert!(!rooted("a/b") && !rooted("a:b") && !rooted("HEAD:/a") && !rooted(""));
    }

    /// A shop with some files, and what `command` names of them, from its folder.
    struct Shop(String);

    impl Shop {
        fn new(tag: &str) -> Shop {
            let dir = std::env::temp_dir().join(format!("crag-named-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for file in [
                "src/refunds.py",
                "src/two words.py",
                "src/[id]/page.tsx",
                "docs/a.md",
                "docs/b.md",
                "docs/c.md",
                "docs/d.md",
                "bin/tool",
                "run.exe",
                "Makefile",
            ] {
                let file = dir.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, "x").unwrap();
            }
            Shop(slash(dir))
        }

        fn named(&self, command: &str) -> Vec<String> {
            let home = format!("{}/docs", self.0);
            let mut disk = Disk::default();
            let command = command.replace("SHOP", &self.0);
            let found = in_command(&command, &self.0, Some(&home), &mut disk, 3);
            let inside = format!("{}/", self.0);
            found
                .iter()
                .map(|f| f.strip_prefix(&inside).unwrap_or(f).to_string())
                .collect()
        }
    }

    impl Drop for Shop {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_command_names_the_files_that_are_there() {
        let shop = Shop::new("there");
        for command in [
            "cat src/refunds.py",
            "cat SHOP/src/refunds.py",
            "sed -n '1,200p' src/refunds.py | head -5",
            "cd src && cat refunds.py",
            "cd /nowhere; cd SHOP/src; wc -l ./refunds.py",
            "(cd src; cat ../src/refunds.py)",
            "grep -n ROUND src/refunds.py:12",
            "git show HEAD:src/refunds.py > /dev/null",
            "git log --follow -- src/refunds.py src/gone.py",
            "tool --config=src/refunds.py -v",
            "curl -d @src/refunds.py https://shop.test/a.html",
            "D=SHOP/src; F=$D/refunds.py; cat \"$F\" ${D}/refunds.py",
            "echo x >src/refunds.py 2>&1",
            "python -c \"print(open('src/refunds.py').read())\"",
            "bash -c 'cat src/refunds.py'",
            "python - <<'E'\nfor f in ['src/refunds.py']:\n  it's(f)\nE",
            "cat \\\n  src/refunds.py",
            "echo see src/refunds.py, then stop.",
            "$(cat src/refunds.py)",
            "SHOP/bin/tool src/refunds.py",
            "timeout 5 SHOP/bin/tool src/refunds.py; run.exe",
        ] {
            assert_eq!(shop.named(command), ["src/refunds.py"], "{command}");
        }
    }

    #[test]
    fn a_name_with_spaces_or_brackets_is_one_name() {
        let shop = Shop::new("spaces");
        for command in [
            "cat 'src/two words.py'",
            "cat \"SHOP/src/two words.py\"",
            r"cat src/two\ words.py",
            "python -c \"open('src/two words.py')\"",
        ] {
            assert_eq!(shop.named(command), ["src/two words.py"], "{command}");
        }
        assert_eq!(shop.named("cat 'src/[id]/page.tsx'"), ["src/[id]/page.tsx"]);
        assert_eq!(shop.named("cat src/[id]/page.tsx"), ["src/[id]/page.tsx"]);
    }

    #[test]
    fn no_more_than_were_asked_for_in_the_order_they_are_named() {
        let shop = Shop::new("most");
        assert_eq!(
            shop.named("cat docs/d.md docs/none.md docs/a.md docs/d.md docs/c.md docs/b.md"),
            ["docs/d.md", "docs/a.md", "docs/c.md"]
        );
        assert_eq!(
            shop.named("diff ~/a.md $HOME/b.md"),
            ["docs/a.md", "docs/b.md"]
        );
        let many = format!("cat {} docs/a.md", "x/y ".repeat(LOOKS));
        assert!(shop.named(&many).is_empty(), "a bound on what is looked up");
    }

    #[test]
    fn a_command_that_names_no_file_names_none() {
        let shop = Shop::new("none");
        for command in [
            "",
            "npm test",
            "ls src docs/",
            "cat src/gone.py",
            "cat src/*.py",
            "make -f Makefile",
            "bin/tool",
            "cat $UNKNOWN/refunds.py",
            "cd $UNKNOWN && cat src/refunds.py",
            "cat //server/share/src/refunds.py",
            r"cat \\server\share\refunds.py",
            "scp ana@host:src/refunds.py /tmp/none/",
            "ssh host cat host:/src/refunds.py",
            "curl https://shop.test/src/refunds.py",
            "echo 1.0.8 'an open quote src/gone.py",
        ] {
            assert!(shop.named(command).is_empty(), "{command}");
        }
    }

    #[test]
    fn a_windows_command_is_read_the_same_everywhere() {
        // Nothing is looked up: what is asked of the disk is what is tested.
        let mut disk = Disk::default();
        let mut read = |here: &str, path: &str| {
            Reading {
                here: Some(here.into()),
                home: None,
                set: HashMap::new(),
                disk: &mut disk,
                looks: 0,
                most: 0,
                found: Vec::new(),
            }
            .whole(path)
        };
        assert_eq!(
            read("D:/w", "/c/Users/a.rs").as_deref(),
            Some("C:/Users/a.rs")
        );
        assert_eq!(
            read("D:/w", r"C:\Users\a.rs").as_deref(),
            Some("C:/Users/a.rs")
        );
        assert_eq!(read("D:/w", r"src\a.rs").as_deref(), Some("D:/w/src/a.rs"));
        // Git Bash's own `/tmp` is a folder only it knows.
        assert_eq!(read("D:/w", "/tmp/a.rs"), None);
        assert_eq!(read("/w", "/c/a.rs").as_deref(), Some("/c/a.rs"));
        assert_eq!(
            steps(r#"type "D:\w\a b.rs" C:\w\c.rs"#, false),
            [["type", r"D:\w\a b.rs", r"C:\w\c.rs"]]
        );
    }
}
