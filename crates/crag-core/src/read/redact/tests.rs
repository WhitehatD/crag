use super::*;

/// Every secret here is made up, and put together from pieces so that no
/// scanner takes it for a real one.
fn made(pieces: &[&str]) -> String {
    pieces.concat()
}

/// A text with a secret in it, and the secret.
fn with_a_secret() -> Vec<(String, String)> {
    let word = made(&["Tulip4471", "harbor"]);
    let dashed = made(&["Tulip-4471", "-harbor"]);
    let plain = made(&["tulip", "harbor"]);
    let odd = made(&["Tu!ip&", "harb0r"]);
    let random = made(&["q7Rt2LxV9b", "Nw4KzP1mYc8D"]);
    let hex = made(&["5f4dcc3b5aa765d6", "1d8327deb882cf99"]);
    // Few digits, and `EXAMPLE` in it, as the documentation of AWS has them.
    let aws = made(&["wJalrXUtnFEMIK7MDENGb", "PxRfiCYEXAMPLEKEY"]);
    let letters = "abcdefghijklmnopqrstuvwxyz";
    let mut all = Vec::new();
    // Forms of their own, in the middle of a sentence.
    for form in [
        made(&["AKIA", "IOSFODNN7EXAMPLE"]),
        made(&["ASIA", "IOSFODNN7EXAMPLE"]),
        made(&["sk_", "live_0123456789abcdefgh"]),
        made(&["sk_", "test_51Habcdefghijklmnopqrstuv"]),
        made(&["rk_", "live_0123456789abcdefgh"]),
        made(&["whsec_", "0123456789abcdefghijkl"]),
        made(&["gh", "p_", letters, "0123456789"]),
        made(&["gh", "s_", letters, "0123456789"]),
        made(&["github_", "pat_0123456789abcdefghijk"]),
        made(&["gl", "pat-abcdefghij1234567890"]),
        made(&["npm", "_", letters, "0123456789"]),
        made(&["pypi", "-AgEIcHlwaS5vcmc", letters, letters]),
        made(&["AI", "zaSyA1234567890abcdefghijklmnopqrstuvw"]),
        made(&["GOC", "SPX-abcdefghij1234567890kl"]),
        made(&["xox", "b-0123456789abc"]),
        made(&["sk", "-0123456789abcdefghijk"]),
        made(&["sk", "-ant-0123456789abcdefghijk"]),
        made(&["sk", "-proj-abcdEFGH1234_ijklMNOP5678-qrst"]),
        made(&["hf", "_abcdefghijKLMNOPQRSTuvwxyz01234567"]),
        made(&["dop", "_v1_", &hex, &hex]),
        made(&["hv", "s.CAESIJ0123456789abcdefghij"]),
        made(&["SG", ".abcdefghij0123456789ab.abcdefghij0123456789ab"]),
        made(&[
            "eyJ",
            "hbGciOiJIUzI1NiJ9.eyJ",
            "zdWIiOiIxMjM0NTYifQ.abcdefghijKLMNOP",
        ]),
        made(&["123456789:AA", "abcdefghijKLMNOPQRSTuvwxyz0123456"]),
    ] {
        all.push((format!("the bot runs with {form} since May"), form));
    }
    // Beside a name or a word.
    for (text, secret) in [
        ("DB_PASSWORD=@ for staging", &word),
        ("DB_PASSWORD=@", &plain),
        ("export PGPASSWORD=@ && psql", &word),
        ("POSTGRES_PASSWORD_PROD: @", &word),
        ("password: @ for staging", &word),
        ("password: @", &plain),
        ("Password:\n  @\n", &word),
        ("password = \"@\"", &plain),
        ("\"password\": \"@\",", &word),
        ("{\\\"password\\\": \\\"@\\\"}", &word),
        ("dbPassword: '@'", &word),
        ("passwd=@", &odd),
        ("the password of the staging database is @", &dashed),
        ("The wifi password is now @.", &word),
        ("we set the password to `@` yesterday", &word),
        ("staging password: @, prod is in the vault", &dashed),
        ("login with password @", &word),
        ("@ is the password of the staging database", &word),
        ("passphrase - @", &word),
        ("Das Passwort ist @", &word),
        ("la contraseña es @", &word),
        ("parola este @", &word),
        ("пароль: @", &word),
        ("数据库密码：@", &word),
        ("postgres://shop:@@db.shop.example/shop is staging", &word),
        ("redis://:@@cache:6379/0", &word),
        ("https://emily:@@git.shop.example/shop.git", &random),
        ("Server=db;User Id=sa;Password=@;Encrypt=true", &word),
        ("https://api.shop.example/v1?token=@&page=2", &random),
        ("mysql -u shop -p@ shop < seed.sql", &word),
        ("curl -u emily:@ https://shop.example/x", &word),
        ("sshpass -p '@' ssh shop", &word),
        ("psql --password @", &word),
        ("crag serve --admin-token @", &random),
        ("echo @ | docker login -u emily --password-stdin", &word),
        ("CREATE USER shop WITH PASSWORD '@'", &word),
        ("CREATE USER shop IDENTIFIED BY '@'", &word),
        ("machine db login shop password @", &word),
        ("openssl rsa -passin pass:@", &word),
        ("ENV API_KEY @", &random),
        ("api_key=@", &hex),
        ("API key: @", &random),
        ("the api key for the maps is @", &random),
        ("the token is @", &hex),
        ("clientSecret: \"@\"", &random),
        ("JWT_SECRET=@", &plain),
        ("SECRET_KEY_BASE=@", &hex),
        ("//registry.example/:_authToken=@", &random),
        ("aws_secret_access_key=@", &random),
        ("aws_secret_access_key=@", &aws),
        ("the secret access key is @", &aws),
        ("AccountKey=@==", &random),
        ("X-Api-Key: @", &random),
        ("Authorization: Bearer @", &random),
        ("Authorization: token @", &random),
        ("Authorization: Basic @", &random),
        ("@ (deploy token)", &random),
        ("credentials: emily / @", &word),
        ("the credentials are emily:@", &word),
        ("basic auth emily:@ on staging", &word),
        ("key: @", &random),
        ("SENTRY_AUTH_TOKEN = @", &random),
        ("token @ goes into the pipeline", &random),
    ] {
        let end = if text.ends_with("==") { "==" } else { "" };
        let text = match text.contains("@@") {
            true => text.replacen('@', secret, 1),
            false => text.replace('@', secret),
        };
        all.push((text, format!("{secret}{end}")));
    }
    all
}

