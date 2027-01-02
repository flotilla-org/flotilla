//! A vendor's HTTP control plane: authenticated requests with typed bodies,
//! a 2xx answer decoded into the type the caller names (anything missing or
//! malformed is one error naming the operation), any other status as the
//! protocol's error (by a table the vendor may override), transport failures
//! as Unavailable, and cursor paging. The types are a module's own structs,
//! hand-written or generated from the vendor's OpenAPI document, keeping only
//! the fields it reads. Nothing here retries: modules don't (ADR 0070).
use super::Vendor;
use bytes::Bytes;
use drydock_protocol::ProtocolError;
use drydock_provider::{Content, Credentials, Network, Request, Result, refused};
use http::{
    Method,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue},
};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::BTreeSet, fmt, ops::Deref, str::FromStr, sync::Arc};
use url::Url;

/// How the API key travels.
#[derive(Clone)]
pub enum Auth {
    /// `Authorization: Bearer <key>`.
    Bearer,
    /// The key alone in a header of the vendor's own (E2B's `X-API-Key`).
    Header(HeaderName),
    /// No key: access is the endpoint's own (a socket's permissions, a client
    /// certificate).
    None,
}

/// One refused answer: what the status table and a vendor's overrides read.
pub struct Failure<'a> {
    pub vendor: Vendor,
    /// `METHOD /path`, as error reasons name it.
    pub operation: &'a str,
    pub status: u16,
    pub body: &'a [u8],
    /// From the answer's headers, as [`Api::retry_after`] reads them.
    pub retry_after: Option<u64>,
}
impl Failure<'_> {
    /// `"<Vendor> <operation> HTTP <status>: <explanation>"`.
    pub fn reason(&self, explanation: &str) -> String {
        format!("{} {} HTTP {}: {explanation}", self.vendor, self.operation, self.status)
    }
    /// The body's JSON `message`, else the body itself, cut to its start.
    pub fn message(&self) -> String {
        let text = serde_json::from_slice::<Value>(self.body)
            .ok()
            .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| String::from_utf8_lossy(self.body).trim().to_owned());
        cut(&text, EXPLANATION_CHARS)
    }
    /// The table every vendor starts from, `reason` kept in each error:
    /// 401 rejects the credential, 402 is quota, 403 a refusal (permission),
    /// 404 not found, 429 rate limited, 408 and 5xx unavailable, the other
    /// 4xx refusals (the request cannot be met as asked) and anything else
    /// internal.
    pub fn standard(&self, reason: String) -> ProtocolError {
        let retry_after = self.retry_after;
        match self.status {
            401 => ProtocolError::CredentialRejected { reason },
            402 => ProtocolError::QuotaExhausted { reason, refusals: vec![] },
            403 => ProtocolError::Refused { reason: format!("permission denied; {reason}") },
            404 => ProtocolError::not_found(reason),
            429 => ProtocolError::RateLimited { reason, retry_after },
            408 | 500..=599 => ProtocolError::Unavailable { reason, retry_after, provider_error: None },
            400..=499 => ProtocolError::Refused { reason },
            status => ProtocolError::Internal {
                reason: format!("unexpected {} {} HTTP {status}", self.vendor, self.operation),
                provider_error: String::from_utf8_lossy(self.body).into_owned(),
            },
        }
    }
}

