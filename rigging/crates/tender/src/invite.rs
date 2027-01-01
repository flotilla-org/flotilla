//! The two messages that join a machine to a Tender fabric, and the check
//! number a person compares.
//!
//! A message is a link, `tender://invite/1/<base64url>` or
//! `tender://reply/1/<base64url>`, over one CBOR map. Neither holds a secret or
//! proves anything: whoever carries them may read, alter or replace either.
//! [`check`] is what shows two people that nobody did.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use flotilla_cbor::{Bytes, Limits, from_slice, to_vec};
use rand_core::{OsRng, RngCore};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::{
    PublicKey,
    api::{self, Parts, PinnedSsh},
    authorized::well_formed,
    ssh::target,
};

/// Room for the callers' parts beside Tender's own few hundred bytes.
const LIMITS: Limits = Limits { max_message: 8 * 1024, max_depth: 4, max_elements: 32, max_byte_string: 64 };

const INVITE: &str = "tender://invite/";
const REPLY: &str = "tender://reply/";
/// The version of both messages and of the check number.
const VERSION: &str = "1/";

/// A message as its reader has it: what it says, and the exact bytes, which
/// are what the check number covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message<T> {
    pub says: T,
    bytes: Vec<u8>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Invite {
    pub name: String,
    /// `user@host:port`.
    pub address: String,
    pub host_key: String,
    key: Bytes,
    #[serde(default, skip_serializing_if = "Parts::is_empty")]
    pub parts: Parts,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    /// The SHA-256 of the invite it answers, which finds that invite.
    invite: Bytes,
    pub name: String,
    key: Bytes,
    pub ssh_key: String,
    /// Fresh for every reply. Without it, someone who already knew both keys
    /// could search for two pairs of messages with one check number between
    /// them, which takes only the square root of the work.
    nonce: Bytes,
    #[serde(default, skip_serializing_if = "Parts::is_empty")]
    pub parts: Parts,
}

pub trait Says: Serialize + DeserializeOwned {
    const LINK: &'static str;
    const CALLED: &'static str;
    fn validate(&self) -> Result<(), String>;
}

impl Says for Invite {
    const LINK: &'static str = INVITE;
    const CALLED: &'static str = "an invite";

    fn validate(&self) -> Result<(), String> {
        name(&self.name)?;
        address(&self.address)?;
        host_key(&self.host_key)?;
        parts(&self.parts)?;
        key(&self.key).map(|_| ())
    }
}

impl Says for Reply {
    const LINK: &'static str = REPLY;
    const CALLED: &'static str = "a reply";

    fn validate(&self) -> Result<(), String> {
        name(&self.name)?;
        ssh_key(&self.ssh_key)?;
        parts(&self.parts)?;
        key(&self.key)?;
        if self.invite.0.len() == 32 && self.nonce.0.len() == 16 { Ok(()) } else { Err("it is damaged".into()) }
    }
}

impl<T: Says> Message<T> {
    fn new(says: T) -> Result<Self, String> {
        says.validate()?;
        let bytes = to_vec(&says, &LIMITS).map_err(|error| format!("too much for {}: {error}", T::CALLED))?;
        Ok(Self { says, bytes })
    }

    /// Reads a link as pasted: a chat may have wrapped it.
    pub fn read(link: &str) -> Result<Self, String> {
        let link: String = link.split_whitespace().collect();
        let Some(rest) = link.strip_prefix(T::LINK) else {
            let other = [(INVITE, Invite::CALLED), (REPLY, Reply::CALLED)].into_iter().find(|(prefix, _)| link.starts_with(prefix));
            return Err(match other {
                Some((_, other)) => format!("this is {other}, not {}", T::CALLED),
                None => format!("this is not {}, which starts with {}", T::CALLED, T::LINK),
            });
        };
        let encoded = rest.strip_prefix(VERSION).ok_or_else(|| format!("{} from another version of Tender", T::CALLED))?;
        // Without the decoder's own words, which quote the message, and so
        // whatever its sender put there, to a terminal.
        let damaged = || format!("{} that is damaged or was cut short", T::CALLED);
        let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| damaged())?;
        let says: T = from_slice(&bytes, &LIMITS).map_err(|_| damaged())?;
        says.validate().map_err(|error| format!("{}: {error}", damaged()))?;
        Ok(Self { says, bytes })
    }

    pub fn link(&self) -> String {
        format!("{}{VERSION}{}", T::LINK, URL_SAFE_NO_PAD.encode(&self.bytes))
    }
}

