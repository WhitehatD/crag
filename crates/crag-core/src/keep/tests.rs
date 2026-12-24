use super::*;

const HOUR: u64 = 3_600_000_000;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crag-keep-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    PathBuf::from(names::text_of(&dir.canonicalize().unwrap()))
}

fn at(iso: &str) -> u64 {
    stamp::parse_iso_micros(iso).unwrap()
}

/// The rules of a computer with these folders on its list and this home folder.
fn listing(home: &str, folders: &[&str]) -> Rules {
    let folders = folders.iter().map(|path| Folder::named(*path));
    let kept = Kept {
        folders: folders.collect(),
        ..Kept::default()
    };
    Rules::of(Ok(kept), &Path::new(home).join(".crag"))
}

fn stands(rules: &Rules, place: impl AsRef<Path>) -> bool {
    let places = [place.as_ref().to_path_buf()];
    rules
        .may(&Moment {
            places: &places,
            ..Moment::default()
        })
        .is_err()
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=crag", "-c", "user.email=crag@test"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// A second name for the folder `to`. Windows lets everybody make a junction, and
/// not everybody a symbolic link.
fn link(to: &Path, name: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, name).unwrap();
    #[cfg(windows)]
    {
        let native = |p: &Path| p.to_string_lossy().replace('/', "\\");
        let done = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &native(name), &native(to)])
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }
}

#[test]
fn a_folder_is_left_alone_with_everything_in_it_and_nothing_beside_it() {
    let rules = listing("C:/Users/emily", &["D:/clients/acme", "/srv/taxes"]);
    for place in [
        "D:/clients/acme",
        "D:/clients/acme/",
        r"D:\clients\acme",
        r"D:\clients\acme\src\deep",
        "d:/CLIENTS/Acme/src",
        r"\\?\D:\clients\acme\src",
        "//?/D:/clients/acme/src",
        "D:/clients//acme",
        "D:/clients/other/../acme/src",
        "/srv/taxes/2026",
    ] {
        assert!(stands(&rules, place), "{place}");
    }
    for place in [
        "D:/clients",
        "D:/clients/acme-2",
        "D:/clients/acme2",
        "D:/clients/acme.old",
        "D:/clients/big/acme",
        "D:/clients/acme/../beta",
        "E:/clients/acme",
        "/srv",
        "/srv/taxes-old",
    ] {
        assert!(!stands(&rules, place), "{place}");
    }
}

#[test]
fn a_whole_drive_and_a_share_can_be_left_alone_too() {
    let rules = listing("C:/Users/emily", &["E:/", r"\\office\legal"]);
    assert!(stands(&rules, "E:/anything/at/all") && stands(&rules, "e:\\"));
    assert!(stands(&rules, r"\\OFFICE\legal\cases"));
    assert!(stands(&rules, r"\\?\UNC\office\legal\cases"));
    assert!(stands(&rules, "//?/unc/office/legal/cases"));
    assert!(!stands(&rules, "D:/anything") && !stands(&rules, r"\\office\public"));
    assert!(!stands(&rules, "/office/legal"), "a folder is not a share");
}

#[test]
fn a_link_to_a_folder_and_a_link_out_of_one_are_followed() {
    let dir = scratch("links");
    let acme = dir.join("clients/acme");
    std::fs::create_dir_all(acme.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("work")).unwrap();
    link(&acme, &dir.join("shortcut"));
    link(&acme.join("src"), &dir.join("work/acme-src"));

    // Listed by its own name, and reached by another.
    let own = Folder::at(&acme).unwrap();
    assert_eq!(own.link, None);
    let by_way = Folder::at(&dir.join("work/../clients/acme")).unwrap();
    assert_eq!(by_way, own, "a way there is no other name");
    let rules = Rules::only(&own, &dir.join(".crag"));
    for place in ["shortcut", "shortcut/src", "work/acme-src"] {
        assert!(stands(&rules, dir.join(place)), "{place}");
    }
    assert!(!stands(&rules, dir.join("work")));

    // Listed by the link, it is left alone by both names, also once the link is
    // gone or leads elsewhere.
    let linked = Folder::at(&dir.join("shortcut")).unwrap();
    assert!(linked.link.is_some());
    let rules = Rules::only(&linked, &dir.join(".crag"));
    assert!(stands(&rules, &acme) && stands(&rules, dir.join("shortcut/src")));
    std::fs::remove_dir(dir.join("shortcut"))
        .or_else(|_| std::fs::remove_file(dir.join("shortcut")))
        .unwrap();
    assert!(stands(&rules, dir.join("shortcut/src")) && stands(&rules, &acme));

    assert!(Folder::at(&dir.join("no such folder")).is_err());
}

/// A person who gives a folder another name does not think of crag.
#[test]
fn a_folder_that_was_moved_is_left_alone_where_it_is_now() {
    let dir = scratch("moved");
    let acme = dir.join("clients/acme");
    std::fs::create_dir_all(acme.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("archive/work")).unwrap();
    let folder = Folder::at(&acme).unwrap();
    // Not every disk says when a folder was made.
    if folder.id.is_none() {
        return;
    }
    let crag = dir.join(".crag");
    change(&crag, |kept| kept.add_folder(folder)).unwrap();
    std::fs::rename(&acme, dir.join("archive/acme-2026")).unwrap();
    let there = dir.join("archive/acme-2026/src");
    let rules = load(&crag);
    assert!(stands(&rules, &there) && stands(&rules, acme.join("src")));
    assert!(!stands(&rules, dir.join("archive/work")));
    assert!(runs(
        &rules,
        &names::text_of(&dir.join("archive/work")),
        "cat ../acme-2026/src/a.txt"
    ));
    assert_eq!(
        rules.keeps_out_of(&there),
        Some(Why::Folder(names::text_of(&acme)))
    );
    // Another one in its old place, and the old one is no longer looked for.
    std::fs::create_dir_all(&acme).unwrap();
    assert!(stands(&load(&crag), &acme) && !stands(&load(&crag), &there));
}

#[cfg(windows)]
#[test]
fn a_folder_is_the_same_in_any_letter_case_and_by_its_short_name() {
    let dir = scratch("case");
    let acme = dir.join("Clients of Emily/Acme");
    std::fs::create_dir_all(&acme).unwrap();
    let upper = acme.to_string_lossy().to_uppercase();
    let listed = Folder::at(Path::new(&upper)).unwrap();
    let rules = Rules::only(&listed, &dir.join(".crag"));
    for place in [acme.to_string_lossy().to_lowercase(), upper] {
        assert!(stands(&rules, &place), "{place}");
    }
    assert!(stands(&rules, dir.join("CLIENT~1/Acme")) || !dir.join("CLIENT~1").exists());
}

#[test]
fn a_worktree_of_a_repository_is_left_alone_with_it() {
    let dir = scratch("worktree");
    let repo = dir.join("clients/acme");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("a.txt"), "x").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let tree = dir.join("elsewhere/acme-fix");
    git(&repo, &["worktree", "add", "-q", &tree.to_string_lossy()]);
    std::fs::create_dir_all(tree.join("src")).unwrap();

    let nothing = listing(&dir.to_string_lossy(), &[]);
    assert!(!stands(&nothing, tree.join("src")));
    let rules = Rules::only(&Folder::at(&repo).unwrap(), &dir.join(".crag"));
    assert!(stands(&rules, tree.join("src")));
    // A marker that nobody committed counts for the worktrees as well.
    std::fs::create_dir_all(repo.join(".crag")).unwrap();
    std::fs::write(repo.join(MARKER), "").unwrap();
    assert!(stands(&nothing, tree.join("src")));
}

