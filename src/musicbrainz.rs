//! MusicBrainz + Cover Art Archive client (Tag Sources > MusicBrainz).
//!
//! RE notes: Mp3tag ships this as a script, `data\sources\MusicBrainz.src`
//! (v1.17). From it we know the workflow and endpoints it uses:
//! * search: `https://musicbrainz.org/ws/2/release/?fmt=json&limit=50&query=`
//!   with `release:<album> AND artist:(<artist>)`, where the artist prefers
//!   ALBUMARTIST over ARTIST and the characters `+!(){}[]^"~*?:\` are removed
//!   from the search terms first;
//! * details: `https://musicbrainz.org/ws/2/release/<id>`;
//! * covers: `http://coverartarchive.org/release/<id>/front...`;
//! * fields written include ALBUM, ALBUMARTIST, YEAR, DISCNUMBER, track
//!   titles/artists/numbers and the cover.
//!
//! The code here is our own implementation of that workflow. Network calls
//! are blocking; the UI runs them on a background thread (`tag_sources.rs`).
//!
//! MusicBrainz rules we follow (https://musicbrainz.org/doc/MusicBrainz_API):
//! * send a meaningful User-Agent,
//! * make at most one request per second (enforced by `rate_limit`),
//! * HTTP 503 means "slow down": we wait and retry.
//!
//! MusicBrainz data is CC0 (public domain). Cover images belong to their
//! respective owners; the Cover Art Archive hosts them for this kind of use.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::model::Field;

const MB_BASE: &str = "https://musicbrainz.org/ws/2";
const CAA_BASE: &str = "https://coverartarchive.org";

/// Identifies this app to MusicBrainz (required by their API rules).
const USER_AGENT: &str = concat!(
    env!("CARGO_PKG_NAME"),
    "/",
    env!("CARGO_PKG_VERSION"),
    " (desktop tag editor)"
);

/// Largest cover download we accept (originals can be several MB).
const MAX_COVER_BYTES: u64 = 32 * 1024 * 1024;

// ---------------------------------------------------------------------------
// JSON types (only the fields we use; everything else is ignored)
// ---------------------------------------------------------------------------
// `#[serde(default)]` keeps parsing working when MusicBrainz omits a field,
// and `Option` is used where the API may send `null`.

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ArtistCredit {
    pub name: String,
    /// Text placed after this artist, e.g. " feat. " or " & ".
    pub joinphrase: Option<String>,
}