/// The most of a vendor's refusal text an error keeps.
pub const EXPLANATION_CHARS: usize = 500;
/// `text`'s first `chars` characters, marked when cut.
pub fn cut(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}
/// A request body.
pub enum Body {
    None,
    /// Serialized JSON.
    Json(Bytes),
    /// Content with its type; an empty one sets none, leaving any the
    /// caller's headers carry.
    Content(Content, &'static str),
}
impl Body {
    /// `value` as a JSON body.
    pub fn json(value: &impl Serialize) -> Result<Self> {
        let bytes = serde_json::to_vec(value)
            .map_err(|e| ProtocolError::Internal { reason: "request body did not serialize".into(), provider_error: e.to_string() })?;
        Ok(Body::Json(bytes.into()))
    }
    /// A file's content, of no type in particular.
    pub fn file(content: impl Into<Content>) -> Self {
        Body::Content(content.into(), "application/octet-stream")
    }
}

/// A string field that must not be empty: ids, states, names.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub struct Text(String);
impl TryFrom<String> for Text {
    type Error = &'static str;
    fn try_from(text: String) -> std::result::Result<Self, Self::Error> {
        if text.is_empty() { Err("empty") } else { Ok(Self(text)) }
    }
}
impl Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl From<Text> for String {
    fn from(text: Text) -> Self {
        text.0
    }
}

/// A number field that must be finite and not negative: sizes, usage, quota.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Deserialize)]
#[serde(try_from = "f64")]
pub struct Amount(f64);
impl Amount {
    pub fn get(self) -> f64 {
        self.0
    }
}
impl TryFrom<f64> for Amount {
    type Error = &'static str;
    fn try_from(n: f64) -> std::result::Result<Self, Self::Error> {
        if n.is_finite() && n >= 0.0 { Ok(Self(n)) } else { Err("not a finite, non-negative number") }
    }
}

/// An integer sent as a decimal string, as protobuf's JSON form sends a
/// 64-bit one. Protobuf leaves a zero value out, so a field that can be zero
/// is read with `#[serde(default)]`, its absence as zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IntText<T>(pub T);
impl<'de, T: FromStr> Deserialize<'de> for IntText<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map(Self).map_err(|_| serde::de::Error::custom("not a decimal integer"))
    }
}

/// Where a page's rows and the next cursor are.
pub struct Paging {
    /// The rows' key in the page, or None when the page is the array (whose
    /// cursor then can only travel in a header). A page missing the key has
    /// no rows, as protobuf's JSON form leaves out an empty list.
    pub rows: Option<&'static str>,
    /// The query parameter the cursor goes back in.
    pub cursor: &'static str,
    /// Where the next cursor comes from: a body key, or a header.
    pub next: Next,
}
pub enum Next {
    Body(&'static [&'static str]),
    Header(&'static str),
}

