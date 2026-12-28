//! Lists what this account may reach, then asks one publication that speaks
//! HTTP for `/` twice at once over one opener:
//! `buck2 run //rigging:tender-client-example-open -- vessel/7 http`

use std::{env, error::Error, sync::Arc};

use reqwest::{Method, Request};
use rigging_http_client::{ReqwestHttpClient, SendError};
use tender_client::{Reason, Tender, cannot_open};
use tender_types::{PublicationId, paths::runtime_dir_from_env};
use tokio::try_join;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let tender = Tender::at(&runtime_dir_from_env()?)?;
    for published in tender.list().await? {
        match published.standing {
            Ok(protection) => println!("{}: {protection}", published.publication),
            Err(cannot) => println!("{}: {cannot}", published.publication),
        }
    }
    let arguments: Vec<_> = env::args().skip(1).collect();
    let [scope, name] = &arguments[..] else { return Ok(()) };
    let opener = tender.publication(PublicationId::new(scope.as_str(), name.as_str()));

    // One connection, and how it is protected.
    match opener.connect().await {
        Ok(connection) => println!("opened: {}", connection.protection),
        Err(cannot) if matches!(cannot.reason, Reason::TryAgain { .. }) => println!("not just now: {cannot}"),
        Err(cannot) => return Err(cannot.into()),
    }

    // An HTTP client opens its own, as many as it has requests in flight.
    let client = ReqwestHttpClient::over(Arc::new(opener));
    let get = || Ok::<_, Box<dyn Error>>(Request::new(Method::GET, "http://service/".parse()?));
    match try_join!(client.send(get()?), client.send(get()?)) {
        Ok((first, second)) => println!("{} and {}", first.status(), second.status()),
        Err(SendError::NotOpened(error)) => println!("nothing was sent: {:?}", cannot_open(&error).map(|cannot| &cannot.reason)),
        Err(SendError::NoAnswer(error)) => println!("the service may have acted on it: {error}"),
    }
    Ok(())
}