/// Join an artist credit list into display text: "A feat. B".
pub fn credit_string(credits: &[ArtistCredit]) -> String {
    credits
        .iter()
        .map(|c| format!("{}{}", c.name, c.joinphrase.as_deref().unwrap_or("")))
        .collect()
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Label {
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct LabelInfo {
    pub label: Option<Label>,
    #[serde(rename = "catalog-number")]
    pub catalog_number: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Genre {
    pub name: String,
    /// Number of user votes; we pick the most-voted genre.
    pub count: u32,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ReleaseGroup {
    #[serde(rename = "primary-type")]
    pub primary_type: Option<String>,
    #[serde(rename = "first-release-date")]
    pub first_release_date: Option<String>,
    pub genres: Vec<Genre>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct MediumSummary {
    pub format: Option<String>,
}

/// One row of the search results.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ReleaseSummary {
    pub id: String,
    pub title: String,
    /// Search relevance 0-100.
    pub score: u32,
    pub date: Option<String>,
    pub country: Option<String>,
    #[serde(rename = "track-count")]
    pub track_count: u32,
    #[serde(rename = "artist-credit")]
    pub artist_credit: Vec<ArtistCredit>,
    pub media: Vec<MediumSummary>,
    #[serde(rename = "label-info")]
    pub label_info: Vec<LabelInfo>,
    #[serde(rename = "release-group")]
    pub release_group: Option<ReleaseGroup>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SearchResponse {
    releases: Vec<ReleaseSummary>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Track {
    pub position: u32,
    pub title: String,
    /// Length in milliseconds.
    pub length: Option<u64>,
    #[serde(rename = "artist-credit")]
    pub artist_credit: Vec<ArtistCredit>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Medium {
    /// Disc number, 1-based.
    pub position: u32,
    pub format: Option<String>,
    pub tracks: Vec<Track>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct CoverArtInfo {
    /// `true` if the Cover Art Archive has a front cover for this release.
    pub front: bool,
}

/// Full release details (search result + track list).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Release {
    pub id: String,
    pub title: String,
    pub date: Option<String>,
    pub country: Option<String>,
    #[serde(rename = "artist-credit")]
    pub artist_credit: Vec<ArtistCredit>,
    pub media: Vec<Medium>,
    #[serde(rename = "label-info")]
    pub label_info: Vec<LabelInfo>,
    #[serde(rename = "release-group")]
    pub release_group: Option<ReleaseGroup>,
    pub genres: Vec<Genre>,
    #[serde(rename = "cover-art-archive")]
    pub cover_art_archive: CoverArtInfo,
}

// ---------------------------------------------------------------------------
// Display helpers
// ---------------------------------------------------------------------------

/// "1975-11-21" -> "1975".
fn year_of(date: Option<&str>) -> String {
    date.unwrap_or("").chars().take(4).collect()
}

/// First label name, if any.
fn first_label(info: &[LabelInfo]) -> String {
    info.iter()
        .find_map(|l| l.label.as_ref().map(|x| x.name.clone()))
        .unwrap_or_default()
}

impl ReleaseSummary {
    pub fn artist(&self) -> String {
        credit_string(&self.artist_credit)
    }

    pub fn year(&self) -> String {
        year_of(self.date.as_deref())
    }

    pub fn label(&self) -> String {
        first_label(&self.label_info)
    }

    /// "CD", "2×CD", "12\" Vinyl + CD"...
    pub fn format(&self) -> String {
        let mut parts: Vec<(String, usize)> = Vec::new();
        for m in &self.media {
            let f = m.format.clone().unwrap_or_else(|| "?".into());
            match parts.iter_mut().find(|(name, _)| *name == f) {
                Some((_, n)) => *n += 1,
                None => parts.push((f, 1)),
            }
        }
        parts
            .into_iter()
            .map(|(f, n)| if n > 1 { format!("{n}×{f}") } else { f })
            .collect::<Vec<_>>()
            .join(" + ")
    }
}

/// One track with its disc context, in release order.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackRef {
    pub disc: u32,
    pub disc_total: u32,
    pub track: u32,
    pub track_total: u32,
    pub title: String,
    pub artist: String,
    pub length_secs: Option<u64>,
}

impl Release {
    pub fn artist(&self) -> String {
        credit_string(&self.artist_credit)
    }

    pub fn label(&self) -> String {
        first_label(&self.label_info)
    }

    /// Year of this release, or the original year when `original` is set
    /// (falls back to the other one if missing).
    pub fn year(&self, original: bool) -> String {
        let release = year_of(self.date.as_deref());
        let first = year_of(
            self.release_group
                .as_ref()
                .and_then(|g| g.first_release_date.as_deref()),
        );
        let (preferred, fallback) = if original {
            (first, release)
        } else {
            (release, first)
        };
        if preferred.is_empty() {
            fallback
        } else {
            preferred
        }
    }

    /// Most-voted genre, in Title Case. Release-group genres are preferred:
    /// they collect far more votes than individual releases.
    pub fn genre(&self) -> String {
        let group = self.release_group.as_ref().map(|g| g.genres.as_slice());
        let pick = |g: &[Genre]| g.iter().max_by_key(|x| x.count).map(|x| x.name.clone());
        group
            .and_then(pick)
            .or_else(|| pick(&self.genres))
            .map(|g| crate::script::mixed_case(&g, "-/"))
            .unwrap_or_default()
    }

    /// All tracks of all discs, in order.
    pub fn tracks(&self) -> Vec<TrackRef> {
        let disc_total = self.media.len() as u32;
        let mut out = Vec::new();
        for medium in &self.media {
            let track_total = medium.tracks.len() as u32;
            for t in &medium.tracks {
                // Track artist, or the album artist when the track has none.
                let artist = if t.artist_credit.is_empty() {
                    self.artist()
                } else {
                    credit_string(&t.artist_credit)
                };
                out.push(TrackRef {
                    disc: medium.position.max(1),
                    disc_total,
                    track: t.position,
                    track_total,
                    title: t.title.clone(),
                    artist,
                    length_secs: t.length.map(|ms| (ms + 500) / 1000),
                });
            }
        }
        out
    }

    /// The tag values to write to the file matched with `track`, filtered
    /// by the user's field choices.
    pub fn tag_values(&self, track: &TrackRef, opts: &LookupOptions) -> Vec<(Field, String)> {
        let mut v = Vec::new();
        if opts.title {
            v.push((Field::Title, track.title.clone()));
        }
        if opts.artist {
            v.push((Field::Artist, track.artist.clone()));
        }
        if opts.album {
            v.push((Field::Album, self.title.clone()));
        }
        if opts.album_artist {
            v.push((Field::AlbumArtist, self.artist()));
        }
        if opts.year {
            let y = self.year(opts.original_year);
            if !y.is_empty() {
                v.push((Field::Year, y));
            }
        }
        if opts.track {
            let n = if opts.pad_track {
                format!("{:02}", track.track)
            } else {
                track.track.to_string()
            };
            v.push((Field::Track, n));
        }
        // Disc numbers only make sense for multi-disc releases.
        if opts.disc && track.disc_total > 1 {
            v.push((Field::Disc, format!("{}/{}", track.disc, track.disc_total)));
        }
        if opts.genre {
            let g = self.genre();
            if !g.is_empty() {
                v.push((Field::Genre, g));
            }
        }
        v
    }
}

// ---------------------------------------------------------------------------
// Options (remembered between runs)
// ---------------------------------------------------------------------------

/// Which Cover Art Archive size to download.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CoverSize {
    Px500,
    Px1200,
    /// The uploaded original (can be large).
    Original,
}

impl CoverSize {
    pub const ALL: [CoverSize; 3] = [CoverSize::Px500, CoverSize::Px1200, CoverSize::Original];

    pub fn label(self) -> &'static str {
        match self {
            CoverSize::Px500 => "500 px",
            CoverSize::Px1200 => "1200 px",
            CoverSize::Original => "Original size",
        }
    }

    /// URL suffix used by the Cover Art Archive.
    fn suffix(self) -> &'static str {
        match self {
            CoverSize::Px500 => "-500",
            CoverSize::Px1200 => "-1200",
            CoverSize::Original => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LookupOptions {
    pub title: bool,
    pub artist: bool,
    pub album: bool,
    pub album_artist: bool,
    pub year: bool,
    /// Use the original release year (release group) instead of this
    /// edition's year - handy for remasters.
    pub original_year: bool,
    pub track: bool,
    /// Write "03" instead of "3".
    pub pad_track: bool,
    pub disc: bool,
    pub genre: bool,
    pub cover: bool,
    pub cover_size: CoverSize,
}

impl Default for LookupOptions {
    fn default() -> Self {
        LookupOptions {
            title: true,
            artist: true,
            album: true,
            album_artist: true,
            year: true,
            original_year: false,
            track: true,
            pad_track: true,
            disc: true,
            genre: true,
            cover: true,
            cover_size: CoverSize::Px1200,
        }
    }
}

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

/// Build the Lucene search query, mirroring Mp3tag's MusicBrainz source:
/// special characters are removed and empty parts are skipped.
pub fn build_query(artist: &str, album: &str) -> String {
    fn clean(s: &str) -> String {
        let special = "+!(){}[]^\"~*?:\\/";
        s.chars()
            .map(|c| if special.contains(c) { ' ' } else { c })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
    let (artist, album) = (clean(artist), clean(album));
    let mut parts = Vec::new();
    if !album.is_empty() {
        parts.push(format!("release:({album})"));
    }
    if !artist.is_empty() {
        parts.push(format!("artist:({artist})"));
    }
    parts.join(" AND ")
}

/// Time of the last MusicBrainz request, shared by all threads.
static LAST_REQUEST: Mutex<Option<Instant>> = Mutex::new(None);

/// Sleep so that MusicBrainz requests are at least ~1 s apart.
fn rate_limit() {
    let mut last = LAST_REQUEST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = *last {
        let min_gap = Duration::from_millis(1100);
        let elapsed = t.elapsed();
        if elapsed < min_gap {
            std::thread::sleep(min_gap - elapsed);
        }
    }
    *last = Some(Instant::now());
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

/// Why a MusicBrainz or Cover Art Archive request failed.
#[derive(Debug, thiserror::Error)]
pub enum LookupError {
    /// Both search boxes were empty.
    #[error("Enter an artist and/or album to search for.")]
    EmptyQuery,
    /// MusicBrainz kept answering 503 after all retries.
    #[error("MusicBrainz is busy right now - please try again in a minute.")]
    Busy,
    /// The release id is unknown (HTTP 404).
    #[error("Not found on MusicBrainz.")]
    NotFound,
    /// Network failure or an unexpected HTTP status.
    #[error("Could not reach MusicBrainz: {0}")]
    Network(ureq::Error),
    /// The JSON body did not have the expected shape.
    #[error("Unexpected answer from MusicBrainz: {0}")]
    BadResponse(ureq::Error),
    /// Downloading the cover image failed.
    #[error("Cover download failed: {0}")]
    CoverDownload(ureq::Error),
}

/// GET a MusicBrainz JSON resource, with rate limiting and retries on 503.
fn mb_get<T: DeserializeOwned>(url: &str, query: &[(&str, &str)]) -> Result<T, LookupError> {
    let agent = agent();
    let mut attempt = 0;
    loop {
        rate_limit();
        let mut req = agent
            .get(url)
            .header("User-Agent", USER_AGENT)
            .header("Accept", "application/json");
        for (k, v) in query {
            req = req.query(*k, *v);
        }
        match req.call() {
            Ok(mut resp) => {
                return resp
                    .body_mut()
                    .read_json::<T>()
                    .map_err(LookupError::BadResponse);
            }
            // "Server busy" = rate limited: back off and try again.
            Err(ureq::Error::StatusCode(503)) if attempt < 4 => {
                attempt += 1;
                std::thread::sleep(Duration::from_secs(2 * attempt));
            }
            Err(ureq::Error::StatusCode(503)) => return Err(LookupError::Busy),
            Err(ureq::Error::StatusCode(404)) => return Err(LookupError::NotFound),
            Err(e) => return Err(LookupError::Network(e)),
        }
    }
}

/// Search releases by artist and album (best matches first).
///
/// # Errors
///
/// Returns [`LookupError::EmptyQuery`] if both terms are blank, otherwise any
/// request error described on [`LookupError`].
pub fn search(artist: &str, album: &str) -> Result<Vec<ReleaseSummary>, LookupError> {
    let query = build_query(artist, album);
    if query.is_empty() {
        return Err(LookupError::EmptyQuery);
    }
    let resp: SearchResponse = mb_get(
        &format!("{MB_BASE}/release/"),
        &[("query", &query), ("fmt", "json"), ("limit", "50")],
    )?;
    Ok(resp.releases)
}

/// Fetch one release with tracks, credits, labels and genres.
///
/// # Errors
///
/// Returns [`LookupError::NotFound`] for an unknown id, otherwise any
/// request error described on [`LookupError`].
pub fn release(id: &str) -> Result<Release, LookupError> {
    mb_get(
        &format!("{MB_BASE}/release/{id}"),
        &[
            (
                "inc",
                "recordings artist-credits labels release-groups genres",
            ),
            ("fmt", "json"),
        ],
    )
}

/// Download the front cover from the Cover Art Archive.
/// `Ok(None)` means the release has no front cover.
///
/// # Errors
///
/// Returns [`LookupError::CoverDownload`] if the download fails.
pub fn cover(release_id: &str, size: CoverSize) -> Result<Option<Vec<u8>>, LookupError> {
    let url = format!("{CAA_BASE}/release/{release_id}/front{}", size.suffix());
    match agent().get(&url).header("User-Agent", USER_AGENT).call() {
        Ok(mut resp) => resp
            .body_mut()
            .with_config()
            .limit(MAX_COVER_BYTES)
            .read_to_vec()
            .map(Some)
            .map_err(LookupError::CoverDownload),
        Err(ureq::Error::StatusCode(404)) => Ok(None),
        Err(e) => Err(LookupError::CoverDownload(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trimmed copy of a real MusicBrainz release response (CC0 data),
    /// reduced to two discs with one track each.
    const RELEASE_JSON: &str = r#"{
        "id": "rel-1", "title": "A Night at the Opera", "date": "2011-03-14",
        "country": null,
        "artist-credit": [{"name": "Queen", "joinphrase": ""}],
        "label-info": [{"catalog-number": "X1", "label": {"name": "Island"}}],
        "genres": [{"name": "pop rock", "count": 1}],
        "release-group": {"primary-type": "Album", "first-release-date": "1975-11-21",
            "genres": [{"name": "art rock", "count": 9}, {"name": "hard rock", "count": 18}]},
        "cover-art-archive": {"front": true, "count": 8},
        "media": [
            {"position": 1, "format": "CD", "tracks": [
                {"position": 1, "number": "1", "title": "Death on Two Legs", "length": 223733,
                 "artist-credit": [{"name": "Queen", "joinphrase": ""}]}]},
            {"position": 2, "format": "CD", "tracks": [
                {"position": 1, "number": "1", "title": "Keep Yourself Alive", "length": null,
                 "artist-credit": [{"name": "Queen", "joinphrase": " feat. "}, {"name": "Guest"}]}]}
        ]
    }"#;

    fn release() -> Release {
        serde_json::from_str(RELEASE_JSON).unwrap()
    }

    #[test]
    fn parses_release_and_flattens_tracks() {
        let r = release();
        assert_eq!(r.artist(), "Queen");
        assert_eq!(r.label(), "Island");
        assert!(r.cover_art_archive.front);
        let t = r.tracks();
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].disc, t[0].disc_total, t[0].track), (1, 2, 1));
        assert_eq!(t[0].length_secs, Some(224));
        assert_eq!(t[1].artist, "Queen feat. Guest");
        assert_eq!(t[1].length_secs, None);
    }

    #[test]
    fn years_and_genre() {
        let r = release();
        assert_eq!(r.year(false), "2011");
        assert_eq!(r.year(true), "1975");
        // Highest-voted release-group genre, Title Case.
        assert_eq!(r.genre(), "Hard Rock");
    }

    #[test]
    fn tag_values_respect_options() {
        let r = release();
        let t = &r.tracks()[1];
        let all = r.tag_values(t, &LookupOptions::default());
        assert!(all.contains(&(Field::Title, "Keep Yourself Alive".into())));
        assert!(all.contains(&(Field::Track, "01".into())));
        assert!(all.contains(&(Field::Disc, "2/2".into())));
        assert!(all.contains(&(Field::AlbumArtist, "Queen".into())));

        let only_title = LookupOptions {
            artist: false,
            album: false,
            album_artist: false,
            year: false,
            track: false,
            disc: false,
            genre: false,
            ..Default::default()
        };
        assert_eq!(
            r.tag_values(t, &only_title),
            vec![(Field::Title, "Keep Yourself Alive".to_string())]
        );
    }

    #[test]
    fn search_summary_helpers() {
        let json = r#"{"releases": [{"id": "a", "title": "T", "score": 100, "date": "1999",
            "track-count": 12, "artist-credit": [{"name": "X", "joinphrase": " & "}, {"name": "Y"}],
            "media": [{"format": "CD"}, {"format": "CD"}, {"format": null}]}]}"#;
        let r: SearchResponse = serde_json::from_str(json).unwrap();
        let s = &r.releases[0];
        assert_eq!(s.artist(), "X & Y");
        assert_eq!(s.format(), "2×CD + ?");
        assert_eq!(s.year(), "1999");
    }

    /// Talks to the real MusicBrainz + Cover Art Archive servers, so it is
    /// skipped by default. Run with: `cargo test -- --ignored live_lookup`
    #[test]
    #[ignore]
    fn live_lookup() {
        let results = search("Queen", "A Night at the Opera").unwrap();
        assert!(!results.is_empty());
        let best = &results[0];
        assert!(
            best.title.to_lowercase().contains("opera"),
            "{}",
            best.title
        );

        let rel = super::release(&best.id).unwrap();
        assert!(!rel.tracks().is_empty());
        assert!(
            rel.tracks()
                .iter()
                .any(|t| t.title.contains("Bohemian Rhapsody"))
        );

        if rel.cover_art_archive.front {
            let img = cover(&rel.id, CoverSize::Px500)
                .unwrap()
                .expect("front cover");
            assert!(crate::cover::CoverFormat::detect(&img).is_some());
        }
    }

    #[test]
    fn query_building() {
        assert_eq!(
            build_query("Queen", "A Night at the Opera"),
            "release:(A Night at the Opera) AND artist:(Queen)"
        );
        // Lucene special characters are dropped, empty parts skipped.
        assert_eq!(
            build_query("", "Help! (Remastered)"),
            "release:(Help Remastered)"
        );
        assert_eq!(build_query("  ", ""), "");
    }
}
