use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_protocol::NodeId;
use flotilla_provisioning_testkit::{EngineReads, ENGINE_NAMESPACE as NS};
use flotilla_resources::{InputMeta, ReadResourceObject, ReadWatchEvent, ResourceError, WorkflowTemplate, WorkflowTemplateSpec};
use flotilla_store::{kind_ports::KindKeyed, ListedViewSource, StoreQuery, ViewSource, WatchView};
use futures::{stream::BoxStream, StreamExt};

type Events = BoxStream<'static, Result<ReadWatchEvent<WorkflowTemplate>, ResourceError>>;

fn source(engine: &EngineReads) -> ListedViewSource<WorkflowTemplate> {
    ListedViewSource::new(engine.listed(), NS)
}

fn template() -> WorkflowTemplateSpec {
    WorkflowTemplateSpec::builder().vessels(Vec::new()).build()
}

fn meta(name: &str) -> InputMeta {
    InputMeta::builder().name(name.into()).build()
}

fn named(names: &[&str]) -> StoreQuery {
    StoreQuery::names(names.iter().map(|name| name.to_string()), true)
}

async fn changed(changes: &mut tokio::sync::watch::Receiver<u64>) {
    tokio::time::timeout(Duration::from_secs(5), changes.changed()).await.expect("a change").expect("view running");
}

/// The source's watch with its next event replaced by an expiry while `gap` is set.
struct GapSource {
    source: ListedViewSource<WorkflowTemplate>,
    gap: Arc<AtomicBool>,
}
#[async_trait]
impl ViewSource<WorkflowTemplate> for GapSource {
    async fn list_and_watch(&self) -> Result<(flotilla_resources::ReadResourceList<WorkflowTemplate>, Events), ResourceError> {
        let (listed, events) = self.source.list_and_watch().await?;
        let gap = self.gap.clone();
        let events = events.map(move |event| {
            if gap.swap(false, Ordering::SeqCst) {
                Err(ResourceError::WatchExpired {
                    requested_version: "injected gap".into(),
                    compacted_through: None,
                    reason: "an injected gap".into(),
                })
            } else {
                event
            }
        });
        Ok((listed, events.boxed()))
    }
}

/// Failures at the transport boundary over the real snapshot and stream: a watch error, then
/// two failing relists.
struct FaultSource {
    source: ListedViewSource<WorkflowTemplate>,
    fault: Arc<AtomicBool>,
    failures: Arc<AtomicUsize>,
}
#[async_trait]
impl ViewSource<WorkflowTemplate> for FaultSource {
    async fn list_and_watch(&self) -> Result<(flotilla_resources::ReadResourceList<WorkflowTemplate>, Events), ResourceError> {
        if self.failures.try_update(Ordering::SeqCst, Ordering::SeqCst, |count| count.checked_sub(1)).is_ok() {
            return Err(ResourceError::other("transient relist failure"));
        }
        let (listed, events) = self.source.list_and_watch().await?;
        let (fault, failures) = (self.fault.clone(), self.failures.clone());
        let events = events.map(move |event| {
            if fault.swap(false, Ordering::SeqCst) {
                failures.store(2, Ordering::SeqCst);
                Err(ResourceError::other("transient watch failure"))
            } else {
                event
            }
        });
        Ok((listed, events.boxed()))
    }
}

// A view follows a record's arrival, and a snapshot of it answers the same selection read-only.
// A gap that hides a deletion is recovered by a relist that leaves the deleted record out.
#[tokio::test]
async fn a_view_follows_changes_and_recovers_a_lost_deletion() {
    let engine = EngineReads::open("home-a");
    let templates = engine.keyed::<WorkflowTemplate>();
    let gap = Arc::new(AtomicBool::new(false));
    let view = WatchView::from_source(Arc::new(GapSource { source: source(&engine), gap: gap.clone() }), Some(NodeId::new("home-a")))
        .await
        .expect("view");
    let mut changes = view.subscribe();
    changes.borrow_and_update();
    templates.create(NS, &meta("alpha"), template()).await.expect("create");
    changed(&mut changes).await;
    assert_eq!(view.query(&named(&["alpha"])).await.expect("alpha").items.len(), 1);

    let mut snapshot = flotilla_store::ViewSnapshot::new(Some(NodeId::new("home-a")));
    view.insert_snapshot(NS, &mut snapshot).await.expect("snapshot");
    assert_eq!(snapshot.listed::<WorkflowTemplate>().query(NS, &named(&["alpha"])).await.expect("snapshot query").len(), 1);
    assert!(snapshot.keyed::<WorkflowTemplate>().delete(NS, "alpha").await.is_err(), "a snapshot refuses writes");

    gap.store(true, Ordering::SeqCst);
    templates.delete(NS, "alpha").await.expect("delete");
    changed(&mut changes).await;
    assert!(view.query(&named(&["alpha"])).await.expect("after the gap").items.is_empty());
}

