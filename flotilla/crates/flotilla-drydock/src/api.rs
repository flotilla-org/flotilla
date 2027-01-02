//! Drydock's provider API behind flotilla's [`ProviderApi`]. Values cross by
//! their wire form: flotilla's types serialize as drydock's do, so a drydock
//! release that keeps the API keeps this adapter, and one that changes it
//! fails here rather than in the provider.
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_environment::environment::drydock::api::{self as flotilla, ApiError, ApiResult, ProtocolErrorKind};
use futures::StreamExt;
use serde::{de::DeserializeOwned, Serialize};

/// A drydock provider API: a client of a drydockd.
pub struct DrydockApi(pub Arc<dyn drydock::api::ProviderApi>);

/// `api` as the provider API the drydock environment provider is written against.
pub fn provider_api(api: Arc<dyn drydock::api::ProviderApi>) -> Arc<dyn flotilla::ProviderApi> {
    Arc::new(DrydockApi(api))
}

/// `value` in the other side's types; a value the other side refuses is `invalid`.
fn translate<T: DeserializeOwned>(value: &impl Serialize, invalid: &str) -> ApiResult<T> {
    serde_json::to_value(value).and_then(serde_json::from_value).map_err(|error| ApiError::Other(format!("{invalid}: {error}")))
}
fn to_drydock<T: DeserializeOwned>(value: &impl Serialize) -> ApiResult<T> {
    translate(value, "invalid request")
}
fn convert<T: DeserializeOwned>(value: &impl Serialize) -> ApiResult<T> {
    translate(value, "invalid host response")
}

/// A call answered by drydockd, another process, held as running work, so a paused runtime's
/// clock does not move past it while it waits.
async fn across<T>(call: impl std::future::Future<Output = T>) -> T {
    let _busy = flotilla_provider_runtime::busy::busy();
    call.await
}

/// Drydock's error, as flotilla tells its kinds apart.
pub fn api_error(error: drydock::client::Error) -> ApiError {
    use drydock::client::Error;
    use drydock_protocol::{ProtocolError, Readiness};
    match error {
        Error::Protocol(error) => {
            let (kind, reason) = match &error {
                ProtocolError::NotFound { reason, .. } => (ProtocolErrorKind::NotFound, reason.clone()),
                ProtocolError::Refused { reason } => (ProtocolErrorKind::Refused, reason.clone()),
                ProtocolError::Unavailable { reason, .. } | ProtocolError::RateLimited { reason, .. } => {
                    (ProtocolErrorKind::Unavailable, reason.clone())
                }
                ProtocolError::QuotaExhausted { reason, .. } => (ProtocolErrorKind::QuotaExhausted, reason.clone()),
                // Deliberately coarse: the adapter acts only on these kinds. Any
                // other error is reported by its description, never matched on.
                _ => (ProtocolErrorKind::Other, String::new()),
            };
            ApiError::Protocol { kind, reason, description: error.to_string() }
        }
        // What keeps it may pass without anyone's doing: its engine does not answer, say.
        Error::NotReady(Readiness::Unknown { .. } | Readiness::ParentNotReady { .. })
        | Error::ReadinessTimeout(Readiness::Unknown { .. } | Readiness::ParentNotReady { .. }) => {
            ApiError::Protocol { kind: ProtocolErrorKind::Unavailable, reason: error.to_string(), description: error.to_string() }
        }
        Error::NotReady(readiness) => ApiError::NotReady(readiness.to_string()),
        Error::ReadinessTimeout(readiness) => ApiError::ReadinessTimeout(readiness.to_string()),
        // The request may have reached drydockd, which may still be doing it.
        Error::Timeout(_) | Error::Transport(_) => ApiError::Unanswered(error.to_string()),
        other => ApiError::Other(other.to_string()),
    }
}

/// Drydock's failed provision, with what it left at the vendor.
pub fn provision_error(error: drydock::client::ProvisionError) -> flotilla::ProvisionError {
    match convert(&error.left) {
        Ok(left) => flotilla::ProvisionError { error: api_error(error.error), left },
        // Flotilla cannot read what was left, so it cannot say nothing was.
        Err(unread) => flotilla::ProvisionError {
            error: ApiError::Other(format!("{}; {unread}", api_error(error.error))),
            left: flotilla::Left::Unknown,
        },
    }
}

