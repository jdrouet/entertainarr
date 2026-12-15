# SQLite on a local volume, never on the rclone mount

The app stores its state in SQLite, on a local disk volume. SQLite file locking is unreliable over the rclone pCloud mount and can corrupt the database. Media files may live on pCloud; the database must not.
