# Entertainarr

A single-admin web app. The `entertainarr` binary serves a JSON API and the built web UI.

## Run

Build the web UI, then start the server with a config file:

```sh
cd web && npm ci && npm run build && cd ..
cargo run -p entertainarr
```

The server reads `entertainarr.toml` in the working directory. Set `ENTERTAINARR_CONFIG` to use another path. It logs `listening on <addr>` to stderr when ready.

## Admin password

The config holds an argon2 hash, never the password. Generate it from stdin:

```sh
printf '%s' 'secret' | entertainarr hash-password
```

## Configuration

Example `entertainarr.toml`:

```toml
listen = "0.0.0.0:8080"
database = "/data/entertainarr.sqlite"
web_dir = "web/dist"
library = { tv = "/media/rclone/tv", movies = "/media/rclone/movies", music = "/srv/music" }

[admin]
username = "admin"
password_hash = "$argon2id$..."

[tmdb]
access_token = "..."

[prowlarr]
url = "http://prowlarr:9696"
api_key = "..."

[torrent]
url = "http://qbittorrent:8080"
username = "..."
password = "..."
```

Each key can be overridden by an environment variable, which takes precedence over the file.

| Key                             | Environment variable                         | Default                      |
| ------------------------------- | -------------------------------------------- | ---------------------------- |
| `listen`                        | `ENTERTAINARR_LISTEN`                        | required                     |
| `database`                      | `ENTERTAINARR_DATABASE`                      | required                     |
| `web_dir`                       | `ENTERTAINARR_WEB_DIR`                       | `web/dist`                   |
| `admin.username`                | `ENTERTAINARR_ADMIN_USERNAME`                | required                     |
| `admin.password_hash`           | `ENTERTAINARR_ADMIN_PASSWORD_HASH`           | required                     |
| `tmdb.base_url`                 | `ENTERTAINARR_TMDB_BASE_URL`                 | `https://api.themoviedb.org` |
| `tmdb.access_token`             | `ENTERTAINARR_TMDB_ACCESS_TOKEN`             | required                     |
| `musicbrainz.base_url`          | `ENTERTAINARR_MUSICBRAINZ_BASE_URL`          | `https://musicbrainz.org`    |
| `prowlarr.url`                  | `ENTERTAINARR_PROWLARR_URL`                  | required                     |
| `prowlarr.api_key`              | `ENTERTAINARR_PROWLARR_API_KEY`              | required                     |
| `torrent.url`                   | `ENTERTAINARR_TORRENT_URL`                   | required                     |
| `torrent.username`              | `ENTERTAINARR_TORRENT_USERNAME`              | none                         |
| `torrent.password`              | `ENTERTAINARR_TORRENT_PASSWORD`              | none                         |
| `releases.preferred_resolution` | `ENTERTAINARR_RELEASES_PREFERRED_RESOLUTION` | `1080p`                      |
| `releases.fallback_resolution`  | `ENTERTAINARR_RELEASES_FALLBACK_RESOLUTION`  | `720p`                       |
| `releases.max_size_mib`         | `ENTERTAINARR_RELEASES_MAX_SIZE_MIB`         | `2048`                       |
| `releases.preferred_audio`      | `ENTERTAINARR_RELEASES_PREFERRED_AUDIO`      | `flac`                       |
| `releases.fallback_audio`       | `ENTERTAINARR_RELEASES_FALLBACK_AUDIO`       | `mp3-320`                    |
| `library.tv`                    | `ENTERTAINARR_LIBRARY_TV`                    | required                     |
| `library.movies`                | `ENTERTAINARR_LIBRARY_MOVIES`                | required                     |
| `library.music`                 | `ENTERTAINARR_LIBRARY_MUSIC`                 | required                     |
| `schedule.search_interval_secs` | `ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS` | `21600`                      |
| `schedule.search_spacing_secs`  | `ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS`  | `10`                         |

`tmdb.access_token` is a TMDB API Read Access Token. The app refuses to start without it.

