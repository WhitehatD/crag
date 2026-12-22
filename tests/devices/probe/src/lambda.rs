//! crag inside an AWS Lambda function: this program as the function's own runtime,
//! and as whoever calls it. Only the temp folder can be written, there is no home,
//! and what is not in use is frozen between two calls.

use crate::crag::{http, Crag, Home};
use crate::json::{js, Json};
use crate::{check, say};
use std::path::PathBuf;
use std::time::Duration;

/// The function: every event is one session's prompt and one note.
pub fn serve() -> ! {
    let at = std::env::var("AWS_LAMBDA_RUNTIME_API").unwrap_or_default();
    let port = at
        .rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or(9001);
    loop {
        let Ok((_, head, event)) = http(
            port,
            "GET",
            "/2018-06-01/runtime/invocation/next",
            "",
            Duration::from_secs(3600),
        ) else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let id = head
            .lines()
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.eq_ignore_ascii_case("lambda-runtime-aws-request-id"))
            .map_or(String::new(), |(_, v)| v.trim().to_string());
        let answer = match handle(&event) {
            Ok(text) => format!("{{\"ok\":true,\"text\":{}}}", js(&text)),
            Err(e) => format!("{{\"ok\":false,\"text\":{}}}", js(&e)),
        };
        let _ = http(
            port,
            "POST",
            &format!("/2018-06-01/runtime/invocation/{id}/response"),
            &answer,
            Duration::from_secs(30),
        );
    }
}

fn handle(event: &str) -> Result<String, String> {
    let e = Json::parse(event).ok_or("the event is not JSON")?;
    let mut c = Crag::new(
        vec!["/opt/crag".into()],
        None,
        PathBuf::from("/tmp/work"),
        8871,
    );
    // The service sets no HOME. One is given only to a crag that cannot do without.
    c.home = match e.get("home").text() {
        "" => Home::None,
        home => Home::at(home),
    };
    c.give_up = Duration::from_secs(20);
    let dir = c.folder("harbour");
    // Nor is anything said of where the ledger goes: it has to find its own place.
    c.start()?;
    let done = (|| {
        let r = c.prompt(e.get("session").text(), &dir, e.get("prompt").text())?;
        if !r.well() {
            return Err(format!(
                "the prompt hook failed (exit {}): {}",
                r.code, r.text
            ));
        }
        c.talk(&dir)?
            .save("lambda.call", e.get("note").text(), e.get("note").text())?;
        Ok(r.text)
    })();
    c.kill_all();
    done
}

/// Call the function once, from inside its container.
pub fn invoke(event: &str) -> Result<(), String> {
    let (status, _, body) = http(
        8080,
        "POST",
        "/2015-03-31/functions/function/invocations",
        event,
        Duration::from_secs(60),
    )?;
    let v = Json::parse(&body).ok_or_else(|| format!("status {status}: {body}"))?;
    let (ok, text) = (*v.get("ok") == Json::Bool(true), v.get("text").text());
    check("the function answers", ok, text);
    say(&format!("{{\"reply\":{}}}", js(text)));
    Ok(())
}
