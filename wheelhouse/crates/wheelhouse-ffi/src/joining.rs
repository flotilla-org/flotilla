//! Joining a fleet by an invite and a reply, and approving a reply, for the
//! host's page (docs/mac-app.md, "Joining a fleet").
use super::*;
use std::path::PathBuf;
use wheelhouse_tables_http::joining::{inviter, person, Joining, Opened, Said, Stage};

/// Nothing is open.
pub const WHEELHOUSE_OPENED_NOTHING: u32 = 0;
/// An invite, to join by or not.
pub const WHEELHOUSE_OPENED_INVITE: u32 = 1;
/// A reply to an invite made here, to approve or not.
pub const WHEELHOUSE_OPENED_REPLY: u32 = 2;
/// The reply was approved.
pub const WHEELHOUSE_OPENED_APPROVED: u32 = 3;
/// The person said the reply's check number isn't the one they were read out.
pub const WHEELHOUSE_OPENED_TURNED_AWAY: u32 = 4;
/// The person said the same of the invite they joined by.
pub const WHEELHOUSE_OPENED_NOT_JOINED: u32 = 5;

/// The person hasn't said whether the check numbers match: nobody is trusted.
pub const WHEELHOUSE_JOIN_COMPARE: u32 = 0;
/// They match, and the other side has yet to let this machine in.
pub const WHEELHOUSE_JOIN_WAITING: u32 = 1;
/// The fleet lets this machine in.
pub const WHEELHOUSE_JOIN_IN: u32 = 2;

/// What is open. A sender wrote every name in it: only `check` and
/// `fingerprint` are this machine's own word.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseOpenedView {
    /// WHEELHOUSE_OPENED_*.
    pub opened: u32,
    /// Tender is being asked something; until it answers, nothing else is.
    pub busy: u32,
    /// Why the last thing asked for didn't happen, or empty.
    pub trouble: Text,
    /// The invite's or reply's link, which tells one from another.
    pub link: Text,
    pub fleet: Text,
    pub inviter: Text,
    /// Of an invite: what to offer as this person's and this machine's names.
    /// Of a reply: whose it says it is, and what their machine is called.
    pub person: Text,
    pub computer: Text,
    /// Of a reply: whom the invite was made for, or empty.
    pub invited: Text,
    /// The day the invite was made, `2026-12-31`, or empty.
    pub invited_on: Text,
    /// Of a reply: the check number, and the machine it would let in.
    pub check: Text,
    pub fingerprint: Text,
    /// How many wheelhouse_joining_join_at gives.
    pub join_count: usize,
}

/// A fleet this machine is joining, or has joined by an invite and reads.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WheelhouseJoinView {
    /// WHEELHOUSE_JOIN_*.
    pub stage: u32,
    /// Waiting, and the inviting machine answers this one: it was approved
    /// there, and the fleet has yet to list it.
    pub reached: u32,
    pub fleet: Text,
    pub inviter: Text,
    pub person: Text,
    pub computer: Text,
    /// The reply's link, which also names the join.
    pub reply: Text,
    pub check: Text,
    /// This machine's, by which a fleet lists its people.
    pub fingerprint: Text,
    /// The publication it is read by, once in.
    pub door: Text,
}

pub struct WheelhouseJoining {
    joining: Joining,
    /// What the last door given out borrows.
    door: String,
}

/// Starts from the joins kept in `file`. `wake` is called from another thread
/// whenever wheelhouse_joining_poll has something. Returns NULL, with why in
/// `error_out`, where there is no Tender runtime directory.
///
/// # Safety
/// `file` is valid text for the call; `error_out` is NULL or writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_start(
    file: Text,
    wake: Option<extern "C" fn()>,
    error_out: *mut *mut c_char,
) -> *mut WheelhouseJoining {
    // SAFETY: the caller's contract.
    let file = unsafe { file.read() };
    let runtime = tender_types::paths::runtime_dir_from_env().map_err(|error| format!("no Tender runtime directory here ({error})"));
    match file.and_then(|file| Ok((file, runtime?))) {
        Ok((file, runtime)) => {
            let joining = Joining::new(runtime, PathBuf::from(file), Box::new(move || wake.map_or((), |wake| wake())));
            Box::into_raw(Box::new(WheelhouseJoining { joining, door: String::new() }))
        }
        Err(error) => {
            if !error_out.is_null() {
                // SAFETY: the caller's contract.
                unsafe { *error_out = string(error) };
            }
            ptr::null_mut()
        }
    }
}

