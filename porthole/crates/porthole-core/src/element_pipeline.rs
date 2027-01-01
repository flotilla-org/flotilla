//! Reads a surface's elements, and acts on one and waits for what the caller expected of it.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    adapter::Adapter,
    element::{Delivery, ElementAction, ElementTarget, ElementTree, Expected, Stopped},
    handle::HandleStore,
    surface::{SurfaceId, SurfaceInfo},
    wait::{LastObserved, WaitCondition},
};

/// How long after an action its expected state may take to show.
pub const EXPECT_WITHIN: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Acted {
    pub delivery: Delivery,
    /// None when the caller expected nothing in particular.
    pub state: Option<Expected>,
}

pub struct ElementPipeline {
    adapter: Arc<dyn Adapter>,
    handles: HandleStore,
}

impl ElementPipeline {
    pub fn new(adapter: Arc<dyn Adapter>, handles: HandleStore) -> Self {
        Self { adapter, handles }
    }

    pub async fn tree(&self, surface: &SurfaceId) -> Result<ElementTree, Stopped> {
        let info = self.handles.require_alive(surface).await?;
        self.adapter.elements(&info).await
    }

    /// Does `action`, then, given `expect`, waits for something to match that selector.
    pub async fn act(
        &self,
        surface: &SurfaceId,
        target: &ElementTarget,
        action: &ElementAction,
        expect: Option<&str>,
    ) -> Result<Acted, Stopped> {
        let info = self.handles.require_alive(surface).await?;
        if let Some(selector) = expect {
            self.adapter.check_selector(selector)?;
        }
        let delivery = self.adapter.act_on_element(&info, target, action).await?;
        let state = match expect {
            Some(selector) => Some(self.expected(&info, selector).await),
            None => None,
        };
        Ok(Acted { delivery, state })
    }

    /// The action is done, so a window that can't be read now, perhaps because the action closed
    /// it, is not a failure of the action.
    async fn expected(&self, surface: &SurfaceInfo, selector: &str) -> Expected {
        let condition = WaitCondition::Element {
            selector: selector.to_owned(),
        };
        match self.adapter.wait(surface, &condition, Instant::now() + EXPECT_WITHIN).await {
            Ok(_) => Expected::Satisfied,
            Err(timeout) if timeout.last_observed == (LastObserved::Element { present: Some(false) }) => Expected::Unsatisfied,
            Err(_) => Expected::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{in_memory::InMemoryAdapter, wait::WaitTimeout};

    async fn pipeline() -> (InMemoryAdapter, ElementPipeline, SurfaceId) {
        let (adapter, handles) = (InMemoryAdapter::new(), HandleStore::new());
        let info = SurfaceInfo::window(SurfaceId::new(), 1);
        let id = info.id.clone();
        handles.insert(info).await;
        (adapter.clone(), ElementPipeline::new(Arc::new(adapter), handles), id)
    }

    async fn press(pipeline: &ElementPipeline, id: &SurfaceId, expect: Option<&str>) -> Result<Acted, Stopped> {
        pipeline
            .act(id, &ElementTarget::from("button[name='Save']"), &ElementAction::Press, expect)
            .await
    }

    #[tokio::test]
    async fn the_expected_state_is_waited_for_after_the_action() {
        let (adapter, pipeline, id) = pipeline().await;
        let acted = press(&pipeline, &id, Some("static_text[name='Saved']")).await.unwrap();
        assert_eq!(acted.state, Some(Expected::Satisfied));
        assert_eq!(adapter.element_actions().await.len(), 1);
        let condition = WaitCondition::Element {
            selector: "static_text[name='Saved']".into(),
        };
        assert_eq!(adapter.wait_calls().await, [(id, condition)]);
    }

    #[tokio::test]
    async fn a_state_not_seen_leaves_the_action_done() {
        for (present, expected) in [(Some(false), Expected::Unsatisfied), (None, Expected::Unknown)] {
            let (adapter, pipeline, id) = pipeline().await;
            let timeout = WaitTimeout {
                last_observed: LastObserved::Element { present },
                elapsed_ms: 3000,
            };
            adapter.set_next_wait_result(Err(timeout)).await;
            let acted = press(&pipeline, &id, Some("static_text[name='Saved']")).await.unwrap();
            assert_eq!((acted.delivery, acted.state), (Delivery::Executed, Some(expected)));
        }
    }

    #[tokio::test]
    async fn an_expectation_that_cannot_be_read_stops_the_action() {
        let (adapter, pipeline, id) = pipeline().await;
        adapter.refuse_selectors("no");
        assert!(matches!(press(&pipeline, &id, Some("[[")).await, Err(Stopped::Refused(_))));
        assert!(adapter.element_actions().await.is_empty());
    }

    #[tokio::test]
    async fn expecting_nothing_says_nothing_of_the_state() {
        let (_, pipeline, id) = pipeline().await;
        assert_eq!(press(&pipeline, &id, None).await.unwrap().state, None);
    }
}
