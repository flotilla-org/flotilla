//! Host orchestration collaborators required by admission.
//! Environment facts arrive through discovery's `Environments` port.
use async_trait::async_trait;
use flotilla_protocol::PrincipalRef;

#[async_trait]
/// Crew-service teardown required by standing-convoy admission.
pub trait ConvoyTeardown: Send + Sync {
    async fn abandon(&self, namespace: &str, name: &str, reason: &str, principal: Option<&PrincipalRef>) -> Result<(), String>;
    /// Ends convoy `name`, whose project no longer declares its standing role, and retires it once
    /// nothing else holds it; one that had ended is only retired (#5633).
    async fn withdraw(&self, namespace: &str, name: &str, reason: &str) -> Result<(), String>;
}
