//! The image a capability is looked for in, on a kind that composes its image (ADR 0062). Such a
//! kind has none of its own, so what its crews could find is found in the image one that needs the
//! capability would run: the installation's defaults with the layer that gives it. It is built
//! here before any work asks (#5563), once for each composition, and only once the capability's
//! look found something worth building it for.

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex, OnceLock, PoisonError},
};

use flotilla_admission::{
    convoy_admission::installation_image_defaults,
    image_build::{demand_planned_builds, plan_cloud_image_build, plan_image_build, read_image_catalogue, PlannedImageBuild},
};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_credentials::CredentialStore;
use flotilla_environment::environment::{LocalImageCache, RegistryAuth, VesselError};
use flotilla_protocol::LifecycleReading;
use flotilla_resources::{is_image_digest, CapabilityFinding, ImageRequest};
use flotilla_schema::reads::carry;
use tokio::sync::{oneshot, Notify};
use tokio_util::task::AbortOnDropHandle;

use super::{device_probes::DeviceProbes, docker::composed_image_pull_auth};
use crate::fulfilment_probe::{in_time, not_observed, unmade};

/// Work that outlives the pass that began it, and wakes the next one as it ends.
pub(super) struct Underway<T> {
    answer: oneshot::Receiver<T>,
    _work: AbortOnDropHandle<()>,
}

impl<T: Send + 'static> Underway<T> {
    pub(super) fn begin(work: impl Future<Output = T> + Send + 'static, ended: &Arc<Notify>) -> Self {
        struct Tell(Arc<Notify>);
        impl Drop for Tell {
            fn drop(&mut self) {
                self.0.notify_one();
            }
        }
        let (answered, answer) = oneshot::channel();
        let told = Tell(Arc::clone(ended));
        let work = tokio::spawn(flotilla_schema::reads::inherit(async move {
            // Dropped in reverse: the answer is there, or known to be lost, before anyone is told.
            let _told = told;
            let answered = answered;
            let _ = answered.send(work.await);
        }));
        Self { answer, _work: AbortOnDropHandle::new(work) }
    }

    /// Its answer, once it has ended; why there is none, where it broke off.
    pub(super) fn ended(&mut self) -> Option<Result<T, String>> {
        match self.answer.try_recv() {
            Ok(answer) => Some(Ok(answer)),
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => Some(Err("it broke off".into())),
        }
    }
}

/// It is looked at again at the next pass, which the end of its build or fetch wakes.
pub(super) const AWAITING_IMAGE: &str = CapabilityFinding::AWAITING_IMAGE;

pub(super) struct CapabilityImages {
    pub(super) daemon: Arc<InProcessDaemon>,
    pub(super) namespace: String,
    /// Set from the first pass that finds an image store here.
    pub(super) images: OnceLock<ImageFetches>,
    /// The looks at the devices drydocks lend.
    pub(super) probes: DeviceProbes,
    pub(super) credentials: Option<Arc<CredentialStore>>,
}

/// This host's images, and those being fetched to it. A fetch outlives the pass that began it: a
/// pass ends before a large image arrives.
pub(super) struct ImageFetches {
    images: Arc<dyn LocalImageCache>,
    fetching: Mutex<BTreeMap<String, Underway<Result<(), String>>>>,
    /// Told as each fetch ends.
    ended: Arc<Notify>,
}

impl CapabilityImages {
    /// The image on `host` to look for a capability in, composed for `needs`, or the finding that
    /// stands until there is one.
    pub(super) async fn image(&self, host: &str, needs: Option<String>) -> Result<String, CapabilityFinding> {
        let planned = self.planned(host, needs, false).await;
        let (build, identity) = self.built(planned).await?;
        self.fetched(host, &build, &identity).await
    }

    /// As [`image`](Self::image), for a vessel of a drydock `host` drives, which reads its image
    /// from the fleet image cache: the image, after its build's name.
    pub(super) async fn built_for_drydock(&self, host: &str, needs: Option<String>) -> Result<(String, String), CapabilityFinding> {
        let planned = self.planned(host, needs, true).await;
        self.built(planned).await
    }

