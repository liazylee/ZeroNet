//! Who asks for an admin's page: the holder of the admin token, an account, or somebody with an
//! invitation. Everything about that is decided here, before any page is reached.

use std::{
    hash::{BuildHasher, RandomState},
    time::{Duration, Instant, SystemTime},
};

use axum::{
    body::{Bytes, to_bytes},
    extract::{FromRequestParts, Request, State},
    http::{StatusCode, header::AUTHORIZATION, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};
use meshnet_control_domain::{DeviceName, Nonce, PeerId, Proof, request::Asked};
use meshnet_storage::{Account, Credential, Invitation, Role};
use sha2::{Digest, Sha256};

use crate::{
    admin::hash,
    seal::{self, Key, Signed, Signer},
    server::{Failure, Network, Shared, read_body},
};

/// Who asks, and how a secret can be told to them. The layers below put it into the request. A page
/// that needs it fails without it, and never lets anybody do something by default.
#[derive(Clone)]
pub(crate) struct Caller {
    /// `None` is the holder of the admin token.
    account: Option<Account>,
    /// What they have shown: the hash of the token, or what they sign with.
    key: Key,
    channel: Channel,
}

#[derive(Clone, Copy)]
enum Channel {
    /// Through TLS that ends here.
    Tls,
    /// Perhaps through somebody who reads along.
    Signed(Nonce),
}

impl Caller {
    /// Through TLS that ends here. Everybody else has to sign.
    pub fn holder_of_token(token_hash: Key) -> Self {
        Self {
            account: None,
            key: token_hash,
            channel: Channel::Tls,
        }
    }

    pub fn account(&self) -> Option<&Account> {
        self.account.as_ref()
    }

    /// To be looked at once more before something lasting is given away.
    pub fn credential(&self) -> Credential {
        match &self.account {
            None => Credential::Token(self.key),
            Some(account) => Credential::Account(account.id.clone(), self.key),
        }
    }

    /// For the log. `None` is the holder of the admin token.
    pub fn name(&self) -> Option<DeviceName> {
        self.account.as_ref().map(|account| account.name.clone())
    }

    pub fn role(&self) -> Role {
        self.account
            .as_ref()
            .map_or(Role::Admin, |account| account.role)
    }

    /// The only place that decides whose space it is.
    pub fn may_use(&self, network: &Network) -> bool {
        match &self.account {
            Some(account) if account.role == Role::User => {
                network.owner.as_ref() == Some(&account.id)
            }
            _ => true,
        }
    }

    /// `secret` as it is, or covered.
    pub fn tell(&self, secret: String) -> Told {
        match self.channel {
            Channel::Tls => Told::Plain(secret),
            Channel::Signed(nonce) => Told::Hidden(seal::hide(&self.key, nonce, &secret)),
        }
    }

    /// The key that this was signed with, and the new one that came with it, covered.
    pub fn uncover(&self, hidden: &str) -> Result<(Key, Key), Failure> {
        let Channel::Signed(nonce) = self.channel else {
            return Err(bad_key());
        };
        let new = seal::uncover_key(&self.key, nonce, hidden).ok_or_else(bad_key)?;
        Ok((self.key, new))
    }
}

pub(crate) enum Told {
    Plain(String),
    Hidden(String),
}

fn bad_key() -> Failure {
    Failure::bad_request("hidden_key is the new key, covered as the contract says: 64 digits")
}

impl<S: Sync> FromRequestParts<S> for Caller {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Failure> {
        let caller = parts.extensions.get::<Self>().cloned();
        caller.ok_or_else(|| Failure::internal(&"nobody has checked who asks for this page"))
    }
}

/// Somebody with a good invitation, and no account yet.
#[derive(Clone)]
pub(crate) struct Invited {
    pub invitation: Invitation,
    key: Key,
    nonce: Nonce,
}

impl Invited {
    pub fn uncover(&self, hidden: &str) -> Result<Key, Failure> {
        seal::uncover_key(&self.key, self.nonce, hidden).ok_or_else(bad_key)
    }
}

/// Counts what somebody does under a name, and says when it is too often. Strangers can invent names,
/// so the memory has a fixed size. Two names can share a place, and nobody can choose which.
pub(crate) struct Limit {
    most: u32,
    within: Duration,
    places: Box<[Option<(Instant, u32)>]>,
    hasher: RandomState,
}

impl Limit {
    const PLACES: usize = 4096;

    pub fn new(most: u32, within: Duration) -> Self {
        Self {
            most,
            within,
            places: vec![None; Self::PLACES].into(),
            hasher: RandomState::new(),
        }
    }

    pub fn is_reached(&mut self, name: &DeviceName, now: Instant) -> bool {
        let most = self.most;
        self.place(name, now).1 >= most
    }

    pub fn add(&mut self, name: &DeviceName, now: Instant) {
        self.place(name, now).1 += 1;
    }

    /// When the counting began, and the number. It begins anew after the time is over.
    fn place(&mut self, name: &DeviceName, now: Instant) -> &mut (Instant, u32) {
        let within = self.within;
        let place = self.hasher.hash_one(name) as usize % Self::PLACES;
        let place = &mut self.places[place];
        place.take_if(|(began, _)| now.saturating_duration_since(*began) >= within);
        place.get_or_insert((now, 0))
    }
}

/// Read each time: a command on the server can replace the token while we run.
async fn token_hash(server: &Shared) -> Result<Key, Failure> {
    let first = server.first();
    first.store(|store| store.admin_token_hash()).await
}

fn authorization(request: &Request) -> Option<&str> {
    request.headers().get(AUTHORIZATION)?.to_str().ok()
}

fn not_admin(how: &str) -> Failure {
    Failure::new(StatusCode::UNAUTHORIZED, "not_admin", how)
}

/// The same for an unknown account and a wrong password, so that nobody learns which accounts there
/// are.
fn not_signed() -> Failure {
    not_admin(
        "this page wants requests signed with the right key, and never the key itself. See the contract",
    )
}

/// Through TLS, with the token itself.
pub(crate) async fn only_token(
    State(server): State<Shared>,
    mut request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let refusal = || not_admin("send the admin token as: authorization: Bearer meshnet-admin-...");
    // A stranger who does not even try costs us no look into the database.
    let presented = authorization(&request).and_then(|header| header.strip_prefix("Bearer "));
    let presented = presented.map(hash).ok_or_else(refusal)?;
    // An ordinary comparison is good enough. How long it takes says something about a hash,
    // and from a hash nobody gets back to the token.
    if presented != token_hash(&server).await? {
        return Err(refusal());
    }
    request
        .extensions_mut()
        .insert(Caller::holder_of_token(presented));
    Ok(next.run(request).await)
}

/// Signed by the holder of the token or an account.
pub(crate) async fn only_signed(
    State(server): State<Shared>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let mut letter = Letter::read(&server, request).await?;
    let (key, account) = match letter.signed.signer.clone() {
        Signer::Token => {
            let key = token_hash(&server).await?;
            letter.check(&key)?;
            (key, None)
        }
        Signer::Account(name) => {
            let (first, wanted) = (server.first(), name.clone());
            let found = first.store(move |store| store.account_key(&wanted)).await?;
            // Held until the end, or many who try at once would all be let through.
            let mut tries = server.tries();
            let now = Instant::now();
            // Then the right key is refused too. Otherwise whoever tries passwords would still be
            // told when one fits. Names that do not exist count as well, or this would show which do.
            if tries.is_reached(&name, now) {
                return Err(Failure::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too_many_tries",
                    "somebody has tried this name with wrong keys too often. Wait a minute",
                ));
            }
            let found = found.filter(|(_, key)| letter.check(key).is_ok());
            let (account, key) = found.ok_or_else(|| {
                tries.add(&name, now);
                not_signed()
            })?;
            (key, Some(account))
        }
        Signer::Invitation(_) => return Err(not_signed()),
    };
    let nonce = letter.signed.nonce;
    let who = account.as_ref().map(|account| account.id.as_str());
    let who = who.map_or(PeerId([0; PeerId::LEN]), signer_id);
    letter.parts.extensions.insert(Caller {
        account,
        key,
        channel: Channel::Signed(nonce),
    });
    letter.answer(&server, who, &key, next).await
}

