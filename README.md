# Noctane

A desktop music player built with Tauri 2, React, TypeScript, Vite, Zustand and a Rust/SQLite backend.
Noctane plays your local files and, through legitimate provider APIs, online catalogs. It only ever plays
full-length tracks: there are no 30-second previews anywhere.

## Providers

| Provider | Role | Needs | Plays audio |
|---|---|---|---|
| Local files | Your imported library | nothing | yes |
| [Audius](https://docs.audius.co/api/) | Independent artists (not the mainstream catalog) | nothing | yes, full length; streams are verified before a track is offered |
| [Internet Archive](https://archive.org/services/docs/api/) | Openly licensed and public-domain recordings only | nothing | yes, full length |
| [Jamendo](https://developer.jamendo.com/v3.0/docs) | Independent Creative Commons music | free Client ID | yes, full length |
| [MassiveMusic](https://docs.massivemusic.com) (formerly 7digital) | Licensed mainstream catalog | commercial agreement | yes, once credentials exist (**not yet tested live**) |
| [MusicBrainz](https://musicbrainz.org/doc/MusicBrainz_API) + [Cover Art Archive](https://musicbrainz.org/doc/Cover_Art_Archive/API) | Artists, discographies, tracklists, ISRCs, cover art | nothing | **never**: metadata only |

Not implemented, deliberately: YouTube Music scraping or stream extraction, Spotify and YouTube players,
Deezer or iTunes previews, and any DRM or protection bypass.

### What "metadata only" means

MusicBrainz entries (artists, albums, tracklists) are labelled **Metadata only** and can't be played. When you
open a MusicBrainz album, each track is matched to a playable recording at another provider only if the evidence
is strong (an equal ISRC, or the same title and artist with a length within 3 seconds). Anything else stays
metadata only, so a mainstream album normally shows its real tracklist with no playable tracks unless a licensed
provider (MassiveMusic) is configured. An album is marked playable only if every track is.

### Settings and provider states

Settings lists every provider as **Connected**, **Available, no account needed**, **Requires API key**,
**Requires commercial access** or **Disabled**, with exactly what is missing.

## Configuring providers

Credentials live in the Rust backend only. They are never sent to the interface or bundled into it.

1. **Jamendo**: register an application at <https://devportal.jamendo.com>, then paste the Client ID into
   **Settings**. Jamendo's terms make credentials personal and limit the free API to non-commercial use, so each
   person uses their own Client ID and one is never shipped with the app. Each track keeps its Creative Commons
   license (shown on hover over the provider name).
2. **MassiveMusic**: keys are issued under a commercial agreement
   (<https://massivemusic.com/contact>). Set the variables below. Searching works with the key, secret and
   country; streaming also needs `NOCTANE_MASSIVEMUSIC_USER_ID`, because every play must be reported to
   MassiveMusic, and Noctane won't stream what it can't report.
3. Variables can be set in the system environment or in a `.env` file in the app data folder
   (`%APPDATA%\com.noctane.musicplayer\.env` on Windows). See [.env.example](.env.example). Real environment
   variables take precedence.

| Variable | Provider | Purpose |
|---|---|---|
| `NOCTANE_JAMENDO_CLIENT_ID` | Jamendo | Client ID (or use Settings) |
| `NOCTANE_MASSIVEMUSIC_CONSUMER_KEY` | MassiveMusic | OAuth consumer key |
| `NOCTANE_MASSIVEMUSIC_CONSUMER_SECRET` | MassiveMusic | OAuth consumer secret (never leaves the backend) |
| `NOCTANE_MASSIVEMUSIC_COUNTRY` | MassiveMusic | Listener territory, 2 letters |
| `NOCTANE_MASSIVEMUSIC_USER_ID` | MassiveMusic | Partner user for play reporting |
| `NOCTANE_MASSIVEMUSIC_FORMAT_ID` | MassiveMusic | Optional full-length streaming format (default 56) |

Stream URLs are resolved when you press play and are never stored. Short-lived provider URLs are therefore
always fresh, and the catalog cache keeps only metadata.

## Development

```
npm install
npm run tauri dev       # run the desktop app
npm run typecheck       # tsc --noEmit
npm test                # cargo test (Rust unit tests; live network tests are ignored)
npm run build           # tsc + vite build
cargo check --manifest-path src-tauri/Cargo.toml
```

Live provider checks (need internet): `cargo test live_ -- --ignored --nocapture --test-threads=1`.

Set `NOCTANE_DATA_DIR` to run against an isolated data folder.
