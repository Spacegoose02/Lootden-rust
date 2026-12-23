//! The AI behind Bandit: Anthropic's Messages API through the official Rust SDK (`anthropic`),
//! streaming the answer's text. With web tools, searches and page reads happen on Anthropic's
//! side. Port of `makeAnthropicAi` in the TS `helper/service.ts`; tests swap in a fake.

use std::sync::Arc;

use anthropic::types::beta::messages::{
    BetaCacheControlEphemeral, BetaCitationsDeltaCitation, BetaContentBlock, BetaContentBlockDelta,
    BetaContentBlockStartEventContentBlock, BetaEffortLevel, BetaFallbacksParam, BetaMessageParam,
    BetaMessageStreamEvent, BetaMetadata, BetaOutputConfig, BetaStopReason, BetaTextBlockParam, BetaToolUnion,
    BetaWebFetchTool20250910, BetaWebFetchTool20260209, BetaWebSearchTool20250305, BetaWebSearchTool20260209,
    MessageCreateParams, MessageCreateSystem,
};
use anthropic::{ApiErrorKind, CallError};
use futures_util::stream::BoxStream;
use lootden_shared::helper::{HelperChatMessage, HelperTokens, WebTools};

/// Web search and page reading for one question.
#[derive(Debug, Clone, PartialEq)]
pub struct HelperWeb {
    pub tools: WebTools,
    pub max_searches: i64,
    /// Limits both search and reading (kid profiles); None searches anywhere.
    pub allowed_domains: Option<Vec<String>>,
    pub show_sources: bool,
}

/// What the AI is asked: the system prompt split into its fixed part and this chat's part, and
/// the chat so far.
#[derive(Clone)]
pub struct HelperPrompt {
    pub api_key: String,
    pub model: String,
    pub effort: String,
    pub max_tokens: i64,
    pub system: String,
    pub context: String,
    pub messages: Vec<HelperChatMessage>,
    /// None when web search is off.
    pub web: Option<HelperWeb>,
    /// An opaque id for the person, so the provider can spot abuse without knowing who it is.
    pub user_ref: String,
    /// Runs the search_library tool for this person (its raw input from the AI); None where
    /// there's no library to search. Errs on bad input, with words for the model.
    pub library: Option<LibrarySearchFn>,
}

/// The search_library tool for one person: the AI's raw input in, the result's text out.
pub type LibrarySearchFn =
    Arc<dyn Fn(serde_json::Value) -> futures_util::future::BoxFuture<'static, Result<String, String>> + Send + Sync>;

// The key never goes into logs.
impl std::fmt::Debug for HelperPrompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelperPrompt")
            .field("model", &self.model)
            .field("effort", &self.effort)
            .field("max_tokens", &self.max_tokens)
            .field("messages", &self.messages)
            .field("web", &self.web)
            .finish_non_exhaustive()
    }
}

/// Pieces of the answer's text, then once at the end what it used.
#[derive(Debug, Clone, PartialEq)]
pub enum HelperPiece {
    Text(String),
    Usage { model: String, usage: HelperTokens },
}

/// Why the provider failed, sorted the way the person is told about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiErrorKind {
    /// 401 or 403: the key was turned down.
    KeyRefused,
    RateLimited,
    /// 400 or 404: usually a model the key can't use.
    NotAccepted,
    Unreachable,
    /// Another API error, with its status when there was one.
    Api(Option<u16>),
    Other,
}

