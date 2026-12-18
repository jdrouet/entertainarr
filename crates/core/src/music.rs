//! Artists and their Albums, from `MusicBrainz`.

use crate::{CountryCode, Error};

const ID_LEN: usize = 36;
const HYPHENS: [usize; 4] = [8, 13, 18, 23];

/// A `MusicBrainz` id: a UUID, stored lowercase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusicBrainzId(String);

impl MusicBrainzId {
    /// Returns `None` unless `s` is a hyphenated UUID of hex digits.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let valid = s.len() == ID_LEN
            && s.bytes().enumerate().all(|(i, b)| {
                if HYPHENS.contains(&i) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            });
        valid.then(|| Self(s.to_ascii_lowercase()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What an Artist search lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistSummary {
    pub id: MusicBrainzId,
    pub name: String,
    /// `MusicBrainz`'s artist type: Person, Group, Orchestra…
    pub kind: Option<String>,
    pub country: Option<CountryCode>,
    /// `MusicBrainz`'s free-text comment that tells same-named Artists apart.
    pub disambiguation: Option<String>,
}

/// An Artist's release group with primary type Album and no secondary type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Album {
    pub id: MusicBrainzId,
    pub title: String,
    /// Year of its first release, if the source knows it.
    pub year: Option<u16>,
}

/// An Artist and their Albums, in the source's order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artist {
    pub summary: ArtistSummary,
    pub albums: Vec<Album>,
}

/// Port to the source of Artist and Album data (ADR-0005).
pub trait MusicMetadata: Send + Sync + 'static {
    /// The query arrives trimmed and non-empty. No match is `Ok` with an empty list.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn search_artists(
        &self,
        query: &str,
    ) -> impl Future<Output = Result<Vec<ArtistSummary>, Error>> + Send;

    /// `Ok(None)` if the source has no Artist with this id. The returned Artist carries the
    /// source's current id, which differs from `id` when the Artist was merged.
    ///
    /// # Errors
    /// Returns [`Error::Metadata`] if the source fails.
    fn artist(
        &self,
        id: &MusicBrainzId,
    ) -> impl Future<Output = Result<Option<Artist>, Error>> + Send;
}

/// Port to where Artist Subscriptions and their Albums are kept.
pub trait ArtistStore: Send + Sync + 'static {
    /// In one transaction, stores the Artist under `artist.summary.id` and records each of its
    /// Albums as covered by it, with the same rules as `cover_albums`. `false`, nothing
    /// changed, if an Artist with that id is stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written; nothing is stored then.
    fn insert_artist(&self, artist: &Artist) -> impl Future<Output = Result<bool, Error>> + Send;

    /// In one transaction, records each of `albums` as covered by the stored Artist `id`. A new
    /// Album is Wanted; a stored one, even one another Artist covers, takes the given title and
    /// year and keeps its Library state. Albums it already covers and `albums` omits stay
    /// covered. An id repeated in `albums` is stored once, with its last title and year.
    /// `false`, nothing changed, if the Artist is not stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written; nothing is stored then.
    fn cover_albums(
        &self,
        id: &MusicBrainzId,
        albums: &[Album],
    ) -> impl Future<Output = Result<bool, Error>> + Send;

    /// Each stored Artist, ordered by name, then id.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn artists(&self) -> impl Future<Output = Result<Vec<ArtistSummary>, Error>> + Send;

    /// The Albums the stored Artist `id` covers, each with whether it is in the Library, by
    /// year with unknown years last, then title, then id. `None` if the Artist is not stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read or holds an unreadable row.
    fn albums(
        &self,
        id: &MusicBrainzId,
    ) -> impl Future<Output = Result<Option<Vec<(Album, bool)>>, Error>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn musicbrainz_id_is_a_uuid_kept_lowercase() {
        let upper = MusicBrainzId::parse("A74B1B7F-71A5-4011-9441-D0B5E4122711").expect("id");
        assert_eq!(upper.as_str(), "a74b1b7f-71a5-4011-9441-d0b5e4122711");
        let lower = MusicBrainzId::parse("a74b1b7f-71a5-4011-9441-d0b5e4122711").expect("id");
        assert_eq!(lower.as_str(), "a74b1b7f-71a5-4011-9441-d0b5e4122711");
    }

    #[test]
    fn musicbrainz_id_rejects_what_is_not_a_uuid() {
        for (case, input) in [
            ("empty", ""),
            ("no hyphens", "a74b1b7f71a540119441d0b5e4122711"),
            ("35 chars", "a74b1b7f-71a5-4011-9441-d0b5e412271"),
            ("37 chars", "a74b1b7f-71a5-4011-9441-d0b5e41227111"),
            ("hyphen moved", "a74b1b7-f71a5-4011-9441-d0b5e4122711"),
            (
                "hex digit for a hyphen",
                "a74b1b7fa71a5-4011-9441-d0b5e4122711",
            ),
            ("not hex", "g74b1b7f-71a5-4011-9441-d0b5e4122711"),
            ("braces", "{74b1b7f-71a5-4011-9441-d0b5e412271}"),
            ("leading space", " a74b1b7f-71a5-4011-9441-d0b5e412271"),
        ] {
            assert_eq!(MusicBrainzId::parse(input), None, "{case}");
        }
    }
}
