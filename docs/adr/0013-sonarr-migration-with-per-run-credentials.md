# sonarr Migration is a one-time switch, with credentials entered per run

The household switches from sonarr once. The Admin runs a Migration from a form: entertainarr reads every sonarr series and the Episode files sonarr has on disk, maps each series' TVDB id to TMDB with TMDB's find-by-external-id lookup (ADR-0005), subscribes to the Show, and marks those Episodes as in the Library at their file's path. No file is moved, copied or downloaded by the Migration. Running it again duplicates nothing and adds only Shows and files not yet migrated.

sonarr's URL and API key are entered in the form for each run and held in memory for that request only. They are never written to the configuration, the database or a log, and never returned in a response or an error. The key travels in the `X-Api-Key` header, never in a URL, and redirects are not followed, so the key reaches only the address the Admin entered.

The radarr Migration follows the same rules. entertainarr reads every radarr movie with the file radarr has on disk, takes the TMDB id radarr gives (no id mapping is needed), subscribes to the Movie, and, when radarr has a file for it, marks it as in the Library at that file's path. radarr's URL and API key are entered, held and sent as sonarr's are.

The lidarr Migration follows the same rules. entertainarr reads every lidarr artist, its albums and their track files, takes the MusicBrainz ids lidarr gives, subscribes to each Artist with the Albums MusicBrainz lists for it, and marks each of those Albums that lidarr has files for as in the Library at the folder that holds its files. lidarr's URL and API key are entered, held and sent as sonarr's are.

Considered options:

- sonarr's URL and key in the configuration, as prowlarr's are: rejected. prowlarr's key is needed for every search; sonarr's is needed once, so storing it would only add a secret to protect.
