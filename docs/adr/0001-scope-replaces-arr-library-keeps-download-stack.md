# Entertainarr replaces the *arr library apps, not the download stack or playback

Entertainarr replaces sonarr, radarr and lidarr. It talks to prowlarr (indexer search) and the torrent client (behind gluetun) over their APIs, and leaves samba, rclone and Jellyfin in place. Most of the Pi's memory goes to the .NET *arr apps, so replacing them gives the biggest saving. Rewriting indexer scraping or BitTorrent would not shrink the Pi further, and keeping the torrent client separate keeps the VPN boundary unchanged.

## Considered Options

- **Built-in playback**, either through a web player or by emulating Jellyfin's client API: deferred. Jellyfin's value is its client apps, and the Pi 4 cannot transcode well.
- **Books (readarr)**: out of scope until someone needs them.
