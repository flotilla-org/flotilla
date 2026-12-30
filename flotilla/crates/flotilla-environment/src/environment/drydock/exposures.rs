//! One vessel's connections, as exposures drydock makes and keeps on its own
//! machine (drydock#132). Each is named and stands until the vessel is
//! destroyed: drydock re-establishes it after a lost link, a resume or its own
//! restart, so the adapter sets one only when it is not already standing.
use super::*;
use sha2::Digest;
use wire::{Guest, Inward, InwardRequest, InwardTarget, Local, Outward, OutwardDestination, OutwardRequest};

#[derive(Clone)]
pub(super) struct Exposures {
    pub api: Arc<dyn ProviderApi>,
    pub instance: String,
    pub backing: String,
}

impl Exposures {
    /// The local Unix socket that reaches `target` in the vessel, under `name`.
    /// A standing exposure that is not ready is returned as it is: drydock keeps
    /// trying, and the caller's connection reports what fails.
    pub async fn inward(&self, name: &str, target: InwardTarget) -> Result<(PathBuf, Option<wire::ExposureError>), VesselError> {
        let standing = match self.api.inward(&self.instance, &self.backing, name).await {
            Ok(inward) if inward.target == target => Some(inward),
            Ok(_) => None,
            Err(error) if error.is_not_found() => None,
            Err(error) => return Err(exposure_error("inward", name, error)),
        };
        let inward = match standing {
            Some(inward) => inward,
            None => self
                .api
                .put_inward(&self.instance, &self.backing, name, &InwardRequest { target })
                .await
                .map_err(|error| exposure_error("inward", name, error))?,
        };
        let Inward { local: Local::Unix(local), error, .. } = inward;
        Ok((local.into(), error))
    }

    /// The local Unix socket that reaches `target`, once drydock reports it ready.
    pub async fn ready_inward(&self, name: &str, target: InwardTarget) -> Result<PathBuf, VesselError> {
        match self.inward(name, target).await? {
            (local, None) => Ok(local),
            (_, Some(error)) => Err(not_ready(&error).within(format_args!("inward exposure {name}"))),
        }
    }

    /// The endpoint `request.guest` in the vessel, reaching `request.destination`
    /// on this machine, under `name`; set again only when it does not stand ready.
    pub async fn outward(&self, name: &str, request: OutwardRequest) -> Result<Outward, VesselError> {
        match self.api.outward(&self.instance, &self.backing, name).await {
            Ok(outward) if outward.ready && outward.guest == request.guest && outward.destination == request.destination => {
                return Ok(outward);
            }
            Ok(_) => {}
            Err(error) if error.is_not_found() => {}
            Err(error) => return Err(exposure_error("outward", name, error)),
        }
        let outward = self
            .api
            .put_outward(&self.instance, &self.backing, name, &request)
            .await
            .map_err(|error| exposure_error("outward", name, error))?;
        match &outward.error {
            None => Ok(outward),
            Some(error) => Err(not_ready(error).within(format_args!("outward exposure {name} at {}", guest(&outward.guest)))),
        }
    }
}

/// The exposures of the vessel's Fearnought server's sockets: its conversations', which is
/// published, and its control's, which is not.
pub(super) const FEARNOUGHT: &str = "fearnought";
pub(super) const FEARNOUGHT_CONTROL: &str = "fearnought-control";

/// Why what drydock was given to set up in a vessel does not stand. Drydock keeps trying one it
/// cannot reach, so that is no refusal.
pub(super) fn not_ready(error: &wire::ExposureError) -> VesselError {
    let message = format!("{:?}: {}", error.code, error.reason);
    match error.code {
        wire::ExposureErrorCode::NotRunning | wire::ExposureErrorCode::VesselUnreachable => VesselError::Unanswered(message),
        wire::ExposureErrorCode::Refused | wire::ExposureErrorCode::Unresolved => VesselError::Refused(message),
    }
}

/// Exposure names are drydock file names: a guest path is named by its digest.
pub(super) fn path_name(prefix: &str, path: &Path) -> String {
    format!("{prefix}-{}", &format!("{:x}", sha2::Sha256::digest(path.as_os_str().as_encoded_bytes()))[..16])
}

/// `cleat-<daemon>`, or a digest of `guest` for a daemon name drydock would refuse.
pub(super) fn cleat_name(daemon: &str, guest: &Path) -> String {
    let name = format!("cleat-{daemon}");
    let valid = name.len() <= 64 && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'));
    if valid {
        name
    } else {
        path_name("cleat", guest)
    }
}

pub(super) fn unix(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The socket `guest`, connectable by `user`, reaching `destination`.
pub(super) fn outward_unix(guest: &Path, user: Option<flotilla_resources::EnvironmentUser>, destination: &Path) -> OutwardRequest {
    OutwardRequest {
        guest: Guest::Unix { unix: unix(guest), user: user.map(Into::into) },
        destination: OutwardDestination::Unix(unix(destination)),
    }
}

fn guest(guest: &Guest) -> String {
    match guest {
        Guest::Unix { unix, .. } => unix.clone(),
        Guest::Name { name, port } => format!("{name}:{port}"),
    }
}

/// A refusal's reason is drydock's own text about the request, never a credential.
fn exposure_error(direction: &str, name: &str, error: ApiError) -> VesselError {
    let failure = match error {
        ApiError::Protocol { kind: wire::ProtocolErrorKind::Refused | wire::ProtocolErrorKind::NotFound, reason, .. } => {
            VesselError::Refused(reason)
        }
        other => other.into(),
    };
    failure.within(format_args!("{direction} exposure {name}"))
}
