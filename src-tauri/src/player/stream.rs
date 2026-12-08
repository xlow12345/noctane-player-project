//! Diagnostics and validity for yt-dlp's short-lived media URLs.

use std::fmt;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const EXPIRY_MARGIN: Duration = Duration::from_secs(30);
// Ignore outlier timestamps beyond a normal pre-playback interval.
const MAX_READINESS_WAIT: Duration = Duration::from_secs(30);

#[derive(serde::Deserialize)]
pub(super) struct ExtractedStream {
    pub url: String,
    #[serde(default)]
    pub http_headers: std::collections::BTreeMap<String, String>,
    pub available_at: Option<serde_json::Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ExtractionMode {
    #[default]
    Unchecked,
    Checked,
}

impl ExtractionMode {
    pub fn satisfies(self, requested: Self) -> bool {
        self == Self::Checked || requested == Self::Unchecked
    }
}

pub(super) struct ResolvedStream {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub client: Option<&'static str>,
    pub available_at: Option<SystemTime>,
    pub ready_at: Option<Instant>,
    pub extraction_mode: ExtractionMode,
    cached_until: Instant,
    provider_expiry: Option<SystemTime>,
}

impl ResolvedStream {
    pub fn new(info: ExtractedStream, ttl: Duration) -> Result<Self, Failure> {
        Self::new_with_clocks(info, ttl, SystemTime::now, Instant::now)
    }

    fn new_with_clocks(
        info: ExtractedStream,
        ttl: Duration,
        wall_clock: impl FnOnce() -> SystemTime,
        monotonic_clock: impl FnOnce() -> Instant,
    ) -> Result<Self, Failure> {
        let parsed = reqwest::Url::parse(&info.url).map_err(|_| Failure::InvalidUrl)?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err(Failure::InvalidUrl);
        }
        let provider_expiry = parsed
            .query_pairs()
            .filter(|(name, _)| name == "expire")
            .map(|(_, value)| {
                let seconds = value.parse::<u64>().map_err(|_| Failure::InvalidUrl)?;
                UNIX_EPOCH
                    .checked_add(Duration::from_secs(seconds))
                    .ok_or(Failure::InvalidUrl)
            })
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .min();
        let client = parsed.query_pairs().find_map(|(name, value)| {
            if name != "c" {
                return None;
            }
            match value.as_ref() {
                "VISIONOS" => Some("VISIONOS"),
                "TVHTML5" => Some("TVHTML5"),
                _ => None,
            }
        });
        // A scheduling gap between samples may delay the deadline, but must never advance it.
        let now = wall_clock();
        let monotonic_now = monotonic_clock();
        // yt-dlp returns Unix seconds and can include a fractional skip offset.
        let available_at = info
            .available_at
            .and_then(|value| value.as_f64())
            .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
            .and_then(|duration| UNIX_EPOCH.checked_add(duration))
            .filter(|timestamp| {
                timestamp
                    .duration_since(now)
                    .map_or(true, |wait| wait <= MAX_READINESS_WAIT)
            });
        let ready_at = available_at.and_then(|timestamp| {
            let wait = timestamp.duration_since(now).ok()?;
            (!wait.is_zero()).then(|| monotonic_now + wait)
        });
        if let (Some(timestamp), Some(expiry)) = (available_at, provider_expiry) {
            if ready_at.is_some()
                && !expiry
                    .duration_since(timestamp)
                    .is_ok_and(|remaining| remaining > EXPIRY_MARGIN)
            {
                return Err(Failure::Expired);
            }
        }
        let stream = Self {
            url: info.url,
            headers: info
                .http_headers
                .into_iter()
                .filter(|(name, value)| {
                    // Forward the extractor's public request metadata, excluding credentials.
                    matches!(
                        name.to_ascii_lowercase().as_str(),
                        "user-agent"
                            | "accept"
                            | "accept-language"
                            | "sec-fetch-mode"
                            | "origin"
                            | "referer"
                    ) && !value.chars().any(char::is_control)
                        && (!matches!(name.to_ascii_lowercase().as_str(), "origin" | "referer")
                            || matches!(
                                value.as_str(),
                                "https://www.youtube.com"
                                    | "https://music.youtube.com"
                                    | "https://www.youtube.com/"
                                    | "https://music.youtube.com/"
                            ))
                })
                .collect(),
            client,
            available_at,
            ready_at,
            extraction_mode: ExtractionMode::Unchecked,
            cached_until: monotonic_now + ttl,
            provider_expiry,
        };
        if !stream.is_fresh() {
            return Err(Failure::Expired);
        }
        Ok(stream)
    }

