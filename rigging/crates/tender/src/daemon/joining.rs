//! Joining by an invite and a reply: what each side keeps, and the changes
//! each makes once a person has compared the check number.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use rigging_process::{
    ChannelLabel, CommandRunner, EnvVars, ProcessCommandRunner,
    atomic_write::{Durability, write_atomic},
};
use serde::{Deserialize, Serialize};
use serde_json::{from_slice, to_vec_pretty};
use tempfile::Builder;

use super::{Inner, TrustError};
use crate::{
    Fingerprint,
    api::{self, ApproveReply, ConfirmInvite, MakeInvite, OpenInvite, PeerRoute, PinnedSsh, TrustedInstance, TrustedMember},
    authorized::{self, Tag},
    invite::{Invite, Message, Reply, Says, same_check},
};

/// Where `authorized_keys` is unless sshd is told otherwise.
const AUTHORIZED_KEYS: &str = ".ssh/authorized_keys";

/// `state/joining.json`, as links. None is a secret, and an old one admits
/// nobody.
#[derive(Serialize, Deserialize, Default)]
struct Joining {
    /// Invites this instance made, which it approves replies to.
    made: Vec<String>,
    /// Invites it opened, each with its reply.
    opened: Vec<Opened>,
}

#[derive(Serialize, Deserialize)]
struct Opened {
    invite: String,
    reply: String,
}

#[derive(Debug)]
pub(crate) enum JoinError {
    /// A message, or something asked to go in one, is not right.
    Invalid(String),
    /// The reply is to no invite made here.
    UnknownInvite,
    CheckMismatch,
    /// This account's SSH side can't do its part.
    Ssh(String),
    Trust(TrustError),
}

impl From<TrustError> for JoinError {
    fn from(error: TrustError) -> Self {
        Self::Trust(error)
    }
}

fn storage(error: io::Error) -> JoinError {
    TrustError::Storage(error).into()
}

fn read<T: Says>(link: &str) -> Result<Message<T>, JoinError> {
    Message::read(link).map_err(JoinError::Invalid)
}

/// Every byte is its sender's: this machine has nothing to check it against.
pub(super) fn read_invite(link: &str) -> Result<api::Invite, JoinError> {
    Ok(read::<Invite>(link)?.describe())
}

impl Joining {
    fn load(path: &Path) -> Result<Self, JoinError> {
        match fs::read(path) {
            Ok(bytes) => from_slice(&bytes).map_err(|error| storage(io::Error::other(format!("{}: {error}", path.display())))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(storage(error)),
        }
    }

    fn save(&self, path: &Path) -> Result<(), JoinError> {
        let bytes = to_vec_pretty(self).map_err(|error| storage(error.into()))?;
        write_atomic(path, &bytes, Some(0o600), Durability::FileAndDirectory).map_err(storage)
    }
}

impl Inner {
    fn joining_file(&self) -> PathBuf {
        self.paths.state.join("joining.json")
    }

    fn account(&self) -> Result<&dyn EnvVars, JoinError> {
        self.account.as_deref().ok_or_else(|| JoinError::Ssh("this Tender runs inside another program, not as an account's own".into()))
    }

    pub(super) async fn make_invite(&self, request: MakeInvite) -> Result<api::Invite, JoinError> {
        let host_key = request.host_key.map_or_else(host_key, Ok)?;
        // A person pastes the whole line, whose comment means nothing here.
        let host_key = host_key.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
        let address = if request.address.contains('@') {
            request.address
        } else {
            let account = self.account()?;
            let user = ["USER", "LOGNAME"].into_iter().find_map(|name| account.get(name)).filter(|user| !user.is_empty());
            let user = user.ok_or_else(|| JoinError::Invalid("say which account this is, as user@host".into()))?;
            format!("{user}@{}", request.address)
        };
        let invite =
            Message::invite(request.name, address, host_key, &self.identity.key_bytes(), request.parts).map_err(JoinError::Invalid)?;
        let _joining = self.joining.lock().await;
        let mut kept = Joining::load(&self.joining_file())?;
        kept.made.retain(|link| *link != invite.link());
        kept.made.push(invite.link());
        kept.save(&self.joining_file())?;
        Ok(invite.describe())
    }

    /// Trusts nobody yet: an invite altered on its way names someone else's
    /// machine, and only the check number shows it.
    pub(super) async fn open_invite(&self, request: OpenInvite) -> Result<api::Reply, JoinError> {
        let invite = read::<Invite>(&request.invite)?;
        if invite.key() == self.identity.public_key() {
            return Err(TrustError::OwnKey.into());
        }
        let _joining = self.joining.lock().await;
        let ssh_key = self.ssh_key().await?;
        let reply =
            Message::reply(&invite, request.name, &self.identity.key_bytes(), ssh_key, request.parts).map_err(JoinError::Invalid)?;
        let mut kept = Joining::load(&self.joining_file())?;
        kept.opened.push(Opened { invite: invite.link(), reply: reply.link() });
        kept.save(&self.joining_file())?;
        Ok(reply.describe(&invite))
    }

    /// The number itself says which opened invite is meant: the inviting
    /// machine shows it only for the messages exactly as this one has them.
    pub(super) async fn confirm_invite(&self, request: &ConfirmInvite) -> Result<TrustedMember, JoinError> {
        let opened = {
            let _joining = self.joining.lock().await;
            Joining::load(&self.joining_file())?.opened
        };
        for Opened { invite, reply } in opened.iter().rev() {
            // One that another build of Tender kept may not read here.
            let (Ok(invite), Ok(reply)) = (read::<Invite>(invite), read::<Reply>(reply)) else { continue };
            if !same_check(&request.check, &reply.describe(&invite).check) {
                continue;
            }
            let pinned = PinnedSsh { identity_file: self.ssh_key_file(), host_key: invite.says.host_key.clone() };
            let route = PeerRoute { pinned: Some(pinned), ..PeerRoute::ssh(invite.says.address.clone()) };
            return Ok(self.trust(TrustedInstance { key: invite.key(), name: invite.says.name, route: Some(route) }).await?);
        }
        Err(JoinError::CheckMismatch)
    }