impl Message<Invite> {
    pub fn invite(name: String, address: String, host_key: String, key: &[u8; 32], parts: Parts) -> Result<Self, String> {
        Self::new(Invite { name, address, host_key, key: Bytes(key.to_vec()), parts })
    }

    pub fn key(&self) -> PublicKey {
        key(&self.says.key).expect("checked when made")
    }

    pub fn describe(&self) -> api::Invite {
        let Invite { name, address, host_key, parts, .. } = self.says.clone();
        let key = self.key();
        let fingerprint = key.fingerprint().expect("32 bytes");
        api::Invite { link: self.link(), name, address, host_key, key, fingerprint, parts }
    }
}

impl Message<Reply> {
    pub fn reply(invite: &Message<Invite>, name: String, key: &[u8; 32], ssh_key: String, parts: Parts) -> Result<Self, String> {
        let mut nonce = [0; 16];
        OsRng.fill_bytes(&mut nonce);
        let invite = Bytes(Sha256::digest(&invite.bytes).to_vec());
        Self::new(Reply { invite, name, key: Bytes(key.to_vec()), ssh_key, nonce: Bytes(nonce.to_vec()), parts })
    }

    pub fn answers(&self, invite: &Message<Invite>) -> bool {
        self.says.invite.0 == Sha256::digest(&invite.bytes).as_slice()
    }

    pub fn describe(&self, invite: &Message<Invite>) -> api::Reply {
        let Reply { name, ssh_key, parts, .. } = self.says.clone();
        let key = key(&self.says.key).expect("checked when made");
        let fingerprint = key.fingerprint().expect("32 bytes");
        api::Reply { link: self.link(), name, key, fingerprint, ssh_key, parts, check: check(invite, self), invite: invite.describe() }
    }
}

/// The check number: SHA-256 over every byte of both messages, each after its
/// length, as 24 decimal digits.
///
/// Each machine uses its own copy of the message it made and the copy it was
/// given of the other. So the numbers match only if both messages arrived as
/// they were sent, and with them the two Tender keys, the SSH host key and the
/// SSH key that they hold.
///
/// An invite can only be altered before the reply's nonce exists. So by the time
/// anyone knows the number the new machine shows, all they can still vary is
/// the reply, and to match a number already fixed takes some 10^24, or 2^80,
/// hashes, however much of that is done ahead.
pub fn check(invite: &Message<Invite>, reply: &Message<Reply>) -> String {
    let mut hash = Sha256::new_with_prefix(b"tender join check 1\0");
    for bytes in [&invite.bytes, &reply.bytes] {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    }
    let digest = hash.finalize();
    let number = u128::from_be_bytes(*digest.first_chunk().expect("32 bytes")) % 10u128.pow(24);
    let digits = format!("{number:024}");
    digits.as_bytes().chunks(4).map(String::from_utf8_lossy).collect::<Vec<_>>().join(" ")
}

/// Whether the digits a person gives are those of `check`.
pub fn same_check(typed: &str, check: &str) -> bool {
    let digits = |text: &str| text.chars().filter(char::is_ascii_digit).collect::<String>();
    digits(typed) == digits(check)
}

fn key(bytes: &Bytes) -> Result<PublicKey, String> {
    let bytes = bytes.0.as_slice().try_into().map_err(|_| "its Tender key is not 32 bytes")?;
    Ok(PublicKey::from_bytes(bytes))
}

/// Text that can't move the cursor, hide or reorder what is around it.
fn visible(text: &str) -> bool {
    // What `escape_debug` changes, besides these three, is what does not
    // print. It passes letters and signs that are drawn as nothing.
    let blank = |c: char| matches!(c, '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}');
    text.split(['\'', '"', '\\']).all(|part| part.escape_debug().eq(part.chars())) && !text.contains(blank)
}