    #[cfg(test)]
    pub fn expire_for_test(&mut self) {
        self.cached_until = Instant::now();
    }

    pub fn is_fresh(&self) -> bool {
        Instant::now() < self.cached_until
            && self.provider_expiry.is_none_or(|expiry| {
                expiry
                    .duration_since(SystemTime::now())
                    .is_ok_and(|remaining| remaining > EXPIRY_MARGIN)
            })
    }
}

// Debug output is used by Result's assertions. The URL and header values must stay private.
impl fmt::Debug for ResolvedStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedStream").finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    Extraction,
    Executable,
    InvalidUrl,
    Expired,
    Http(u16),
    Network,
    Dns,
    Decode,
    Format,
    Unavailable,
    Restricted,
    Ipc,
    Timeout,
    Load,
    Replaced,
}

impl Failure {
    /// Recognize useful stderr/log-message signals without retaining or returning their text.
    pub fn from_diagnostic(text: &str) -> Option<Self> {
        let text = text.to_ascii_lowercase();
        for marker in [
            "http error ",
            "http status ",
            "server returned ",
            "http/1.1 ",
            "http/2 ",
        ] {
            if let Some(code) = text
                .split_once(marker)
                .and_then(|(_, tail)| tail.get(..3))
                .and_then(|digits| digits.parse::<u16>().ok())
                .filter(|code| (400..600).contains(code))
            {
                return Some(Self::Http(code));
            }
        }
        if text.contains("confirm you")
            || text.contains("private video")
            || text.contains("members-only")
            || text.contains("sign in to")
            || text.contains("not available in your country")
            || text.contains("not made this video available in your country")
        {
            Some(Self::Restricted)
        } else if text.contains("video unavailable")
            || text.contains("video is unavailable")
            || text.contains("video has been removed")
            || text.contains("this video is not available")
        {
            Some(Self::Unavailable)
        } else if text.contains("requested format is not available")
            || text.contains("no video formats")
            || text.contains("unrecognized file format")
        {
            Some(Self::Format)
        } else if text.contains("decoding failed")
            || text.contains("demuxing failed")
            || text.contains("error while decoding")
            || text.contains("failed to initialize a decoder")
            || text.contains("no audio or video streams selected")
        {
            Some(Self::Decode)
        } else if text.contains("could not resolve")
            || text.contains("couldn't resolve")
            || text.contains("name or service not known")
            || text.contains("getaddrinfo")
            || text.contains("name resolution")
        {
            Some(Self::Dns)
        } else if text.contains("timed out") || text.contains("timeout") {
            Some(Self::Timeout)
        } else if [
            "connection reset",
            "connection refused",
            "connection failed",
            "network is unreachable",
            "network unreachable",
            "remote end closed",
            "unable to connect",
            "could not connect",
            "failed to connect",
            "tls handshake",
            "certificate verify failed",
            "connection aborted",
        ]
        .iter()
        .any(|hint| text.contains(hint))
        {
            Some(Self::Network)
        } else {
            None
        }
    }