/// One vendor API: its base URL, how its key travels, and how its refusals
/// map. Requests carry the credential of the call; no state is kept.
#[derive(Clone)]
pub struct Api {
    pub vendor: Vendor,
    base: Url,
    auth: Auth,
    network: Arc<dyn Network>,
    classify: fn(&Failure) -> ProtocolError,
    retry_after: fn(&HeaderMap) -> Option<u64>,
    /// Sent with every request, before the caller's own.
    headers: Vec<(HeaderName, HeaderValue)>,
}
impl Api {
    /// `base` must be an HTTPS URL without credentials or query.
    pub fn new(vendor: Vendor, base: &str, auth: Auth, network: Arc<dyn Network>) -> Result<Self> {
        let base = https_base(vendor, base)?;
        Ok(Self::over(vendor, base, auth, network))
    }
    /// An API on a client that dials its own endpoint
    /// (`drydock-host`'s `kit::endpoint`), `base` under that endpoint's origin.
    pub fn over(vendor: Vendor, base: Url, auth: Auth, network: Arc<dyn Network>) -> Self {
        Self {
            vendor,
            base,
            auth,
            network,
            classify: |f| f.standard(f.reason(&f.message())),
            retry_after: retry_after_header,
            headers: Vec::new(),
        }
    }
    /// The vendor's status table, in place of [`Failure::standard`] on its message.
    pub fn classify(mut self, classify: fn(&Failure) -> ProtocolError) -> Self {
        self.classify = classify;
        self
    }
    /// How the vendor says when to retry, in place of `Retry-After` seconds.
    pub fn retry_after(mut self, retry_after: fn(&HeaderMap) -> Option<u64>) -> Self {
        self.retry_after = retry_after;
        self
    }
    /// A header the vendor wants on every request, as a version it pins. A
    /// header of the same name a call passes replaces it for that call.
    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.push((name, value));
        self
    }
    /// The headers sent with every request.
    pub fn headers(&self) -> &[(HeaderName, HeaderValue)] {
        &self.headers
    }
    pub fn network(&self) -> &Arc<dyn Network> {
        &self.network
    }
    /// The base URL with `segments` appended, each percent-encoded.
    pub fn url(&self, segments: &[&str]) -> Result<Url> {
        join(&self.base, segments)
    }
    /// The API key as a sensitive header value.
    pub fn key(&self, c: &Credentials) -> Result<HeaderValue> {
        let key =
            c.token().ok_or_else(|| ProtocolError::CredentialRejected { reason: format!("{} API key not delivered", self.vendor) })?;
        let value = match self.auth {
            Auth::Bearer => format!("Bearer {}", key.expose()),
            Auth::Header(_) => key.expose().to_owned(),
            Auth::None => return Err(refused(format!("{} takes no API key", self.vendor))),
        };
        sensitive(&value).map_err(|_| refused(format!("invalid {} API key header", self.vendor)))
    }
    /// One request, whatever its status. `headers` are added as given (mark
    /// secrets sensitive); `authenticated` then adds the key, and a body its
    /// content type, which no caller header replaces.
    pub async fn send(
        &self,
        method: Method,
        url: Url,
        body: impl Into<Body>,
        c: &Credentials,
        authenticated: bool,
        headers: &[(HeaderName, HeaderValue)],
    ) -> Result<http::Response<Bytes>> {
        self.send_within(method, url, body, c, authenticated, headers, None).await
    }
    /// [`Self::send`], ending at `deadline` instead of the client's own
    /// (30 s), for a request whose body takes longer to send.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_within(
        &self,
        method: Method,
        url: Url,
        body: impl Into<Body>,
        c: &Credentials,
        authenticated: bool,
        headers: &[(HeaderName, HeaderValue)],
        deadline: Option<std::time::Duration>,
    ) -> Result<http::Response<Bytes>> {
        let operation = operation(&method, &url);
        let mut request = Request::new(method, url);
        *request.timeout_mut() = deadline;
        for (name, value) in self.headers.iter().chain(headers) {
            request.headers_mut().insert(name.clone(), value.clone());
        }
        let name = match &self.auth {
            Auth::Bearer => Some(AUTHORIZATION),
            Auth::Header(name) => Some(name.clone()),
            Auth::None => None,
        };
        if let Some(name) = name.filter(|_| authenticated) {
            request.headers_mut().insert(name, self.key(c)?);
        }
        match body.into() {
            Body::None => {}
            Body::Json(bytes) => {
                request.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
                *request.body_mut() = Some(bytes.into());
            }
            Body::Content(content, content_type) => {
                if !content_type.is_empty() {
                    request.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
                }
                *request.body_mut() = Some(content);
            }
        }
        self.network.fetch(request).await.map_err(|error| ProtocolError::Unavailable {
            provider_error: Some(error),
            reason: format!("{} {operation} transport failed", self.vendor),
            retry_after: None,
        })
    }
    /// The error a non-2xx answer is, by this vendor's table.
    pub fn failure(&self, operation: &str, response: &http::Response<Bytes>) -> ProtocolError {
        let retry_after = (self.retry_after)(response.headers());
        (self.classify)(&Failure { vendor: self.vendor, operation, status: response.status().as_u16(), body: response.body(), retry_after })
    }
    /// A 2xx answer decoded as `T`; any other status as its error.
    pub fn answer<T: DeserializeOwned>(&self, operation: &str, response: &http::Response<Bytes>) -> Result<T> {
        if !response.status().is_success() {
            return Err(self.failure(operation, response));
        }
        self.decode(operation, response.body())
    }
    /// `body` as `T`, an empty body read as JSON null. Serde's reason is
    /// never kept: it can quote the value, and answers hold secrets.
    pub fn decode<T: DeserializeOwned>(&self, operation: &str, body: &[u8]) -> Result<T> {
        serde_json::from_slice(if body.is_empty() { b"null" } else { body }).map_err(|_| self.vendor.incomplete(operation))
    }
    /// An authenticated call, its answer decoded as `T`.
    pub async fn call<T: DeserializeOwned>(&self, method: Method, url: Url, body: Body, c: &Credentials) -> Result<T> {
        self.call_with(method, url, body, c, &[]).await
    }
    pub async fn call_with<T: DeserializeOwned>(
        &self,
        method: Method,
        url: Url,
        body: Body,
        c: &Credentials,
        headers: &[(HeaderName, HeaderValue)],
    ) -> Result<T> {
        let operation = operation(&method, &url);
        let response = self.send(method, url, body, c, true, headers).await?;
        self.answer(&operation, &response)
    }
    /// An authenticated call whose request may take until `deadline`, as a
    /// large upload does; its answer decoded as `T`.
    pub async fn call_within<T: DeserializeOwned>(
        &self,
        method: Method,
        url: Url,
        body: Body,
        c: &Credentials,
        deadline: std::time::Duration,
    ) -> Result<T> {
        let operation = operation(&method, &url);
        let response = self.send_within(method, url, body, c, true, &[], Some(deadline)).await?;
        self.answer(&operation, &response)
    }
    /// An authenticated GET.
    pub async fn get<T: DeserializeOwned>(&self, url: Url, c: &Credentials) -> Result<T> {
        self.call(Method::GET, url, Body::None, c).await
    }
    /// A GET whose 404 means absent.
    pub async fn find<T: DeserializeOwned>(&self, url: Url, c: &Credentials) -> Result<Option<T>> {
        absent_on_not_found(self.get(url, c).await)
    }
    /// Every row of a cursor-paged list, following each cursor once: a
    /// repeated cursor, one that is not text, or more than [`MAX_PAGES`]
    /// pages is a bad response, never a loop or a silently short list.
    pub async fn paged<T: DeserializeOwned>(&self, url: Url, paging: &Paging, c: &Credentials) -> Result<Vec<T>> {
        let mut rows = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = BTreeSet::new();
        loop {
            let mut page_url = url.clone();
            if let Some(cursor) = &cursor {
                page_url.query_pairs_mut().append_pair(paging.cursor, cursor);
            }
            let operation = operation(&Method::GET, &page_url);
            let response = self.send(Method::GET, page_url, Body::None, c, true, &[]).await?;
            let mut page: Value = self.answer(&operation, &response)?;
            let page_rows = take_rows(&mut page, paging.rows).ok_or_else(|| self.vendor.incomplete(&operation))?;
            rows.extend(serde_json::from_value::<Vec<T>>(page_rows).map_err(|_| self.vendor.incomplete(&operation))?);
            let next = match &paging.next {
                Next::Body(keys) => match keys.iter().find_map(|key| page.get(*key).filter(|v| !v.is_null())) {
                    Some(value) => Some(value.as_str().ok_or_else(|| self.vendor.bad_response())?.to_owned()),
                    None => None,
                },
                Next::Header(name) => match response.headers().get(*name) {
                    Some(value) => Some(value.to_str().map_err(|_| self.vendor.bad_response())?.to_owned()),
                    None => None,
                },
            };
            match next.filter(|n| !n.is_empty()) {
                None => return Ok(rows),
                Some(next) if seen.len() + 1 < MAX_PAGES && seen.insert(next.clone()) => cursor = Some(next),
                Some(_) => return Err(self.vendor.bad_response()),
            }
        }
    }
}