/// A name is shown beside a check number, so it is too short of digits to pass
/// for one.
fn name(name: &str) -> Result<(), String> {
    let digits = name.chars().filter(|c| c.is_numeric()).count();
    if (1..=64).contains(&name.chars().count()) && !name.trim().is_empty() && visible(name) && digits <= 12 {
        Ok(())
    } else {
        Err("a machine's name is 1 to 64 characters, all of them visible and at most 12 of them digits".into())
    }
}

fn parts(parts: &Parts) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_lowercase() || c == '-';
    for (name, text) in parts {
        if !(1..=32).contains(&name.len()) || !name.chars().all(plain) {
            return Err("a caller's part is named by 1 to 32 of a-z and -".into());
        }
        if !visible(text) {
            return Err(format!("the part for {name} holds characters that don't print"));
        }
    }
    Ok(())
}

/// The address goes to `ssh`, so it is held to what a name or an IP address,
/// and a Unix account, can be.
fn address(address: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "@.-_:[]".contains(c);
    let invalid = || format!("{address:?} is not user@host:port");
    let (user, host) = address.split_once('@').ok_or_else(invalid)?;
    if !address.chars().all(plain) || address.len() > 255 || host.contains('@') || [user, host].iter().any(|part| part.starts_with('-')) {
        return Err(invalid());
    }
    let pinned = PinnedSsh { identity_file: "/".into(), host_key: String::new() };
    target(address, Some(&pinned)).map(|_| ())
}

fn host_key(key: &str) -> Result<(), String> {
    match key.split_once(' ') {
        Some((kind, blob)) if !kind.starts_with("sk-") && well_formed(kind, blob) => Ok(()),
        _ => Err("its SSH host key is not one line such as `ssh-ed25519 AAAA…`, without a comment".into()),
    }
}