// A transient watch error and two failing relists resync, including the change whose event was
// lost, and later events are still delivered.
#[tokio::test]
async fn a_failed_watch_resyncs_and_keeps_delivering() {
    let engine = EngineReads::open("home-a");
    let templates = engine.keyed::<WorkflowTemplate>();
    let fault = Arc::new(AtomicBool::new(false));
    let view = WatchView::from_source(
        Arc::new(FaultSource { source: source(&engine), fault: fault.clone(), failures: Arc::new(AtomicUsize::new(0)) }),
        Some(NodeId::new("home-a")),
    )
    .await
    .expect("view");
    let mut changes = view.subscribe();
    changes.borrow_and_update();
    fault.store(true, Ordering::SeqCst);
    templates.create(NS, &meta("after-error"), template()).await.expect("create");
    changed(&mut changes).await;
    assert_eq!(view.query(&named(&["after-error"])).await.expect("resynced").items.len(), 1);
    templates.delete(NS, "after-error").await.expect("delete");
    changed(&mut changes).await;
    assert!(view.query(&named(&["after-error"])).await.expect("followed").items.is_empty());
}

// Across empty inventories, creations and deletes, shared generations agree with the
// maintained view's queries, and saved snapshots stay as they were when later events arrive,
// their indexes included.
#[hegel::test]
fn shared_snapshot_generations_track_mutations(tc: hegel::TestCase) {
    use hegel::generators as gs;
    fn evidence<'a>(items: impl IntoIterator<Item = &'a ReadResourceObject<WorkflowTemplate>>) -> Vec<(serde_json::Value, String)> {
        items
            .into_iter()
            .map(|item| (serde_json::to_value(item.object.to_k8s_object()).unwrap(), format!("{:?}", item.provenance)))
            .collect()
    }
    let steps = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));
    let operations: Vec<_> =
        (0..steps).map(|_| (tc.draw(gs::integers::<usize>().min_value(0).max_value(3)), tc.draw(gs::booleans()))).collect();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let engine = EngineReads::open("home-a");
        let templates: Arc<dyn KindKeyed<WorkflowTemplate>> = engine.keyed();
        let view = WatchView::<WorkflowTemplate>::start(engine.listed(), NS, NodeId::new("home-a")).await.unwrap();
        let all = StoreQuery { include_replicas: true, ..StoreQuery::default() };
        let selected = named(&["template-0", "template-1"]);
        let mut saved = Vec::new();
        for (name, delete) in operations {
            let before = view.shared_list().await.unwrap();
            assert!(Arc::ptr_eq(&before, &view.shared_list().await.unwrap()), "unchanged generation is shared");
            let name = format!("template-{name}");
            let current = templates.get(NS, &name).await.ok();
            let mut changes = view.subscribe();
            changes.borrow_and_update();
            // The view hears a write as its event arrives: a step that writes waits for it.
            match (delete, current) {
                (true, Some(_)) => drop(templates.delete(NS, &name).await.unwrap()),
                (false, None) => drop(templates.create(NS, &meta(&name), template()).await.unwrap()),
                _ => continue,
            }
            changed(&mut changes).await;
            let listed = view.shared_list().await.unwrap();
            assert_eq!(evidence(&listed.items), evidence(&view.list().await.unwrap().items));
            let mut snapshot = flotilla_store::ViewSnapshot::new(Some(NodeId::new("home-a")));
            view.insert_snapshot(NS, &mut snapshot).await.unwrap();
            let reads = snapshot.listed::<WorkflowTemplate>();
            for query in [&all, &selected] {
                assert_eq!(evidence(&reads.query(NS, query).await.unwrap()), evidence(&view.query(query).await.unwrap().items));
            }
            for (old, want_all, want_selected) in &saved {
                let old: &flotilla_store::ViewSnapshot = old;
                let old = old.listed::<WorkflowTemplate>();
                assert_eq!(&evidence(&old.query(NS, &all).await.unwrap()), want_all);
                assert_eq!(&evidence(&old.query(NS, &selected).await.unwrap()), want_selected);
            }
            let want_all = evidence(&reads.query(NS, &all).await.unwrap());
            let want_selected = evidence(&reads.query(NS, &selected).await.unwrap());
            saved.push((snapshot, want_all, want_selected));
        }
    });
}
