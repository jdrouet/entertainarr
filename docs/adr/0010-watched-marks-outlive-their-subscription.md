# Watched marks outlive their subscription

Watched marks live in a `watched` table keyed by `(user_id, show_id, season, number)`, so each mark belongs to one User. `user_id REFERENCES users(id) ON DELETE CASCADE`: removing a User removes their marks (ADR-0008). `show_id` has no foreign key to `shows` or `episodes`, so unsubscribing from a Show keeps the User's marks, and subscribing again finds them. The use case reads marks only for Episodes that are stored, so a mark on a removed Episode is ignored.

Movie marks follow the same rule. They live in `movie_watched`, keyed by `(user_id, movie_id)`, with the same cascade on `users` and no foreign key to `movies`. Removing a Movie (a Person removal or a released claim) therefore keeps the mark, and a Movie that is stored again shows it again.

Considered option:

- Cascading on the Show: rejected because unsubscribing would lose the User's history.