`library.tv` is the folder that receives imported TV Episodes. It must be an absolute path, and the app refuses to start without it. See [Deploy](#deploy).

`library.movies` is the folder that receives imported Movies. It must be an absolute path, and the app refuses to start without it. See [Deploy](#deploy).

`library.music` is the folder that receives imported Albums. It must be an absolute path, and the app refuses to start without it. See [Deploy](#deploy).

The `[prowlarr]` and `[torrent]` sections are both required, and the app refuses to start without them. The torrent username and password are optional, but set both or neither. The Prowlarr and torrent base URLs must be exact, because the app follows no redirects. Both URLs must be `http` or `https`. Each search asks every indexer enabled in Prowlarr separately and waits at most 30 seconds for each request. It uses the results of the indexers that answered. If indexers are enabled and none of them answered, or if the list of indexers cannot be read, the search is marked as failed.

The optional `[releases]` section sets the Release rules: resolutions like `720p`, the maximum size in MiB, and the Album audio formats, `flac` or `mp3-320`. Within a format the most seeders wins. A bad value stops the boot. A Release must name the Show, then the season and Episode number, as in `S02E05`. When a Show's numbers run on from one season to the next on TMDB, the app searches by title and number, as in `One Piece 1180`. For such a Show it also accepts a Release with the number alone or under season 1, with or without one leading group in square brackets, and refuses one where another number follows, as in `1180-1181`. Specials keep the season and Episode number.

The optional `[schedule]` section sets how often the app searches Wanted Episodes, Movies and Albums, and the pause between two searches, in seconds. A bad value stops the boot.

In a compose file, write each `$` in the hash as `$$`, because compose interpolates `$`.

## Library scan

The Admin opens **Library scan** on the home page to bring in the Shows already in `library.tv`. Check that the disk is mounted before a scan. The app refuses to scan a folder that is missing or empty, but it cannot tell that a mounted disk lacks some files.

The scan reads each folder in `library.tv` as one Show and saves nothing. It then lists what it found. No file is moved, renamed, changed or deleted, by the scan or by a save.

A folder keeps the Show it was saved for: when the Library has recorded Episode files in it, all of one subscribed Show, it is matched to that Show, whatever its name or `tvshow.nfo`. Otherwise a folder is matched when the TVDB id in its `tvshow.nfo` finds a Show on TMDB, or else when exactly one TMDB Show has the folder's title, ignoring case and punctuation, and its year, as in `Show Name (2020)` or `show_name_2020`. Any other folder is listed under **To check**. The record stays when a file is gone.

A folder under **To check** has **Choose a Show**, unless the folder or its name cannot be read. Select it: when the folder's name gives a title, TMDB is searched for it at once, and you can search for another title. Choose a result, then save the folder with the others. A folder left alone is not saved, and the next scan lists it under **To check** again. A new scan discards the choices not saved. A chosen folder that adds no Episode to the Library is not remembered, so the next scan lists it under **To check** again. TMDB's search gives 20 Shows at most: if yours is not among them, name the folder `Title (Year)`, when TMDB has only one such Show, or put its TVDB id in the folder's `tvshow.nfo`, then scan again.

Each folder under **Matched** and **Nothing to add** has **Change Show**, which opens the same search. Choose another Show, then save the folder with the others. Changing removes nothing: the first Show keeps any Subscription and its Episodes in the Library. A change that adds no Episode to the Library is not remembered. If files of the folder were recorded for the first Show, unsubscribe from it after saving: while a folder has recorded files of two Shows, the next scan matches it by its `tvshow.nfo` or its name. Unsubscribing also removes the records of that Show's other folders, so scan again, match those folders again if needed, and save them again.

Several folders of one Show are grouped, also when you chose the Show of one of them, with one choice of Episodes wanted and one answer to the suggested Episodes. Each folder is saved by itself, and an Episode in more than one saved folder is added once. With **Everything**, once one folder of the Show is saved, an aired Episode found only in a folder you do not save is Wanted and may be downloaded.

The scan counts only files that end in `.mkv`, `.mp4`, `.avi`, `.m4v`, `.mov`, `.ts` or `.wmv`. Any other file is neither listed nor added. The scan also skips links, folders inside a Show folder whose name starts with a dot, and files whose name starts with `._`.

Files are matched by the season and Episode numbers in their name, such as `S01E01`, `S01E05-E12` or `S01E01E02`. When a file's title is not that of the Episode with its number on TMDB, ignoring case and punctuation, the file is still matched by number, unless its title is that of exactly one other Episode (see below), and the page lists it: check it before you save. Files with titles in another language are listed too, because TMDB answers in English. When TMDB has no usable title for that Episode, the title counts as different only if it is that of another Episode. When the title is not that of the Episode with its number but that of exactly one other Episode, a file not yet recorded in the Library for this Show is not saved by itself: the page suggests the other Episode, even if TMDB does not have the number. Under **Matched**, you accept or reject the suggestions once per Show. **Accept** uses the suggested Episodes. **Reject** uses the numbers in the names, and a file whose number TMDB does not have is not saved. A Show with a Subscription is under **Matched** as long as an answer can add an Episode. When neither answer adds one, it is under **Nothing to add**, and its suggestions need no answer. Specials, and Episodes that TMDB titles only `TBA` or `Episode` and a number, are never suggested. With no answer, the page and the report say how many files are left out, and with **Everything** an aired Episode found only in such a file is Wanted and may be downloaded. A file already recorded in the Library for this Show gets no suggestion. A file with no title, or with several Episodes, is not compared, so also check Shows whose files are numbered differently from TMDB. A file with one number that is already recorded for another Episode of the Show keeps that Episode: its number is not used. Specials and files with no such number are listed and not added. A file is also listed when TMDB does not have one of its Episodes, or when another file is used for it. The other Episodes of that file are still added.

Every Show under **Matched** starts selected. For a Show with no Subscription, choose **New Episodes only**, the default, which leaves out the Episodes that aired before today and are not added to the Library, or **Everything**, which makes them Wanted. With **Everything**, an aired Episode is also Wanted when its only file was not added, unless it is a special. A Show already subscribed to keeps its choice. Wanted Episodes wait for the usual periodic search.

**Save selected Shows** saves one folder after the other, then reports what was saved and what was not. Keep the page open until the report. Saving again is safe: it adds only new files, and keeps each Show's choice and the paths already recorded. An Episode stays in the Library when its file is gone. A folder is not saved when it has fewer files than the page showed, as when a disk drops.

The scan is one request that answers only at the end. It can take minutes with many folders, and it cannot resume. A reverse proxy with a short timeout may cut it: nothing is saved, and a new scan starts from the beginning, so raise that timeout. Each folder is saved by its own request. If one of those is cut, the folder may have been saved: scan again to see.

## Migrating from sonarr

The Admin opens **Migrate from sonarr** on the home page and enters sonarr's URL and API key. The key is used for that one run and never stored. When sonarr's container sees the Library at another path, also give sonarr's path prefix and the entertainarr prefix for the same folder, inside `library.tv`.

Every sonarr series that TMDB knows becomes a Show Subscription. Episodes with a file are marked in the Library and not searched. Series that TMDB cannot match, or with a file that has no path or a path outside `library.tv`, are listed and not migrated. Files whose season and Episode number match no TMDB Episode are listed too and are not added to the Library. If sonarr numbers an Episode differently from TMDB, the TMDB Episode that file holds is not marked in the Library and may be downloaded again.

Every aired Episode sonarr has no file for becomes Wanted and is searched, including seasons sonarr did not monitor, except the Left out Episodes of a Show already set to new Episodes only. Episodes that have not aired become Wanted when they air. Specials are not migrated. Running the migration again duplicates nothing and adds only what is new.

The run is one request and can take minutes with many series. A reverse proxy with a short timeout may cut it, and running it again resumes.

## Migrating from radarr

The Admin opens **Migrate from radarr** on the home page and enters radarr's URL and API key. The key is used for that one run and never stored. When radarr's container sees the Library at another path, also give radarr's path prefix and the entertainarr prefix for the same folder, inside `library.movies`.

Every radarr movie that TMDB knows by its TMDB id becomes a Movie Subscription. Movies with a file are marked in the Library with that file's path and are not searched. Movies with no TMDB id, or one TMDB does not know, and Movies with a file that has no path or a path outside `library.movies`, are listed and not migrated.

Each migrated Movie that radarr has no file for, including Movies radarr did not monitor, is Wanted unless it is already in the Library. A Wanted Movie is searched like any Subscription once it is released. Running the migration again duplicates nothing and adds only what is new.

The run is one request with at most one TMDB call per movie, so it can take minutes with many movies. A reverse proxy with a short timeout may cut it, and running it again resumes.

## Migrating from lidarr

The Admin opens **Migrate from lidarr** on the home page and enters lidarr's URL and API key. The key is used for that one run and never stored. When lidarr's container sees the Library at another path, also give lidarr's path prefix and the entertainarr prefix for the same folder, inside `library.music`.

Every lidarr artist that MusicBrainz knows by its MusicBrainz id becomes an Artist Subscription, with the Albums MusicBrainz lists for it. Each of those Albums that lidarr has files for is marked in the Library with the folder that holds its files, and is not searched. Artists with no MusicBrainz id or one MusicBrainz does not know are listed and not migrated, and so are Artists with a file that has no path, or with an album whose files share no folder inside `library.music`. lidarr albums with files that are not among the Artist's Albums, such as EPs, singles, live albums and compilations, are listed and not marked.

Every other Album of a migrated Artist, including Albums lidarr did not monitor, is Wanted unless it is already in the Library. A Wanted Album with a known release year is searched like any Subscription once that year has come. Running the migration again duplicates nothing and adds only what is new. An Artist already subscribed keeps the Albums stored for it, so a lidarr album that MusicBrainz listed only after the Artist's last refresh is listed as not marked until a later refresh adds it and a further run marks it.

The run asks MusicBrainz about each Artist that has a MusicBrainz id, is not yet subscribed under that id, and is not listed above for its file paths or folders, at most one request a second: one request for an id MusicBrainz does not know, and two or more for an Artist it knows. A reverse proxy with a short timeout may cut a long run; running it again resumes. An Artist that MusicBrainz stores under another id is asked about again on every run.

## Switching over from sonarr, radarr and lidarr

Switch over once the three migrations above have run and you have read each report of what was not migrated. Items in those lists stay in the *arr app only, so deal with them first or accept that they are not migrated.

entertainarr imports only the downloads it sent itself. It ignores any download that sonarr, radarr or lidarr started, and the *arr apps do not import downloads once they stop.

1. Wait until the sonarr, radarr and lidarr download queues are empty and each app has imported its files.
2. Run each migration once more, while the *arr apps still run, because the migration reads from them. A re-run duplicates nothing and adds what each *arr app gained since the last run.
3. Stop and remove the three containers. Do this before you edit the compose file, because compose cannot name a service that the file no longer lists.

   ```sh
   docker compose stop sonarr radarr lidarr
   docker compose rm -f sonarr radarr lidarr
   ```

   Then remove the three services from the compose file. Keep a copy of their definitions for rollback.

4. Archive each config and data folder. Keep the archives and never delete them. These steps assume bind-mounted folders, not named volumes. `<parent>` is the absolute path of the folder's parent directory, and `<name>` is the folder's name.

   ```sh
   tar -czf <archive>.tar.gz -C <parent> <name>
   ```

From then on, entertainarr finds new Episodes, Movies and Albums without the *arr apps. It refreshes them from TMDB and MusicBrainz once a day, and by default every 6 hours it searches each Wanted item that it has not already sent to the torrent client.

Leave prowlarr, Jellyfin and samba running. entertainarr searches releases through prowlarr and refuses to start without `[prowlarr]`. You can remove or disable the sonarr, radarr and lidarr connections in prowlarr (Settings, Apps). Add them back if you roll back.

### Rollback

1. Extract each archive into the parent directory it came from. `<archive>` is an archive from step 4.

   ```sh
   tar -xzf <archive>.tar.gz -C <parent>
   ```

2. Put the three services back in the compose file with their original settings.
3. Start them:

   ```sh
   docker compose up -d sonarr radarr lidarr
   ```

## Docker

CI publishes `ghcr.io/jdrouet/entertainarr` for `linux/amd64` and `linux/arm64` on every push to `main`, with the tags `latest` and the commit SHA. Both tags point to one multi-arch manifest, so `docker pull` takes the native image. The image reads `/config/entertainarr.toml`, listens on port 8080 and keeps the SQLite database in `/data`. `/data` must be a local disk, never the rclone mount (ADR-0004).

While the package is private, the Pi must log in once before it pulls the image. Create a classic personal access token with only the `read:packages` scope, then run:

```sh
echo "$TOKEN" | docker login ghcr.io -u <github-user> --password-stdin
```

Before the first start, create the two directories and give them to the uid in `user:`, because the image never runs as root:

```sh
mkdir config data
sudo chown 1000:1000 config data
```

Write `config/entertainarr.toml` as in [Configuration](#configuration), with `listen = "0.0.0.0:8080"` and `database = "/data/entertainarr.sqlite"`. Leave out `web_dir`: the image default is correct.

Compose service entry:

```yaml
services:
  entertainarr:
    image: ghcr.io/jdrouet/entertainarr:latest
    restart: unless-stopped
    user: "1000:1000"
    ports:
      - "8080:8080"
    volumes:
      - ./config:/config:ro
      - ./data:/data
      - /srv/downloads:/srv/downloads:ro
      - /mnt/rclone:/media/rclone:rslave
      - /srv/music:/srv/music
```

Put environment overrides under `environment:`, and write each `$` in the password hash as `$$` (see above). Generate the hash with the image:

```sh
printf '%s' 'secret' | docker run --rm -i ghcr.io/jdrouet/entertainarr hash-password
```

To update: `docker compose pull && docker compose up -d`.

## Deploy

Every five minutes, and once at boot, the app copies each completed download into `library.tv`, `library.movies` or `library.music`. An Episode goes to `Show Name (Year)`, then `Season 01`, then `Show Name - S01E01 - Title.mkv`. A Movie goes to `library.movies` as `Movie Title (Year)/Movie Title (Year).mkv`. An Album goes to `library.music` as `Artist/Album (Year)/NN - Title.ext`, with its `cover.jpg` or `cover.png`. The compose entry above mounts the whole rclone mount, and the example config sets `library.tv` and `library.movies` to its `tv` and `movies` folders. It mounts `library.music` from local disk on its own. The `rslave` option lets the container see the mount again after rclone restarts.

- **Same downloads path in both containers.** The torrent client reports where it saved a download, and the app reads the file at that path. Mount the downloads folder at the same path in the client's container and in entertainarr, for example `/srv/downloads` in both. The app only reads it, so mount it read-only.
- **`library.tv` and `library.movies` are folders inside the rclone mount.** Do not set either to the mount point. The app never creates these folders, so create them on the mount before the first start. When the mount is down the folders are missing and imports fail and retry. With the mount point as the root, a dropped mount would send imports to the Pi's local disk.
- **`library.music` is a folder on local disk, not inside the rclone mount.** It is shared by samba. Create it before the first start, writable by uid 1000. The app never creates it.
- **Permissions.** The app runs as uid 1000. That user must be able to write in the TV, Movie and music folders and read the downloads.
- **Existing folders.** An import looks for `Show Name (Year)`, `Movie Title (Year)` or `Artist/Album (Year)`. A folder with another name is not reused, and the app creates a second folder next to it. To keep one folder per Show, Movie or Album, rename existing folders to that pattern before a Library scan or a migration, because both record where the files are.
- **Leftover files.** A process killed during a copy can leave a `.entertainarr-*` temporary file in a Season, Movie or Album folder. It is safe to delete. The next import of that Episode, Movie or Album still succeeds.
- **Failures.** A failed import shows its error on the Episode, in the Movie list or on the Album, and is retried on the next pass. The Album stays Wanted, and the Episode stays Wanted or Left out.

Upgrading from a version without `library.tv`, `library.movies` or `library.music`: the app does not start until you set them.

## Behind a reverse proxy

The server marks the session cookie `Secure` when `X-Forwarded-Proto` is `https`. The proxy must overwrite that header, not pass the client's value through. Traefik does this by default, so do not set `forwardedHeaders.insecure`.

## Checks

`just check` runs formatting, clippy, the API docs build with warnings denied, the Rust tests, the web type check and build, and an end-to-end script against the built binary.

`scripts/docker-smoke.sh IMAGE PLATFORM` checks a built image, and CI runs it for amd64 and arm64 before publishing. `scripts/docker-publish.sh` pushes the tested OCI archive and checks each pushed tag for the same digest and both platforms.