/// The most pages one list follows.
pub const MAX_PAGES: usize = 1000;

/// A page's rows: the page itself, or its object's `key`, an absent key
/// read as no rows. None when the page is not an object holding them.
fn take_rows(page: &mut Value, key: Option<&str>) -> Option<Value> {
    match key {
        Some(key) => Some(page.as_object_mut()?.remove(key).unwrap_or(Value::Array(vec![]))),
        None => Some(page.take()),
    }
}

/// `METHOD /path`, as reasons name an operation.
pub fn operation(method: &Method, url: &Url) -> String {
    format!("{method} {}", url.path())
}
/// Ok(None) for a NotFound, the rest unchanged.
pub fn absent_on_not_found<T>(result: Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(ProtocolError::NotFound { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}
/// A header value never shown in Debug output.
pub fn sensitive(value: &str) -> std::result::Result<HeaderValue, http::header::InvalidHeaderValue> {
    let mut value = HeaderValue::from_str(value)?;
    value.set_sensitive(true);
    Ok(value)
}
/// `Retry-After` in whole seconds; an HTTP-date form reads as None.
pub fn retry_after_header(headers: &HeaderMap) -> Option<u64> {
    headers.get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok())
}
/// An HTTPS endpoint setting: a host, no credentials, query or fragment.
pub fn https_base(vendor: Vendor, endpoint: &str) -> Result<Url> {
    Url::parse(endpoint)
        .ok()
        .filter(|u| {
            u.scheme() == "https"
                && u.host_str().is_some()
                && u.username().is_empty()
                && u.password().is_none()
                && u.query().is_none()
                && u.fragment().is_none()
        })
        .ok_or_else(|| refused(format!("{vendor} endpoints must be HTTPS URLs without credentials, query or fragment")))
}
/// `base` with `segments` appended (an empty last segment dropped first).
pub fn join(base: &Url, segments: &[&str]) -> Result<Url> {
    let mut url = base.clone();
    url.path_segments_mut().map_err(|_| refused("invalid base URL"))?.pop_if_empty().extend(segments);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use drydock_protocol::Secret;
    use drydock_provider::Credentials;
    use std::sync::Mutex;

    /// A scripted answer: status, headers, body.
    type Answer = (u16, Vec<(&'static str, &'static str)>, &'static str);
    /// Answers each request with the next scripted answer, keeping what it
    /// was asked.
    #[derive(Default)]
    struct Script {
        answers: Mutex<Vec<Answer>>,
        /// Whole responses, answered before `answers`.
        raw: Mutex<Vec<http::Response<Bytes>>>,
        asked: Mutex<Vec<Request>>,
    }
    #[async_trait]
    impl Network for Script {
        async fn fetch(&self, request: Request) -> std::result::Result<http::Response<Bytes>, String> {
            self.asked.lock().unwrap().push(request);
            if let Some(answer) = self.raw.lock().unwrap().pop() {
                return Ok(answer);
            }
            let (status, headers, body) = self.answers.lock().unwrap().remove(0);
            let mut response = http::Response::builder().status(status);
            for (name, value) in headers {
                response = response.header(name, value);
            }
            Ok(response.body(Bytes::from_static(body.as_bytes())).unwrap())
        }
    }
    fn api(auth: Auth, answers: Vec<Answer>) -> (Api, Arc<Script>) {
        let script = Arc::new(Script { answers: Mutex::new(answers), ..Script::default() });
        (Api::new(Vendor("Test"), "https://api.test/v1/", auth, script.clone()).unwrap(), script)
    }
    fn key() -> Credentials {
        Credentials::new(Some(Secret::new("k")))
    }

    // A key in the vendor's own header travels alone there, never as a
    // Bearer; a header cursor is followed until absent, and a repeated one
    // is a bad response rather than a loop.
    #[tokio::test]
    async fn header_keys_and_header_cursors() {
        let paging = Paging { rows: None, cursor: "next", next: Next::Header("x-next") };
        let (api, script) = api(
            Auth::Header(HeaderName::from_static("x-api-key")),
            vec![
                (200, vec![("x-next", "c1")], "[1]"),
                (200, vec![], "[2,3]"),
                (200, vec![("x-next", "c")], "[]"),
                (200, vec![("x-next", "c")], "[]"),
            ],
        );
        let url = api.url(&["rows"]).unwrap();
        assert_eq!(api.paged::<u8>(url.clone(), &paging, &key()).await.unwrap(), [1, 2, 3]);
        let asked: Vec<_> = script.asked.lock().unwrap().iter().map(|r| r.url().to_string()).collect();
        assert_eq!(asked, ["https://api.test/v1/rows", "https://api.test/v1/rows?next=c1"]);
        let headers = script.asked.lock().unwrap()[0].headers().clone();
        assert_eq!(headers["x-api-key"], "k");
        assert!(headers.get(AUTHORIZATION).is_none());
        assert_eq!(api.paged::<u8>(url.clone(), &paging, &key()).await.unwrap_err(), Vendor("Test").bad_response());
        // A cursor that is not text is never read as the last page.
        let mut answer = http::Response::new(Bytes::from_static(b"[]"));
        answer.headers_mut().insert("x-next", HeaderValue::from_bytes(b"\xff").unwrap());
        script.raw.lock().unwrap().push(answer);
        assert_eq!(api.paged::<u8>(url, &paging, &key()).await.unwrap_err(), Vendor("Test").bad_response());
    }

    // A vendor that never stops handing out fresh cursors ends the list
    // with a bad response at the page limit.
    #[tokio::test]
    async fn endless_cursors_stop_at_the_page_limit() {
        let cursors: Vec<&'static str> = (0..MAX_PAGES).map(|n| &*Box::leak(n.to_string().into_boxed_str())).collect();
        let (api, script) = api(Auth::Bearer, cursors.iter().map(|c| (200, vec![("x-next", *c)], "[1]")).collect());
        let paging = Paging { rows: None, cursor: "next", next: Next::Header("x-next") };
        assert_eq!(api.paged::<u8>(api.url(&["rows"]).unwrap(), &paging, &key()).await.unwrap_err(), Vendor("Test").bad_response());
        assert_eq!(script.asked.lock().unwrap().len(), MAX_PAGES);
    }

    // A body cursor is followed from the page beside its rows; a caller's
    // header never replaces the key.
    #[tokio::test]
    async fn body_cursors_and_the_key_wins() {
        let paging = Paging { rows: Some("items"), cursor: "cursor", next: Next::Body(&["next"]) };
        let (api, script) = api(
            Auth::Bearer,
            vec![
                (200, vec![], r#"{"items":[1],"next":"c1"}"#),
                (200, vec![], r#"{"items":[2],"next":""}"#),
                (200, vec![], r#"{"items":[1],"next":7}"#),
                (200, vec![], "null"),
            ],
        );
        let url = api.url(&["rows"]).unwrap();
        assert_eq!(api.paged::<u8>(url.clone(), &paging, &key()).await.unwrap(), [1, 2]);
        // A cursor that is not text is never read as the last page.
        assert_eq!(api.paged::<u8>(url.clone(), &paging, &key()).await.unwrap_err(), Vendor("Test").bad_response());
        let forged = [(AUTHORIZATION, HeaderValue::from_static("Bearer forged"))];
        api.call_with::<Value>(Method::GET, url, Body::None, &key(), &forged).await.unwrap();
        let asked = script.asked.lock().unwrap();
        assert_eq!(asked[1].url().query(), Some("cursor=c1"));
        assert_eq!(asked[3].headers()[AUTHORIZATION], "Bearer k");
    }

    // An integer sent as text reads as itself; a JSON number is not one.
    #[test]
    fn integers_as_text() {
        assert_eq!(serde_json::from_str::<IntText<u64>>(r#""18446744073709551615""#).unwrap(), IntText(u64::MAX));
        assert!(serde_json::from_str::<IntText<u64>>("7").is_err());
    }

    // A page without its rows key has none; a page that is not an object has
    // no rows to read.
    #[test]
    fn missing_rows_are_none() {
        assert_eq!(take_rows(&mut serde_json::json!({"next": "c"}), Some("items")), Some(serde_json::json!([])));
        assert_eq!(take_rows(&mut Value::Null, Some("items")), None);
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Row {
        id: Text,
        size: Amount,
    }

    // Typed answers: a body that is not JSON, a missing field, an empty
    // string or a negative amount is one error naming the operation and
    // quoting nothing; 404 is absent to `find`. A typed body goes as JSON.
    // A header the Api pins goes on every request; one of the same name a
    // call passes replaces it for that call.
    #[tokio::test]
    async fn a_calls_header_replaces_a_pinned_one() {
        let (api, script) = api(Auth::Bearer, vec![(200, vec![], "{}"), (200, vec![], "{}")]);
        let api = api.header(HeaderName::from_static("x-version"), HeaderValue::from_static("pinned"));
        let url = api.url(&["a"]).unwrap();
        api.send(Method::GET, url.clone(), Body::None, &key(), true, &[]).await.unwrap();
        let own = [(HeaderName::from_static("x-version"), HeaderValue::from_static("call"))];
        api.send(Method::GET, url, Body::None, &key(), true, &own).await.unwrap();
        let asked = script.asked.lock().unwrap();
        assert_eq!(
            (asked[0].headers()["x-version"].as_bytes(), asked[1].headers()["x-version"].as_bytes()),
            (&b"pinned"[..], &b"call"[..])
        );
        assert_eq!(asked[1].headers().get_all("x-version").iter().count(), 1);
    }

    #[tokio::test]
    async fn typed_answers_and_bodies() {
        let (api, script) = api(
            Auth::Bearer,
            vec![
                (404, vec![], ""),
                (200, vec![], r#"{"id":"a","size":1.5}"#),
                (200, vec![], "secret not json"),
                (200, vec![], r#"{"id":"secret"}"#),
                (200, vec![], r#"{"id":"","size":1}"#),
                (200, vec![], r#"{"id":"secret","size":-1}"#),
            ],
        );
        let url = api.url(&["a b"]).unwrap();
        assert_eq!(url.path(), "/v1/a%20b");
        assert_eq!(api.find::<Row>(url.clone(), &key()).await.unwrap(), None);
        let body = Body::json(&serde_json::json!({"x": 1})).unwrap();
        let row: Row = api.call(Method::POST, url.clone(), body, &key()).await.unwrap();
        assert_eq!(row, Row { id: Text("a".into()), size: Amount(1.5) });
        {
            let asked = script.asked.lock().unwrap();
            assert_eq!(asked[0].headers()[AUTHORIZATION], "Bearer k");
            assert_eq!(asked[1].headers()[CONTENT_TYPE], "application/json");
            assert_eq!(asked[1].body().unwrap().bytes().unwrap().as_ref(), br#"{"x":1}"#);
        }
        for _ in 0..4 {
            let error = api.get::<Row>(url.clone(), &key()).await.unwrap_err();
            assert_eq!(error, Vendor("Test").incomplete("GET /v1/a%20b"));
            assert!(!format!("{error:?}").contains("secret"), "{error:?}");
        }
    }

    // The standard table on the body's message, cut.
    #[tokio::test]
    async fn the_standard_table() {
        let long: &'static str = Box::leak(format!("{{\"message\":\"{}\"}}", "x".repeat(EXPLANATION_CHARS + 1)).into_boxed_str());
        let (api, script) = api(
            Auth::Bearer,
            vec![(403, vec![], long), (503, vec![("retry-after", "7")], "down"), (418, vec![], "teapot"), (302, vec![], "moved")],
        );
        let url = api.url(&["a"]).unwrap();
        let ProtocolError::Refused { reason } = api.get::<Value>(url.clone(), &key()).await.unwrap_err() else { panic!() };
        assert_eq!(reason, format!("permission denied; Test GET /v1/a HTTP 403: {}…", "x".repeat(EXPLANATION_CHARS)));
        let down = api.get::<Value>(url.clone(), &key()).await.unwrap_err();
        assert!(matches!(down, ProtocolError::Unavailable { retry_after: Some(7), .. }), "{down:?}");
        assert!(matches!(api.get::<Value>(url.clone(), &key()).await.unwrap_err(), ProtocolError::Refused { .. }));
        // The whole body: the host masks credential echoes before it limits.
        let ProtocolError::Internal { reason, provider_error } = api.get::<Value>(url, &key()).await.unwrap_err() else { panic!() };
        assert_eq!((reason.as_str(), provider_error.as_str()), ("unexpected Test GET /v1/a HTTP 302", "moved"));
        assert!(Api::new(Vendor("Test"), "http://api.test/", Auth::Bearer, script).is_err());
    }
}
