//! Movies and the digital and physical release dates that decide when they are out.

use crate::{AirDate, Error, TmdbId};

/// What a search lists and a subscription shows for a Movie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieSummary {
    pub id: TmdbId,
    pub title: String,
    pub release_date: Option<AirDate>,
    pub poster_url: Option<String>,
}

/// A Movie with its digital and physical release dates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Movie {
    pub summary: MovieSummary,
    pub digital_release: Option<AirDate>,
    pub physical_release: Option<AirDate>,
}

impl Movie {
    /// The primary release year, else the year of the earlier of the digital and physical dates.
    #[must_use]
    pub fn year(&self) -> Option<u16> {
        self.summary
            .release_date
            .or_else(|| {
                [self.digital_release, self.physical_release]
                    .into_iter()
                    .flatten()
                    .min()
            })
            .map(AirDate::year)
    }
}

/// Persistence port for Movie Subscriptions: a stored Movie is a Subscription.
pub trait MovieStore: Send + Sync + 'static {
    /// `false`, nothing changed, if the id is stored. Atomic: of concurrent calls for one id, one returns `true`.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn insert_movie(&self, movie: &Movie) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Sets title, dates and poster of a stored Movie; `false`, nothing changed, if not stored.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn update_movie(&self, movie: &Movie) -> impl Future<Output = Result<bool, Error>> + Send;
    /// Ordered by title, then id. An unreadable stored date is a store error.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn list_movies(&self) -> impl Future<Output = Result<Vec<Movie>, Error>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> AirDate {
        AirDate::parse(text).expect("date")
    }

    fn movie(
        release: Option<AirDate>,
        digital: Option<AirDate>,
        physical: Option<AirDate>,
    ) -> Movie {
        Movie {
            summary: MovieSummary {
                id: TmdbId::new(1).expect("id"),
                title: "M".to_owned(),
                release_date: release,
                poster_url: None,
            },
            digital_release: digital,
            physical_release: physical,
        }
    }

    #[test]
    fn movie_year_falls_back_to_the_earlier_release_year() {
        let cases = [
            (
                movie(Some(date("2021-03-01")), Some(date("2023-01-10")), None),
                Some(2021),
            ),
            (
                movie(None, Some(date("2023-01-10")), Some(date("2022-12-01"))),
                Some(2022),
            ),
            (movie(None, None, Some(date("2024-02-01"))), Some(2024)),
            (movie(None, None, None), None),
        ];
        for (movie, expected) in cases {
            assert_eq!(movie.year(), expected);
        }
    }
}