#[test]
fn a_secret_is_found_in_every_form_and_blacked_out_with_its_line_left() {
    let all = with_a_secret();
    assert!(all.len() > 70, "{}", all.len());
    let mut missed = Vec::new();
    for (text, secret) in &all {
        let out = black_out(text);
        let around = text.split(secret.as_str()).map(str::trim);
        let stays = around.clone().all(|a| out.contains(a));
        let whole = out.contains(secret.trim_end_matches('='));
        if whole || !out.contains("[redacted: ") || !stays {
            missed.push(format!("{text:?} -> {out:?}"));
        }
        assert_eq!(black_out(&out), out, "done twice it changes nothing");
    }
    assert!(
        missed.is_empty(),
        "{} missed\n{}",
        missed.len(),
        missed.join("\n")
    );
}

/// What people and agents write about passwords, keys and tokens all day. None of
/// it is a secret, and a note that says it has to be kept.
const ORDINARY: &[&str] = &[
    "the password is rotated quarterly",
    "Passwords are hashed with argon2id and never logged.",
    "The password hash is stored as $2b$12$ and the salt with it.",
    "password: required, at least 12 characters",
    "Password: rotated",
    "password=changeme in the example file",
    "POSTGRES_PASSWORD=postgres in docker-compose, only for tests",
    "postgres://postgres:postgres@localhost:5432/shop_test",
    "postgres://shop:$DB_PASSWORD@db/shop",
    "postgres://user:password@host/db is the form",
    "DATABASE_URL=postgres://${USER}:${PASSWORD}@db/shop",
    "https://shop.example:8443/docs@v2 has the docs",
    "The password reset link expires after 30min.",
    "password_min_length=12",
    "password = os.environ[\"DB_PASSWORD\"]",
    "password=os.getenv('DB_PASSWORD')",
    "const password = process.env.DB_PASSWORD",
    "login(user=name, password=user.password)",
    "password: String,",
    "pub password: Option<String>,",
    "let password = read_password()?;",
    "\"password\": \"string\"",
    "{\"type\": \"password\", \"label\": \"Password\"}",
    "the password field is called pwd2 in the old form",
    "Never commit a password. It is in 1Password under Shop.",
    "the password is in the vault, under shop/staging",
    "the password is still wrong after the last fix",
    "use --password-stdin and not --password on the command line",
    "mysql -u root -p shop",
    "PASSWORD_FILE=/run/secrets/db_password",
    "password: ${{ secrets.DB_PASSWORD }}",
    "The token limit is 128k and the budget 4096.",
    "max_tokens: 4096",
    "tokens: 26,000 to 50,000 for the reading",
    "The token expires after 3600s and is renewed at 2700s.",
    "token = jwt.sign(payload)",
    "token: &str",
    "token_type: bearer",
    "const token = await getToken()",
    "The token parser moved to src/token2.rs in commit 5393af5.",
    "token refresh was fixed in 5393af5ffb04df2f25b41dcd2f7993070f103e38",
    "The token is a UUID like 550e8400-e29b-41d4-a716-446655440000 and not guessable.",
    "refresh tokens are kept for 90 days, access tokens for 15min",
    "the session token is checked in crates/crag/src/auth.rs:112",
    "GITHUB_TOKEN is given by the runner, no secret has to be set",
    "Authorization: Bearer <token>",
    "Authorization: Bearer $TOKEN",
    "the secret is named STRIPE_KEY and lives in the cluster",
    "kubectl create secret generic shop-db --from-file=./db.txt",
    "secretName: shop-db-credentials",
    "client_secret: your-client-secret-here",
    "API_KEY=your_api_key_here_123",
    "api_key: xxxxxxxxxxxxxxxxxxxxxxxx",
    "apiKey: config.apiKey",
    "The API key is read from the keychain on macOS.",
    "use the sandbox key of the payment service in tests and never the live one",
    "primary key: customer_id2",
    "sort_key=created_at",
    "key: value2",
    "cache_key = \"user:42:cart\"",
    "The idempotency key is the order number, e.g. order-20261223-0042.",
    "the key is 550e8400-e29b-41d4-a716-446655440000",
    "Key: Ctrl+Shift+K opens the palette",
    "S3 keys look like invoices/2026/12/inv-000123.pdf",
    "public key: ed25519, 32 bytes",
    "the foreign key points to users.id since migration 0042",
    "sha256 of the binary is 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
    "image: shop@sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
    "js-tokens@4.0.0 integrity sha512-RdJUflcE3cUzKiMqQgsCu06FPu9UdIJO0beYbPhHN4k6apgJtifcoCtT9bcxOpYBtpD2kCM6Sbzg4CausW",
    "auth moved from session cookies to OAuth2 with PKCE",
    "auth: checked by the gateway, SHOP-1234",
    "the author is Emily, see commit 7c8c2f7 on feat/token-store",
    "credentials are asked for once and kept by the system",
    "The credentials of staging are with Marcus.",
    "bearer tokens are compared in constant time (see RFC 6750)",
    "keyboard: qwertz2024 layout",
    "monkey-patching requests2 was the wrong idea",
    "We decided on Postgres 16, not 15, the json path queries need it.",
    "npm_config_registry=https://registry.example/",
    "sk-folding-cube is the class of the spinner",
    "risk-0123456789 is the id of the ticket",
    "the file begins with BEGIN PRIVATE KEY and is not in git",
    "getUserTokenV2FromHTTP2Request was renamed",
    "token: build-2026-12-23-staging-0042",
    "the token of the job is named ci-deploy-shop-2026",
    "secret: shop-staging-db-2026-credentials",
    "The access key is rotated by rotate-keys-v2.sh every 90 days",
    "tokenizer: o200k_base",
    "пароль хранится в менеджере паролей",
    "Das Passwort steht im Passwortmanager.",
];

