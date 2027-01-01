//! Messages a convoy ended without taking up: each one's sender is told, with its text.

use flotilla_address::Address;
use flotilla_inbox::{InboxBackend, Supervision};
use flotilla_resources::attentions::sentence;
use flotilla_state_machines::{
    machines::message::{Message, MessageBody},
    Resource,
};

use super::{
    attention::{Attention, Cause, Read},
    roles::FleetRoles,
    MessagePrimitives,
};

impl MessagePrimitives {
    /// Whether `message`, Pending as its seat's convoy ended, may still turn out taken up, where its
    /// sender would be told that it was not: what was typed into a session is settled before that
    /// session ends, so one whose end is still to be heard may have taken it.
    pub(crate) fn may_be_taken(&self, roles: &FleetRoles, message: &Resource<Message>) -> Result<bool, String> {
        let spec = message.spec();
        if roles.role_of(&spec.sender).is_some() {
            return Ok(false);
        }
        let sessions = self.sessions_holding(&spec.inbox)?;
        Ok(sessions.iter().filter(|session| session.ended.is_none()).any(|session| self.settling(std::iter::once(session))))
    }

    /// Tells who sent `message`, still Pending once its seat's convoy and sessions ended, that it was
    /// not taken up: a sender whose own convoy ended too hears nothing, so their project's operator is
    /// told. The fleet's own roles are not told. Telling again of the same message sends nothing.
    pub(crate) async fn tell_untaken(&self, roles: &FleetRoles, message: &Resource<Message>) -> Result<(), String> {
        let spec = message.spec();
        let MessageBody::Text(text) = spec.body.value() else { return Ok(()) };
        if roles.role_of(&spec.sender).is_some() {
            return Ok(());
        }
        let to = match self.ended_seat(&spec.sender)? {
            None => Some(spec.sender.clone()),
            Some(_) => self.dead_letters.supervisor(&spec.sender),
        };
        let Some(to) = to else { return Ok(()) };
        let from =
            if to == spec.sender { "your message".to_owned() } else { format!("a message from {}", self.party_called(&spec.sender).await) };
        let reason = format!(
            "{}\n\
             What to do: if it still matters, send it to a convoy that is running. Flotilla won't send it again.\n\n\
             The message:\n{text}",
            sentence(&format!("{} did not take up {from}: its convoy ended first.", self.party_called(&spec.inbox).await))
        );
        let address: Address = message.name().parse().map_err(|error| format!("message `{}`: {error}", message.name()))?;
        let read = Read { address, revision: message.version().0.to_string() };
        let notice = Attention { cause: Cause::Untaken { message: read }, reason }.spec(roles, to)?;
        let name = flotilla_address::message_record_name(message.name(), "", "untaken");
        match self.inbox().enqueue_as(notice, &name).await {
            // Told already, before a party's name read otherwise.
            Ok(_) | Err(flotilla_inbox::Error::DifferentIntent(_)) => {}
            Err(error) => return Err(error.to_string()),
        }
        let _ = self.attention_changes.send(());
        Ok(())
    }
}