fn ssh_key(key: &str) -> Result<(), String> {
    match key.split_once(' ') {
        Some((kind, blob)) if well_formed(kind, blob) => Ok(()),
        _ => Err("its SSH key is not one line such as `ssh-ed25519 AAAA…`, without a comment".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use hegel::{TestCase, generators as gs};

    use super::*;

    const SSH: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f";

    fn messages(name: &str) -> (Message<Invite>, Message<Reply>) {
        let parts = Parts::from([("flotilla".into(), "lab".into())]);
        let invite = Message::invite("home".into(), "fleet@home.example:22".into(), SSH.into(), &[7; 32], parts.clone()).expect("invite");
        let reply = Message::reply(&invite, name.into(), &[9; 32], SSH.into(), parts).expect("reply");
        (invite, reply)
    }

    // The number is a function of the bytes alone, on every platform and in
    // every later build that says version 1.
    #[test]
    fn the_check_number_is_fixed() {
        let says = Reply {
            invite: Bytes(vec![1; 32]),
            name: "Ada's Mac".into(),
            key: Bytes(vec![9; 32]),
            ssh_key: SSH.into(),
            nonce: Bytes(vec![2; 16]),
            parts: Parts::new(),
        };
        let reply = Message::new(says).expect("reply");
        let (invite, _) = messages("x");
        assert_eq!(check(&invite, &reply), "6721 3392 7946 1938 4669 6287");
    }

    #[test]
    fn a_link_survives_being_wrapped_and_names_the_wrong_kind() {
        let (invite, reply) = messages("Ada's Mac");
        let link = reply.link();
        let wrapped = format!("  {}\n {}\n", &link[..60], &link[60..]);
        assert_eq!(Message::<Reply>::read(&wrapped), Ok(reply.clone()));
        assert!(reply.answers(&invite));
        assert!(invite.link().len() < 400 && link.len() < 400, "short enough to paste: {} {}", invite.link().len(), link.len());
        assert_eq!(Message::<Invite>::read(&link), Err("this is a reply, not an invite".into()));
        assert!(Message::<Reply>::read(&link.replace("/1/", "/2/")).expect_err("newer").contains("another version"));
        assert!(Message::<Reply>::read(&link[..link.len() - 4]).expect_err("cut").contains("cut short"));
    }

    // Names and addresses come from whoever sent the message, and reach a
    // terminal and `ssh`.
    #[test]
    fn nothing_that_misleads_or_escapes_is_read() {
        for good in ["Ada's Mac", "\"é\" 雪", "a\\b"] {
            assert_eq!(name(good), Ok(()), "{good:?}");
        }
        for bad in ["", "  ", "a\nb", "a\u{1b}[2Jb", "a\u{202e}b", "a\u{200b}b", "\u{3164}", &"x".repeat(65), "Mac 6721 3392 7946 1"] {
            assert!(name(bad).is_err(), "{bad:?}");
        }
        let part = |name: &str, text: &str| parts(&Parts::from([(name.into(), text.into())]));
        assert_eq!(part("flotilla", "{\"fleet\":\"lab 123456789012345678901234\"}"), Ok(()));
        for (name, text) in [("", "x"), ("a b", "x"), ("n1", "x"), ("n", "a\nb"), ("n", "\u{9b}2J"), ("n", "\u{202e}")] {
            assert!(part(name, text).is_err(), "{name:?} {text:?}");
        }
        // A decoder's error would quote this field's name.
        let hostile = to_vec(&Parts::from([("\u{1b}[2J".into(), String::new())]), &LIMITS).expect("CBOR");
        let hostile = format!("{INVITE}{VERSION}{}", URL_SAFE_NO_PAD.encode(hostile));
        assert_eq!(Message::<Invite>::read(&hostile), Err("an invite that is damaged or was cut short".into()));
        for good in ["f@home.example", "f@home.example:2222", "f@[::1]:22", "f@10.0.0.1"] {
            assert_eq!(address(good), Ok(()), "{good:?}");
        }
        for bad in ["home", "f@", "@h", "f@-oProxyCommand=x", "-l@h", "f@h x", "f@h:0", "f@h;x", "f@g@h"] {
            assert!(address(bad).is_err(), "{bad:?}");
        }
    }

    // Whatever one character of a link becomes, it no longer reads or its
    // check number is another one.
    #[hegel::test]
    fn an_altered_message_has_another_check_number(tc: TestCase) {
        let (invite, reply) = messages("Ada's Mac");
        let number = check(&invite, &reply);
        let alter = |link: String| {
            let mut link = link.into_bytes();
            let at = tc.draw(gs::integers::<usize>().max_value(link.len() - 1));
            let to = tc.draw(gs::sampled_from((b'!'..=b'~').collect::<Vec<_>>()));
            let changed = link[at] != to;
            link[at] = to;
            (String::from_utf8(link).expect("ASCII"), changed)
        };
        let (altered, changed) = alter(invite.link());
        if let (Ok(altered), true) = (Message::<Invite>::read(&altered), changed) {
            assert_ne!(check(&altered, &reply), number);
            assert!(!reply.answers(&altered));
        }
        let (altered, changed) = alter(reply.link());
        if let (Ok(altered), true) = (Message::<Reply>::read(&altered), changed) {
            assert_ne!(check(&invite, &altered), number);
        }
    }

    // Two replies that say the same have different numbers, so nobody can
    // know one before the reply is made.
    #[test]
    fn every_reply_has_a_number_of_its_own() {
        let (invite, _) = messages("x");
        let numbers: BTreeSet<_> = (0..20).map(|_| check(&invite, &messages("x").1)).collect();
        assert_eq!(numbers.len(), 20);
    }

    #[test]
    fn a_typed_number_may_be_spaced_any_way() {
        let (invite, reply) = messages("x");
        let number = check(&invite, &reply);
        assert_eq!(number.len(), 29);
        assert!(same_check(&number.replace(' ', ""), &number) && same_check(&number.replace(' ', "-"), &number));
        assert!(!same_check("", &number) && !same_check(&number[..24], &number));
    }
}
