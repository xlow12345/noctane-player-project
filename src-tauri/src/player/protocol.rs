//! mpv's JSON IPC, as pure functions: parsing what mpv sends and building what we send.
//! Reference: https://mpv.io/manual/stable/#json-ipc

use serde_json::{json, Value};

/// A line from mpv: either the answer to one of our requests or an asynchronous event.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Reply {
        request_id: u64,
        error: String,
        data: Value,
    },
    Event(Event),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Property {
        name: String,
        data: Value,
    },
    StartFile {
        entry: Option<u64>,
    },
    EndFile {
        reason: String,
        entry: Option<u64>,
        error: Option<String>,
    },
    PlaybackRestart,
    LogMessage(String),
    Other(String),
}

pub fn parse_line(line: &str) -> Option<Incoming> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    if let Some(id) = v.get("request_id").and_then(Value::as_u64) {
        return Some(Incoming::Reply {
            request_id: id,
            error: v
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("success")
                .to_string(),
            data: v.get("data").cloned().unwrap_or(Value::Null),
        });
    }
    let name = v.get("event")?.as_str()?;
    let entry = v.get("playlist_entry_id").and_then(Value::as_u64);
    Some(Incoming::Event(match name {
        "property-change" => Event::Property {
            name: v.get("name")?.as_str()?.to_string(),
            data: v.get("data").cloned().unwrap_or(Value::Null),
        },
        "start-file" => Event::StartFile { entry },
        "end-file" => Event::EndFile {
            reason: v
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            entry,
            error: v
                .get("file_error")
                .and_then(Value::as_str)
                .map(str::to_string),
        },
        "playback-restart" => Event::PlaybackRestart,
        "log-message" => Event::LogMessage(v.get("text")?.as_str()?.to_owned()),
        other => Event::Other(other.to_string()),
    }))
}

/// A command with its request id, newline-terminated, ready to write to the pipe.
pub fn command_line(request_id: u64, args: &[Value]) -> String {
    format!("{}\n", json!({ "command": args, "request_id": request_id }))
}

/// Value for mpv's per-file `http-header-fields` string-list option.
pub fn header_value(headers: &[(String, String)]) -> Option<String> {
    (!headers.is_empty()).then(|| {
        headers
            .iter()
            .map(|(name, value)| {
                format!("{name}: {value}")
                    .replace('\\', "\\\\")
                    .replace(',', "\\,")
            })
            .collect::<Vec<_>>()
            .join(",")
    })
}

/// Where a track's audio comes from, validated before mpv is allowed to open it.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    File(std::path::PathBuf),
    Url(String),
}

impl Target {
    /// mpv would happily open `lavfi://`, `av://`, `edl://` and the like, so only plain
    /// existing files and http(s) URLs are accepted.
    pub fn validate_file(path: &str) -> Result<Target, String> {
        if path.contains("://") || path.starts_with("\\\\") {
            return Err("Only local files can be played from the library".into());
        }
        let p = std::path::PathBuf::from(path);
        match std::fs::metadata(&p) {
            Ok(m) if m.is_file() => Ok(Target::File(p)),
            Ok(_) => Err("That path isn't a file".into()),
            Err(_) => Err("The file is missing or can't be read".into()),
        }
    }

    pub fn validate_url(url: &str) -> Result<Target, String> {
        if url.starts_with("https://") || url.starts_with("http://") {
            Ok(Target::Url(url.to_string()))
        } else {
            Err("The provider returned a stream address that isn't http(s)".into())
        }
    }

    pub fn as_arg(&self) -> String {
        match self {
            Target::File(p) => p.to_string_lossy().into_owned(),
            Target::Url(u) => u.clone(),
        }
    }
}

/// What the engine reports to the interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Idle,
    Loading,
    Playing,
    Paused,
}

/// Playback status from mpv's own properties.
pub fn derive_status(idle_active: bool, paused: bool, core_idle: bool, buffering: bool) -> Status {
    if idle_active {
        Status::Idle
    } else if paused {
        Status::Paused
    } else if core_idle || buffering {
        Status::Loading
    } else {
        Status::Playing
    }
}

/// A readable reason for a failed load.
pub fn describe_file_error(error: Option<&str>) -> String {
    match error {
        Some("loading failed") => {
            "the audio couldn't be loaded (the source may be offline or restricted)".into()
        }
        Some("unrecognized file format") => "the audio format isn't supported".into(),
        Some("demuxing failed") | Some("decoding failed") => "the audio couldn't be decoded".into(),
        Some(other) if !other.is_empty() => format!("the audio engine reported: {other}"),
        _ => "the audio engine couldn't play this track".into(),
    }
}

pub fn seek_seconds(ms: u64) -> f64 {
    ms as f64 / 1000.0
}

