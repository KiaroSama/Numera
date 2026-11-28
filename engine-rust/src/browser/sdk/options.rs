use crate::browser::provider::disables_chromium_sandbox;
use serde_json::{Map, Value};
use std::io;

pub(super) fn chromium_sandbox(options: &mut Map<String, Value>) -> io::Result<()> {
    let mut sandbox = options
        .get("chromiumSandbox")
        .map_or(Some(true), Value::as_bool)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Chromium sandbox option must be boolean",
            )
        })?;
    if let Some(args) = options.get_mut("args").and_then(Value::as_array_mut) {
        let old_len = args.len();
        args.retain(|arg| !arg.as_str().is_some_and(disables_chromium_sandbox));
        if args.len() != old_len {
            if options.get("chromiumSandbox") == Some(&Value::Bool(true)) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Conflicting Chromium sandbox options",
                ));
            }
            sandbox = false;
        }
    }
    options.insert("chromiumSandbox".into(), sandbox.into());
    Ok(())
}

/// Preserve the native launch decision while translating Python-shaped wire
/// keys to the vendor's language-independent driver protocol.
pub fn persistent(options: &Map<String, Value>) -> io::Result<Value> {
    let mut result = Map::new();
    for (key, value) in options {
        let target = match key.as_str() {
            "user_data_dir" => "userDataDir",
            "executable_path" => "executablePath",
            "headless" | "channel" | "args" | "proxy" | "locale" | "screen" | "permissions"
            | "geolocation" | "viewport" => key,
            "ignore_default_args" => "ignoreDefaultArgs",
            "chromium_sandbox" | "chromiumSandbox" => {
                if !value.is_boolean() || result.contains_key("chromiumSandbox") {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Expected one boolean Chromium sandbox option",
                    ));
                }
                "chromiumSandbox"
            }
            "user_agent" => "userAgent",
            "timezone_id" => "timezoneId",
            "is_mobile" => "isMobile",
            "device_scale_factor" => "deviceScaleFactor",
            "has_touch" => "hasTouch",
            "accept_downloads" => "acceptDownloads",
            "color_scheme" => "colorScheme",
            "ignore_https_errors" => "ignoreHTTPSErrors",
            "firefox_user_prefs" => "firefoxUserPrefs",
            "extra_http_headers" => "extraHTTPHeaders",
            "env" => "env",
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Unsupported persistent context option",
                ));
            }
        };
        if value.is_null() {
            if key == "viewport" {
                result.insert("noDefaultViewport".into(), true.into());
            }
            continue;
        }
        let value = if key == "accept_downloads" {
            match value.as_bool() {
                Some(true) => "accept".into(),
                Some(false) => "deny".into(),
                None => return Err(io::Error::other("Download permission must be boolean")),
            }
        } else if matches!(key.as_str(), "env" | "extra_http_headers") {
            Value::Array(
                value
                    .as_object()
                    .ok_or_else(|| io::Error::other("SDK string map required"))?
                    .iter()
                    .map(|(name, value)| {
                        let value = value
                            .as_str()
                            .ok_or_else(|| io::Error::other("SDK string map value required"))?;
                        Ok(serde_json::json!({"name":name,"value":value}))
                    })
                    .collect::<io::Result<Vec<_>>>()?,
            )
        } else if matches!(target, "userDataDir" | "executablePath") {
            #[cfg(windows)]
            {
                if let Some(raw) = value.as_str() {
                    Value::String(
                        dunce::simplified(std::path::Path::new(raw))
                            .to_string_lossy()
                            .into_owned(),
                    )
                } else {
                    value.clone()
                }
            }
            #[cfg(not(windows))]
            {
                value.clone()
            }
        } else {
            value.clone()
        };
        result.insert(target.into(), value);
    }
    if result
        .get("userDataDir")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Persistent profile directory required",
        ));
    }
    Ok(Value::Object(result))
}