/// The environment a provision made, in flotilla's types. One flotilla cannot
/// read is still left at the vendor.
pub fn created(environment: &drydock_protocol::Environment) -> Result<flotilla::Environment, flotilla::ProvisionError> {
    convert(environment).map_err(|error| flotilla::ProvisionError {
        error,
        left: flotilla::Left::Made { provider: environment.provider.clone(), id: environment.id.clone() },
    })
}

#[async_trait]
impl flotilla::ProviderApi for DrydockApi {
    async fn hello(&self) -> ApiResult<flotilla::Hello> {
        let hello = across(self.0.hello()).await.map_err(api_error)?;
        Ok(flotilla::Hello {
            compatible: hello.is_compatible(),
            host_version: hello.host_version.clone(),
            loadable_modules: convert(&hello.loadable_modules)?,
            tells_declarations: hello.tells_declarations,
        })
    }
    async fn providers(&self) -> ApiResult<Vec<flotilla::Instance>> {
        let declared = across(self.0.providers()).await.map_err(api_error)?;
        Ok(declared.into_iter().map(|instance| flotilla::Instance { name: instance.provider, module: instance.module }).collect())
    }
    async fn provider(&self, provider: &str) -> ApiResult<flotilla::ProviderDeclaration> {
        convert(&across(self.0.provider(provider)).await.map_err(api_error)?)
    }
    async fn prepare(&self, provider: &str, request: &flotilla::PrepareRequest) -> ApiResult<flotilla::Prepared> {
        convert(&across(self.0.prepare(provider, &to_drydock(request)?)).await.map_err(api_error)?)
    }
    async fn provision(
        &self,
        provider: &str,
        request: &flotilla::ProvisionRequest,
    ) -> Result<flotilla::Provisioned, flotilla::ProvisionError> {
        Ok(match across(self.0.provision(provider, &to_drydock(request)?)).await.map_err(provision_error)? {
            drydock::api::Provisioned::Created(environment) => flotilla::Provisioned::Created(created(&environment)?),
            drydock::api::Provisioned::Existing(environment) => flotilla::Provisioned::Existing(convert(&environment)?),
        })
    }
    async fn can_take(&self, provider: &str, request: &flotilla::CanTakeRequest) -> ApiResult<flotilla::CanTake> {
        convert(&across(self.0.can_take(provider, &to_drydock(request)?)).await.map_err(api_error)?)
    }
    async fn list(&self, provider: &str) -> ApiResult<Vec<flotilla::Environment>> {
        convert(&across(self.0.list(provider)).await.map_err(api_error)?)
    }
    async fn inspect(&self, provider: &str, id: &str) -> ApiResult<flotilla::Environment> {
        convert(&across(self.0.inspect(provider, id)).await.map_err(api_error)?)
    }
    async fn destroy(&self, provider: &str, id: &str) -> ApiResult<()> {
        across(self.0.destroy(provider, id)).await.map_err(api_error)
    }
    async fn observe(&self, since: Option<&str>) -> ApiResult<flotilla::ObservationStream> {
        let records = across(self.0.observe(since)).await.map_err(api_error)?;
        Ok(records.map(|record| record.map_err(api_error).and_then(|record| convert(&record))).boxed())
    }
    async fn room(&self) -> ApiResult<futures::stream::BoxStream<'static, ApiResult<flotilla::RoomFreed>>> {
        let records = across(self.0.room()).await.map_err(api_error)?;
        Ok(records.map(|record| record.map_err(api_error).and_then(|record| convert(&record))).boxed())
    }
    async fn put_inward(&self, provider: &str, id: &str, name: &str, request: &flotilla::InwardRequest) -> ApiResult<flotilla::Inward> {
        convert(&across(self.0.put_inward(provider, id, name, &to_drydock(request)?)).await.map_err(api_error)?.into_inner())
    }
    async fn inward(&self, provider: &str, id: &str, name: &str) -> ApiResult<flotilla::Inward> {
        convert(&across(self.0.inward(provider, id, name)).await.map_err(api_error)?)
    }
    async fn put_outward(&self, provider: &str, id: &str, name: &str, request: &flotilla::OutwardRequest) -> ApiResult<flotilla::Outward> {
        convert(&across(self.0.put_outward(provider, id, name, &to_drydock(request)?)).await.map_err(api_error)?.into_inner())
    }
    async fn outward(&self, provider: &str, id: &str, name: &str) -> ApiResult<flotilla::Outward> {
        convert(&across(self.0.outward(provider, id, name)).await.map_err(api_error)?)
    }
    async fn reach_kind(&self, provider: &str, id: &str) -> ApiResult<flotilla::ReachKind> {
        Ok(match across(self.0.reach(provider, id)).await.map_err(api_error)? {
            drydock_protocol::Reach::Ssh { .. } => flotilla::ReachKind::Ssh,
            drydock_protocol::Reach::Dial { .. } => flotilla::ReachKind::Dial,
            drydock_protocol::Reach::Relay { .. } => flotilla::ReachKind::Relay,
        })
    }
    async fn relay(&self, provider: &str, id: &str) -> ApiResult<flotilla::ByteStream> {
        across(self.0.relay(provider, id)).await.map_err(api_error)
    }
    async fn suspend(&self, provider: &str, id: &str) -> ApiResult<flotilla::ResumeToken> {
        let token = across(self.0.suspend(provider, id)).await.map_err(api_error)?;
        Ok(flotilla::ResumeToken { token: token.token.expose().to_owned() })
    }
    async fn resume(&self, provider: &str, id: &str, token: &flotilla::ResumeToken) -> ApiResult<()> {
        let token = drydock_protocol::ResumeToken { token: drydock_protocol::Secret::new(token.token.clone()) };
        across(self.0.resume(provider, id, &token)).await.map_err(api_error)
    }
    async fn put_egress(&self, provider: &str, id: &str, request: &flotilla::EgressCaptureRequest) -> ApiResult<flotilla::EgressCapture> {
        convert(&across(self.0.put_egress(provider, id, &to_drydock(request)?)).await.map_err(api_error)?)
    }
}

