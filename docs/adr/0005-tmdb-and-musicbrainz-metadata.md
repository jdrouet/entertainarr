# TMDB for shows and movies, MusicBrainz for music

TMDB covers Shows, Episodes, Movies and Person credits with one API key, so it handles both "subscribe to a show" and "subscribe to a person". MusicBrainz is free and needs no key, but it allows only 1 request per second, which suits a home library. Sonarr's TVDB ids are mapped to TMDB through TMDB's external-id lookup during the migration.
