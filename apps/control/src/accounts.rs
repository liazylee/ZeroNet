//! Accounts for the admin's page. Nobody gets one without an invitation, and only admins invite.
//!
//! The server never sees a password. The browser makes a key from it, and that key travels once,
//! covered with the key of the invitation, or with the one from the password before.

use std::time::SystemTime;

use axum::{
    Extension, Json, Router,
    extract::State,
    http::StatusCode,
    middleware::{from_fn, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use meshnet_control_domain::DeviceName;
use meshnet_storage::{Account, Invitation, Purpose};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    caller::{self, Caller, Invited, Told},
    server::{AccountName, Body, Failure, Id, Shared},
};

/// Makes a leaked invitation easy to recognise.
const INVITATION_PREFIX: &str = "meshnet-invitation-";

/// Who may use this page is for admins to say.
pub(crate) fn for_admins() -> Router<Shared> {
    Router::new()
        .route("/v1/admin/accounts", get(accounts))
        .route("/v1/admin/accounts/{account}", delete(remove))
        .route("/v1/admin/invitations", post(invite))
        .route("/v1/admin/invitations/{id}", delete(withdraw))
        .route_layer(from_fn(caller::only_admins))
}

/// What concerns the caller's own account.
pub(crate) fn for_accounts() -> Router<Shared> {
    Router::new().route("/v1/admin/password", post(replace_password))
}

/// For whoever has no account yet, or is about to sign in.
pub(crate) fn for_strangers(server: &Shared) -> Router<Shared> {
    Router::new()
        .route("/v1/admin/invitation", get(look).post(accept))
        .route_layer(from_fn_with_state(server.clone(), caller::only_invited))
        .route("/v1/admin/salt", get(salt))
}

#[derive(Serialize)]
struct AccountAnswer {
    name: String,
    role: &'static str,
    /// Nobody can sign in before an invitation for a new password was used.
    is_locked: bool,
    made_at: u64,
    /// The names of those that it has made.
    networks: Vec<String>,
}

#[derive(Serialize)]
struct InvitationAnswer {
    id: u64,
    /// Of the new account. `null` if it is for a new password.
    role: Option<&'static str>,
    /// Whose new password it is for. `null` if it is for a new account.
    account: Option<String>,
    expires_at: u64,
}

impl From<Invitation> for InvitationAnswer {
    fn from(invitation: Invitation) -> Self {
        let (role, account) = match invitation.purpose {
            Purpose::NewAccount(role) => (Some(role.name()), None),
            Purpose::NewPassword(name) => (None, Some(name.to_string())),
        };
        Self {
            id: invitation.id,
            role,
            account,
            expires_at: invitation.expires_at,
        }
    }
}

#[derive(Serialize)]
struct Accounts {
    accounts: Vec<AccountAnswer>,
    /// Those that can still be used.
    invitations: Vec<InvitationAnswer>,
}

async fn accounts(State(server): State<Shared>) -> Result<Json<Accounts>, Failure> {
    let first = server.first();
    let (accounts, invitations) = first
        .store(|store| Ok((store.accounts()?, store.invitations(SystemTime::now())?)))
        .await?;
    let networks = server.networks();
    let answer = |account: Account| AccountAnswer {
        networks: networks
            .iter()
            .filter(|network| network.owner.as_ref() == Some(&account.id))
            .map(|network| network.name.to_string())
            .collect(),
        role: account.role.name(),
        is_locked: account.is_locked,
        made_at: account.made_at,
        name: account.name.to_string(),
    };
    Ok(Json(Accounts {
        accounts: accounts.into_iter().map(answer).collect(),
        invitations: invitations.into_iter().map(Into::into).collect(),
    }))
}

async fn remove(
    State(server): State<Shared>,
    caller: Caller,
    AccountName(name): AccountName,
) -> Result<StatusCode, Failure> {
    let first = server.first();
    first
        .store_for(caller.name(), move |store| {
            store.remove_account(&name, SystemTime::now())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Either of the two.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
enum NewInvitation {
    Role(String),
    Account(String),
}

/// The text of an invitation, plain or covered. Said only now.
#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum InvitationText {
    Invitation(String),
    Hidden(String),
}

#[derive(Serialize)]
struct Invite {
    #[serde(flatten)]
    about: InvitationAnswer,
    #[serde(flatten)]
    text: InvitationText,
}

async fn invite(
    State(server): State<Shared>,
    caller: Caller,
    Body(new): Body<NewInvitation>,
) -> Result<Response, Failure> {
    let purpose = match new {
        NewInvitation::Role(role) => {
            Purpose::NewAccount(role.parse().map_err(Failure::bad_request)?)
        }
        NewInvitation::Account(name) => {
            Purpose::NewPassword(name.parse().map_err(Failure::bad_name)?)
        }
    };
    let mut key = [0; 32];
    getrandom::fill(&mut key).expect("the operating system must provide random bytes");
    let by = caller.account().map(|account| account.id.clone());
    let first = server.first();
    let invitation = first
        .store_for(caller.name(), move |store| {
            store.invite(purpose, key, by.as_ref(), SystemTime::now())
        })
        .await?;
    let digits: String = key.iter().map(|byte| format!("{byte:02x}")).collect();
    let text = format!("{INVITATION_PREFIX}{}-{digits}", invitation.id);
    let invite = Invite {
        about: invitation.into(),
        text: match caller.tell(text) {
            Told::Plain(text) => InvitationText::Invitation(text),
            Told::Hidden(digits) => InvitationText::Hidden(digits),
        },
    };
    Ok((StatusCode::CREATED, Json(invite)).into_response())
}

async fn withdraw(
    State(server): State<Shared>,
    caller: Caller,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    let first = server.first();
    first
        .store_for(caller.name(), move |store| {
            store.withdraw_invitation(id, SystemTime::now())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What the invitation is for, so that the page can say it, and knows the name for a new password.
async fn look(Extension(invited): Extension<Invited>) -> Json<InvitationAnswer> {
    Json(invited.invitation.into())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Acceptance {
    name: String,
    hidden_key: String,
}

#[derive(Serialize)]
struct Accepted {
    name: String,
    role: &'static str,
}

async fn accept(
    State(server): State<Shared>,
    Extension(invited): Extension<Invited>,
    Body(acceptance): Body<Acceptance>,
) -> Result<Response, Failure> {
    let name: DeviceName = acceptance.name.parse().map_err(Failure::bad_name)?;
    let key = invited.uncover(&acceptance.hidden_key)?;
    let id = invited.invitation.id;
    let first = server.first();
    let account = first
        .store(move |store| store.accept_invitation(id, &name, key, SystemTime::now()))
        .await?;
    let accepted = Accepted {
        name: account.name.to_string(),
        role: account.role.name(),
    };
    Ok((StatusCode::CREATED, Json(accepted)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewPassword {
    hidden_key: String,
}

/// The request is signed with the old one.
async fn replace_password(
    State(server): State<Shared>,
    caller: Caller,
    Body(new): Body<NewPassword>,
) -> Result<StatusCode, Failure> {
    let account = caller.account().cloned().ok_or_else(|| {
        Failure::new(
            StatusCode::CONFLICT,
            "no_account",
            "the admin token has no password. Replace it on the server: meshnet-control new-admin-token",
        )
    })?;
    let (old, new) = caller.uncover(&new.hidden_key)?;
    let first = server.first();
    first
        .store(move |store| store.replace_account_key(&account, old, new, SystemTime::now()))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct Salt {
    salt: String,
}

/// Makes the same name and password give another key on each server. Everybody may know it, and it
/// costs no look into the database. It comes from the first network's public key, but it is not
/// that key itself: with that, strangers could ask to become a device there.
async fn salt(State(server): State<Shared>) -> Json<Salt> {
    let about = format!("MeshNet account salt v1\n{}", server.first().key.id());
    let digits = Sha256::digest(about);
    Json(Salt {
        salt: digits.iter().map(|byte| format!("{byte:02x}")).collect(),
    })
}
