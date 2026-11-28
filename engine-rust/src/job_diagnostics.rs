use crate::job_arguments::{REDACTED, sensitive};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Map, Value};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    sync::{Arc, Mutex, OnceLock},
    thread::{self, JoinHandle},
};
use zeroize::Zeroizing;

const MAX_LINE: usize = 1024 * 1024;
const MAX_DEPTH: usize = 12;

pub(crate) struct Redactor(Zeroizing<Vec<String>>);

impl Redactor {
    pub(crate) fn new(argv: &[String], password: Option<&str>, key: Option<&str>) -> Self {
        let mut secrets = Zeroizing::new(Vec::new());
        secrets.extend(
            password
                .into_iter()
                .chain(key)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
        );
        let mut pending = None;
        let mut username = None;
        let mut proxy_password = None;
        for arg in argv {
            if let Some(option) = pending.take() {
                remember(
                    &mut secrets,
                    option,
                    arg,
                    &mut username,
                    &mut proxy_password,
                );
            }
            let (option, inline) = arg
                .split_once('=')
                .map_or((arg.as_str(), None), |(key, value)| (key, Some(value)));
            if sensitive(option) {
                if let Some(value) = inline {
                    remember(
                        &mut secrets,
                        option,
                        value,
                        &mut username,
                        &mut proxy_password,
                    );
                } else {
                    pending = Some(option);
                }
            }
        }
        if let (Some(user), Some(pass)) = (username, proxy_password) {
            let basic = Zeroizing::new(format!("{user}:{pass}"));
            secrets.push(STANDARD.encode(basic.as_bytes()));
        }
        secrets.sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
        secrets.dedup();
        Self(secrets)
    }