/// Takes what came since the last call. Returns 1 if anything did. Allocates
/// nothing while nothing came. What it and every call below changes ends what
/// the views borrow.
///
/// # Safety
/// `joining` is a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_poll(joining: *mut WheelhouseJoining) -> u32 {
    // SAFETY: the caller's contract.
    unsafe { &mut *joining }.joining.poll() as u32
}

/// # Safety
/// `joining` is a live handle and `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_opened(joining: *const WheelhouseJoining, out: *mut WheelhouseOpenedView) {
    // SAFETY: the caller's contract.
    let joining = unsafe { &(*joining).joining };
    let nothing = Text::borrowed("");
    let mut view = WheelhouseOpenedView {
        opened: WHEELHOUSE_OPENED_NOTHING,
        busy: joining.busy() as u32,
        trouble: Text::borrowed(joining.trouble()),
        link: nothing,
        fleet: nothing,
        inviter: nothing,
        person: nothing,
        computer: nothing,
        invited: nothing,
        invited_on: nothing,
        check: nothing,
        fingerprint: nothing,
        join_count: joining.joins().len(),
    };
    let (opened, invite) = match joining.opened() {
        None => (WHEELHOUSE_OPENED_NOTHING, None),
        Some(Opened::Invite { invite, person, computer }) => {
            (view.person, view.computer) = (Text::borrowed(person), Text::borrowed(computer));
            view.link = Text::borrowed(&invite.link);
            (WHEELHOUSE_OPENED_INVITE, Some(invite))
        }
        Some(Opened::NotJoined(invite)) => (WHEELHOUSE_OPENED_NOT_JOINED, Some(invite)),
        Some(opened @ (Opened::Reply(reply) | Opened::Approved(reply) | Opened::TurnedAway(reply))) => {
            view.person = Text::borrowed(person(reply));
            view.computer = Text::borrowed(reply.machine());
            view.link = Text::borrowed(&reply.link);
            view.check = Text::borrowed(&reply.check);
            view.fingerprint = Text::borrowed(&reply.fingerprint.0);
            view.invited = Text::borrowed(reply.invite.person());
            let opened = match opened {
                Opened::Approved(_) => WHEELHOUSE_OPENED_APPROVED,
                Opened::TurnedAway(_) => WHEELHOUSE_OPENED_TURNED_AWAY,
                _ => WHEELHOUSE_OPENED_REPLY,
            };
            (opened, Some(&reply.invite))
        }
    };
    view.opened = opened;
    if let Some(invite) = invite {
        view.fleet = Text::borrowed(invite.fleet());
        view.inviter = Text::borrowed(inviter(invite));
        view.invited_on = Text::borrowed(invite.invited_on());
    }
    // SAFETY: the caller's contract.
    unsafe { *out = view };
}

/// The join at `index`. Returns 0 past the last.
///
/// # Safety
/// `joining` is a live handle and `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_join_at(joining: *const WheelhouseJoining, index: usize, out: *mut WheelhouseJoinView) -> u32 {
    // SAFETY: the caller's contract.
    let Some(join) = unsafe { &(*joining).joining }.joins().get(index) else { return 0 };
    let invite = &join.reply.invite;
    let view = WheelhouseJoinView {
        stage: match join.stage {
            Stage::Compare => WHEELHOUSE_JOIN_COMPARE,
            Stage::Waiting => WHEELHOUSE_JOIN_WAITING,
            Stage::In => WHEELHOUSE_JOIN_IN,
        },
        reached: join.reached as u32,
        fleet: Text::borrowed(invite.fleet()),
        inviter: Text::borrowed(inviter(invite)),
        person: Text::borrowed(person(&join.reply)),
        computer: Text::borrowed(join.reply.machine()),
        reply: Text::borrowed(&join.reply.link),
        check: Text::borrowed(&join.reply.check),
        fingerprint: Text::borrowed(&join.reply.fingerprint.0),
        door: Text::borrowed(join.door()),
    };
    // SAFETY: the caller's contract.
    unsafe { *out = view };
    1
}

