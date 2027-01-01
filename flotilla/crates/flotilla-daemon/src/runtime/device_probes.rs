//! What the devices a drydock lends can do, for the kinds it realises (#5975). The offer says
//! which there are; what one can do is found where a crew would use it, in a short vessel of that
//! drydock given the device, which is destroyed again.

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex, PoisonError},
};

use chrono::{DateTime, Utc};
use flotilla_environment::environment::{
    DeviceUse, EnvironmentHandle, EnvironmentProvider, EnvironmentProvisionError, PrepareOpts, ProvisionOpts, VesselError,
};
use flotilla_protocol::EnvironmentId;
use flotilla_resources::{
    capabilities::{CapabilityDeclarations, SoughtCapability},
    clock, CapabilityFinding, CloudSandboxEnvironmentSpec, CloudSandboxSize, ConditionValue, EnvironmentSpec, FulfilmentRealisation,
};
use flotilla_store::PlacementImageSourceStoreExt;
use futures::future::BoxFuture;
use sha2::Digest;
use tokio::sync::Notify;
use tracing::warn;

use super::{
    capability_images::{CapabilityImages, Underway},
    discovery::recent,
    docker::drydock_image_pull_auth,
};
use crate::fulfilment_probe::{finding_of, in_time, not_observed, unmade};

/// What a look found, or who holds the device it was refused for.
type Look = Result<CapabilityFinding, String>;

/// The looks at devices under way and the last of each, by kind and capability. A look outlives
/// the pass that began it.
#[derive(Default)]
pub(super) struct DeviceProbes {
    probes: Mutex<BTreeMap<(String, String), Probe>>,
    /// Told as each look ends.
    ended: Arc<Notify>,
}

enum Probe {
    Looking(Underway<Look>),
    Looked { at: DateTime<Utc>, look: Look },
}

impl DeviceProbes {
    pub(super) fn new(ended: Arc<Notify>) -> Self {
        Self { probes: Mutex::default(), ended }
    }

    /// The finding of the last look of `key`, begun again by `start` once it is no longer recent.
    /// While a look is under way, or refused because the device is held, what `stood` before does.
    async fn finding(
        &self,
        key: (String, String),
        stood: Option<&CapabilityFinding>,
        start: impl Future<Output = Result<BoxFuture<'static, Look>, CapabilityFinding>>,
    ) -> CapabilityFinding {
        let standing = |otherwise| stood.filter(|stood| stood.value != ConditionValue::Unknown).cloned().unwrap_or(otherwise);
        let looking = || standing(not_observed(CapabilityFinding::LOOKING, "the device is being looked at"));
        let shown = |look: Look| match look {
            Ok(finding) if finding.is_awaited() => standing(finding),
            Ok(finding) => finding,
            Err(held) => standing(not_observed(CapabilityFinding::HELD, &held)),
        };
        let answered = |look: &Look| !matches!(look, Ok(finding) if finding.is_awaited());
        let ended = {
            let mut probes = self.probes.lock().unwrap_or_else(PoisonError::into_inner);
            match probes.remove(&key) {
                Some(Probe::Looked { at, look }) if recent(at) && answered(&look) => {
                    probes.insert(key, Probe::Looked { at, look: look.clone() });
                    return shown(look);
                }
                Some(Probe::Looking(mut look)) => match look.ended() {
                    Some(ended) => Some(ended),
                    None => {
                        probes.insert(key, Probe::Looking(look));
                        return looking();
                    }
                },
                _ => None,
            }
        };
        let (probe, finding) = match ended {
            Some(look) => {
                let look = look.unwrap_or_else(|error| Ok(unmade(&VesselError::Unanswered(error))));
                (Probe::Looked { at: clock::now(), look: look.clone() }, shown(look))
            }
            None => match start.await {
                Ok(look) => (Probe::Looking(Underway::begin(look, &self.ended)), looking()),
                Err(unmet) => return unmet,
            },
        };
        self.probes.lock().unwrap_or_else(PoisonError::into_inner).insert(key, probe);
        finding
    }
}

/// What `kind`, a drydock kind realised as `realisation` says, has of each capability that takes a
/// device: the device from its drydock's offer, and what the device can do from a look at it.
/// `stood` is what was found before.
pub(super) async fn lent_findings(
    kind: &str,
    realisation: &FulfilmentRealisation,
    provider: &Arc<dyn EnvironmentProvider>,
    images: &CapabilityImages,
    declared: &CapabilityDeclarations,
    host: &str,
    stood: &BTreeMap<String, CapabilityFinding>,
) -> BTreeMap<String, CapabilityFinding> {
    let offered = provider.offered_devices();
    let offer = |devices: &[String]| match &offered {
        None => not_observed(CapabilityFinding::UNANSWERED, "its drydock has not said what devices it lends"),
        Some(offered) => match devices.iter().find(|device| !offered.contains(device)) {
            Some(absent) => CapabilityFinding {
                value: ConditionValue::False,
                reason: "NotFound".into(),
                message: format!("its drydock has no device {absent} to lend"),
            },
            None => CapabilityFinding { value: ConditionValue::True, reason: "Offered".into(), message: devices.join(", ") },
        },
    };
    // What was found before holds until the drydock says.
    let standing = |name: &str, finding: CapabilityFinding| match finding.is_awaited() {
        true => stood.get(name).filter(|stood| stood.value != ConditionValue::Unknown).cloned().unwrap_or(finding),
        false => finding,
    };
    let mut found: BTreeMap<_, _> = declared.lent().map(|(unit, devices)| (unit.to_owned(), standing(unit, offer(devices)))).collect();
    for sought in declared.probed().filter(|sought| !sought.devices.is_empty()) {
        let offered = offer(sought.devices);
        let finding = match offered.value {
            ConditionValue::True => {
                let start = look(kind, realisation, provider, images, &sought, host);
                images.probes.finding((kind.to_owned(), sought.name.to_owned()), stood.get(sought.name), start).await
            }
            _ => standing(sought.name, offered),
        };
        found.insert(sought.name.to_owned(), finding);
    }
    declared.with_units(found)
}

