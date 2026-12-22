//! The views' watermarks as what reads have reached (#4662).

use flotilla_resources::reached::Reached;
use flotilla_schema::Tokens;

/// [`Reached`] at the views' watermark of each home.
#[derive(Clone)]
pub struct ViewsReached(pub flotilla_engine_store::views::Views);

#[async_trait::async_trait]
impl Reached for ViewsReached {
    async fn at_least(&self, tokens: &Tokens) {
        self.0.at_least(tokens).await
    }

    fn holds(&self, home: &str) -> bool {
        self.0.partition(home).is_some()
    }
}
