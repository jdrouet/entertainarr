# Removing a Person keeps what is downloaded

Removing a Person deletes the `people` row, and its `person_movies` rows cascade. In the same transaction, it deletes each Movie no Subscription covers any more: not directly subscribed, covered by no other Person, not In Library, and with no sent download. A Movie with a sent download stays, so the download finishes and the Movie lands In Library instead of being orphaned in the torrent client. When the add of a claimed Movie fails and the claim is released, the Movie is removed in the same way if nothing covers it. A claim released because its download is lost removes an unwanted Movie the same way. No file is touched.

Considered options:

- A read filter on every query: rejected because three readers would change and dead rows would stay.
- Deleting claimed rows: rejected because it orphans the torrent and the import never runs.
