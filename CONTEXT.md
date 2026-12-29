# Entertainarr

A single self-hosted app that keeps a household's TV shows, movies and music library complete: people subscribe to what they want, and the app finds, downloads and files it.

## Language

### People

**Admin**:
The one account defined in the app's configuration; it manages Users.
_Avoid_: root, owner, superuser

**User**:
A household member with their own sign-in, created by the Admin.
_Avoid_: account, member, profile

**Access token**:
A secret a User creates so their AI assistant can act as them at the assistant endpoint.
_Avoid_: API key, PAT

### Catalogue

**Show**:
A TV series, identified by its TMDB id.
_Avoid_: series, tv show, program

**Episode**:
One aired or announced instalment of a Show, identified by season and number.

**Numbers run on**:
Said of a Show with at least two seasons, not counting Specials, where every season after the first starts at the number right after the highest one of the season before.
_Avoid_: absolute numbering

**Movie**:
A feature film, identified by its TMDB id.
_Avoid_: film

**Person**:
Someone credited on Movies as director or actor, identified by their TMDB id.
_Avoid_: director, realisator, actor (as entity names)

**Credit**:
A Person's acting or directing role on a Movie.
_Avoid_: filmography, role

**Artist**:
A music act, identified by its MusicBrainz id.
_Avoid_: band, musician

**Album**:
A release group of an Artist with primary type Album and no secondary type (so no live album or compilation), identified by its MusicBrainz id.
_Avoid_: record, release

### Library

**Subscription**:
A household-wide request to keep a Show, Movie, Person or Artist complete in the Library; any User may create one. A Subscription to a Show covers all its Episodes, or only new ones: any User may switch it.
_Avoid_: follow, watchlist, monitor

**Person Subscription**:
A Subscription to a Person; it covers the Movies of the Person's Credits.
_Avoid_: follow

**Artist Subscription**:
A Subscription to an Artist; it covers the Artist's Albums.
_Avoid_: follow

**Library**:
The media files the household owns, shared by every User.
_Avoid_: collection, media folder

**Wanted**:
An Episode, Movie or Album covered by a Subscription and missing from the Library. An Episode that is Left out is not Wanted.
_Avoid_: missing, needed

**Left out**:
An Episode missing from the Library that aired before the day its Show was set to new Episodes only. It is shown and never searched; a download already sent for it continues and is imported.
_Avoid_: skipped, ignored, unmonitored

**Released**:
A Movie whose digital or physical release date has passed.
_Avoid_: out, available

**Release**:
A downloadable torrent offered by an indexer for a Wanted item.
_Avoid_: torrent, result

**Import**:
Moving a completed download into the Library under its canonical name and folder.
_Avoid_: post-processing, move

**Migration**:
A one-time switch from sonarr, radarr or lidarr: their Shows, Movies and Artists become Subscriptions, and the Episode, Movie and Album files they have on disk are marked as in the Library. No file is moved; Episodes, Movies and Albums with no file become Wanted, as for any Subscription, except the Left out Episodes of a Show already set to new Episodes only.
_Avoid_: import, sync, schema migration

**Library scan**:
The Admin's check of the TV Library folder. It matches folders to Shows; the Admin can choose the Show of a folder it could not match. For each matched Show the Admin confirms, it creates the Subscription, unless there is one, and marks the Episodes that have a file as in the Library. It leaves out a file whose title is that of exactly one other Episode than the one with its number, unless that file is already recorded for the Show or the Admin accepts or rejects the suggested Episodes of the Show. It can be repeated, removes nothing from the Library, and changes no file.
_Avoid_: import, sync, Migration

**Needs check**:
An Album in the Library whose track count matches none of its MusicBrainz releases; a User should check it.
_Avoid_: flagged, suspicious

**Watched**:
A per-User mark that the User has seen an Episode or Movie.
_Avoid_: seen, played