/// A look for `sought` in a vessel of `kind`, or why there can be none yet.
async fn look(
    kind: &str,
    realisation: &FulfilmentRealisation,
    provider: &Arc<dyn EnvironmentProvider>,
    images: &CapabilityImages,
    sought: &SoughtCapability<'_>,
    host: &str,
) -> Result<BoxFuture<'static, Look>, CapabilityFinding> {
    let unknown = |error: String| not_observed("NotObserved", &error);
    let FulfilmentRealisation::Drydock { image, size, .. } = realisation else {
        return Err(unknown("it is not a drydock's kind".into()));
    };
    let (image, image_build_ref) = match image {
        Some(image) => (image.resolve().map_err(unknown)?, None),
        None => {
            let (build, image) = images.built_for_drydock(host, sought.image_gives.then(|| sought.name.to_owned())).await?;
            (image, Some(build))
        }
    };
    let cloud = CloudSandboxEnvironmentSpec {
        probe_needs: Default::default(),
        image,
        image_build_ref,
        // A command or two, whatever its crews are given.
        size: CloudSandboxSize { cpus: 1, memory_bytes: size.memory_bytes.min(1 << 30), disk_bytes: size.disk_bytes },
        lifetime_cap_seconds: None,
        env: Default::default(),
        mounts: Default::default(),
        user: None,
        capture: None,
        devices: Vec::new(),
    };
    // The same at every look, so that one a stopped daemon left is found and removed by the next.
    let named = format!("{:x}", sha2::Sha256::digest(format!("{host}\n{kind}\n{}", sought.name)));
    let vessel = Vessel { provider: Arc::clone(provider), id: EnvironmentId::new(format!("probe-{}", &named[..16])), cloud };
    let (daemon, namespace, credentials) = (Arc::clone(&images.daemon), images.namespace.clone(), images.credentials.clone());
    let (program, arguments, devices, host) =
        (sought.program.to_owned(), sought.arguments.to_vec(), sought.devices.to_vec(), host.to_owned());
    Ok(Box::pin(async move {
        let auth = drydock_image_pull_auth(&daemon, &namespace, &host, credentials.as_deref(), &vessel.cloud).await;
        let found = match auth {
            Ok(prepared_auth) => vessel.run(PrepareOpts { prepared_auth, ..Default::default() }, devices, &program, &arguments).await,
            Err(error) => Err(error.into()),
        };
        match found {
            Ok(finding) => Ok(finding),
            Err(EnvironmentProvisionError::Held(held)) => Err(held),
            Err(EnvironmentProvisionError::Unanswered(error)) => Ok(unmade(&VesselError::Unanswered(error))),
            Err(error) => Ok(not_observed("NotObserved", &error.to_string())),
        }
    }))
}

/// A vessel for one command.
struct Vessel {
    provider: Arc<dyn EnvironmentProvider>,
    id: EnvironmentId,
    cloud: CloudSandboxEnvironmentSpec,
}

impl Vessel {
    async fn run(
        &self,
        opts: PrepareOpts,
        devices: Vec<String>,
        program: &str,
        arguments: &[String],
    ) -> Result<CapabilityFinding, EnvironmentProvisionError> {
        let spec = EnvironmentSpec { provider_address: None, host_direct: None, docker: None, cloud_sandbox: Some(self.cloud.clone()) };
        let prepared = self.provider.prepare(&spec, &opts).await?;
        let opts = ProvisionOpts { devices, device_use: DeviceUse::Look, ..Default::default() };
        let handle = match self.provider.provision(self.id.clone(), &prepared, opts).await {
            Ok(handle) => handle,
            Err(error) => {
                // One that was made and did not come up would hold the device, and be refused to
                // the next look.
                if let Ok(Some(left)) = self.provider.inspect(&self.id).await {
                    self.remove(&left).await;
                }
                return Err(error);
            }
        };
        let arguments = arguments.iter().map(String::as_str).collect::<Vec<_>>();
        let agent = handle.agent();
        let output = in_time(program, agent.run_command(program, &arguments));
        let finding = finding_of(program, output.await);
        self.remove(&handle).await;
        Ok(finding)
    }

    async fn remove(&self, handle: &EnvironmentHandle) {
        if let Err(error) = handle.destroy().await {
            warn!(environment = %self.id, %error, "the vessel a device was looked at in is left; the next look removes it");
        }
    }
}