    /// The name and the image of `planned`'s build, demanded where it is not made yet.
    async fn built(&self, planned: Result<PlannedImageBuild, String>) -> Result<(String, String), CapabilityFinding> {
        let unknown = |error: String| not_observed("NotObserved", &error);
        let planned = planned.map_err(unknown)?;
        let builds = self.daemon.lifecycle_reads();
        let name = planned.name.clone();
        let build = tokio::task::spawn_blocking(carry(move || builds.image_builds()?.get(&name)))
            .await
            .map_err(|error| unknown(error.to_string()))?
            .map_err(unknown)?;
        match build.map(|build| build.reading) {
            Some(LifecycleReading::Ready { identity }) => Ok((planned.name, identity)),
            // It is not tried again here: an operator's retry builds it.
            Some(LifecycleReading::GaveUp { cause, .. } | LifecycleReading::Failed { reason: cause }) => {
                Err(unknown(format!("the image to look for it in did not build: {cause}")))
            }
            _ => {
                demand_planned_builds(self.daemon.lifecycle_reads(), &[planned]).await.map_err(unknown)?;
                Err(not_observed(AWAITING_IMAGE, "the image to look for it in is being built"))
            }
        }
    }

    async fn planned(&self, host: &str, needs: Option<String>, for_drydock: bool) -> Result<PlannedImageBuild, String> {
        let reads = self.daemon.resource_reads();
        let cascade =
            flotilla_store::CascadeSources { projects: reads.listed(), designations: reads.keyed(), crew_defaults: reads.listed() };
        let request = ImageRequest::builder()
            .project(String::new())
            .maybe_defaults(installation_image_defaults(&cascade, &self.namespace, None).await?)
            .needs(needs.into_iter().collect())
            .harness_adapters(Default::default())
            .build();
        let catalogue = read_image_catalogue(&*reads.listed(), &self.namespace).await?;
        let resolved = flotilla_resources::resolve_image(&catalogue, &request).map_err(|error| error.to_string())?;
        if for_drydock {
            return plan_cloud_image_build(&*reads.listed(), &*reads.keyed(), &self.namespace, &resolved).await;
        }
        plan_image_build(&*reads.listed(), &*reads.keyed(), &self.namespace, &resolved, host).await
    }

    /// `image`, once this host holds it: one built elsewhere comes from the fleet image cache.
    async fn fetched(&self, host: &str, build: &str, image: &str) -> Result<String, CapabilityFinding> {
        let auth = async {
            match &self.credentials {
                Some(store) => composed_image_pull_auth(&self.daemon, &self.namespace, host, store, image, Some(build)).await,
                None => Ok(None),
            }
        };
        let images = self.images.get().ok_or_else(|| not_observed("NotObserved", "this host has no image store"))?;
        images.fetched(image, auth).await.map(|()| image.to_owned())
    }
}

/// Whether a fetch that failed for `error` was refused, and will be again. Any other lost its
/// registry or its store on the way, which says nothing of the image.
fn refuses(error: &str) -> bool {
    const REFUSALS: [&str; 6] = ["denied", "unauthorized", "forbidden", "not found", "manifest unknown", "no matching manifest"];
    let error = error.to_ascii_lowercase();
    REFUSALS.iter().any(|refusal| error.contains(refusal))
}

impl ImageFetches {
    pub(super) fn new(images: Arc<dyn LocalImageCache>, ended: Arc<Notify>) -> Self {
        Self { images, fetching: Mutex::default(), ended }
    }