/// Volume 0.0–1.0 from the interface to mpv's 0–100 scale, clamped.
pub fn mpv_volume(volume: f64) -> f64 {
    (volume.clamp(0.0, 1.0) * 100.0 * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replies_and_property_changes() {
        assert_eq!(
            parse_line(r#"{"data":{"playlist_entry_id":3},"request_id":7,"error":"success"}"#),
            Some(Incoming::Reply {
                request_id: 7,
                error: "success".into(),
                data: json!({"playlist_entry_id": 3})
            })
        );
        assert_eq!(
            parse_line(r#"{"event":"property-change","id":1,"name":"time-pos","data":12.5}"#),
            Some(Incoming::Event(Event::Property {
                name: "time-pos".into(),
                data: json!(12.5)
            }))
        );
        // An unavailable property has no data.
        assert_eq!(
            parse_line(r#"{"event":"property-change","id":2,"name":"duration"}"#),
            Some(Incoming::Event(Event::Property {
                name: "duration".into(),
                data: Value::Null
            }))
        );
    }

    #[test]
    fn parses_file_lifecycle_events() {
        assert_eq!(
            parse_line(r#"{"event":"start-file","playlist_entry_id":4}"#),
            Some(Incoming::Event(Event::StartFile { entry: Some(4) }))
        );
        assert_eq!(
            parse_line(
                r#"{"event":"end-file","reason":"error","playlist_entry_id":4,"file_error":"loading failed"}"#
            ),
            Some(Incoming::Event(Event::EndFile {
                reason: "error".into(),
                entry: Some(4),
                error: Some("loading failed".into())
            }))
        );
        assert_eq!(
            parse_line(r#"{"event":"idle"}"#),
            Some(Incoming::Event(Event::Other("idle".into())))
        );
    }

    #[test]
    fn ignores_garbage() {
        assert_eq!(parse_line("not json"), None);
        assert_eq!(parse_line(r#"{"hello":1}"#), None);
        assert_eq!(parse_line(""), None);
    }

    #[test]
    fn commands_are_one_json_line() {
        let line = command_line(5, &[json!("seek"), json!(12.5), json!("absolute+exact")]);
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1);
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["request_id"], 5);
        assert_eq!(v["command"][0], "seek");
    }

    #[test]
    fn header_value_escapes_commas_and_backslashes_for_the_mpv_list() {
        assert_eq!(header_value(&[]), None);
        let value = header_value(&[
            ("Accept".into(), "audio/mpeg, */*".into()),
            ("Other".into(), r"a\b".into()),
        ])
        .unwrap();
        assert_eq!(value, r"Accept: audio/mpeg\, */*,Other: a\\b");
    }

    #[test]
    fn only_plain_files_and_http_urls_may_be_opened() {
        for bad in [
            "lavfi://sine",
            "av://x",
            "edl://a",
            "\\\\server\\share\\a.mp3",
            "file:///C:/a.mp3",
        ] {
            assert!(Target::validate_file(bad).is_err(), "{bad}");
        }
        assert!(Target::validate_file("C:\\definitely\\not\\here.mp3").is_err());
        let here = std::env::current_exe().unwrap();
        assert!(Target::validate_file(&here.to_string_lossy()).is_ok());
        assert!(Target::validate_file(&here.parent().unwrap().to_string_lossy()).is_err());

        assert!(Target::validate_url("https://x/y.mp3").is_ok());
        assert!(Target::validate_url("http://x/y.mp3").is_ok());
        for bad in [
            "file:///x",
            "lavfi://sine",
            "ftp://x",
            "C:\\a.mp3",
            "javascript:1",
        ] {
            assert!(Target::validate_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn status_comes_from_mpv_properties() {
        assert_eq!(derive_status(true, false, true, false), Status::Idle);
        assert_eq!(derive_status(false, true, true, false), Status::Paused);
        assert_eq!(derive_status(false, false, true, false), Status::Loading);
        assert_eq!(derive_status(false, false, false, true), Status::Loading);
        assert_eq!(derive_status(false, false, false, false), Status::Playing);
    }

    #[test]
    fn errors_are_described_for_people() {
        assert!(describe_file_error(Some("loading failed")).contains("couldn't be loaded"));
        assert!(describe_file_error(Some("unrecognized file format")).contains("isn't supported"));
        assert!(describe_file_error(None).contains("couldn't play"));
    }

    #[test]
    fn units_are_converted() {
        assert_eq!(seek_seconds(61_500), 61.5);
        assert_eq!(mpv_volume(0.8), 80.0);
        assert_eq!(mpv_volume(2.0), 100.0);
        assert_eq!(mpv_volume(-1.0), 0.0);
    }
}