#[test]
fn what_is_only_about_secrets_is_left_as_it_is() {
    assert!(ORDINARY.len() >= 80, "{}", ORDINARY.len());
    let wrong: Vec<String> = ORDINARY
        .iter()
        .filter(|line| !secrets(line).is_empty())
        .map(|line| format!("{line:?} -> {:?}", black_out(line)))
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // All of it at once, as a session reads a file, and as a note.
    let page = ORDINARY.join("\n");
    assert_eq!(black_out(&page), page);
    for line in ORDINARY {
        let note = [("headline", "How it is done here"), ("story", line)];
        assert_eq!(refusal(&note), None, "{line}");
    }
}

#[test]
fn a_private_key_is_blacked_out_to_its_end() {
    let body = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASC\nBKcwggSjAgEAAoIBAQC7VJTUt9Us8cKj\n";
    let begin = made(&["-----BEGIN RSA PRIVATE ", "KEY-----\n"]);
    let end = made(&["-----END RSA PRIVATE ", "KEY-----"]);
    let whole = format!("the key\n{begin}{body}{end}\nis on the server");
    assert_eq!(
        black_out(&whole),
        "the key\n[redacted: private key]\nis on the server"
    );
    // Cut off, and on one line as JSON keeps it.
    let cut = format!("{begin}{body}");
    assert!(!black_out(&cut).contains("MIIE"));
    let json = format!(
        "{{\"key\": \"{}\"}}",
        format!("{begin}{body}{end}").replace('\n', "\\n")
    );
    assert!(!black_out(&json).contains("BKcw"), "{}", black_out(&json));
}