/// Reads an invite, or a reply to one made here, as pasted. Changes nothing.
///
/// # Safety
/// `joining` is a live handle and `message` is valid text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_open(joining: *mut WheelhouseJoining, message: Text) {
    // SAFETY: the caller's contract.
    let (joining, message) = unsafe { (&mut (*joining).joining, message.read()) };
    joining.open(&message.unwrap_or_default());
}

/// Makes this machine's reply to the invite that is open. It trusts nobody.
///
/// # Safety
/// `joining` is a live handle; the names are valid text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_join(joining: *mut WheelhouseJoining, person: Text, computer: Text) {
    // SAFETY: the caller's contract.
    let (joining, person, computer) = unsafe { (&mut (*joining).joining, person.read(), computer.read()) };
    joining.join(&person.unwrap_or_default(), &computer.unwrap_or_default());
}

/// Says whether the check number shown for this machine's own `reply` is the
/// one its person was read out. Only a person may say so. If it isn't, the
/// join is over and nothing was trusted.
///
/// # Safety
/// `joining` is a live handle and `reply` is valid text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_compared(joining: *mut WheelhouseJoining, reply: Text, matches: u32) {
    // SAFETY: the caller's contract.
    if let (joining, Ok(reply)) = unsafe { (&mut (*joining).joining, reply.read()) } {
        joining.compared(&reply, matches != 0);
    }
}

/// Says whether the check number shown for the reply that is open is the one
/// its sender read out, and if so lets them in. Only a person may say so.
///
/// # Safety
/// `joining` is a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_answer(joining: *mut WheelhouseJoining, matches: u32) {
    // SAFETY: the caller's contract.
    unsafe { &mut *joining }.joining.answer(matches != 0);
}

/// Puts away what is open.
///
/// # Safety
/// `joining` is a live handle.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_close(joining: *mut WheelhouseJoining) {
    // SAFETY: the caller's contract.
    unsafe { &mut *joining }.joining.close();
}

/// Forgets the join of `reply`: its person gives up on it.
///
/// # Safety
/// `joining` is a live handle and `reply` is valid text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_forget(joining: *mut WheelhouseJoining, reply: Text) {
    // SAFETY: the caller's contract.
    if let (joining, Ok(reply)) = unsafe { (&mut (*joining).joining, reply.read()) } {
        joining.forget(&reply);
    }
}

/// Forgets how the fleet read by the publication `door` was joined: the
/// Dashboard no longer reads it.
///
/// # Safety
/// `joining` is NULL or a live handle; `door` is valid text for the call.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_leave(joining: *mut WheelhouseJoining, door: Text) {
    // SAFETY: the caller's contract.
    if let (Some(joining), Ok(door)) = unsafe { (joining.as_mut(), door.read()) } {
        joining.joining.leave(&door);
    }
}

/// Gives each front door that let this machine in, once: the publication to
/// subscribe the Dashboard to, good until the next call. Returns 0 when there
/// is none.
///
/// # Safety
/// `joining` is a live handle and `out` is writable.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_take_door(joining: *mut WheelhouseJoining, out: *mut Text) -> u32 {
    // SAFETY: the caller's contract.
    let this = unsafe { &mut *joining };
    let Some(door) = this.joining.take_door() else { return 0 };
    this.door = door;
    // SAFETY: the caller's contract.
    unsafe { *out = Text::borrowed(&this.door) };
    1
}

/// # Safety
/// `joining` is NULL or a live handle, never used again.
#[no_mangle]
pub unsafe extern "C" fn wheelhouse_joining_stop(joining: *mut WheelhouseJoining) {
    if !joining.is_null() {
        // SAFETY: the caller's contract.
        drop(unsafe { Box::from_raw(joining) });
    }
}