#[cfg(test)]
mod tests {
    use drydock_protocol as wire;

    use super::*;

    // Flotilla holds what a prepare returned and hands it back at the provision, so all drydock
    // put in it, the image's declared user included, comes back.
    #[test]
    fn a_prepared_form_comes_back_whole() {
        let platform = wire::Platform::new("linux", "amd64");
        let text = |text: &str| text.to_owned();
        for image_user in [None, Some(text("")), Some(text("1000:1000"))] {
            let prepared = wire::Prepared {
                provider: text("a"),
                id: text("opaque"),
                platform: platform.clone(),
                image_digest: text("image"),
                tools_digest: text("tools"),
                image_user,
            };
            let held: flotilla::Prepared = convert(&prepared).unwrap();
            assert_eq!(to_drydock::<wire::Prepared>(&held).unwrap(), prepared);
        }
    }

    // An egress capture crosses to drydock's own shapes whole, its authorization included, and
    // drydock's answer, with what only drydock reads, comes back.
    #[test]
    fn an_egress_capture_crosses_to_drydock_whole() {
        let request = flotilla::EgressCaptureRequest {
            upstream: flotilla::EgressUpstream::Unix("/run/purser/proxy.sock".into()),
            ca_pem: "-----BEGIN CERTIFICATE-----".into(),
            proxy_authorization: "client:secret".into(),
        };
        let answer = wire::EgressCapture {
            upstream: wire::EgressUpstream::Unix("/run/purser/proxy.sock".into()),
            resolved: Some("127.0.0.1:1".parse().expect("address")),
            ready: false,
            error: Some(wire::ExposureError { code: wire::ExposureErrorCode::VesselUnreachable, reason: "agent gone".into() }),
        };

        let sent: wire::EgressCaptureRequest = to_drydock(&request).expect("drydock's request");
        let received: flotilla::EgressCapture = convert(&answer).expect("flotilla's capture");

        assert_eq!(sent.upstream, wire::EgressUpstream::Unix("/run/purser/proxy.sock".into()));
        assert_eq!(sent.ca_pem, request.ca_pem);
        assert_eq!(sent.proxy_authorization.expose(), "client:secret");
        assert_eq!(received.upstream, request.upstream);
        assert!(!received.ready);
        assert_eq!(received.error.map(|error| error.reason), Some("agent gone".into()));
    }
}