    pub fn transient(self) -> bool {
        matches!(
            self,
            Self::Network | Self::Dns | Self::Timeout | Self::Http(408 | 500..=599)
        )
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Extraction => "extraction",
            Self::Executable => "executable",
            Self::InvalidUrl => "invalid_url",
            Self::Expired => "expired_url",
            Self::Http(_) => "http",
            Self::Network => "network",
            Self::Dns => "dns",
            Self::Decode => "decoder",
            Self::Format => "format",
            Self::Unavailable => "unavailable",
            Self::Restricted => "restricted",
            Self::Ipc => "ipc",
            Self::Timeout => "timeout",
            Self::Load => "load",
            Self::Replaced => "replaced",
        }
    }

    pub fn http_status(self) -> Option<u16> {
        match self {
            Self::Http(code) => Some(code),
            _ => None,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let description = match self {
            Self::Extraction => "yt-dlp couldn't extract this track. Check that yt-dlp is up to date.",
            Self::Executable => "yt-dlp couldn't be started. Check the yt-dlp installation.",
            Self::InvalidUrl => "YouTube returned an invalid audio address.",
            Self::Expired => "YouTube returned an expired audio address.",
            Self::Http(403) => "YouTube refused the audio request (HTTP 403).",
            Self::Http(404) => "YouTube's audio stream was not found (HTTP 404).",
            Self::Http(429) => "Network error: YouTube is rate-limiting audio requests (HTTP 429). Try again later.",
            Self::Http(408 | 500..=599) => return write!(f, "Network error: the audio server returned HTTP {}.", self.http_status().unwrap()),
            Self::Http(code) => return write!(f, "The audio server returned HTTP {code}."),
            Self::Network => "Network error: the audio server couldn't be reached.",
            Self::Dns => "Network error: the audio server's address couldn't be resolved.",
            Self::Decode => "mpv couldn't decode this track's audio.",
            Self::Format => "No supported audio format was available for this track.",
            Self::Unavailable => "This track is unavailable on YouTube.",
            Self::Restricted => "YouTube restricted access to this track.",
            Self::Ipc => "Communication with the audio engine failed. Try playing the track again.",
            Self::Timeout => "Network error: the audio took too long to start.",
            Self::Load => "mpv couldn't open the audio stream.",
            Self::Replaced => "a newer playback request replaced this one",
        };
        f.write_str(description)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_signed_expiry_and_only_keeps_public_http_metadata() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let info = |seconds: &str| {
            serde_json::from_value(json!({
                "url": format!("https://example.test/stream?expire={seconds}&sig=PRIVATE"),
                "http_headers": {
                    "Accept": "audio/mpeg, */*",
                    "User-Agent": "fixture",
                    "Authorization": "PRIVATE",
                    "Cookie": "PRIVATE",
                    "Origin": "PRIVATE",
                    "Referer": "https://www.youtube.com/?token=PRIVATE",
                    "Accept-Language": "en\r\nInjected: PRIVATE",
                }
            }))
            .unwrap()
        };
        assert_eq!(
            ResolvedStream::new(info(&(now - 1).to_string()), Duration::from_secs(600))
                .unwrap_err(),
            Failure::Expired
        );
        assert_eq!(
            ResolvedStream::new(info(&(now + 5).to_string()), Duration::from_secs(600))
                .unwrap_err(),
            Failure::Expired
        );
        assert_eq!(
            ResolvedStream::new(info("invalid"), Duration::from_secs(600)).unwrap_err(),
            Failure::InvalidUrl
        );

        let stream =
            ResolvedStream::new(info(&(now + 600).to_string()), Duration::from_secs(600)).unwrap();
        assert_eq!(
            stream.headers,
            vec![
                ("Accept".into(), "audio/mpeg, */*".into()),
                ("User-Agent".into(), "fixture".into())
            ]
        );
        assert!(!format!("{stream:?}").contains("PRIVATE"));
    }

    #[test]
    fn only_a_plausible_future_timestamp_delays_playback() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        let stream = |available_at: Value| {
            let info = serde_json::from_value(json!({
                "url": "https://example.test/stream?c=VISIONOS",
                "available_at": available_at,
            }))
            .unwrap();
            ResolvedStream::new(info, Duration::from_secs(600)).unwrap()
        };
        use serde_json::Value;
        let absent = serde_json::from_value(json!({"url": "https://example.test/stream"})).unwrap();
        assert!(ResolvedStream::new(absent, Duration::from_secs(600))
            .unwrap()
            .ready_at
            .is_none());
        for stamp in [
            Value::Null,
            json!("NA"),
            json!({"time": now}),
            json!(-5),
            json!(1e40),
            json!(now + 90.0),
        ] {
            let stream = stream(stamp);
            assert!(stream.available_at.is_none());
            assert!(stream.ready_at.is_none());
        }
        let past = stream(json!(now - 3.0));
        assert!(past.available_at.is_some());
        assert!(past.ready_at.is_none());
        let future = stream(json!(now + 3.25));
        assert!(future.ready_at.unwrap() > Instant::now());
        assert_eq!(future.client, Some("VISIONOS"));
    }

    #[test]
    fn a_gap_between_clock_samples_cannot_make_readiness_early() {
        use std::cell::Cell;

        let wall_start = Duration::from_secs(1_750_000_000);
        let monotonic_start = Instant::now();
        let gap = Duration::from_millis(750);
        let advertised_delay = Duration::from_millis(1250);
        let elapsed = Cell::new(Duration::ZERO);
        let info = serde_json::from_value(json!({
            "url": "https://example.test/stream",
            "available_at": (wall_start + advertised_delay).as_secs_f64(),
        }))
        .unwrap();
        let stream = ResolvedStream::new_with_clocks(
            info,
            Duration::from_secs(600),
            || {
                let wall_sample = UNIX_EPOCH + wall_start + elapsed.get();
                elapsed.set(elapsed.get() + gap);
                wall_sample
            },
            || {
                let monotonic_sample = monotonic_start + elapsed.get();
                elapsed.set(elapsed.get() + gap);
                monotonic_sample
            },
        )
        .unwrap();

        assert_eq!(
            stream.available_at,
            Some(UNIX_EPOCH + wall_start + advertised_delay)
        );
        assert_eq!(
            stream.ready_at,
            Some(monotonic_start + gap + advertised_delay)
        );
    }

    #[test]
    fn rejects_a_stream_that_will_no_longer_be_fresh_at_readiness() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let info = serde_json::from_value(json!({
            "url": format!("https://example.test/stream?expire={}", now + 32),
            "available_at": now + 7,
        }))
        .unwrap();
        assert_eq!(
            ResolvedStream::new(info, Duration::from_secs(600)).unwrap_err(),
            Failure::Expired,
        );
    }

    #[test]
    fn classifies_http_extractor_and_decoder_failures_without_raw_diagnostics() {
        for (text, failure) in [
            (
                "HTTP error 403 Forbidden https://example.test/?sig=PRIVATE",
                Failure::Http(403),
            ),
            ("Server returned 404 Not Found", Failure::Http(404)),
            ("HTTP Error 429: Too Many Requests", Failure::Http(429)),
            ("HTTP Error 503: Service Unavailable", Failure::Http(503)),
            ("Temporary failure in name resolution", Failure::Dns),
            ("Connection reset by peer", Failure::Network),
            ("Operation timed out", Failure::Timeout),
            ("decoding failed", Failure::Decode),
            ("ERROR: Requested format is not available", Failure::Format),
            ("ERROR: This video is unavailable", Failure::Unavailable),
            (
                "ERROR: Sign in to confirm you’re not a bot",
                Failure::Restricted,
            ),
        ] {
            assert_eq!(Failure::from_diagnostic(text), Some(failure));
            assert!(!failure.to_string().contains("PRIVATE"));
        }
        assert!(Failure::Http(503).transient());
        assert!(!Failure::Http(429).transient());
        assert!(!Failure::Unavailable.transient());
    }
}
