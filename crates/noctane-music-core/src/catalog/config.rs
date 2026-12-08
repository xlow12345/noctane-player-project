/// MassiveMusic format ids documented as full-length streaming formats
/// (docs.massivemusic.com/docs/supported-formats). Ids 7, 8, 11, 12 and 13 deliver
/// 30 or 60 second clips by default and are rejected: Noctane never plays clips.
pub const MASSIVE_FULL_LENGTH_FORMATS: [u32; 16] = [
    17, 33, 45, 46, 52, 55, 56, 57, 58, 60, 61, 62, 88, 89, 90, 91,
];
/// AAC 160 kbps, full length. Streaming-only formats avoid transcoding delays.
pub const MASSIVE_DEFAULT_FORMAT: u32 = 56;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MassiveCreds {
    pub consumer_key: String,
    pub consumer_secret: String,
    /// ISO 3166-1 alpha-2 territory of the listener; the API requires it.
    pub country: String,
    pub format_id: u32,
    /// MassiveMusic partner user the plays are reported for. Streaming is refused
    /// without one, because every play must be reported.
    pub user_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundcloudCreds {
    pub client_id: String,
    pub client_secret: String,
}
