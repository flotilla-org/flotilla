//! Asking a home over a stream to it that is already open.

use std::fmt;

use http_body_util::{BodyExt, Full, Limited};
use hyper::{body::Bytes, StatusCode};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::exchange::{decode, encode, Exchange, Exchanged, BODY_LIMIT, EXCHANGE_PATH};

/// Why a home did not take part in an exchange.
#[derive(Debug)]
pub struct Unanswered {
    /// What it answered with, when it answered.
    pub status: Option<StatusCode>,
    pub message: String,
}

impl Unanswered {
    fn unheard(error: impl fmt::Display) -> Self {
        Self { status: None, message: error.to_string() }
    }

    /// Whether the home runs a build from before the exchange. It has no such route for a person, and
    /// tells another home that a route it does not know is not for homes.
    pub fn is_older_build(&self) -> bool {
        match self.status {
            Some(StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED) => true,
            Some(StatusCode::FORBIDDEN) => self.message.starts_with("this route is not available to host:"),
            _ => false,
        }
    }
}

impl fmt::Display for Unanswered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.status {
            Some(status) => write!(f, "it answered {status}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// Sends `exchange` over `stream` with `headers`, and reads the answer.
pub async fn ask(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    headers: impl IntoIterator<Item = (&'static str, String)>,
    exchange: &Exchange,
) -> Result<Exchanged, Unanswered> {
    let body = encode(exchange).map_err(Unanswered::unheard)?;
    let io = hyper_util::rt::TokioIo::new(stream);
    let (mut sender, connection) = hyper::client::conn::http1::handshake(io).await.map_err(Unanswered::unheard)?;
    let mut request = hyper::Request::post(EXCHANGE_PATH).header(hyper::header::HOST, "flotilla.local");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let request = request.body(Full::new(Bytes::from(body))).map_err(Unanswered::unheard)?;
    let answered = async {
        let response = sender.send_request(request).await.map_err(Unanswered::unheard)?;
        let status = response.status();
        let body = Limited::new(response.into_body(), BODY_LIMIT).collect().await.map_err(Unanswered::unheard)?;
        Ok((status, body.to_bytes()))
    };
    tokio::pin!(answered);
    let mut connection = std::pin::pin!(connection);
    let (status, body) = tokio::select! {
        answered = &mut answered => answered?,
        ended = &mut connection => {
            // The answer may have come whole just before the connection ended.
            ended.map_err(Unanswered::unheard)?;
            answered.await?
        }
    };
    if status.is_success() {
        return decode(&body).map_err(Unanswered::unheard);
    }
    let message = serde_json::from_slice::<serde_json::Value>(&body).ok().and_then(|body| Some(body.get("message")?.as_str()?.to_owned()));
    let message = message.unwrap_or_else(|| String::from_utf8_lossy(&body[..body.len().min(500)]).into_owned());
    Err(Unanswered { status: Some(status), message })
}
