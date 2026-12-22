//! crag-find splits a note into sentences and picks the words of a question
//! as this crate does. Both are kept until recall runs on crag-find; until
//! then this test keeps them one.

use crag_core::recall::{query_terms, sentences};

const TEXTS: [&str; 9] = [
    "",
    "Short.",
    "Ok. The kettle database moved to port 5433 on Friday. The old port v5.4 answers no more. Done.",
    "Why? Because the teapot, the kettle and the cups were all bought at one time! No other reason. e.g. none",
    "No sentence ends here, however long this text about the kettle and its database may go on",
    "Ends with a space after the only sentence that is long enough to stand alone. ",
    "Ünïcödé stays whole: naïve café, 東京。 A second sentence that is certainly longer than forty characters. Ça va?",
    "What is it that you want from me now, please?",
    "Where is gate_v2 or read-surface -- in the DOCS, the docs or `Docs`? x y z, it's not",
];

#[test]
fn both_crates_split_a_note_into_the_same_sentences() {
    let long = "This sentence has more than forty characters. ".repeat(80);
    for t in TEXTS.into_iter().chain([long.as_str()]) {
        let spans = sentences::split(t);
        assert_eq!(crag_find::sentences::split(t), spans, "{t}");
        for headline in ["", " The kettle ", "The kettle"] {
            let ours = sentences::texts(t, Some(headline), &spans);
            let theirs: Vec<String> = spans
                .iter()
                .map(|&(a, b)| crag_find::sentences::under(headline, &t[a..b]))
                .collect();
            assert_eq!(theirs, ours, "{t}");
        }
    }
}

#[test]
fn both_crates_ask_by_the_same_words() {
    for t in TEXTS {
        assert_eq!(crag_find::words::terms(t), query_terms(t), "{t}");
    }
    // No common word is asked by beside a telling one, in either.
    let common = "a an the and or but if then than so of to in on at by for with from as into onto about up out \
        off over not no i me my mine we us our ours you your yours he him his she her hers it its they them their \
        theirs this that these those there here some any all each every is am are was were be been being do does \
        did done have has had will would shall should can could may might must don doesn didn isn aren wasn weren \
        won wouldn couldn shouldn ll ve re what which who whom whose when where why how lets let want wanna just \
        like please ok okay yes yeah also now get got see look need think know really very too sure thanks thank \
        hey hi hello";
    let asked = format!("{common} kettle go make");
    assert_eq!(query_terms(&asked), ["kettle", "go", "make"]);
    assert_eq!(crag_find::words::terms(&asked), ["kettle", "go", "make"]);
}