/// Signed with an invitation that can still be used.
pub(crate) async fn only_invited(
    State(server): State<Shared>,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    let mut letter = Letter::read(&server, request).await?;
    let Signer::Invitation(id) = letter.signed.signer else {
        return Err(not_signed());
    };
    let first = server.first();
    let found = first
        .store(move |store| store.invitation_key(id, SystemTime::now()))
        .await?;
    let (invitation, key) = found.ok_or_else(not_signed)?;
    letter.check(&key)?;
    let nonce = letter.signed.nonce;
    letter.parts.extensions.insert(Invited {
        invitation,
        key,
        nonce,
    });
    let who = signer_id(&format!("invitation {id}"));
    letter.answer(&server, who, &key, next).await
}

/// Whoever signs is no device, but the guard keeps its memory by such a number.
fn signer_id(text: &str) -> PeerId {
    PeerId(Sha256::digest(text).into())
}

/// Only for those who may do everything. Behind [`only_signed`] or [`only_token`].
pub(crate) async fn only_admins(
    caller: Caller,
    request: Request,
    next: Next,
) -> Result<Response, Failure> {
    if caller.role() != Role::Admin {
        return Err(Failure::new(
            StatusCode::FORBIDDEN,
            "not_allowed",
            "only an admin may do this",
        ));
    }
    Ok(next.run(request).await)
}

