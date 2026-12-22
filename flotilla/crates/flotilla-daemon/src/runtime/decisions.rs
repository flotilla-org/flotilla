//! Each launch's decision document in the fleet's blob stores (#5047), beside the session logs:
//! written to every store under [`decision_key`], read from the first that holds it.

use std::sync::Arc;

use flotilla_protocol::decisions::{decision_key, DecisionDocument, DECISION_MEDIA_TYPE};
use flotilla_resources::decision_documents::DecisionDocuments;
use object_store::{path::Path as ObjectPath, Attribute, Attributes, ObjectStore, PutOptions, PutPayload};

/// The fleet's blob stores, by location, as the session-log shipper writes to them.
pub(crate) struct FleetDecisions {
    stores: Vec<(String, Arc<dyn ObjectStore>)>,
}

impl FleetDecisions {
    pub(crate) fn new(stores: Vec<(String, Arc<dyn ObjectStore>)>) -> Self {
        Self { stores }
    }
}

/// `launch`'s key as an object path: the key is percent-encoded already, so each segment is taken
/// as it is.
fn path(launch: &str) -> ObjectPath {
    ObjectPath::from(decision_key(launch))
}

#[async_trait::async_trait]
impl DecisionDocuments for FleetDecisions {
    fn keeps(&self) -> bool {
        !self.stores.is_empty()
    }

    async fn write(&self, document: &DecisionDocument) -> Result<(), String> {
        let bytes = document.encode()?;
        let key = path(&document.launch);
        let mut refused = Vec::new();
        for (location, store) in &self.stores {
            let mut attributes = Attributes::new();
            attributes.insert(Attribute::ContentType, DECISION_MEDIA_TYPE.into());
            let options = PutOptions { attributes, ..PutOptions::default() };
            if let Err(error) = store.put_opts(&key, PutPayload::from(bytes.clone()), options).await {
                refused.push(format!("blob store {location}: {error}"));
            }
        }
        if refused.is_empty() {
            Ok(())
        } else {
            Err(refused.join("; "))
        }
    }

    async fn read(&self, launch: &str) -> Result<Option<DecisionDocument>, String> {
        if self.stores.is_empty() {
            return Err(flotilla_resources::decision_documents::NO_DECISION_STORE.to_owned());
        }
        let key = path(launch);
        let mut failures = Vec::new();
        for (location, store) in &self.stores {
            match store.get(&key).await {
                Ok(object) => match object.bytes().await {
                    Ok(bytes) => return DecisionDocument::decode(&bytes).map(Some),
                    Err(error) => failures.push(format!("blob store {location}: {error}")),
                },
                Err(object_store::Error::NotFound { .. }) => {}
                Err(error) => failures.push(format!("blob store {location}: {error}")),
            }
        }
        if failures.len() == self.stores.len() {
            return Err(failures.join("; "));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flotilla_protocol::decisions::DECISION_FORMAT;
    use object_store::memory::InMemory;

    fn document(launch: &str) -> DecisionDocument {
        DecisionDocument {
            format: DECISION_FORMAT,
            launch: launch.to_owned(),
            decided_at: "2026-12-22T00:00:00Z".to_owned(),
            weights_version: Some("builtin".to_owned()),
            seed: 7,
            roles: Default::default(),
        }
    }

    /// A store that refuses every write and read, as one whose credential was withdrawn.
    #[derive(Debug)]
    struct Refusing;

    impl std::fmt::Display for Refusing {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("refusing")
        }
    }

    #[async_trait::async_trait]
    impl ObjectStore for Refusing {
        async fn put_opts(&self, _: &ObjectPath, _: PutPayload, _: PutOptions) -> object_store::Result<object_store::PutResult> {
            Err(object_store::Error::PermissionDenied { path: "decisions".into(), source: "refused".into() })
        }
        async fn put_multipart_opts(
            &self,
            _: &ObjectPath,
            _: object_store::PutMultipartOptions,
        ) -> object_store::Result<Box<dyn object_store::MultipartUpload>> {
            Err(object_store::Error::NotImplemented)
        }
        async fn get_opts(&self, _: &ObjectPath, _: object_store::GetOptions) -> object_store::Result<object_store::GetResult> {
            Err(object_store::Error::PermissionDenied { path: "decisions".into(), source: "refused".into() })
        }
        async fn delete(&self, _: &ObjectPath) -> object_store::Result<()> {
            Err(object_store::Error::NotImplemented)
        }
        fn list(&self, _: Option<&ObjectPath>) -> futures::stream::BoxStream<'static, object_store::Result<object_store::ObjectMeta>> {
            Box::pin(futures::stream::empty())
        }
        async fn list_with_delimiter(&self, _: Option<&ObjectPath>) -> object_store::Result<object_store::ListResult> {
            Err(object_store::Error::NotImplemented)
        }
        async fn copy(&self, _: &ObjectPath, _: &ObjectPath) -> object_store::Result<()> {
            Err(object_store::Error::NotImplemented)
        }
        async fn copy_if_not_exists(&self, _: &ObjectPath, _: &ObjectPath) -> object_store::Result<()> {
            Err(object_store::Error::NotImplemented)
        }
    }

    // Behaviour (#5047): a document written is kept in every store, under its launch's key beside
    // the session logs, and read back from the first holding it; a launch never written reads as
    // none, not as an empty document.
    #[tokio::test]
    async fn a_written_document_reads_back_from_every_store() {
        let (first, second) = (Arc::new(InMemory::new()), Arc::new(InMemory::new()));
        let stores: Vec<(String, Arc<dyn ObjectStore>)> = vec![
            ("first".into(), Arc::clone(&first) as Arc<dyn ObjectStore>),
            ("second".into(), Arc::clone(&second) as Arc<dyn ObjectStore>),
        ];
        let decisions = FleetDecisions::new(stores);
        decisions.write(&document("convoy-1#2")).await.expect("written");
        for store in [&first, &second] {
            let object = store.get(&ObjectPath::from("decisions/convoy-1%232")).await.expect("kept in each store");
            assert_eq!(DecisionDocument::decode(&object.bytes().await.expect("bytes")).expect("decoded"), document("convoy-1#2"));
        }
        assert_eq!(decisions.read("convoy-1#2").await.expect("read"), Some(document("convoy-1#2")));
        assert_eq!(decisions.read("convoy-1#3").await.expect("read"), None);
    }

    // Behaviour (#5047): a store refusing the write is named in the error, and a store that took
    // it still keeps it; with every store refusing reads, the read fails rather than read as none.
    #[tokio::test]
    async fn a_refusing_store_is_reported_and_the_others_keep_the_document() {
        let kept = Arc::new(InMemory::new());
        let stores: Vec<(String, Arc<dyn ObjectStore>)> = vec![
            ("refusing".into(), Arc::new(Refusing) as Arc<dyn ObjectStore>),
            ("kept".into(), Arc::clone(&kept) as Arc<dyn ObjectStore>),
        ];
        let decisions = FleetDecisions::new(stores);
        let refused = decisions.write(&document("c#1")).await.expect_err("one store refused");
        assert!(refused.contains("blob store refusing"), "{refused}");
        assert_eq!(decisions.read("c#1").await.expect("read"), Some(document("c#1")));
        let only_refusing = FleetDecisions::new(vec![("refusing".into(), Arc::new(Refusing) as Arc<dyn ObjectStore>)]);
        assert!(only_refusing.read("c#1").await.is_err());
    }
}