    /// The number is worked out from the invite as it was made here, never as
    /// the new machine says it had it.
    pub(super) async fn read_reply(&self, link: &str) -> Result<api::Reply, JoinError> {
        let reply = read::<Reply>(link)?;
        let made = {
            let _joining = self.joining.lock().await;
            Joining::load(&self.joining_file())?.made
        };
        for invite in made.iter().filter_map(|made| read::<Invite>(made).ok()) {
            if reply.answers(&invite) {
                return Ok(reply.describe(&invite));
            }
        }
        Err(JoinError::UnknownInvite)
    }

    /// The line goes in first: until its instance is trusted too, a key that
    /// can only open Tender gets nowhere.
    pub(super) async fn approve_reply(&self, request: ApproveReply) -> Result<TrustedMember, JoinError> {
        let reply = self.read_reply(&request.reply).await?;
        if !same_check(&request.check, &reply.check) {
            return Err(JoinError::CheckMismatch);
        }
        let account = self.account()?;
        let tender = request.tender.map_or_else(|| authorized::installed_tender(account), Ok).map_err(JoinError::Ssh)?;
        if tender.is_relative() {
            return Err(JoinError::Invalid("the tender that sshd runs must be an absolute path".into()));
        }
        let tag = Tag::new(&reply.fingerprint, self.fingerprint());
        let line = tag.line(&reply.ssh_key, &reply.name, &authorized::command(&tender, account)).map_err(JoinError::Invalid)?;
        let file = authorized_keys(account).ok_or_else(|| JoinError::Ssh("this account has no home directory (HOME)".into()))?;

        let mut state = self.state.lock().await;
        let replaced = authorized::replace(&file, &tag, &[line])
            .map_err(|error| JoinError::Ssh(format!("nothing was changed: {} can't be written: {error}", file.display())))?;
        // An instance paired some other way before keeps its route.
        let route = state.trusted.iter().find(|member| member.key == reply.key).and_then(|member| member.route.clone());
        let trusted = self.trust_locked(&mut state, TrustedInstance { key: reply.key, name: reply.name, route });
        if trusted.is_err()
            && let Err(error) = authorized::replace(&file, &tag, &replaced)
        {
            let file = file.display();
            return Err(JoinError::Ssh(format!("it was not approved, but the line for its key stays in {file}: {error}")));
        }
        Ok(trusted?)
    }

    /// Stops trusting an instance, which closes what it has open, and takes
    /// out the line that approving its reply added.
    pub(super) async fn remove(&self, fingerprint: &Fingerprint) -> Result<(), TrustError> {
        let mut state = self.state.lock().await;
        let untrusted = self.untrust_locked(&mut state, fingerprint);
        if !matches!(untrusted, Ok(()) | Err(TrustError::NotMember)) {
            return untrusted;
        }
        let Some(file) = self.account.as_deref().and_then(authorized_keys) else { return untrusted };
        match authorized::replace(&file, &Tag::new(fingerprint, self.fingerprint()), &[]) {
            Ok(lines) if lines.is_empty() => untrusted,
            Ok(_) => Ok(()),
            Err(error) => Err(TrustError::LineStays(file, error)),
        }
    }

    fn ssh_key_file(&self) -> PathBuf {
        self.paths.state.join("ssh_key")
    }

    /// The public half of this machine's key for the routes it joins by. The
    /// key is made the first time.
    async fn ssh_key(&self) -> Result<String, JoinError> {
        let file = self.ssh_key_file();
        if !file.exists() {
            // In place only once it is whole.
            let making = Builder::new().prefix("ssh-key-").tempdir_in(&self.paths.state).map_err(storage)?;
            let made = making.path().join("key");
            self.keygen(&["-q", "-t", "ed25519", "-N", "", "-C", "", "-f", utf8(&made)?]).await?;
            let synced = fs::OpenOptions::new().write(true).open(&made).and_then(|key| key.sync_all());
            synced.and_then(|()| fs::rename(&made, &file)).map_err(storage)?;
        }
        let public = self.keygen(&["-y", "-P", "", "-f", utf8(&file)?]).await?;
        Ok(public.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
    }

    async fn keygen(&self, args: &[&str]) -> Result<String, JoinError> {
        ProcessCommandRunner
            .run("ssh-keygen", args, &self.paths.state, &ChannelLabel::Default)
            .await
            .map_err(|error| JoinError::Ssh(format!("ssh-keygen: {}", error.trim())))
    }
}

fn utf8(path: &Path) -> Result<&str, JoinError> {
    path.to_str().ok_or_else(|| JoinError::Ssh(format!("{} is not UTF-8", path.display())))
}

fn authorized_keys(account: &dyn EnvVars) -> Option<PathBuf> {
    let home = PathBuf::from(account.get_os("HOME")?);
    home.is_absolute().then(|| home.join(AUTHORIZED_KEYS))
}

/// The key a new client is most likely to be shown by this machine's sshd.
fn host_key() -> Result<String, JoinError> {
    ["ed25519", "ecdsa", "rsa"]
        .into_iter()
        .find_map(|kind| fs::read_to_string(format!("/etc/ssh/ssh_host_{kind}_key.pub")).ok())
        .ok_or_else(|| JoinError::Ssh("no SSH host key in /etc/ssh. If sshd keeps its own elsewhere, name the public key".into()))
}