#[test]
fn a_refusal_says_which_part_and_never_repeats_the_secret() {
    let secret = made(&["Tulip4471", "harbor"]);
    let story = format!("The shop logs in with password {secret} on staging.");
    let why = refusal(&[("headline", "Staging login"), ("story", &story)]).unwrap();
    assert!(
        why.starts_with("the story holds what looks like a password"),
        "{why}"
    );
    assert!(!why.contains(&secret));
    let headline = format!("password: {secret}");
    let why = refusal(&[("headline", &headline), ("story", "It holds.")]).unwrap();
    assert!(why.starts_with("the headline holds"), "{why}");
    // What it is stands above, and it alone below.
    let why = refusal(&[
        ("headline", "Password of the staging database"),
        ("story", &secret),
    ]);
    assert!(why.unwrap().starts_with("the story holds"));
    let why = refusal(&[
        ("headline", "Staging"),
        ("subject", "staging.db-password"),
        ("story", &secret),
    ]);
    assert!(why.unwrap().starts_with("the story holds"));
}

#[test]
fn a_note_keeps_everything_but_the_secret() {
    let [key, word] = [
        made(&["sk_", "live_0123456789abcdefgh"]),
        made(&["blue-lobster", "-4242"]),
    ];
    let story = format!(
        "Checkout needs the live key {key} on the server.\npassword = {word}\nIt is in the vault."
    );
    let (text, found) = hide(&story);
    assert_eq!(
        text,
        "Checkout needs the live key [redacted: Stripe key] on the server.\n\
         password = [redacted: password]\nIt is in the vault."
    );
    assert_eq!(found, ["Stripe key", "password"]);
    // What was replaced is not taken for another one.
    assert_eq!(hide(&text), (text.clone(), vec![]));
    // What it is stands above, and it alone below.
    let alone = made(&["Tulip4471", "harbor"]);
    assert_eq!(hide(&alone), (alone.clone(), vec![]));
    let under = hide_under(&["Password of the staging database", "staging.db"], &alone);
    assert_eq!(under, ("[redacted: password]".into(), vec!["password"]));
    // A key that was cut off goes to its end.
    let begin = made(&["-----BEGIN RSA PRIVATE ", "KEY-----\n"]);
    let (text, found) = hide(&format!("the key:\n{begin}MIIEpAIBAAKC\nq83vEjRW\n"));
    assert_eq!(
        (text.trim_end(), &*found),
        ("the key:\n[redacted: private key]", &["private key"][..])
    );
}

#[test]
fn ordinary_text_survives_verbatim_except_for_trim() {
    assert_eq!(scrub("  a\nb  "), "a\nb");
    assert_eq!(scrub(""), "");
}

#[test]
fn the_cap_counts_characters_not_bytes() {
    // Multi-byte characters must not panic the slice or miscount the
    // overflow. 10 chars of 3 bytes each, capped at 4.
    let text = "日".repeat(10);
    assert_eq!(
        scrub_capped(&text, 4),
        format!("{}… (+6 chars)", "日".repeat(4))
    );
}

#[test]
fn every_pattern_is_loadable() {
    // A typo'd regex would silently drop out of the set.
    for n in 0..MADE.len() {
        assert!(pattern(n).is_some(), "{n}");
    }
}

/// A prompt that says nothing of the kind is looked at without making one pattern.
#[test]
fn what_is_not_in_a_text_is_not_looked_for() {
    let text = "Move the export to 03:40 and run the tests of crates/shop in \"release\".";
    let small = text.to_ascii_lowercase();
    let forms = FORMS.iter().chain(PLACES);
    assert_eq!(forms.filter(|form| form.has.is_in(&small)).count(), 0);
    assert!(!IN_WORDS.is_in(&small));
    // The pieces are looked for in small letters.
    for form in FORMS.iter().chain(PLACES) {
        if let Has::One(pieces) = form.has {
            assert!(pieces.iter().all(|p| *p == p.to_ascii_lowercase()));
        }
    }
}

/// A long log with a word on every line takes no longer than it is long.
#[test]
fn a_long_text_is_read_in_its_length() {
    let line = "2026-12-23T01:44:08 token refresh for key user:42 took 12ms, password unchanged\n";
    let log = line.repeat(20_000);
    let began = std::time::Instant::now();
    assert!(secrets(&log).is_empty());
    let took = began.elapsed();
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
}
