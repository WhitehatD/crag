use super::*;
use serde_json::json;

#[test]
fn a_rough_number_is_shown_as_one() {
    assert_eq!(round(25_412, 2), 26_000);
    assert_eq!(round(50_000, 2), 50_000);
    assert_eq!(round(301_234, 1), 400_000);
    assert_eq!(round(1_101_234, 2), 1_200_000);
    assert_eq!(round(7, 2), 7);
    assert_eq!(round(0, 2), 0);
}

#[test]
fn a_file_is_read_however_a_shell_wrote_it() {
    let dir = std::env::temp_dir().join(format!("crag-first-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("part-1.json");
    let text = r#"[{"from":"1.1","headline":"Zoë prefers tabs"}]"#;
    let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    for bytes in [
        text.as_bytes().to_vec(),
        [b"\xEF\xBB\xBF", text.as_bytes()].concat(),
        [&[0xFF, 0xFE][..], &wide].concat(),
        format!("{{\"notes\": {text}}}").into_bytes(),
    ] {
        std::fs::write(&path, bytes).unwrap();
        let notes = notes_in(&path).unwrap();
        assert_eq!(notes[0]["headline"], "Zoë prefers tabs");
    }
    std::fs::write(&path, "[]").unwrap();
    assert!(notes_in(&path).unwrap().is_empty(), "nothing worth a note");
    for bad in ["", "nonsense", "3", "{\"from\": 1}"] {
        std::fs::write(&path, bad).unwrap();
        let why = format!("{:#}", notes_in(&path).unwrap_err());
        assert!(why.starts_with("reading the notes in "), "{why}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_was_refused_is_said_with_where_it_goes() {
    let got = json!({
        "saved": [{"id": 12, "headline": "Releases go out with make ship"}],
        "refused": [{"nth": 2, "subject": "a b", "why": "subject has ' '"}],
        "without": ["gone.txt"],
        "again": false, "finished": false, "text": "First notes, part 2 of 3.",
    });
    let text = saved_words(&got, 1, "crag", "/tmp/f");
    assert!(
        text.starts_with("Part 1 is saved with 1 note.\n  #12 Releases go out with make ship\n")
    );
    assert!(text.contains("  note 2, a b: subject has ' '\n"), "{text}");
    assert!(text.contains("goes into the file of the next part."));
    assert!(text.contains("git does not know here: gone.txt"));
    assert!(text.ends_with("\nFirst notes, part 2 of 3."));
    let last = json!({ "saved": [], "refused": [], "finished": true, "notes": 13 });
    let text = saved_words(&last, 3, "crag", "/tmp/f");
    assert!(text.contains("That makes 13 first notes now."), "{text}");
    assert!(text.contains("`crag first-notes undo`"));
    assert!(text.contains("`crag first-notes show` shows them whole"));
    let again = json!({ "again": true, "text": "First notes, part 2 of 3." });
    let text = saved_words(&again, 1, "crag", "/tmp/f");
    assert!(text.starts_with("Part 1 was saved before, here or in another window."));
}

#[test]
fn notes_are_shown_whole_and_nothing_in_them_passes_for_the_lines_around() {
    let note = |id: i64| ledger::Note {
        id,
        reading: 1,
        project: Some("shop".into()),
        headline: format!("Note {id}"),
        story: "The first line.\n\n#9, shop\nThe last line.".into(),
        harness: "codex".into(),
        happened_on: "2026-12-03".into(),
        replaced: false,
    };
    let all = [note(1), note(2)];
    let text = whole(&all, &[2]).unwrap();
    assert_eq!(
        text,
        "#2, shop\nNote 2\n\n  The first line.\n\n  #9, shop\n  The last line.\n\n"
    );
    assert_eq!(
        whole(&all, &[]).unwrap().matches("The last line.").count(),
        2
    );
    assert!(whole(&all, &[3]).is_err());
}

#[test]
fn much_more_is_more_than_half_as_much_again() {
    assert!(!has_grown(10_000, 9_000));
    assert!(!has_grown(10_000, 15_000));
    assert!(has_grown(10_000, 15_001));
}

#[cfg(unix)]
#[test]
fn the_folder_for_the_notes_is_this_accounts_alone() {
    use std::os::unix::fs::PermissionsExt;
    let base = std::env::temp_dir().join(format!("crag-first-own-{}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    let folder = base.join("crag-first-1");
    own_folder(&folder).unwrap();
    own_folder(&folder).unwrap();
    let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    let link = base.join("crag-first-2");
    std::os::unix::fs::symlink(&base, &link).unwrap();
    assert!(
        own_folder(&link).is_err(),
        "a link somebody put there is not followed"
    );
    let _ = std::fs::remove_dir_all(&base);
}