    fn text(&self, text: &str) -> String {
        static CREDENTIAL: OnceLock<regex::Regex> = OnceLock::new();
        let credential = CREDENTIAL.get_or_init(|| regex::Regex::new(r#"(?i)\b(?:set[-_]cookie|cookies?|(?:proxy[-_ ]?)?authorization|(?:(?:new|proxy)[-_]?)?pass(?:word|wd)?|pwd|(?:(?:access|refresh|api)[-_]?)?token|secret|api[_-]?key|rotate[-_]?url)["']?\s*[:=]"#).expect("fixed credential pattern"));
        // A plain line has no reliable end for a credential value.
        if credential.is_match(text)
            || (text.contains('\\') && credential.is_match(&text.replace('\\', "")))
        {
            return REDACTED.into();
        }
        let mut safe = text.to_owned();
        for secret in self.0.iter() {
            safe = safe.replace(secret, REDACTED);
        }
        let safe = crate::log_redaction::redact(&safe);
        if let Some((_, tail)) = safe.split_once("://")
            && tail
                .split(['/', '?', '#', ' ', '\t'])
                .next()
                .is_some_and(|authority| {
                    authority.contains('@') && !authority.starts_with(REDACTED)
                })
        {
            return REDACTED.into();
        }
        safe
    }

    pub(crate) fn line(&self, line: &str) -> String {
        self.line_at(line, 0)
    }

    fn line_at(&self, line: &str, depth: usize) -> String {
        if depth >= MAX_DEPTH {
            return REDACTED.into();
        }
        let trimmed = line.trim();
        if matches!(trimmed.as_bytes().first(), Some(b'{' | b'[' | b'"')) {
            if let Ok(mut value) = serde_json::from_str::<Value>(trimmed) {
                self.value(&mut value, depth + 1);
                return value.to_string();
            }
            let member = trimmed.strip_suffix(',').unwrap_or(trimmed);
            if member.starts_with('"')
                && let Ok(mut value) = serde_json::from_str::<Value>(&format!("{{{member}}}"))
            {
                self.value(&mut value, depth + 1);
                let mut output = value.to_string();
                output.remove(0);
                output.pop();
                if trimmed.ends_with(',') {
                    output.push(',');
                }
                return output;
            }
        }
        self.text(line)
    }

    pub(crate) fn value(&self, value: &mut Value, depth: usize) {
        if depth >= MAX_DEPTH {
            *value = REDACTED.into();
            return;
        }
        match value {
            Value::Object(fields) => {
                let mut safe = Map::new();
                for (key, mut value) in std::mem::take(fields) {
                    let normalized = key.to_ascii_lowercase().replace(['-', '_'], "");
                    if matches!(
                        normalized.as_str(),
                        "authorization"
                            | "proxyauthorization"
                            | "pass"
                            | "password"
                            | "proxypassword"
                            | "newpassword"
                            | "passwd"
                            | "pwd"
                            | "token"
                            | "accesstoken"
                            | "refreshtoken"
                            | "apitoken"
                            | "secret"
                            | "apikey"
                            | "cookie"
                            | "cookies"
                            | "setcookie"
                            | "rotateurl"
                    ) {
                        value = REDACTED.into();
                    } else {
                        self.value(&mut value, depth + 1);
                    }
                    safe.insert(self.text(&key), value);
                }
                *fields = safe;
            }
            Value::Array(items) => {
                for value in items {
                    self.value(value, depth + 1);
                }
            }
            Value::String(text) => *text = self.line_at(text, depth + 1),
            _ => {}
        }
    }
}

fn remember(
    secrets: &mut Vec<String>,
    option: &str,
    value: &str,
    username: &mut Option<String>,
    password: &mut Option<String>,
) {
    if value.is_empty() {
        return;
    }
    secrets.push(value.into());
    if "--proxy".starts_with(option)
        && let Ok(url) = reqwest::Url::parse(value)
    {
        for (part, target) in [(Some(url.username()), username), (url.password(), password)] {
            if let Some(part) = part.filter(|part| !part.is_empty()) {
                let decoded = percent_encoding::percent_decode_str(part)
                    .decode_utf8_lossy()
                    .into_owned();
                secrets.extend([part.to_owned(), decoded.clone()]);
                *target = Some(decoded);
            }
        }
    } else if "--username".starts_with(option) {
        *username = Some(value.into());
    } else if option == "--pass" {
        *password = Some(value.into());
    }
}

#[derive(Default)]
struct JsonFrame {
    data: Zeroizing<Vec<u8>>,
    depth: usize,
    in_string: bool,
    escaped: bool,
}

impl JsonFrame {
    fn starts(line: &str) -> bool {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix('{') {
            matches!(
                rest.trim_start().as_bytes().first(),
                None | Some(b'"' | b'}')
            )
        } else if let Some(rest) = line.strip_prefix('[') {
            matches!(
                rest.trim_start().as_bytes().first(),
                None | Some(b']' | b'[' | b'{' | b'"' | b'-' | b'0'..=b'9' | b'n' | b't' | b'f')
            )
        } else {
            false
        }
    }

    fn push(&mut self, line: &[u8]) -> bool {
        self.data.extend_from_slice(line);
        for byte in line {
            if self.escaped {
                self.escaped = false;
            } else if self.in_string {
                match byte {
                    b'\\' => self.escaped = true,
                    b'"' => self.in_string = false,
                    _ => {}
                }
            } else {
                match byte {
                    b'"' => self.in_string = true,
                    b'{' | b'[' => self.depth += 1,
                    b'}' | b']' => self.depth = self.depth.saturating_sub(1),
                    _ => {}
                }
            }
        }
        self.depth == 0 && !self.in_string
    }
}

fn filter_stream(
    input: impl Read,
    redactor: &Redactor,
    mut emit: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    let mut reader = BufReader::new(input);
    let mut frame = JsonFrame::default();
    loop {
        let mut line = Zeroizing::new(Vec::new());
        if Read::by_ref(&mut reader)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            if !frame.data.is_empty() {
                emit("[Incomplete structured diagnostic omitted]")?;
            }
            return Ok(());
        }
        if line.len() + frame.data.len() > MAX_LINE {
            emit("[Oversized diagnostic stream omitted]")?;
            // Never resume inside a structured credential value.
            io::copy(&mut reader, &mut io::sink())?;
            return Ok(());
        }
        let text = std::str::from_utf8(&line).ok();
        if !frame.data.is_empty() || text.is_some_and(JsonFrame::starts) {
            if frame.push(&line) {
                match serde_json::from_slice::<Value>(&frame.data) {
                    Ok(mut value) => {
                        redactor.value(&mut value, 0);
                        let safe = if frame
                            .data
                            .iter()
                            .filter(|byte| **byte == b'\n')
                            .nth(1)
                            .is_some()
                        {
                            serde_json::to_string_pretty(&value).map_err(io::Error::other)?
                        } else {
                            value.to_string()
                        };
                        emit(&safe)?;
                    }
                    Err(_) => emit("[Malformed structured diagnostic omitted]")?,
                }
                frame = JsonFrame::default();
            }
        } else if let Some(text) = text {
            emit(&redactor.line(text.trim_end_matches(['\r', '\n'])))?;
        } else {
            emit("[Non-UTF-8 diagnostic omitted]")?;
        }
    }
}

pub(super) fn capture(
    input: impl Read + Send + 'static,
    output: Arc<Mutex<File>>,
    redactor: Arc<Redactor>,
) -> io::Result<JoinHandle<io::Result<()>>> {
    thread::Builder::new()
        .name("native-job-diagnostics".into())
        .spawn(move || {
            filter_stream(input, &redactor, |safe| {
                let mut output = output
                    .lock()
                    .map_err(|_| io::Error::other("Job diagnostic writer failed"))?;
                writeln!(output, "{safe}")
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_pipe_filter_redacts_pretty_json_and_drops_incomplete_frames() -> io::Result<()> {
        let redactor = Redactor::new(&[], None, None);
        let pretty = json!({
            "message":"stdout continues",
            "cookies":[{"name":"sid","value":"synthetic-pretty-stdout-cookie"}],
            "headers":{"Authorization":["synthetic-pretty-stdout-auth"]}
        });
        let stdout = serde_json::to_string_pretty(&pretty).map_err(io::Error::other)?;
        let stderr = concat!(
            "ordinary stderr\n",
            "{\n    \"token\": [\n",
            "    \"synthetic-incomplete-stderr-token\"\n"
        );
        for input in [stdout.as_str(), stderr] {
            let mut persisted = String::new();
            filter_stream(input.as_bytes(), &redactor, |safe| {
                persisted.push_str(safe);
                persisted.push('\n');
                Ok(())
            })?;
            assert!(!persisted.contains("synthetic-"));
            if input == stdout {
                let value: Value = serde_json::from_str(&persisted).map_err(io::Error::other)?;
                assert_eq!(value["message"], "stdout continues");
                assert_eq!(value["cookies"], REDACTED);
            } else {
                assert!(persisted.contains("ordinary stderr"));
                assert!(persisted.contains("Incomplete structured diagnostic omitted"));
            }
        }
        Ok(())
    }

    #[test]
    fn redacts_using_original_field_name_and_suppresses_flat_credential_lines() {
        let redactor = Redactor::new(&[], Some("password"), None);
        let value = json!({"password":"synthetic-hidden-value","other":"kept"});
        let safe = redactor.line(&value.to_string());
        assert!(!safe.contains("synthetic-hidden-value"));
        assert!(safe.contains("kept"));
        assert_eq!(
            redactor.line("failure password=multiple separate words"),
            REDACTED
        );
    }

    #[test]
    fn recursively_redacts_wrapped_json_and_escaped_credentials() {
        let redactor = Redactor::new(&[], None, None);
        let nested = json!({"headers":[{"Authorization":"Bearer opaque marker","Cookie":"sid=fixture-cookie"}],"details":"{\"password\":\"fixture spaced password\",\"proxy\":\"https://fixture-user:fixture-pass@localhost\",\"token\":1234}","message":"retained text"});
        let safe = redactor.line(&nested.to_string());
        assert!(safe.contains("retained text"));
        assert!(serde_json::from_str::<Value>(&safe).is_ok());
        for sentinel in [
            "opaque marker",
            "fixture-cookie",
            "fixture spaced password",
            "fixture-user",
            "fixture-pass",
            "1234",
        ] {
            assert!(!safe.contains(sentinel));
        }
        assert_eq!(redactor.line("stderr Cookie: sid=fixture-cookie"), REDACTED);
        assert!(
            !redactor
                .line(r#"  "stderr": "{\"cookie\":\"fixture-cookie\"}","#)
                .contains("fixture-cookie")
        );
    }
}