#[test]
fn a_repository_can_carry_the_rule_and_every_copy_of_it_has_it() {
    let dir = scratch("marker");
    let repo = dir.join("site");
    std::fs::create_dir_all(repo.join(".crag")).unwrap();
    std::fs::create_dir_all(repo.join("src/deep")).unwrap();
    std::fs::write(repo.join("src/a.txt"), "x").unwrap();
    git(&repo, &["init", "-q"]);
    let rules = listing(&dir.to_string_lossy(), &[]);
    assert!(!stands(&rules, &repo));
    std::fs::write(repo.join(MARKER), "").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "keep crag out"]);
    git(&dir, &["clone", "-q", "site", "copy"]);

    for place in ["site", "site/src/deep", "copy", "copy/src"] {
        assert!(stands(&rules, dir.join(place)), "{place}");
    }
    assert!(!stands(&rules, &dir));
    let places = [dir.join("copy/src")];
    let why = rules.may(&Moment {
        places: &places,
        ..Moment::default()
    });
    let marker = format!("{}/copy/{MARKER}", dir.display()).replace('\\', "/");
    assert_eq!(why, Err(Why::Marked(marker)));
}

/// One moment outside every folder that is left alone, with these words.
fn says(rules: &Rules, stands: &str, said: Said) -> bool {
    let places = [PathBuf::from(stands)];
    rules
        .may(&Moment {
            places: &places,
            said,
            ..Moment::default()
        })
        .is_err()
}

fn runs(rules: &Rules, stands: &str, command: &str) -> bool {
    let said = Said {
        command,
        ..Said::default()
    };
    says(rules, stands, said)
}

fn prints(rules: &Rules, stands: &str, text: &str) -> bool {
    let said = Said {
        text,
        ..Said::default()
    };
    says(rules, stands, said)
}

#[test]
fn a_command_that_goes_into_a_folder_from_elsewhere_is_found() {
    let rules = listing(
        "C:/Users/emily",
        &["D:/clients/acme", "C:/Users/emily/My Taxes", "D:/work/docs"],
    );
    for command in [
        "cat D:/clients/acme/notes.txt",
        r"type D:\clients\acme\notes.txt",
        "cat ../clients/acme/notes.txt",
        "cat \"../clients/acme/notes.txt\"",
        "cd ../clients && cat acme/notes.txt",
        "cd ..; cat clients/acme/notes.txt",
        "cd /d D:\\clients && type acme\\notes.txt",
        "pushd ../clients; ls acme",
        "git -C ../clients/acme log",
        "git -C ../clients log -- acme/a.txt",
        "rg key --glob=D:/clients/acme/**",
        "cat D:/clients/*/notes.txt",
        "cat ../clients/ac?e/notes.txt",
        "cat /d/clients/acme/notes.txt",
        "cat /mnt/d/clients/acme/notes.txt",
        "cat ~/\"My Taxes\"/2026.csv",
        "cat ~/My\\ Taxes/2026.csv",
        "cat $HOME/My\\ Taxes/2026.csv",
        "Get-Content \"$env:USERPROFILE\\My Taxes\\2026.csv\"",
        "cat \"$USERPROFILE/My Taxes/2026.csv\"",
        "python - <<'E'\nopen('D:/clients/acme/x').read()\nE",
        "curl file:///D:/clients/acme/x",
        "ls docs",
        "cat ./docs/a.md",
        "scp D:/clients/ACME/x host:/tmp",
        "tar xf a.tgz -C D:/clients/acme",
        "echo see D:/clients/acme.",
    ] {
        assert!(runs(&rules, "D:/work", command), "{command}");
    }
    for command in [
        "cargo test",
        "cat D:/clients/acme-2/notes.txt",
        "cat ../clients/beta/notes.txt",
        "ls D:/clients",
        "cat D:/clients/*.txt",
        "cat docs-old/a.md",
        "cat my/docs/a.md",
        "curl https://github.com/clients/acme/docs",
        "cat ~/taxes.csv",
        "echo acme",
        "a:\u{e9} ../\u{e9}:\u{e9}",
    ] {
        assert!(!runs(&rules, "D:/work", command), "{command}");
    }
}

