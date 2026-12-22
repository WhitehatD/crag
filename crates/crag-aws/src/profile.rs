//! The shared `credentials` and `config` files.

use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// A profile's settings, by lower-case name.
pub(crate) type Settings = BTreeMap<String, Zeroizing<String>>;

/// The settings of the profile `name` in the two files, or `None` when
/// neither has it. The credentials file wins where both set something.
///
/// The config file names a profile `[profile x]`. The default one may also be
/// `[default]`, which counts only when there is no `[profile default]`.
pub(crate) fn read(config: &str, credentials: &str, name: &str) -> Option<Settings> {
    let from_config = section(config, |header| match header.split_once([' ', '\t']) {
        Some(("profile", rest)) => unquote(rest) == name,
        _ => false,
    })
    .or_else(|| section(config, |header| header == name && name == "default"));
    let from_credentials = section(credentials, |header| header == name);
    match (from_config, from_credentials) {
        (Some(mut settings), Some(over)) => {
            settings.extend(over);
            Some(settings)
        }
        (one, other) => one.or(other),
    }
}

fn unquote(text: &str) -> &str {
    let text = text.trim();
    let inner = text.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
    inner.unwrap_or(text)
}

/// The settings under every header `wanted` accepts.
fn section(file: &str, wanted: impl Fn(&str) -> bool) -> Option<Settings> {
    let mut found: Option<Settings> = None;
    let mut inside = false;
    // How far the last setting was indented. A line further in belongs to it:
    // AWS nests settings such as `s3 =` that way.
    let mut setting_indent = None;
    for line in file.lines() {
        let text = line.trim();
        if text.is_empty() || text.starts_with(['#', ';']) {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if let Some(header) = text.strip_prefix('[') {
            inside = header
                .split_once(']')
                .is_some_and(|(header, _)| wanted(header.trim()));
            setting_indent = None;
            if inside {
                found.get_or_insert_with(Settings::new);
            }
            continue;
        }
        if setting_indent.is_some_and(|last| indent > last) {
            continue;
        }
        setting_indent = Some(indent);
        if let (true, Some(settings), Some((name, value))) =
            (inside, &mut found, text.split_once('='))
        {
            let value = without_comment(value).trim();
            settings.insert(
                name.trim().to_ascii_lowercase(),
                Zeroizing::new(value.to_string()),
            );
        }
    }
    found
}

/// A `#` or `;` after a space starts a comment.
fn without_comment(value: &str) -> &str {
    let start = value
        .char_indices()
        .zip(value.chars().skip(1))
        .find(|((_, before), c)| before.is_whitespace() && matches!(c, '#' | ';'));
    start.map_or(value, |((at, _), _)| &value[..at])
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "\
# a comment
[default]
region = eu-west-1   # Ireland
s3 =
    aws_access_key_id = nested, not a setting

[profile two words]
region = us-east-1
[profile \"quoted name\"]
region=us-east-2
[two]
region = ignored without the word profile
[profile deploy]
region = eu-central-1
aws_access_key_id = FROMCONFIG
";
    const CREDENTIALS: &str = "\
[default]
AWS_ACCESS_KEY_ID = AKID
aws_secret_access_key = a/b+c=#d;e
[deploy]
  aws_access_key_id = FROMCREDENTIALS
  aws_secret_access_key = x
[broken
aws_access_key_id = nobody's
";

    fn get(profile: &str, name: &str) -> Option<String> {
        let settings = read(CONFIG, CREDENTIALS, profile)?;
        settings.get(name).map(|value| value.to_string())
    }

    #[test]
    fn a_profile_is_read_from_both_files() {
        assert_eq!(get("default", "region").unwrap(), "eu-west-1");
        assert_eq!(get("default", "aws_access_key_id").unwrap(), "AKID");
        assert_eq!(
            get("default", "aws_secret_access_key").unwrap(),
            "a/b+c=#d;e"
        );
        assert_eq!(get("two words", "region").unwrap(), "us-east-1");
        assert_eq!(get("quoted name", "region").unwrap(), "us-east-2");
        assert_eq!(get("deploy", "region").unwrap(), "eu-central-1");
        assert_eq!(
            get("deploy", "aws_access_key_id").unwrap(),
            "FROMCREDENTIALS"
        );
        assert_eq!(get("deploy", "aws_secret_access_key").unwrap(), "x");
    }

    /// AWS's own cases, with the profiles they give and those they do not.
    /// Three things differ here. A malformed line is skipped, so the files AWS
    /// stops at are left out, and so is a setting whose name has a space. Of a
    /// setting that goes on over more lines only the first is read; no setting
    /// this crate uses does.
    #[test]
    fn aws_profile_parser_cases() {
        let file: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/profile-parser-tests/profile-parser-tests.json"
        ))
        .unwrap();
        let mut seen = 0;
        for case in file["tests"].as_array().unwrap() {
            let Some(profiles) = case["output"]["config"]["profiles"].as_object() else {
                assert!(case["output"]["errorContaining"].is_string());
                continue;
            };
            if case["name"] == "Invalid property names are ignored." {
                continue;
            }
            let input = |file: &str| case["input"][file].as_str().unwrap_or_default();
            for name in profiles
                .keys()
                .map(String::as_str)
                .chain(["default", "foo"])
            {
                let wanted = profiles.get(name).map(|settings| {
                    let settings = settings.as_object().unwrap().iter();
                    settings
                        .map(|(name, value)| {
                            let value = value.as_str().unwrap().split('\n').next();
                            (name.clone(), Zeroizing::new(value.unwrap().to_string()))
                        })
                        .collect::<Settings>()
                });
                let ours = read(input("configFile"), input("credentialsFile"), name);
                assert_eq!(ours, wanted, "{}: {name}", case["name"]);
            }
            seen += 1;
        }
        assert_eq!(seen, 54);
    }

    #[test]
    fn a_profile_neither_file_has_is_none() {
        for name in ["two", "broken", "profile deploy", ""] {
            assert!(read(CONFIG, CREDENTIALS, name).is_none(), "{name}");
        }
    }
}