    /// Done once this host holds `image`, else the finding that stands meanwhile. `auth` is asked
    /// for only to begin a fetch.
    async fn fetched(
        &self,
        image: &str,
        auth: impl Future<Output = Result<Option<RegistryAuth>, String>>,
    ) -> Result<(), CapabilityFinding> {
        let unknown = |error: String| not_observed("NotObserved", &format!("the image to look for it in is not here: {error}"));
        let awaited = || not_observed(AWAITING_IMAGE, "the image to look for it in is being fetched");
        let ended = {
            let mut fetching = self.fetching.lock().unwrap_or_else(PoisonError::into_inner);
            match fetching.get_mut(image).map(Underway::ended) {
                Some(None) => return Err(awaited()),
                Some(ended) => {
                    fetching.remove(image);
                    ended
                }
                None => None,
            }
        };
        if let Some(ended) = ended {
            return ended.and_then(|fetched| fetched).map_err(|error| match refuses(&error) {
                true => unknown(error),
                false => unmade(&VesselError::Unanswered(format!("the image to look for it in did not arrive: {error}"))),
            });
        }
        let held = in_time("the image store", async { self.images.has(image).await.map_err(VesselError::Unanswered) });
        if held.await.map_err(|error| unmade(&error))? {
            return Ok(());
        }
        if is_image_digest(image) {
            return Err(unknown("it was built here, and has been removed".into()));
        }
        let auth = auth.await.map_err(unknown)?;
        let (images, reference) = (Arc::clone(&self.images), image.to_owned());
        let fetch = Underway::begin(async move { images.pull(&reference, auth.as_ref()).await }, &self.ended);
        self.fetching.lock().unwrap_or_else(PoisonError::into_inner).insert(image.to_owned(), fetch);
        Err(awaited())
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeSet, sync::atomic::AtomicUsize, sync::atomic::Ordering::SeqCst};

    use flotilla_resources::PlacedImageIdentity;
    use tokio::sync::Semaphore;

    use super::*;

    /// A host's image store and its registry (the process boundary): each pull ends when let, as
    /// `answer` says.
    struct Registry {
        pulls: AtomicUsize,
        ends: Semaphore,
        answer: Result<(), String>,
    }

    #[async_trait::async_trait]
    impl LocalImageCache for Registry {
        async fn inspect(&self, _: &str) -> Result<Option<PlacedImageIdentity>, String> {
            Ok(None)
        }
        async fn pull(&self, _: &str, _: Option<&RegistryAuth>) -> Result<(), String> {
            self.pulls.fetch_add(1, SeqCst);
            self.ends.acquire().await.expect("open").forget();
            self.answer.clone()
        }
        async fn inventory(&self) -> Result<BTreeSet<String>, String> {
            Ok(BTreeSet::new())
        }
        async fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, String> {
            Ok(Box::pin(futures::stream::pending()))
        }
        async fn remove(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    // An image built elsewhere is fetched once however many passes look for it meanwhile, and the
    // pass after it arrives has it. A fetch that failed says why, and the next look tries again.
    #[tokio::test(start_paused = true)]
    async fn an_image_is_fetched_once_beyond_the_pass_that_began_it() {
        let image = format!("registry.invalid/images@sha256:{}", "a".repeat(64));
        for answer in [Ok(()), Err("denied".to_owned()), Err("i/o timeout".to_owned())] {
            let registry = Arc::new(Registry { pulls: AtomicUsize::new(0), ends: Semaphore::new(0), answer: answer.clone() });
            let ended = Arc::new(Notify::new());
            let fetches = ImageFetches::new(registry.clone(), Arc::clone(&ended));
            let look = async || fetches.fetched(&image, async { Ok(None) }).await;
            for _ in 0..3 {
                assert_eq!(look().await.expect_err("not here yet").reason, AWAITING_IMAGE);
                // The next pass; the fetch's task first runs here.
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
            assert_eq!(registry.pulls.load(SeqCst), 1);
            registry.ends.add_permits(1);
            // Its answer is there by the time its end is told.
            ended.notified().await;
            match (look().await, answer) {
                (Ok(()), Ok(())) => {}
                (Err(finding), Err(why)) => {
                    assert!(finding.reason != AWAITING_IMAGE && finding.message.contains(&why), "{finding:?}");
                    // Only a refusal is believed; a fetch that was cut off is no answer.
                    assert_eq!(finding.is_awaited(), why != "denied", "{finding:?}");
                    assert_eq!(look().await.expect_err("tried again").reason, AWAITING_IMAGE);
                }
                other => panic!("{other:?}"),
            }
        }
    }
}