/// The ways a shell can write the name of a folder without writing it out, and the
/// address of one.
#[test]
fn a_name_in_braces_brackets_or_an_address_is_found() {
    let rules = listing(
        "/home/emily",
        &[
            "/srv/clients/acme",
            "/srv/clients/big acme",
            "/srv/caf\u{e9}",
        ],
    );
    for command in [
        "cat ../clients/{beta,acme}/x.txt",
        "cat ../{clients/{beta,acme},docs}/x.txt",
        "cat ../clients/[a]cme/x.txt",
        "cat ../clients/[!b]cme/x.txt",
        "cat ../clients/[A-C]cm[[:alpha:]]/x.txt",
        "cat ../clients/ac{l..n}e/x.txt",
        "cat ../clients/big\\ acme/x.txt",
        "cat \"../clients\"/big\\ acme/x.txt",
        "cat --from=../clients/acme/x.txt",
        "curl file:///srv/clients/big%20acme/x.txt",
        "curl FILE://localhost/srv/clients/acme/x.txt",
        "git show 'HEAD:../clients/big acme/x.txt'",
        "ls ../clients/{a,b,c,d}{1,2,3,4,5}{6,7,8,9,0}/x",
    ] {
        assert!(runs(&rules, "/srv/work", command), "{command}");
    }
    for command in [
        "cat ../clients/{beta,gamma}/x.txt",
        "cat ../clients/[b]cme/x.txt",
        "cat ../clients/[!a]cme/x.txt",
        "echo ${acme} {acme} [acme]",
        "cat 'app/[id]/page.tsx'",
        "awk '{print $1}' a.txt",
        "curl https://acme.com/srv/clients/big%20acme",
    ] {
        assert!(!runs(&rules, "/srv/work", command), "{command}");
    }
    let asks = |value: &str| {
        let values = [value.to_string()];
        let said = Said {
            values: &values,
            ..Said::default()
        };
        says(&rules, "/srv/work", said)
    };
    assert!(asks("file:///srv/clients/big%20acme/x.txt"));
    assert!(asks("../clients/{beta,acme}/**/*.md"));
    assert!(!asks("file:///srv/clients/big%20beta/x.txt"));
    // git writes the bytes of a letter as numbers.
    assert!(prints(&rules, "/srv", r#" M "caf\303\251/a.txt""#));
    assert!(prints(&rules, "/srv", r#"+++ "b/caf\303\251/a.txt""#));
    assert!(!prints(&rules, "/srv", r#" M "caf\303\250/a.txt""#));
}

#[test]
fn a_share_is_found_in_a_command_and_in_an_address() {
    let rules = listing("C:/Users/emily", &[r"\\office\legal"]);
    for command in [
        r"type \\office\legal\x.txt",
        r"cd \\OFFICE\legal && dir",
        "curl file://office/legal/x.txt",
        "cat //office/legal/x.txt",
    ] {
        assert!(runs(&rules, "D:/work", command), "{command}");
    }
    assert!(!runs(&rules, "D:/work", r"type \\office\public\x.txt"));
    assert_eq!(
        folder_of_uri("file://office/legal/a%20b").unwrap(),
        Path::new("//office/legal/a b")
    );
    assert_eq!(
        folder_of_uri("file:///d%3A/work").unwrap(),
        Path::new("d:/work")
    );
    assert_eq!(
        folder_of_uri("file:///home/emily").unwrap(),
        Path::new("/home/emily")
    );
    assert_eq!(folder_of_uri("https://crag.sh/x"), None);
}

/// Cursor names the folder it has open on Windows the way an address does.
#[test]
fn a_drive_with_a_slash_before_it_is_the_same_place() {
    let rules = listing("C:/Users/emily", &["C:/Users/emily/clients/acme"]);
    for place in [
        "/c:/Users/emily/clients/acme",
        "/C:/Users/emily/clients/acme/src",
        r"/c:\Users\emily\clients\acme",
        "/c/Users/emily/clients/acme/src",
    ] {
        assert!(stands(&rules, place), "{place}");
        let places = [PathBuf::from(place)];
        let look = Past::of_record(&rules);
        let m = Moment {
            places: &places,
            ..Moment::default()
        };
        assert!(look.may_alone(&m).is_err(), "{place}, in the record");
    }
    assert!(!stands(&rules, "/c:/Users/emily/clients/acme-2"));
    assert!(runs(&rules, "/c:/Users/emily", "cat clients/acme/x"));
    assert!(prints(
        &rules,
        "/c:/Users/emily/work",
        "/c:/Users/emily/clients/acme/x: 12"
    ));
}

#[test]
fn what_is_printed_typed_or_answered_counts_only_with_a_path_in_it() {
    let rules = listing("/home/emily", &["/home/emily/clients/acme", "/work/docs"]);
    for text in [
        "docs/plan.md:12: the price is 40",
        "./docs/plan.md",
        "/work/docs/plan.md",
        "look at ~/clients/acme/notes.txt please",
        "the notes are in /home/emily/clients/acme.",
        "a\nb /home/emily/clients/acme\nc",
        "../home/emily/clients/acme/x",
        "read @docs/plan.md and @../work/docs/b.md",
        "\u{1b}[35mdocs/plan.md\u{1b}[m\u{1b}[36m:\u{1b}[m12",
        "\u{1b}[1;32m../work/docs/plan.md\u{1b}[0m",
    ] {
        assert!(prints(&rules, "/work", text), "{text}");
    }
    for text in [
        "the docs say so",
        "read the docs.",
        "https://example.com/docs/plan.md",
        "src/docs/plan.md",
        "acme is a client",
        "clients/acme",
        "emily@example.com/docs is an address",
        "",
    ] {
        assert!(!prints(&rules, "/work", text), "{text}");
    }
}

#[test]
fn the_arguments_of_any_tool_are_looked_at() {
    let dir = scratch("arguments");
    std::fs::create_dir_all(dir.join("clients/acme")).unwrap();
    let base = names::text_of(&dir);
    let rules = listing("/home/emily", &[&format!("{base}/clients/acme")]);
    let asks = |values: &[&str]| {
        let values: Vec<String> = values.iter().map(|v| v.to_string()).collect();
        let said = Said {
            values: &values,
            ..Said::default()
        };
        says(&rules, &format!("{base}/clients"), said)
    };
    assert!(asks(&["acme"]), "a folder, as `ls` is given one");
    assert!(asks(&["key", "acme/**/*.md"]));
    assert!(asks(&[&format!("{base}/clients/acme/x.txt")]));
    // Where a tool is told to work, and what it is told there.
    let said = |command, values: &[String]| {
        let said = Said {
            command,
            values,
            text: "",
        };
        says(&rules, "/elsewhere", said)
    };
    let workdir = [format!("{base}/clients")];
    assert!(said("cat acme/x.txt", &workdir));
    assert!(!said("cat beta/x.txt", &workdir));
    // The text of a file is no path, whatever words it has.
    assert!(!asks(&["We work for acme now.\nThat is all."]));
}

#[test]
fn a_marker_is_found_from_outside_and_a_share_is_never_asked() {
    let dir = scratch("marked-outside");
    std::fs::create_dir_all(dir.join("site/.crag")).unwrap();
    std::fs::create_dir_all(dir.join("work")).unwrap();
    std::fs::write(dir.join("site").join(MARKER), "").unwrap();
    std::fs::write(dir.join("site/key.txt"), "x").unwrap();
    link(&dir.join("site"), &dir.join("work/linked"));
    let base = names::text_of(&dir);
    let rules = listing(&base, &[]);
    let work = format!("{base}/work");
    for command in [
        "cat ../site/key.txt",
        "cd .. && ls site",
        "ls linked",
        "cat linked/key.txt",
        "touch ../site/new/file.txt",
    ] {
        assert!(runs(&rules, &work, command), "{command}");
    }
    assert!(prints(&rules, &work, "../site/key.txt:1: x"));
    assert!(!runs(&rules, &work, "cat key.txt"));
    // Reading this must not make the computer talk to a host it names.
    let started = std::time::Instant::now();
    assert!(!prints(&rules, &work, r"see \\198.51.100.7\share\x.txt"));
    assert!(!runs(&rules, &work, r"type \\198.51.100.7\share\x.txt"));
    assert!(started.elapsed() < Duration::from_secs(1));
}

/// git shows a file with `a/` and `b/` before its name, from the top of the repository.
#[test]
fn what_git_shows_of_a_folder_inside_a_repository_is_found() {
    let dir = scratch("diff");
    for kind in ["listed", "marked"] {
        let top = dir.join(kind);
        for name in ["private", "pri vate", "app"] {
            std::fs::create_dir_all(top.join(name)).unwrap();
            std::fs::write(top.join(name).join("key.txt"), "one\n").unwrap();
        }
        git(&top, &["init", "-q"]);
        git(&top, &["add", "."]);
        git(&top, &["commit", "-q", "-m", "first"]);
        let rules = match kind {
            "listed" => {
                let folders = ["private", "pri vate"].map(|n| names::text_of(&top.join(n)));
                listing("/home/emily", &[&folders[0], &folders[1]])
            }
            _ => {
                for name in ["private", "pri vate"] {
                    std::fs::create_dir_all(top.join(name).join(".crag")).unwrap();
                    std::fs::write(top.join(name).join(MARKER), "").unwrap();
                }
                listing("/home/emily", &[])
            }
        };
        let shows = |args: &[&str], from: &str| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(top.join(from))
                .output()
                .unwrap();
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(text.contains("key.txt"), "{args:?}: {text}");
            let command = format!("git {}", args.join(" "));
            let said = Said {
                command: &command,
                text: &text,
                ..Said::default()
            };
            says(&rules, &names::text_of(&top.join(from)), said)
        };
        for name in ["private", "pri vate"] {
            std::fs::write(top.join(name).join("key.txt"), "two\n").unwrap();
            for args in [&["diff"][..], &["diff", "--stat"], &["diff", "--no-prefix"]] {
                for from in [".", "app"] {
                    assert!(shows(args, from), "{kind}, {name}, from {from}: {args:?}");
                }
            }
            git(&top, &["commit", "-qam", "second"]);
            for args in [
                &["show"][..],
                &["log", "-p", "-1"],
                &["log", "--name-only", "-1"],
            ] {
                assert!(shows(args, "app"), "{kind}, {name}: {args:?}");
            }
            let command = format!("git show 'HEAD:{name}/key.txt'");
            assert!(
                runs(&rules, &names::text_of(&top.join("app")), &command),
                "{kind}: {command}"
            );
        }
        std::fs::write(top.join("app/key.txt"), "two\n").unwrap();
        assert!(!shows(&["diff"], "."), "{kind}: nothing private is in it");
    }
}

#[test]
fn a_repository_with_the_file_is_found_by_a_pattern_a_space_and_among_many() {
    let dir = scratch("marked-many");
    for n in 0..230 {
        std::fs::create_dir_all(dir.join(format!("a{n:03}"))).unwrap();
    }
    for site in ["zz-site", "My Site"] {
        std::fs::create_dir_all(dir.join(site).join(".crag")).unwrap();
        std::fs::create_dir_all(dir.join(site).join("docs/v1")).unwrap();
        std::fs::write(dir.join(site).join(MARKER), "").unwrap();
    }
    std::fs::create_dir_all(dir.join("work")).unwrap();
    let base = names::text_of(&dir);
    let rules = listing("/home/emily", &[]);
    for command in [
        "cat zz*/x.txt",
        "cat zz-site/*.txt",
        "head -5 zz-site/*.txt | tail -1",
        "cat z?-site/docs/x.txt",
        "cat */docs/x.txt",
        "cat [z]z-site/x.txt",
        "cat {a001,zz-site}/x.txt",
        "cat **/x.txt",
        "cat My\\ Site/x.txt",
        "cat 'My Site'/x.txt",
        "cat My*/docs/*.txt",
    ] {
        assert!(runs(&rules, &base, command), "{command}");
    }
    for command in [
        "cat a0*/x.txt",
        "cat */none/x.txt",
        "ls a?01",
        "rg -g '**/*.rs' token",
    ] {
        assert!(
            !runs(&rules, &base, command) || command.starts_with("cat */"),
            "{command}"
        );
    }
    let many: String = (0..230)
        .map(|n| format!("a{n:03}/x.txt:1:token\n"))
        .collect();
    assert!(!prints(&rules, &base, &many));
    assert!(prints(
        &rules,
        &base,
        &(many.clone() + "zz-site/x.txt:1:the key is 12\n")
    ));
    let work = format!("{base}/work");
    for text in [
        "My Site/x.txt",
        "see ../My Site/docs/v1/x.txt for more",
        "../My Site/x.txt:1: the key",
        "found: ../My Site/x.txt",
        // Spaces of more than one byte, as web pages and French texts have them.
        "found\u{a0}../My Site/x.txt",
        "found\u{3000}../My Site/x.txt",
        &format!("{base}/My Site/docs/x.txt"),
    ] {
        let from = if text.starts_with("My") { &base } else { &work };
        assert!(prints(&rules, from, text), "{text}");
    }
    assert!(!prints(
        &rules,
        &work,
        "1 / 2 / 3, my site / x and My Sites/x"
    ));
}

#[test]
fn a_link_inside_what_is_searched_leads_where_it_leads() {
    let dir = scratch("printed-link");
    let acme = dir.join("clients/acme");
    std::fs::create_dir_all(&acme).unwrap();
    std::fs::create_dir_all(dir.join("work")).unwrap();
    std::fs::write(acme.join("key.txt"), "x").unwrap();
    link(&acme, &dir.join("work/shortcut"));
    let rules = Rules::only(&Folder::at(&acme).unwrap(), &dir.join(".crag"));
    let work = names::text_of(&dir.join("work"));
    assert!(prints(&rules, &work, "./shortcut/key.txt:1:12"));
    assert!(runs(&rules, &work, "cat shortcut/*.txt"));
    assert!(runs(&rules, &work, "cat short*/key.txt"));
    assert!(!prints(&rules, &work, "./other/key.txt:1:12"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(acme.join("key.txt"), dir.join("work/key")).unwrap();
        assert!(prints(&rules, &work, "./key:1:12"));
    }
    // From inside a link, what is beside it has the names it really has.
    std::fs::create_dir_all(dir.join("clients/tools")).unwrap();
    link(&dir.join("clients/tools"), &dir.join("tools"));
    let tools = names::text_of(&dir.join("tools"));
    let from_there = format!(
        "cat {}/../acme/key.txt",
        names::text_of(&dir.join("clients/tools"))
    );
    assert!(runs(&rules, &tools, &from_there));
}

/// What was not looked at cannot be allowed.
#[test]
fn a_moment_with_more_names_than_can_be_looked_at_is_left_alone() {
    let rules = listing("/home/emily", &[]);
    let started = std::time::Instant::now();
    let text: String = (0..1500).map(|n| format!("{n}/{n} ")).collect();
    let said = Said {
        text: &text,
        ..Said::default()
    };
    let places = [PathBuf::from("/work")];
    let m = Moment {
        places: &places,
        said,
        ..Moment::default()
    };
    assert_eq!(rules.may(&m), Err(Why::TooMany));
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// `/**` begins a comment in most languages, and to a shell it is every folder there is.
#[test]
fn code_that_a_command_hands_on_is_no_pattern_of_the_shell() {
    let dir = scratch("handed-on");
    for n in 0..1100 {
        std::fs::create_dir_all(dir.join(format!("a{n:04}"))).unwrap();
    }
    std::fs::create_dir_all(dir.join("zz-site/.crag")).unwrap();
    std::fs::create_dir_all(dir.join("zz-site/docs")).unwrap();
    std::fs::write(dir.join("zz-site").join(MARKER), "").unwrap();
    let base = names::text_of(&dir);
    let rules = listing("/home/emily", &[]);
    let code = "/** Adds two. */\nimport * as x from 'y';\nlet z = a */ b;\n";
    for command in [
        format!("cat > a.ts <<'EOF'\n{code}EOF\nls a0001"),
        format!("cat > a.ts << EOF && ls a0001\n{code}EOF\n"),
        format!("cat > a.ts <<-\"END\"\n{code}\tEND\n"),
        format!("git commit -m \"$(cat <<'EOF'\n{code}EOF\n)\""),
        format!("@'\n{code}'@ | Set-Content a.ts"),
        "python -c \"\nfrom lib import *\nprint(2 ** 3)\"".into(),
        "rg -g '*' token".into(),
        "python -c \"\nsys.path.insert(0, '../lib')\nfrom a0 import *\nprint({'a': 1, 'b': 2})\""
            .into(),
    ] {
        assert!(!runs(&rules, &base, &command), "{command}");
    }
    // What the shell reads is looked at as before, also after such lines, and so is a
    // path in them.
    for command in [
        format!("cat <<'EOF' > a.ts\n{code}EOF\ncat zz*/x.txt"),
        format!("@'\n{code}'@ | Set-Content zz-site/a.ts"),
        "python - <<'EOF'\nprint(open('zz-site/docs/x.txt').read())\nEOF".into(),
        "echo $((1 << 2))\ncat zz*/x.txt".into(),
        "cat <<< word\ncat zz*/x.txt".into(),
        "python -c \"print(open('zz-site/x.txt').read())\"".into(),
    ] {
        assert!(runs(&rules, &base, &command), "{command}");
    }
    let pattern = ["zz*/docs/*.txt".to_string()];
    let said = Said {
        values: &pattern,
        ..Said::default()
    };
    assert!(says(&rules, &base, said));
}

#[test]
fn a_name_from_the_top_of_a_drive_is_no_other_computer() {
    assert_eq!(names::joined("/", "word"), "/word");
    assert_eq!(names::joined("/", "../word"), "/word");
    assert_eq!(names::joined("d:/", "word"), "d:/word");
    assert_eq!(names::joined("//host/share", "word"), "//host/share/word");
}

#[test]
fn a_long_text_with_patterns_in_it_does_not_hold_a_hook_up() {
    let rules = listing("/home/emily", &["/clients/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]);
    let pattern = format!("/clients/{}b/x ", "*a".repeat(200));
    let started = std::time::Instant::now();
    let places = [PathBuf::from("/work")];
    let text = pattern.repeat(28);
    let said = Said {
        text: &text,
        ..Said::default()
    };
    let m = Moment {
        places: &places,
        said,
        ..Moment::default()
    };
    assert_eq!(rules.may(&m), Ok(()));
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// One search over a whole disk must not silence a session where nothing is left alone.
#[test]
fn what_is_too_much_to_look_at_ends_a_turn_only_where_a_folder_was_named() {
    let dir = scratch("too-many");
    let too_much: String = (0..1500).map(|n| format!("{n}/{n} ")).collect();
    let step = |crag: &Path, typed, text: &str| {
        let said = Said {
            text,
            ..Said::default()
        };
        let m = Moment {
            session: Some("s"),
            places: &[PathBuf::from("/work")],
            typed,
            relayed: !typed && text.starts_with('<'),
            said,
            ..Moment::default()
        };
        may_begin(crag, &m).err()
    };
    let free = dir.join("free/.crag");
    assert_eq!(step(&free, true, "find it"), None);
    assert_eq!(step(&free, false, &too_much), Some(Why::TooMany));
    assert_eq!(step(&free, false, "It is in b.txt."), None);
    assert_eq!(step(&free, false, "<task-notification> done"), None);
    assert!(!marks(&free).exists(), "nothing is written down of it");

    let named = dir.join("named/.crag");
    change(&named, |kept| {
        kept.add_folder(Folder::named("/clients/acme"))
    })
    .unwrap();
    assert_eq!(step(&named, true, "find it"), None);
    assert_eq!(step(&named, false, &too_much), Some(Why::TooMany));
    assert_eq!(step(&named, false, "It is in b.txt."), Some(Why::Turn));
    assert_eq!(step(&named, true, "thanks"), None);

    // The same for an import, which has all moments in one hand.
    let at = |rules: &Rules| {
        let mut past = Past::new(rules);
        let mut may = |text: &str| {
            let said = Said {
                text,
                ..Said::default()
            };
            let places = [PathBuf::from("/work")];
            let m = Moment {
                session: Some("s"),
                places: &places,
                said,
                at: Some(1),
                ..Moment::default()
            };
            past.may(&m).err()
        };
        [may(&too_much), may("It is in b.txt.")]
    };
    assert_eq!(at(&load(&free)), [Some(Why::TooMany), None]);
    assert_eq!(at(&load(&named)), [Some(Why::TooMany), Some(Why::Turn)]);
}

/// A prompt is written down when the ledger is free, which can be after the agent went
/// where crag is kept out of. What it says then is still about that.
#[test]
fn a_prompt_that_is_written_down_late_ends_no_refusal_that_came_after_it() {
    let dir = scratch("late-turn");
    let crag = dir.join(".crag");
    change(&crag, |kept| {
        kept.add_folder(Folder::named("/clients/acme"))
    })
    .unwrap();
    let (work, acme) = (PathBuf::from("/work"), PathBuf::from("/clients/acme"));
    let moment = |typed, place| Moment {
        session: Some("s"),
        places: std::slice::from_ref(place),
        typed,
        ..Moment::default()
    };
    let (prompt, reply) = (moment(true, &work), moment(false, &work));
    assert_eq!(may_begin(&crag, &prompt), Ok(()));
    assert!(may_begin(&crag, &moment(false, &acme)).is_err());
    assert_eq!(may_be_kept(&crag, &prompt, None), Ok(()));
    assert_eq!(may_be_kept(&crag, &prompt, Some(5)), Ok(()));
    assert_eq!(may_begin(&crag, &reply), Err(Why::Turn));
    // The next one does.
    assert_eq!(may_begin(&crag, &prompt), Ok(()));
    assert_eq!(may_begin(&crag, &reply), Ok(()));

    // Nor does it come back to a folder that was forgotten after it.
    change(&crag, |kept| {
        kept.forget_folder(&Folder::named("/work"), 1000)
    })
    .unwrap();
    assert_eq!(may_be_kept(&crag, &prompt, Some(999)), Err(Why::Forgotten));
    let below = PathBuf::from("/work/src");
    let below = moment(true, &below);
    assert_eq!(may_be_kept(&crag, &below, Some(999)), Err(Why::Forgotten));
    assert_eq!(may_be_kept(&crag, &prompt, Some(1001)), Ok(()));
    assert_eq!(may_be_kept(&crag, &prompt, None), Ok(()));
}

#[test]
fn the_rest_of_a_turn_goes_with_what_was_refused_in_it() {
    let dir = scratch("turn");
    let crag = dir.join(".crag");
    change(&crag, |kept| {
        kept.add_folder(Folder::named("/clients/acme"))
    })
    .unwrap();
    let outside = [PathBuf::from("/work")];
    let inside = [PathBuf::from("/clients/acme/src")];
    let step = |session, typed, places: &[PathBuf], text: &str| {
        may_begin(
            &crag,
            &Moment {
                session: Some(session),
                places,
                typed,
                said: Said {
                    text,
                    ..Said::default()
                },
                ..Moment::default()
            },
        )
        .err()
    };
    let folder = Why::Folder("/clients/acme".into());

    assert_eq!(step("s", true, &outside, "what is their key"), None);
    assert_eq!(
        step("s", false, &outside, "/clients/acme/key.txt"),
        Some(folder.clone())
    );
    assert_eq!(
        step("s", false, &outside, "wrote notes.md"),
        Some(Why::Turn)
    );
    assert_eq!(
        step("s", false, &outside, "The key is 12."),
        Some(Why::Turn)
    );
    assert_eq!(step("other", false, &outside, "x"), None, "nobody else");
    assert_eq!(step("s", true, &outside, "thanks, now the tests"), None);
    assert_eq!(step("s", false, &outside, "all passed"), None);

    // A tool that goes there and comes back is like that. A session that is used
    // there is left alone for good.
    assert_eq!(step("s", false, &inside, "x"), Some(folder.clone()));
    assert_eq!(step("s", true, &outside, "go on"), None);
    assert_eq!(step("s", true, &inside, "x"), Some(folder.clone()));
    assert_eq!(step("s", true, &outside, "go on"), Some(Why::Began));
    // Looking does not change anything, and says the same.
    let m = Moment {
        session: Some("s"),
        places: &outside,
        ..Moment::default()
    };
    assert_eq!(may(&crag, &m), Err(Why::Began));

    // The marks tell nobody which session or folder it was.
    for mark in std::fs::read_dir(marks(&crag)).unwrap() {
        let path = mark.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.is_empty() || (text.len() == 65 && !text.contains("acme")));
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        assert!(!name.contains("acme"), "{name}");
        assert_eq!(name.split('.').next().unwrap().len(), 32, "{name}");
    }
    // Let in again, it is a session like any other.
    let gone = change(&crag, |kept| kept.remove_folder("/Clients/ACME/")).unwrap();
    let_in(&crag, &gone.unwrap());
    assert_eq!(step("s", true, &inside, "x"), None);
}

fn folder(path: &str) -> Folder {
    Folder::named(path)
}

/// A session that was used in two folders is left alone until crag is in both again,
/// however long that takes.
#[test]
fn a_session_stays_left_alone_until_crag_is_in_every_folder_it_was_used_in() {
    let crag = scratch("two").join(".crag");
    change(&crag, |kept| {
        kept.add_folder(folder("/one"));
        kept.add_folder(folder("/two"));
    })
    .unwrap();
    let typed = |session: &str, place: &str| {
        let places = [PathBuf::from(place)];
        let m = Moment {
            session: Some(session),
            places: &places,
            typed: true,
            ..Moment::default()
        };
        may_begin(&crag, &m).err()
    };
    typed("both", "/one");
    typed("both", "/two");
    typed("in-two", "/two");
    let let_in_again = |path: &str| {
        let gone = change(&crag, |kept| kept.remove_folder(path)).unwrap();
        let_in(&crag, &gone.unwrap());
    };
    let_in_again("/one");
    assert_eq!(typed("both", "/work"), Some(Why::Began));
    assert_eq!(typed("in-two", "/work"), Some(Why::Began));

    // The marks of a turn go after a month, and these do not.
    let old = std::time::SystemTime::now() - 2 * MARKS_STAY;
    for mark in std::fs::read_dir(marks(&crag)).unwrap() {
        let file = OpenOptions::new().append(true).open(mark.unwrap().path());
        file.unwrap().set_modified(old).unwrap();
    }
    assert_eq!(typed("new", "/two"), Some(Why::Folder("/two".into())));
    assert!(!mark(&crag, "in-two", TURN).exists(), "nothing was cleaned");
    assert_eq!(typed("in-two", "/work"), Some(Why::Began));
    let_in_again("/two");
    assert_eq!(typed("both", "/work"), None);
    assert_eq!(typed("in-two", "/work"), None);
}

/// What a task in the background finds out arrives when something else was typed long
/// ago.
#[test]
fn nothing_an_agent_hands_on_is_kept_once_something_was_refused() {
    let crag = scratch("relayed").join(".crag");
    change(&crag, |kept| kept.add_folder(folder("/clients/acme"))).unwrap();
    let places = [PathBuf::from("/work")];
    let step = |session: &str, typed, relayed, text: &str| {
        let m = Moment {
            session: Some(session),
            places: &places,
            typed,
            relayed,
            said: Said {
                text,
                ..Said::default()
            },
            ..Moment::default()
        };
        may_begin(&crag, &m).err()
    };
    assert_eq!(step("s", true, false, "look for the key"), None);
    assert!(step("s", false, false, "/clients/acme/key").is_some());
    assert_eq!(step("s", false, true, "the key is 12"), Some(Why::Turn));
    assert_eq!(step("s", true, false, "meanwhile, the tests"), None);
    assert_eq!(step("s", false, false, "all passed"), None);
    assert_eq!(step("s", false, true, "the key is 12"), Some(Why::Earlier));
    assert_eq!(
        step("s", false, false, "It is 12."),
        Some(Why::Turn),
        "the agent says it again"
    );
    assert_eq!(step("s", true, false, "thanks"), None);
    assert_eq!(step("s", false, false, "all passed"), None);
    assert_eq!(step("other", false, true, "the build is done"), None);

    // The same for what was asked in a pause.
    change(&crag, |kept| kept.begin_pause(0, None)).unwrap();
    assert!(step("p", true, false, "ask somebody").is_some());
    change(&crag, |kept| kept.end_pause(1)).unwrap();
    assert_eq!(step("p", true, false, "thanks"), None);
    assert_eq!(step("p", false, true, "done"), Some(Why::Earlier));

    assert!(is_notice(" <task-notification>\n<result>12</result>"));
    assert!(is_notice(
        "<system-reminder>x</system-reminder>\n<agent-notification>y"
    ));
    assert!(!is_notice("what is a <task-notification>"));
    let said = |command, values: &[String]| {
        let said = Said {
            command,
            values,
            text: "",
        };
        is_fetched("Read", &said)
    };
    let file = r"C:\Temp\claude\-work\9f1c\tasks\a1b2.output".to_string();
    assert!(said("", &[file]) && said("tail -5 /tmp/claude/x/tasks/a.output", &[]));
    assert!(!said("cat docs/tasks/a.md", &[]) && !said("ls /work/tasks/", &[]));
    for tool in ["TaskOutput", "write_stdin", "read_agent", "wait"] {
        assert!(is_fetched(tool, &Said::default()), "{tool}");
    }
    assert!(!is_fetched("Bash", &Said::default()));
}

/// Some agents run a subagent in a session of its own.
#[test]
fn what_one_session_of_a_family_read_the_others_know() {
    let crag = scratch("family").join(".crag");
    change(&crag, |kept| kept.add_folder(folder("/clients/acme"))).unwrap();
    let places = [PathBuf::from("/work")];
    let step = |session: &str, family: &[&str], typed, text: &str| {
        let family: Vec<String> = family.iter().map(|id| id.to_string()).collect();
        let m = Moment {
            session: Some(session),
            family: &family,
            places: &places,
            typed,
            said: Said {
                text,
                ..Said::default()
            },
            ..Moment::default()
        };
        may_begin(&crag, &m).err()
    };
    assert_eq!(step("parent", &[], true, "ask the other agent"), None);
    assert_eq!(step("child", &["parent"], false, "nothing here"), None);
    assert!(step("child", &["parent"], false, "/clients/acme/key: 12").is_some());
    assert_eq!(step("parent", &["child"], false, "12"), Some(Why::Turn));
    assert_eq!(step("parent", &[], false, "It is 12."), Some(Why::Turn));
    assert_eq!(step("sister", &["parent"], false, "12"), Some(Why::Turn));
    // The next turn is about something else, until the one that knows is asked again.
    assert_eq!(step("parent", &[], true, "now the tests"), None);
    assert_eq!(step("new", &["parent"], false, "all passed"), None);
    assert_eq!(step("parent", &["child"], false, "12"), Some(Why::Turn));

    change(&crag, |kept| kept.forget_sessions(&["parent".into()])).unwrap();
    assert_eq!(step("late", &["parent"], false, "x"), Some(Why::Forgotten));
}

#[test]
fn a_pause_ends_by_itself_and_what_it_began_with_ends_it() {
    let crag = scratch("pause").join(".crag");
    let now = stamp::now_micros();
    let is_paused = || load(&crag).runs().err();
    assert_eq!(is_paused(), None);
    change(&crag, |kept| kept.begin_pause(now, Some(now + HOUR))).unwrap();
    assert_eq!(is_paused(), Some(Why::Paused(Some(now + HOUR))));
    // One that is on goes on, and says since when it was.
    change(&crag, |kept| kept.begin_pause(now + 5, None)).unwrap();
    assert_eq!(is_paused(), Some(Why::Paused(None)));
    assert_eq!(change(&crag, |k| k.end_pause(now + 9)).unwrap(), Some(now));
    assert_eq!(is_paused(), None);
    assert_eq!(change(&crag, |k| k.end_pause(now + 9)).unwrap(), None);
    // One that began two hours ago for an hour is over.
    change(&crag, |kept| {
        kept.begin_pause(now - 2 * HOUR, Some(now - HOUR))
    })
    .unwrap();
    assert_eq!(is_paused(), None);

    // The answer to a question that was asked in the pause goes with it.
    let step = |typed| {
        let m = Moment {
            session: Some("s"),
            typed,
            ..Moment::default()
        };
        may_begin(&crag, &m).err()
    };
    change(&crag, |kept| kept.begin_pause(now, None)).unwrap();
    assert_eq!(step(true), Some(Why::Paused(None)));
    change(&crag, |kept| kept.end_pause(now + 1)).unwrap();
    assert_eq!(step(false), Some(Why::Turn));
    assert_eq!(step(true), None);
    assert_eq!(step(false), None);
}

/// A clock that is put right in a pause makes the pause neither end nor lose what
/// happened in it.
#[test]
fn a_pause_covers_what_happened_in_it_when_the_clock_was_set_back() {
    let crag = scratch("clock").join(".crag");
    let now = stamp::now_micros();
    // By the clock of then, it began two hours from now.
    change(&crag, |kept| kept.begin_pause(now + 2 * HOUR, None)).unwrap();
    let m = Moment {
        session: Some("s"),
        typed: true,
        ..Moment::default()
    };
    assert_eq!(may_begin(&crag, &m), Err(Why::Paused(None)));
    let old = |at| {
        let m = Moment { at: Some(at), ..m };
        load(&crag).may(&m)
    };
    assert!(old(now).is_err(), "typed in the pause, by the new clock");
    assert!(old(now - HOUR).is_ok());
    let since = change(&crag, |kept| kept.end_pause(now + HOUR)).unwrap();
    assert!(since.unwrap() <= now, "{since:?}");
    assert!(old(now + HOUR / 2).is_err() && old(now + 2 * HOUR).is_ok());

    // Ended before it began by the clock, it is over that time.
    change(&crag, |kept| kept.begin_pause(now + 9 * HOUR, None)).unwrap();
    let since = change(&crag, |kept| kept.end_pause(now + 7 * HOUR)).unwrap();
    assert_eq!(since, Some(now + 7 * HOUR));
    assert!(old(now + 8 * HOUR).is_err());
}

#[test]
fn an_import_leaves_out_what_a_pause_or_a_forgetting_was_about() {
    let crag = scratch("history").join(".crag");
    let day = at("2026-12-20T10:00:00Z");
    let acme = Folder::named("/clients/acme");
    change(&crag, |kept| {
        kept.begin_pause(day, Some(day + HOUR));
        kept.begin_pause(day + 5 * HOUR, Some(day + 6 * HOUR));
        kept.forget_sessions(&["gone".into(), "gone".into()]);
        kept.forget_folder(&acme, day + 9 * HOUR);
        kept.remove_agents([EVERY_AGENT]);
    })
    .unwrap();
    let text = std::fs::read_to_string(file(&crag)).unwrap();
    assert!(!text.contains("gone") && !text.contains("acme"), "{text}");
    assert_eq!(text.matches("forgotten = [").count(), 1);
    let rules = load(&crag);
    let old = |at, session, place: &str, command| {
        let places = [PathBuf::from(place)];
        let m = Moment {
            session: Some(session),
            places: &places,
            said: Said {
                command,
                ..Said::default()
            },
            at: Some(at),
            ..Moment::default()
        };
        rules.may(&m).err()
    };
    assert_eq!(old(day - 1, "s", "/work", ""), None);
    let pause = |until| Some(Why::Paused(Some(until)));
    assert_eq!(old(day, "s", "/work", ""), pause(day + HOUR));
    assert_eq!(old(day + HOUR, "s", "/work", ""), None);
    let later = day + 5 * HOUR;
    assert_eq!(old(later, "s", "/work", ""), pause(later + HOUR));
    let at = day + 2 * HOUR;
    assert_eq!(old(at, "gone", "/work", ""), Some(Why::Forgotten));
    assert_eq!(old(at, "s", "/clients/ACME/src", ""), Some(Why::Forgotten));
    let reads = "cat /clients/acme/x";
    assert_eq!(old(at, "s", "/work", reads), Some(Why::Forgotten));
    assert_eq!(old(at, "s", "/clients", ""), None);
    // What happens there from now on is recorded: it was forgotten, not left out.
    assert_eq!(old(day + 9 * HOUR, "s", "/clients/acme", ""), None);
}

#[test]
fn rules_that_cannot_be_read_stop_everything_and_are_not_written_over() {
    let crag = scratch("unreadable").join(".crag");
    std::fs::create_dir_all(&crag).unwrap();
    for text in [
        "folder = [",
        "[[folder]]\npath = 7\n",
        "[[folder]]\npath = \" \"\n",
        "[[folders]]\npath = \"/clients/acme\"\n",
        "[pause]\nsince = \"yesterday\"\n",
        "pause = true\n",
        "a_rule_of_a_later_version = true\n",
        "\u{0}",
    ] {
        std::fs::write(file(&crag), text).unwrap();
        let why = load(&crag).runs().unwrap_err();
        assert!(matches!(why, Why::Unreadable(_)), "{text}: {why:?}");
        assert!(change(&crag, |kept| kept.begin_pause(0, None)).is_err());
        assert_eq!(std::fs::read_to_string(file(&crag)).unwrap(), text);
    }
    std::fs::remove_file(file(&crag)).unwrap();
    std::fs::create_dir(file(&crag)).unwrap();
    assert!(matches!(load(&crag).runs(), Err(Why::Unreadable(_))));
    std::fs::remove_dir(file(&crag)).unwrap();
    assert_eq!(load(&crag).runs(), Ok(()));
}

/// crag never writes an empty file and never deletes one, so either is an accident.
#[test]
fn rules_that_are_gone_or_cut_off_stop_everything_until_a_person_starts_over() {
    let crag = scratch("lost").join(".crag");
    change(&crag, |kept| {
        kept.begin_pause(1, Some(2));
        kept.add_folder(folder("/clients/acme"));
    })
    .unwrap();
    let whole = std::fs::read_to_string(file(&crag)).unwrap();
    let why = || match load(&crag).runs() {
        Err(Why::Unreadable(why)) => why,
        other => panic!("{other:?}"),
    };
    let folders = whole.find("[[folder]]").unwrap();
    for (cut, says) in [
        (0, "its last line is missing, so more of it can be gone"),
        (
            folders,
            "its last line is missing, so more of it can be gone",
        ),
        (folders + 18, "line 9 cannot be understood"),
        (
            whole.len() - 3,
            "its last line is missing, so more of it can be gone",
        ),
    ] {
        std::fs::write(file(&crag), &whole[..cut]).unwrap();
        assert_eq!(why(), says, "{}", &whole[..cut]);
    }
    std::fs::remove_file(file(&crag)).unwrap();
    assert_eq!(why(), "the file is gone");
    let refused = change(&crag, |kept| kept.end_pause(3))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("Nothing was changed") && refused.contains("crag keep-out reset"));

    // What a person changed in it is theirs.
    std::fs::write(file(&crag), whole.replace("/clients/acme", "/clients/beta")).unwrap();
    assert_eq!(
        load(&crag).kept().unwrap().folders()[0].path,
        "/clients/beta"
    );
    assert_eq!(reset(&crag).unwrap(), None, "it can be read");
    std::fs::write(file(&crag), &whole[..folders]).unwrap();
    let old = reset(&crag).unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(old).unwrap(), &whole[..folders]);
    assert_eq!(load(&crag).runs(), Ok(()));
    assert_eq!(load(&crag).kept().unwrap(), &Kept::default());

    // Without a rule there is nothing to lose.
    change(&crag, |kept| kept.add_folder(folder("/x"))).unwrap();
    change(&crag, |kept| kept.remove_folder("/x")).unwrap();
    std::fs::remove_file(file(&crag)).unwrap();
    assert_eq!(load(&crag).runs(), Ok(()));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/no such disk/privacy.toml", file(&crag)).unwrap();
        assert_eq!(why(), "the file is gone");
    }
}

#[test]
fn what_is_written_reads_back_the_same_and_nothing_makes_no_file() {
    let crag = scratch("roundtrip").join(".crag");
    change(&crag, |_| ()).unwrap();
    assert!(!file(&crag).exists());
    change(&crag, |kept| {
        kept.add_folder(Folder {
            path: r#"D:/a "quoted" \ name"#.into(),
            link: Some("C:/link".into()),
            id: Some("7-8".into()),
        });
        kept.begin_pause(1, Some(2));
        kept.begin_pause(3, None);
        kept.forget_sessions(&["s".into()]);
        kept.forget_folder(&Folder::named("/x"), 4);
        kept.remove_agents(["codex", EVERY_AGENT]);
    })
    .unwrap();
    let kept = load(&crag).kept().unwrap().clone();
    assert_eq!(kept.folders().len(), 1);
    assert_eq!(kept.folders()[0].link.as_deref(), Some("C:/link"));
    let again = change(&crag, |kept| kept.clone()).unwrap();
    assert_eq!(again, kept);
}

#[test]
fn commands_that_run_at_once_all_have_their_effect() {
    let crag = scratch("at-once").join(".crag");
    let threads: Vec<_> = (0..8)
        .map(|n| {
            let crag = crag.clone();
            std::thread::spawn(move || {
                let folder = Folder::named(format!("/clients/{n}"));
                change(&crag, |kept| kept.add_folder(folder)).unwrap();
                // Whoever reads meanwhile reads a whole file.
                assert_eq!(load(&crag).runs(), Ok(()));
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(load(&crag).kept().unwrap().folders().len(), 8);
}

#[test]
fn an_agent_crag_was_removed_from_stops_until_it_is_connected_again() {
    let crag = scratch("removed").join(".crag");
    let refused = |agent| {
        let m = Moment {
            agent,
            ..Moment::default()
        };
        may(&crag, &m).err() == Some(Why::Uninstalled)
    };
    change(&crag, |kept| kept.remove_agents(["cursor"])).unwrap();
    assert!(refused(Some("cursor")) && !refused(Some("codex")) && !refused(None));
    change(&crag, |kept| {
        kept.remove_agents(["cursor", "codex", EVERY_AGENT])
    })
    .unwrap();
    for agent in [Some("cursor"), Some("codex"), Some("some-editor"), None] {
        assert!(refused(agent), "{agent:?}");
    }
    change(&crag, |kept| kept.add_agents(&["codex"])).unwrap();
    assert!(refused(Some("cursor")) && !refused(Some("codex")) && !refused(None));
    assert!(!refused(Some("some-editor")));
}

#[test]
fn an_agent_is_told_once_a_session_and_what_it_is_told_is_whole() {
    let crag = scratch("told").join(".crag");
    let paused = Why::Paused(None);
    assert!(tell_once(&crag, Some("s"), &paused));
    assert!(!tell_once(&crag, Some("s"), &paused));
    assert!(!tell_once(&crag, Some("s"), &Why::Paused(Some(7))));
    assert!(tell_once(&crag, Some("other"), &paused));
    assert!(tell_once(&crag, Some("s"), &Why::Marked("x".into())));
    assert!(!tell_once(&crag, Some("s"), &Why::Began), "it is the same");
    assert!(!tell_once(&crag, Some("new"), &Why::Turn));
    assert!(!tell_once(&crag, None, &paused));
    assert_eq!(
        paused.for_the_agent(),
        "crag is paused. It records nothing and hands over no notes until somebody runs \
         `crag resume`. Do not call crag's save and recall for it."
    );
    assert_eq!(
        Why::Folder("D:/clients/acme".into()).for_the_agent(),
        "crag was told to leave D:/clients/acme alone. It records nothing and hands over no \
         notes there. Do not call crag's save and recall for it."
    );
    assert!(Why::Forgotten
        .for_the_agent()
        .starts_with("crag: This session was forgotten"));
}

#[test]
fn nothing_is_written_for_a_session_that_is_refused_once_the_ledger_is_held() {
    let dir = scratch("writing");
    let crag = dir.join(".crag");
    let conn = Connection::open(dir.join("a.db")).unwrap();
    conn.execute_batch("CREATE TABLE t (n)").unwrap();
    let m = Moment {
        session: Some("s"),
        ..Moment::default()
    };
    let write = |conn: &Connection| Ok(conn.execute("INSERT INTO t VALUES (1)", [])?);
    let count = || -> i64 {
        conn.query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(writing(&conn, &crag, &m, write).unwrap(), Ok(1));
    change(&crag, |kept| kept.forget_sessions(&["s".into()])).unwrap();
    assert_eq!(
        writing(&conn, &crag, &m, write).unwrap(),
        Err(Why::Forgotten)
    );
    assert_eq!(count(), 1);
    // A write that fails leaves nothing behind either.
    let fails = |conn: &Connection| -> Result<()> {
        write(conn)?;
        bail!("no")
    };
    assert!(writing(&conn, &crag, &Moment::default(), fails).is_err());
    assert_eq!(count(), 1);
}

/// Over many moments each folder is listed once, and only what can be there is asked about.
/// That comes to the same as asking about everything.
#[test]
fn what_is_decided_from_the_names_in_a_folder_is_what_the_disk_says() {
    let dir = scratch("listed");
    for folder in ["work/src", "work/Big Site/docs", "far/acme/keys", "plain/x"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    for marked in ["work/Big Site", "far/acme"] {
        let marker = dir.join(marked).join(MARKER);
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(marker, "").unwrap();
    }
    std::fs::write(dir.join("work/notes"), "").unwrap();
    std::fs::create_dir_all(dir.join("work/Übung")).unwrap();
    link(&dir.join("far/acme"), &dir.join("work/shortcut"));
    let rules = listing(&dir.join("home").to_string_lossy(), &[]);
    let top = names::text_of(&dir);
    let named = [
        "src/a.rs notes nothing",
        "shortcut/keys/one.txt",
        "shortcut",
        "SHORTCUT",
        "SRC/../ShortCut/keys/one.txt",
        "'Big Site/docs/a.md'",
        r"Big\ Site/docs/a.md",
        "big*/docs/a.md",
        "BIGSIT~1/docs/a.md",
        "notes/below/it",
        "shortcut. 'shortcut '",
        "../far/acme/keys/k ../far/none/keys/k",
        "no/such/folder/at/all.txt ../../..",
        "übung/a ÜBUNG/b",
        &format!("{top}/far/acme/keys/k"),
        &format!("{top}/plain/x/y/z {top}/nowhere/far/acme"),
    ];
    let place = [dir.join("work")];
    let mut refused = 0;
    for named in named {
        let shown = format!("it printed:\n{named}\nand {top}/work/{named}");
        for (command, text) in [
            (format!("cat {named}"), String::new()),
            (String::new(), shown),
        ] {
            let m = Moment {
                places: &place,
                said: Said {
                    command: &command,
                    text: &text,
                    ..Said::default()
                },
                at: Some(1),
                ..Moment::default()
            };
            let asked = rules.may(&m);
            let past = Past::new(&rules);
            assert_eq!(past.may_alone(&m), asked, "{command}{text}");
            // And once it knows the folders.
            assert_eq!(past.may_alone(&m), asked, "{command}{text}");
            refused += usize::from(asked.is_err());
        }
    }
    assert!((10..32).contains(&refused), "{refused}");
    let _ = std::fs::remove_dir_all(&dir);
}
