use crate::job_arguments::{REDACTED, sensitive};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Map, Value};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    thread::{self, JoinHandle},
};
use zeroize::Zeroizing;

const MAX_LINE: usize = 1024 * 1024;
const MAX_DEPTH: usize = 12;

#[derive(serde::Serialize)]
pub(crate) struct JobSummary<'a> {
    pub(crate) id: &'a str,
    pub(crate) argv: &'a Value,
    pub(crate) command: &'a Value,
    pub(crate) profile: &'a Value,
    pub(crate) log: PathBuf,
    pub(crate) started: &'a Value,
    pub(crate) units: PathBuf,
}

impl JobSummary<'_> {
    pub(crate) fn from_launch<'a>(id: &'a str, request: &'a Value, path: &Path) -> JobSummary<'a> {
        JobSummary {
            id,
            argv: &request["argv"],
            command: &request["command"],
            profile: &request["profile"],
            log: path.with_extension("log"),
            started: &request["started"],
            units: path.with_extension("units"),
        }
    }
}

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
        let credential = CREDENTIAL.get_or_init(|| regex::Regex::new(r#"(?i)\b(?:set[-_]cookie|cookies?|(?:proxy[-_ ]?)?authorization|(?:proxy[-_]?)?user(?:name)?|(?:(?:new|proxy)[-_]?)?pass(?:word|wd)?|pwd|(?:(?:access|refresh|api)[-_]?)?token|secret|api[_-]?key|rotate[-_]?url)["']?\s*[:=]"#).expect("fixed credential pattern"));
        // A plain line has no reliable end for a credential value.
        if credential.is_match(text)
            || (text.contains('\\') && credential.is_match(&text.replace('\\', "")))
            || text.lines().any(netscape_cookie_header)
            || text.lines().any(netscape_cookie_row)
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

    pub(crate) fn arguments(&self, argv: &[String], depth: usize) -> Vec<String> {
        let mut secret_value = false;
        argv.iter()
            .map(|argument| {
                let (option, inline) = argument
                    .split_once('=')
                    .map_or((argument.as_str(), false), |(option, _)| (option, true));
                if std::mem::take(&mut secret_value) {
                    // Keep recognizing a following sensitive option even if
                    // the preceding invalid option omitted its value.
                    secret_value = sensitive(option) && !inline;
                    REDACTED.into()
                } else if sensitive(option) {
                    if inline {
                        format!("{option}={REDACTED}")
                    } else {
                        secret_value = true;
                        argument.clone()
                    }
                } else if inline {
                    let value = &argument[option.len() + 1..];
                    format!("{option}={}", self.line_at(value, depth))
                } else {
                    self.line_at(argument, depth)
                }
            })
            .collect()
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
                let cookie_export = fields.get("format").and_then(Value::as_str)
                    == Some("netscape")
                    && fields.contains_key("profile_id")
                    && fields.contains_key("count");
                let result_export =
                    fields.contains_key("workflow_revision") && fields.contains_key("run_id");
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
                            | "user"
                            | "username"
                            | "proxyuser"
                            | "proxyusername"
                            | "rows"
                            | "artifacts"
                            | "links"
                    ) || ((cookie_export || result_export) && normalized == "content")
                    {
                        value = REDACTED.into();
                    } else if normalized == "argv"
                        && let Some(argv) = value.as_array().and_then(|items| {
                            items
                                .iter()
                                .map(|item| item.as_str().map(str::to_owned))
                                .collect::<Option<Vec<_>>>()
                        })
                    {
                        value = serde_json::json!(self.arguments(&argv, depth + 1));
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

fn netscape_cookie_header(line: &str) -> bool {
    line.trim() == "# Netscape HTTP Cookie File"
}

fn netscape_cookie_row(line: &str) -> bool {
    // A diagnostic tail may start after the export header. Recognize the
    // typed tab-separated row without depending on preceding stream state.
    let line = line.trim();
    let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
    let fields = line.splitn(7, '\t').collect::<Vec<_>>();
    fields.len() == 7
        && !fields[0].is_empty()
        && matches!(fields[1], "TRUE" | "FALSE")
        && matches!(fields[3], "TRUE" | "FALSE")
        && !fields[4].is_empty()
        && fields[4]
            .strip_prefix('-')
            .unwrap_or(fields[4])
            .bytes()
            .all(|byte| byte.is_ascii_digit())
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

pub(super) fn filter_stream(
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
        if frame.data.is_empty() && text.is_some_and(netscape_cookie_header) {
            // This is a secret export document, not a diagnostic. Consume it
            // without persisting any values, including unusual multiline ones.
            emit("[Cookie export omitted from diagnostics]")?;
            io::copy(&mut reader, &mut io::sink())?;
            return Ok(());
        }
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