#[derive(Debug, Clone)]
pub struct AiError {
    pub kind: AiErrorKind,
    pub message: String,
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AiError {}

impl AiError {
    pub fn new(kind: AiErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl From<CallError> for AiError {
    fn from(e: CallError) -> Self {
        let kind = match &e {
            CallError::Api(api) => match api.kind() {
                ApiErrorKind::Authentication | ApiErrorKind::PermissionDenied => AiErrorKind::KeyRefused,
                ApiErrorKind::RateLimit => AiErrorKind::RateLimited,
                ApiErrorKind::NotFound | ApiErrorKind::BadRequest => AiErrorKind::NotAccepted,
                _ => AiErrorKind::Api(Some(api.status().as_u16())),
            },
            CallError::Connection(_) | CallError::Timeout(_) => AiErrorKind::Unreachable,
            _ => AiErrorKind::Other,
        };
        Self::new(kind, e.to_string())
    }
}

impl From<anthropic::error::StreamError> for AiError {
    fn from(e: anthropic::error::StreamError) -> Self {
        use anthropic::error::StreamError;
        let kind = match &e {
            // An error event mid-stream (overloaded, say) has no HTTP status.
            StreamError::Event(_) => AiErrorKind::Api(None),
            StreamError::Connection(_) | StreamError::Timeout(_) => AiErrorKind::Unreachable,
            _ => AiErrorKind::Other,
        };
        Self::new(kind, e.to_string())
    }
}

pub type AiStream = BoxStream<'static, Result<HelperPiece, AiError>>;

/// Streams the answer. Dropping the stream stops the request.
pub trait HelperAi: Send + Sync {
    fn answer(&self, prompt: HelperPrompt) -> AiStream;
}

pub type SharedAi = Arc<dyn HelperAi>;

/// Most rounds of library searches in one answer, so a confused model can't loop on our tools.
const MAX_TOOL_ROUNDS: usize = 4;

/// Most times one answer resumes after the API pauses a long search (pause_turn).
const MAX_RESUMES: usize = 3;

/// Anthropic's API, at its own address or another one (tests' fake server).
#[derive(Debug, Clone, Default)]
pub struct AnthropicAi {
    pub base_url: Option<String>,
}

impl AnthropicAi {
    pub fn new(base_url: Option<String>) -> Self {
        Self { base_url }
    }
}

/// The web tools for this request: the newer ones (which filter what they read) where the model takes them.
fn web_tools(web: &HelperWeb) -> Vec<BetaToolUnion> {
    let domains = web.allowed_domains.clone();
    // A page is cut to this many tokens, so one long page can't run the cost up.
    const PAGE_TOKENS: i64 = 20_000;
    match web.tools {
        WebTools::Dynamic => {
            let mut search = BetaWebSearchTool20260209::new().max_uses(web.max_searches);
            let mut fetch = BetaWebFetchTool20260209::new()
                .max_uses(web.max_searches)
                .max_content_tokens(PAGE_TOKENS);
            if let Some(d) = domains {
                search = search.allowed_domains(d.clone());
                fetch = fetch.allowed_domains(d);
            }
            vec![search.into(), fetch.into()]
        }
        WebTools::Basic => {
            let mut search = BetaWebSearchTool20250305::new().max_uses(web.max_searches);
            let mut fetch = BetaWebFetchTool20250910::new()
                .max_uses(web.max_searches)
                .max_content_tokens(PAGE_TOKENS);
            if let Some(d) = domains {
                search = search.allowed_domains(d.clone());
                fetch = fetch.allowed_domains(d);
            }
            vec![search.into(), fetch.into()]
        }
    }
}

fn effort(e: &str) -> BetaEffortLevel {
    match e {
        "medium" => BetaEffortLevel::Medium,
        "high" => BetaEffortLevel::High,
        _ => BetaEffortLevel::Low,
    }
}

fn host_name(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .unwrap_or_default()
}

impl HelperAi for AnthropicAi {
    fn answer(&self, p: HelperPrompt) -> AiStream {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<HelperPiece, AiError>>(64);
        let base_url = self.base_url.clone();
        tokio::spawn(async move {
            // A closed channel means the person went away: stop, which drops the request.
            if let Err(e) = run(base_url, p, &tx).await {
                let _ = tx.send(Err(e)).await;
            }
        });
        Box::pin(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)))
    }
}

/// Sends a piece; false once nobody is listening.
async fn send(tx: &tokio::sync::mpsc::Sender<Result<HelperPiece, AiError>>, text: impl Into<String>) -> bool {
    tx.send(Ok(HelperPiece::Text(text.into()))).await.is_ok()
}

async fn run(
    base_url: Option<String>,
    p: HelperPrompt,
    tx: &tokio::sync::mpsc::Sender<Result<HelperPiece, AiError>>,
) -> Result<(), AiError> {
    // The SDK's TLS uses the process's rustls provider: ring, as everywhere else here. Installing
    // it twice is a no-op. (rustls flags ring for lacking post-quantum key exchange; the rest of
    // the server's TLS uses it too.)
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = anthropic::Client::builder().api_key(p.api_key.clone()).max_retries(2);
    if let Some(url) = base_url {
        builder = builder.base_url(url);
    }
    let client = builder
        .build()
        .map_err(|e| AiError::new(AiErrorKind::Other, e.to_string()))?;
    let messages: Vec<BetaMessageParam> = p
        .messages
        .iter()
        .map(|m| {
            if m.role == "assistant" {
                BetaMessageParam::assistant(m.content.clone())
            } else {
                BetaMessageParam::user(m.content.clone())
            }
        })
        .collect();
    let mut params = MessageCreateParams::new(p.model.clone(), messages, p.max_tokens)
        .output_config(BetaOutputConfig::new().effort(effort(&p.effort)))
        // When a model declines, the API tries its recommended fallback model instead of just refusing.
        .add_beta("server-side-fallback-2026-07-01")
        .fallbacks(BetaFallbacksParam::Default)
        // The fixed prompt and the chat so far are cached, so follow-up questions cost less.
        .cache_control(BetaCacheControlEphemeral::new())
        .system(MessageCreateSystem::Blocks(vec![
            BetaTextBlockParam::new(p.system.clone()),
            BetaTextBlockParam::new(p.context.clone()),
        ]))
        .metadata(BetaMetadata::new().user_id(p.user_ref.clone()));
    // The library is a tool rather than a list in the prompt, so a big library fits and each
    // answer reads only what it needs.
    let mut tools = p.web.as_ref().map(web_tools).unwrap_or_default();
    if p.library.is_some() {
        tools.push(BetaToolUnion::from_raw(serde_json::json!({
            "name": super::actions::LIBRARY_TOOL_NAME,
            "description": super::actions::library_tool_description(),
            "input_schema": super::actions::library_tool_schema(),
            "eager_input_streaming": true,
        })));
    }
    if !tools.is_empty() {
        params = params.tools(tools);
    }

    let mut total = HelperTokens::default();
    // Sources in the order first cited: url and title.
    let mut sources: Vec<(String, String)> = Vec::new();
    let mut model: String;
    let mut wrote = false;
    let mut turn = 0;
    let mut tool_rounds = 0;
    loop {
        let mut stream = client
            .beta()
            .messages()
            .create_stream(params.clone())
            .accumulate()
            .await?;
        while let Some(event) = stream.try_next().await? {
            match &event {
                // Text written before and after a search are separate blocks: keep them apart.
                BetaMessageStreamEvent::ContentBlockStart(e) => {
                    if matches!(e.content_block, BetaContentBlockStartEventContentBlock::Text(_))
                        && wrote
                        && !send(tx, "\n\n").await
                    {
                        return Ok(());
                    }
                }
                BetaMessageStreamEvent::ContentBlockDelta(e) => match &e.delta {
                    BetaContentBlockDelta::Text(d) if !d.text.is_empty() => {
                        wrote = true;
                        if !send(tx, d.text.clone()).await {
                            return Ok(());
                        }
                    }
                    BetaContentBlockDelta::Citations(d) => {
                        if let BetaCitationsDeltaCitation::WebSearchResultLocation(c) = &d.citation
                            && (c.url.starts_with("http://") || c.url.starts_with("https://"))
                            && !sources.iter().any(|(u, _)| *u == c.url)
                        {
                            let title = c.title.clone().unwrap_or_else(|| host_name(&c.url));
                            let title: String = title.replace(['[', ']'], "");
                            sources.push((c.url.clone(), lootden_shared::organize::slice_utf16(&title, 80)));
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        let message = stream.final_message().await?;
        model = message.model.to_string();
        let u = &message.usage;
        total.input += u.input_tokens;
        total.output += u.output_tokens;
        total.cache_read += u.cache_read_input_tokens.unwrap_or(0);
        total.cache_write += u.cache_creation_input_tokens.unwrap_or(0);
        total.searches += u.server_tool_use.as_ref().map_or(0, |s| s.web_search_requests);
        let stop = message.stop_reason.clone();
        // A long search can pause the turn; sending it back as it is lets the API carry on where it stopped.
        if matches!(stop, Some(BetaStopReason::PauseTurn)) && turn < MAX_RESUMES {
            params = params.add_message(message);
            turn += 1;
            continue;
        }
        // Library searches run here; every result goes back in one message, then the answer
        // carries on.
        if matches!(stop, Some(BetaStopReason::ToolUse)) && tool_rounds < MAX_TOOL_ROUNDS {
            tool_rounds += 1;
            let mut results = Vec::new();
            for block in &message.content {
                let BetaContentBlock::ToolUse(t) = block else { continue };
                let answer = match &p.library {
                    Some(run) if t.name == super::actions::LIBRARY_TOOL_NAME => run(t.input.clone()).await,
                    _ => Err(format!("There is no tool called {}", t.name)),
                };
                let mut r = serde_json::json!({ "type": "tool_result", "tool_use_id": t.id });
                match answer {
                    Ok(text) => r["content"] = text.into(),
                    Err(text) => {
                        r["content"] = text.into();
                        r["is_error"] = true.into();
                    }
                }
                results.push(r);
            }
            params = params.add_message(message).add_message(BetaMessageParam::from_raw(
                serde_json::json!({ "role": "user", "content": results }),
            ));
            continue;
        }
        let ending = match stop {
            Some(BetaStopReason::Refusal) => {
                Some("\n\nSorry, I can't help with that one. Ask me something else about your games!")
            }
            Some(BetaStopReason::MaxTokens | BetaStopReason::PauseTurn | BetaStopReason::ToolUse) => Some("…"),
            _ => None,
        };
        if let Some(text) = ending
            && !send(tx, text).await
        {
            return Ok(());
        }
        break;
    }
    if p.web.as_ref().is_some_and(|w| w.show_sources) && !sources.is_empty() {
        let list: Vec<String> = sources
            .iter()
            .take(4)
            .map(|(url, title)| format!("[{title}]({url})"))
            .collect();
        if !send(tx, format!("\n\nSources: {}", list.join(" · "))).await {
            return Ok(());
        }
    }
    let _ = tx.send(Ok(HelperPiece::Usage { model, usage: total })).await;
    Ok(())
}
