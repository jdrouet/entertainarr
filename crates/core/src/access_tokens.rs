//! Access tokens: opaque secrets a User issues for the assistant endpoint. Only the digest is stored.

use crate::{Error, FillRandom, Principal, User, UserId, digest, new_token};

/// The longest token name, in characters.
pub const TOKEN_NAME_MAX_CHARS: usize = 100;

/// A trimmed, non-blank access token name of at most [`TOKEN_NAME_MAX_CHARS`] characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenName(String);

impl TokenName {
    /// # Errors
    /// `EmptyTokenName` if `name` is blank, `TokenNameTooLong` past the character limit.
    pub fn new(name: &str) -> Result<Self, Error> {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::EmptyTokenName);
        }
        if name.chars().count() > TOKEN_NAME_MAX_CHARS {
            return Err(Error::TokenNameTooLong);
        }
        Ok(Self(name.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An access token's store identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessTokenId(i64);

impl AccessTokenId {
    #[must_use]
    pub fn new(id: i64) -> Self {
        Self(id)
    }

    #[must_use]
    pub fn get(self) -> i64 {
        self.0
    }
}

/// An issued access token as listed; it never holds the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessToken {
    pub id: AccessTokenId,
    pub name: TokenName,
    pub created_at: i64,
}

/// The secret of a new access token, given out once.
pub struct AccessTokenSecret(String);

impl std::fmt::Debug for AccessTokenSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

impl AccessTokenSecret {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Persistence port for access tokens, keyed by the SHA-256 of the secret.
pub trait AccessTokenStore: Send + Sync + 'static {
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn insert_access_token(
        &self,
        user: UserId,
        name: &TokenName,
        token_hash: &[u8],
        created_at: i64,
    ) -> impl Future<Output = Result<AccessTokenId, Error>> + Send;
    /// Ordered by `created_at`, then id.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn access_tokens(
        &self,
        user: UserId,
    ) -> impl Future<Output = Result<Vec<AccessToken>, Error>> + Send;
    /// `false` unless a token with this id belongs to `user`.
    ///
    /// # Errors
    /// Returns an error if the store cannot be written.
    fn delete_access_token(
        &self,
        user: UserId,
        id: AccessTokenId,
    ) -> impl Future<Output = Result<bool, Error>> + Send;
    /// The owner, or `None` for an unknown hash or a token whose User is gone.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    fn find_access_token(
        &self,
        token_hash: &[u8],
    ) -> impl Future<Output = Result<Option<User>, Error>> + Send;
}

#[derive(Debug)]
pub struct AccessTokens<S> {
    store: S,
    fill_random: FillRandom,
    now: fn() -> i64,
}

fn owner(by: &Principal) -> Result<&User, Error> {
    match by {
        Principal::User(user) => Ok(user),
        Principal::Admin(_) => Err(Error::AdminHasNoAccessTokens),
    }
}

impl<S: AccessTokenStore> AccessTokens<S> {
    /// `fill_random` supplies entropy and `now` the unix time in seconds.
    #[must_use]
    pub fn new(store: S, fill_random: FillRandom, now: fn() -> i64) -> Self {
        Self {
            store,
            fill_random,
            now,
        }
    }

    /// The secret is given out here only.
    ///
    /// # Errors
    /// `AdminHasNoAccessTokens`, a name error, or an entropy or store error; nothing is
    /// stored on error.
    pub async fn create(
        &self,
        by: &Principal,
        name: &str,
    ) -> Result<(AccessToken, AccessTokenSecret), Error> {
        let owner = owner(by)?;
        let name = TokenName::new(name)?;
        let secret = new_token(self.fill_random)?;
        let created_at = (self.now)();
        let id = self
            .store
            .insert_access_token(owner.id, &name, &digest(&secret), created_at)
            .await?;
        let token = AccessToken {
            id,
            name,
            created_at,
        };
        Ok((token, AccessTokenSecret(secret)))
    }

    /// # Errors
    /// `AdminHasNoAccessTokens` or a store error.
    pub async fn list(&self, by: &Principal) -> Result<Vec<AccessToken>, Error> {
        self.store.access_tokens(owner(by)?.id).await
    }

    /// # Errors
    /// `AdminHasNoAccessTokens`, `UnknownAccessToken` unless `by` owns the token, or a store error.
    pub async fn revoke(&self, by: &Principal, id: AccessTokenId) -> Result<(), Error> {
        if self.store.delete_access_token(owner(by)?.id, id).await? {
            Ok(())
        } else {
            Err(Error::UnknownAccessToken)
        }
    }