/// A request that says who has signed it.
struct Letter {
    signed: Signed,
    parts: Parts,
    body: Bytes,
}

impl Letter {
    /// Whoever sends anything else does not reach the database.
    async fn read(server: &Shared, request: Request) -> Result<Self, Failure> {
        let signed = authorization(&request).and_then(Signed::parse);
        let signed = signed.ok_or_else(not_signed)?;
        let (parts, body) = request.into_parts();
        let body = read_body(Request::from_parts(parts.clone(), body), server).await?;
        Ok(Self {
            signed,
            parts,
            body,
        })
    }

    /// Until this is done, no answer may have a code. Whoever does not know the key could take it
    /// home and try passwords there, as fast as they like.
    fn check(&self, key: &Key) -> Result<(), Failure> {
        let target = self.parts.uri.path_and_query();
        let asked = Asked {
            method: self.parts.method.as_str(),
            target: target.map_or("/", |all| all.as_str()),
            body: &self.body,
        };
        let is_right = self.signed.is_by(key, asked);
        is_right.then_some(()).ok_or_else(not_signed)
    }

    /// From here on every answer has a code, also a refusal.
    async fn answer(
        self,
        server: &Shared,
        who: PeerId,
        key: &Key,
        next: Next,
    ) -> Result<Response, Failure> {
        let Signed { time, nonce, .. } = self.signed;
        let proof = Proof {
            device: who,
            time,
            nonce,
        };
        let is_fresh = server.admin_guard().admit(&proof, true, Instant::now());
        let answer = match is_fresh {
            Ok(()) => {
                next.run(Request::from_parts(self.parts, self.body.into()))
                    .await
            }
            Err(stale) => Failure::from(stale).into_response(),
        };
        let (mut parts, body) = answer.into_parts();
        let body = to_bytes(body, usize::MAX)
            .await
            .map_err(|error| Failure::internal(&error))?;
        let proof = seal::proof(key, nonce, parts.status.as_u16(), &body);
        let proof = proof.parse().expect("hexadecimal digits");
        parts.headers.insert(seal::PROOF, proof);
        Ok(Response::from_parts(parts, body.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_tries_too_often_has_to_wait_and_others_do_not() {
        // These two share a place in one of 4096 runs, so another try is allowed.
        let passes = || {
            let [alice, bob]: [DeviceName; 2] = ["alice", "bob"].map(|name| name.parse().unwrap());
            let (most, within) = (10, Duration::from_secs(60));
            let (mut limit, start) = (Limit::new(most, within), Instant::now());
            for n in 0..most {
                let now = start + Duration::from_secs(n.into());
                assert!(!limit.is_reached(&alice, now), "{n}");
                limit.add(&alice, now);
            }
            let last = start + within - Duration::from_millis(1);
            assert!(limit.is_reached(&alice, last));
            let others_wait = limit.is_reached(&bob, last);
            assert!(!limit.is_reached(&alice, start + within));
            !others_wait
        };
        assert!(passes() || passes() || passes());
    }

    /// Strangers can name as many as they like.
    #[test]
    fn many_names_take_no_more_memory() {
        let (mut limit, now) = (Limit::new(1, Duration::from_secs(60)), Instant::now());
        for n in 0..3 * Limit::PLACES {
            limit.add(&format!("n{n}").parse().unwrap(), now);
        }
        assert_eq!(limit.places.len(), Limit::PLACES);
    }
}
