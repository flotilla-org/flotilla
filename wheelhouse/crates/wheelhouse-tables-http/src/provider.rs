use std::ops::{Deref, DerefMut};

use binnacle_described::std_random;
use binnacle_described_http::{Endpoint, Options};
use wheelhouse_core::MetadataPatch;
use wheelhouse_tables::{Asked, Provider, Subject, Ticket};

use crate::watcher::Watcher;
use crate::{Binding, Route, ServedLink, Wake};

/// A [`Provider`] with the thread that reads its flotillad. The calls that
/// ask something of it are its own, so each ask goes at once; the rest are
/// the provider's.
pub struct ServedProvider {
    provider: Provider,
    endpoint: Endpoint,
    watcher: Watcher,
    /// It was said that an event of Tender's feed was skipped.
    said: bool,
}

impl ServedProvider {
    /// Reads the flotillad at `endpoint`; `wake` is called from another
    /// thread whenever something comes.
    pub fn start(endpoint: Endpoint, wake: Wake) -> std::io::Result<ServedProvider> {
        ServedProvider::serve(Provider::new(std_random), endpoint, None, wake)
    }

    /// Reads the flotillad `binding` opens connections to, following
    /// Tender's change feed for how the Binding stands.
    pub fn through(binding: Binding, wake: Wake) -> std::io::Result<ServedProvider> {
        let arguments = vec!["--daemon".to_owned(), binding.publication.to_string()];
        let provider = Provider::new(std_random).read_from(arguments).through(binding.publication);
        ServedProvider::serve(provider, binding.endpoint, Some(binding.control), wake)
    }

    /// Reads the flotillad `route` names.
    pub fn on(route: Route, wake: Wake) -> std::io::Result<ServedProvider> {
        let endpoint = match route {
            Route::Local(endpoint) => endpoint,
            Route::Binding(binding) => return ServedProvider::through(binding, wake),
        };
        let mut provider = Provider::new(std_random);
        if let Endpoint::Unix(socket) = &endpoint {
            if let Some(socket) = socket.to_str() {
                provider = provider.read_from(vec!["--socket".to_owned(), socket.to_owned()]);
            }
        }
        ServedProvider::serve(provider, endpoint, None, wake)
    }

    fn serve(mut provider: Provider, endpoint: Endpoint, feed: Option<Endpoint>, wake: Wake) -> std::io::Result<ServedProvider> {
        let watcher = Watcher::start(Options::new(endpoint.clone()), feed, wake)?;
        watcher.send(&mut provider);
        Ok(ServedProvider { provider, endpoint, watcher, said: false })
    }

    /// The table a `flotilla:` link names, read here: `None` for any other
    /// link, and until flotillad has said who is reading
    /// and what it lists.
    pub fn link(&self, link: &str) -> Option<ServedLink> {
        self.provider.link(link).map(|link| ServedLink { endpoint: self.endpoint.clone(), link })
    }

    /// As [`Provider::poll`], of what came since the host last looked.
    pub fn poll(&mut self) -> Vec<MetadataPatch> {
        self.watcher.give(&mut self.provider);
        let patches = self.provider.poll();
        if let (false, Some(why)) = (self.said, self.provider.skipped()) {
            eprintln!("Tender's feed sent an event this Wheelhouse doesn't read ({why}); it is skipped, as others will be");
            self.said = true;
        }
        self.watcher.send(&mut self.provider);
        patches
    }

    /// As [`Provider::run`].
    pub fn run(&mut self, window: u64, asked: Asked) {
        self.provider.run(window, asked);
        self.watcher.send(&mut self.provider);
    }

    /// As [`Provider::read_verbs`].
    pub fn read_verbs(&mut self) {
        self.provider.read_verbs();
        self.watcher.send(&mut self.provider);
    }

    /// As [`Provider::read_state`].
    pub fn read_state(&mut self, ticket: Ticket, subject: &Subject) {
        self.provider.read_state(ticket, subject);
        self.watcher.send(&mut self.provider);
    }

    /// As [`Provider::retry`].
    pub fn retry(&mut self) {
        self.provider.retry();
        self.watcher.send(&mut self.provider);
    }
}

impl Deref for ServedProvider {
    type Target = Provider;

    fn deref(&self) -> &Provider {
        &self.provider
    }
}

impl DerefMut for ServedProvider {
    fn deref_mut(&mut self) -> &mut Provider {
        &mut self.provider
    }
}