    /// The owner of `token`, always a [`Principal::User`], or `None` if it is unknown or revoked.
    ///
    /// # Errors
    /// Returns an error if the store cannot be read.
    pub async fn authenticate(&self, token: &str) -> Result<Option<Principal>, Error> {
        let owner = self.store.find_access_token(&digest(token)).await?;
        Ok(owner.map(Principal::User))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::block_on;
    use crate::fakes::{admin, alice, bob};

    const NOW: i64 = 1_000_000;

    struct Row {
        id: AccessTokenId,
        owner: UserId,
        name: TokenName,
        hash: Vec<u8>,
        created_at: i64,
    }

    #[derive(Clone, Default)]
    struct FakeTokens {
        rows: Arc<Mutex<Vec<Row>>>,
        users: Arc<Mutex<Vec<User>>>,
    }

    #[expect(
        clippy::unused_async_trait_impl,
        reason = "fakes keep the async signature of the port"
    )]
    impl AccessTokenStore for FakeTokens {
        async fn insert_access_token(
            &self,
            user: UserId,
            name: &TokenName,
            token_hash: &[u8],
            created_at: i64,
        ) -> Result<AccessTokenId, Error> {
            let mut rows = self.rows.lock().expect("lock");
            let id = AccessTokenId::new(rows.iter().map(|r| r.id.get()).max().unwrap_or(0) + 1);
            rows.push(Row {
                id,
                owner: user,
                name: name.clone(),
                hash: token_hash.to_vec(),
                created_at,
            });
            Ok(id)
        }

        async fn access_tokens(&self, user: UserId) -> Result<Vec<AccessToken>, Error> {
            let rows = self.rows.lock().expect("lock");
            let mut listed: Vec<_> = rows.iter().filter(|r| r.owner == user).collect();
            listed.sort_by_key(|r| (r.created_at, r.id.get()));
            Ok(listed
                .into_iter()
                .map(|r| AccessToken {
                    id: r.id,
                    name: r.name.clone(),
                    created_at: r.created_at,
                })
                .collect())
        }

        async fn delete_access_token(
            &self,
            user: UserId,
            id: AccessTokenId,
        ) -> Result<bool, Error> {
            let mut rows = self.rows.lock().expect("lock");
            let before = rows.len();
            rows.retain(|r| !(r.owner == user && r.id == id));
            Ok(rows.len() < before)
        }

        async fn find_access_token(&self, token_hash: &[u8]) -> Result<Option<User>, Error> {
            let rows = self.rows.lock().expect("lock");
            let Some(row) = rows.iter().find(|r| r.hash == token_hash) else {
                return Ok(None);
            };
            let users = self.users.lock().expect("lock");
            Ok(users.iter().find(|u| u.id == row.owner).cloned())
        }
    }

    const COUNTING: FillRandom = |b| {
        static NEXT: AtomicU8 = AtomicU8::new(1);
        b.fill(NEXT.fetch_add(1, Ordering::Relaxed));
        Ok(())
    };

    fn failing(_: &mut [u8]) -> Result<(), Error> {
        Err(Error::Entropy)
    }

    fn now() -> i64 {
        NOW
    }

    fn user_of(principal: &Principal) -> User {
        match principal {
            Principal::User(user) => user.clone(),
            Principal::Admin(_) => unreachable!("a User"),
        }
    }

    fn tokens_with(fill: FillRandom) -> (AccessTokens<FakeTokens>, FakeTokens) {
        let store = FakeTokens::default();
        store
            .users
            .lock()
            .expect("lock")
            .extend([user_of(&alice()), user_of(&bob())]);
        (AccessTokens::new(store.clone(), fill, now), store)
    }

    fn tokens() -> (AccessTokens<FakeTokens>, FakeTokens) {
        tokens_with(COUNTING)
    }

    fn create(
        tokens: &AccessTokens<FakeTokens>,
        by: &Principal,
        name: &str,
    ) -> (AccessToken, String) {
        let (token, secret) = block_on(tokens.create(by, name)).expect("create");
        (token, secret.as_str().to_owned())
    }

    fn row_count(store: &FakeTokens) -> usize {
        store.rows.lock().expect("lock").len()
    }

    fn authenticates(tokens: &AccessTokens<FakeTokens>, secret: &str) -> Option<Principal> {
        block_on(tokens.authenticate(secret)).expect("authenticate")
    }

    #[test]
    fn created_token_is_shown_once_and_only_its_digest_is_stored() {
        let (tokens, store) = tokens();
        let (token, secret) = create(&tokens, &alice(), "assistant");
        assert_eq!(secret.len(), 64);
        assert!(secret.chars().all(|c| c.is_ascii_hexdigit()), "{secret}");
        {
            let rows = store.rows.lock().expect("lock");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].hash, digest(&secret));
            assert_ne!(rows[0].hash, secret.as_bytes());
        }
        let listed = block_on(tokens.list(&alice())).expect("list");
        let expected = AccessToken {
            id: token.id,
            name: TokenName::new("assistant").expect("name"),
            created_at: NOW,
        };
        assert_eq!(token, expected);
        assert_eq!(listed, [expected]);
    }

    #[test]
    fn issued_token_debug_is_redacted() {
        let (tokens, _) = tokens();
        let issued = block_on(tokens.create(&alice(), "assistant")).expect("create");
        assert_eq!(format!("{:?}", issued.1), "<redacted>");
        assert!(!format!("{issued:?}").contains(issued.1.as_str()));
    }

    #[test]
    fn token_name_is_trimmed_and_at_most_100_chars() {
        let (tokens, store) = tokens();
        let (token, _) = create(&tokens, &alice(), "  assistant ");
        assert_eq!(token.name.as_str(), "assistant");
        let listed = block_on(tokens.list(&alice())).expect("list");
        assert_eq!(listed[0].name.as_str(), "assistant");

        let accepted = "é".repeat(TOKEN_NAME_MAX_CHARS);
        assert_eq!(accepted.len(), 200);
        assert_eq!(
            create(&tokens, &alice(), &accepted).0.name.as_str(),
            accepted
        );
        assert_eq!(row_count(&store), 2);

        let too_long = "é".repeat(TOKEN_NAME_MAX_CHARS + 1);
        let err = block_on(tokens.create(&alice(), &too_long));
        assert!(matches!(err, Err(Error::TokenNameTooLong)));
        let err = block_on(tokens.create(&alice(), "   "));
        assert!(matches!(err, Err(Error::EmptyTokenName)));
        assert_eq!(row_count(&store), 2);
    }

    #[test]
    fn same_name_tokens_are_listed_and_revoked_separately() {
        let (tokens, _) = tokens();
        let (first, first_secret) = create(&tokens, &alice(), "assistant");
        let (second, second_secret) = create(&tokens, &alice(), "assistant");
        let listed = block_on(tokens.list(&alice())).expect("list");
        assert_eq!(listed, [first.clone(), second.clone()]);

        block_on(tokens.revoke(&alice(), first.id)).expect("revoke");
        assert_eq!(block_on(tokens.list(&alice())).expect("list"), [second]);
        assert_eq!(authenticates(&tokens, &second_secret), Some(alice()));
        assert_eq!(authenticates(&tokens, &first_secret), None);
    }

    #[test]
    fn admin_has_no_access_tokens() {
        let (tokens, store) = tokens();
        let err = block_on(tokens.create(&admin(), "assistant"));
        assert!(matches!(err, Err(Error::AdminHasNoAccessTokens)));
        let err = block_on(tokens.list(&admin()));
        assert!(matches!(err, Err(Error::AdminHasNoAccessTokens)));
        let err = block_on(tokens.revoke(&admin(), AccessTokenId::new(1)));
        assert!(matches!(err, Err(Error::AdminHasNoAccessTokens)));
        assert_eq!(row_count(&store), 0);
    }

    #[test]
    fn tokens_are_listed_for_their_owner_only() {
        let (tokens, _) = tokens();
        let (mine, _) = create(&tokens, &alice(), "mine");
        let (theirs, _) = create(&tokens, &bob(), "theirs");
        assert_eq!(block_on(tokens.list(&alice())).expect("list"), [mine]);
        assert_eq!(block_on(tokens.list(&bob())).expect("list"), [theirs]);
    }

    #[test]
    fn access_token_identifies_only_its_owner() {
        let (tokens, _) = tokens();
        let (_, alice_secret) = create(&tokens, &alice(), "assistant");
        let (_, bob_secret) = create(&tokens, &bob(), "assistant");
        assert_eq!(authenticates(&tokens, &alice_secret), Some(alice()));
        assert_eq!(authenticates(&tokens, &bob_secret), Some(bob()));
        assert_eq!(authenticates(&tokens, "unknown"), None);
    }

    #[test]
    fn revoked_token_is_refused() {
        let (tokens, store) = tokens();
        let (token, secret) = create(&tokens, &alice(), "assistant");
        assert_eq!(authenticates(&tokens, &secret), Some(alice()));
        block_on(tokens.revoke(&alice(), token.id)).expect("revoke");
        assert_eq!(authenticates(&tokens, &secret), None);
        assert_eq!(row_count(&store), 0);
    }

    #[test]
    fn revoking_another_users_token_is_refused_and_keeps_it() {
        let (tokens, _) = tokens();
        let (token, secret) = create(&tokens, &alice(), "assistant");
        let err = block_on(tokens.revoke(&bob(), token.id));
        assert!(matches!(err, Err(Error::UnknownAccessToken)));
        assert_eq!(authenticates(&tokens, &secret), Some(alice()));
    }

    #[test]
    fn token_of_removed_user_is_refused() {
        let (tokens, store) = tokens();
        let (_, secret) = create(&tokens, &alice(), "assistant");
        store
            .users
            .lock()
            .expect("lock")
            .retain(|u| u.id != user_of(&alice()).id);
        assert_eq!(authenticates(&tokens, &secret), None);
    }

    #[test]
    fn entropy_failure_creates_no_token() {
        let (tokens, store) = tokens_with(failing);
        let err = block_on(tokens.create(&alice(), "assistant"));
        assert!(matches!(err, Err(Error::Entropy)));
        assert_eq!(row_count(&store), 0);
    }
}
