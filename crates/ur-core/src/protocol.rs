//! Wire formats, provider taxonomy, capabilities, and Canonical Internal Representation (IR)
//! for LLM requests, responses, and streaming SSE events.

use std::fmt;
use std::str::FromStr;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::error::UrError;

/// Supported upstream and ingress API wire formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireFormat {
    #[serde(rename = "openai-chat", alias = "open-ai-chat")]
    OpenAiChat,
    #[serde(rename = "openai-responses", alias = "open-ai-responses")]
    OpenAiResponses,
    AnthropicMessages,
    Gemini,
    GeminiCli,
    Vertex,
    Ollama,
    Codex,
    Antigravity,
    Kiro,
    Cursor,
    Clova,
    WebSession,
    CustomJson,
}

impl WireFormat {
    /// Canonical kebab-case string representation.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai-chat",
            Self::OpenAiResponses => "openai-responses",
            Self::AnthropicMessages => "anthropic-messages",
            Self::Gemini => "gemini",
            Self::GeminiCli => "gemini-cli",
            Self::Vertex => "vertex",
            Self::Ollama => "ollama",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Kiro => "kiro",
            Self::Cursor => "cursor",
            Self::Clova => "clova",
            Self::WebSession => "web-session",
            Self::CustomJson => "custom-json",
        }
    }

    /// All defined wire formats.
    pub fn all() -> &'static [WireFormat] {
        &[
            Self::OpenAiChat,
            Self::OpenAiResponses,
            Self::AnthropicMessages,
            Self::Gemini,
            Self::GeminiCli,
            Self::Vertex,
            Self::Ollama,
            Self::Codex,
            Self::Antigravity,
            Self::Kiro,
            Self::Cursor,
            Self::Clova,
            Self::WebSession,
            Self::CustomJson,
        ]
    }
}

impl fmt::Display for WireFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WireFormat {
    type Err = UrError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "openai-chat" | "open-ai-chat" | "openai" | "chat-completions" => Ok(Self::OpenAiChat),
            "openai-responses" | "open-ai-responses" | "responses" => Ok(Self::OpenAiResponses),
            "anthropic-messages" | "anthropic" | "claude" | "messages" => {
                Ok(Self::AnthropicMessages)
            }
            "gemini" | "google" | "google-gemini" => Ok(Self::Gemini),
            "gemini-cli" | "geminicli" => Ok(Self::GeminiCli),
            "vertex" | "vertex-ai" | "vertexai" => Ok(Self::Vertex),
            "ollama" => Ok(Self::Ollama),
            "codex" | "openai-codex" => Ok(Self::Codex),
            "antigravity" => Ok(Self::Antigravity),
            "kiro" => Ok(Self::Kiro),
            "cursor" => Ok(Self::Cursor),
            "clova" => Ok(Self::Clova),
            "web-session" | "websession" => Ok(Self::WebSession),
            "custom-json" | "custom" => Ok(Self::CustomJson),
            _ => Err(UrError::validation(format!("unknown wire format: '{s}'"))),
        }
    }
}

/// High-level provider classification category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderCategory {
    #[serde(rename = "oauth", alias = "o-auth")]
    OAuth,
    Free,
    FreeTier,
    ApiKey,
    WebCookie,
    Local,
    Search,
    Audio,
    Image,
    Video,
    Embedding,
    CloudAgent,
    UpstreamProxy,
    Custom,
    System,
}

impl ProviderCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::OAuth => "oauth",
            Self::Free => "free",
            Self::FreeTier => "free-tier",
            Self::ApiKey => "api-key",
            Self::WebCookie => "web-cookie",
            Self::Local => "local",
            Self::Search => "search",
            Self::Audio => "audio",
            Self::Image => "image",
            Self::Video => "video",
            Self::Embedding => "embedding",
            Self::CloudAgent => "cloud-agent",
            Self::UpstreamProxy => "upstream-proxy",
            Self::Custom => "custom",
            Self::System => "system",
        }
    }
}

impl fmt::Display for ProviderCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProviderCategory {
    type Err = UrError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "oauth" | "o-auth" => Ok(Self::OAuth),
            "free" => Ok(Self::Free),
            "free-tier" | "freetier" => Ok(Self::FreeTier),
            "api-key" | "apikey" => Ok(Self::ApiKey),
            "web-cookie" | "webcookie" | "cookie" => Ok(Self::WebCookie),
            "local" => Ok(Self::Local),
            "search" => Ok(Self::Search),
            "audio" => Ok(Self::Audio),
            "image" => Ok(Self::Image),
            "video" => Ok(Self::Video),
            "embedding" | "embeddings" => Ok(Self::Embedding),
            "cloud-agent" | "cloudagent" => Ok(Self::CloudAgent),
            "upstream-proxy" | "upstreamproxy" | "proxy" => Ok(Self::UpstreamProxy),
            "custom" => Ok(Self::Custom),
            "system" => Ok(Self::System),
            _ => Err(UrError::validation(format!(
                "unknown provider category: '{s}'"
            ))),
        }
    }
}

/// Authentication mechanism used to authorize upstream requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AuthKind {
    ApiKey,
    Bearer,
    XApiKey,
    #[serde(rename = "oauth-pkce", alias = "o-auth-pkce")]
    OAuthPkce,
    #[serde(rename = "oauth-device-code", alias = "o-auth-device-code")]
    OAuthDeviceCode,
    WebCookie,
    AwsSigV4,
    GoogleAdc,
    NoAuth,
    CustomHeader,
}

impl AuthKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ApiKey => "api-key",
            Self::Bearer => "bearer",
            Self::XApiKey => "x-api-key",
            Self::OAuthPkce => "oauth-pkce",
            Self::OAuthDeviceCode => "oauth-device-code",
            Self::WebCookie => "web-cookie",
            Self::AwsSigV4 => "aws-sig-v4",
            Self::GoogleAdc => "google-adc",
            Self::NoAuth => "no-auth",
            Self::CustomHeader => "custom-header",
        }
    }
}

impl fmt::Display for AuthKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AuthKind {
    type Err = UrError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "api-key" | "apikey" => Ok(Self::ApiKey),
            "bearer" => Ok(Self::Bearer),
            "x-api-key" | "xapikey" => Ok(Self::XApiKey),
            "oauth-pkce" | "o-auth-pkce" => Ok(Self::OAuthPkce),
            "oauth-device-code" | "o-auth-device-code" => Ok(Self::OAuthDeviceCode),
            "web-cookie" | "webcookie" | "cookie" => Ok(Self::WebCookie),
            "aws-sig-v4" | "aws-sigv4" | "sigv4" => Ok(Self::AwsSigV4),
            "google-adc" | "adc" => Ok(Self::GoogleAdc),
            "no-auth" | "none" | "noauth" => Ok(Self::NoAuth),
            "custom-header" | "custom" => Ok(Self::CustomHeader),
            _ => Err(UrError::validation(format!("unknown auth kind: '{s}'"))),
        }
    }
}

/// Capabilities advertised by providers and models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    Chat,
    Streaming,
    Tools,
    Vision,
    Reasoning,
    JsonMode,
    PromptCaching,
    LongContext,
    WebSearch,
    Embeddings,
    ImageGen,
    AudioTts,
    AudioStt,
    VideoGen,
    Rerank,
    CodeExecution,
    ComputerUse,
}

impl Capability {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Streaming => "streaming",
            Self::Tools => "tools",
            Self::Vision => "vision",
            Self::Reasoning => "reasoning",
            Self::JsonMode => "json-mode",
            Self::PromptCaching => "prompt-caching",
            Self::LongContext => "long-context",
            Self::WebSearch => "web-search",
            Self::Embeddings => "embeddings",
            Self::ImageGen => "image-gen",
            Self::AudioTts => "audio-tts",
            Self::AudioStt => "audio-stt",
            Self::VideoGen => "video-gen",
            Self::Rerank => "rerank",
            Self::CodeExecution => "code-execution",
            Self::ComputerUse => "computer-use",
        }
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Capability {
    type Err = UrError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "chat" => Ok(Self::Chat),
            "streaming" | "stream" => Ok(Self::Streaming),
            "tools" | "tool-calling" | "function-calling" => Ok(Self::Tools),
            "vision" | "image-input" => Ok(Self::Vision),
            "reasoning" | "thinking" => Ok(Self::Reasoning),
            "json-mode" | "json" | "structured-output" => Ok(Self::JsonMode),
            "prompt-caching" | "caching" => Ok(Self::PromptCaching),
            "long-context" => Ok(Self::LongContext),
            "web-search" | "search" => Ok(Self::WebSearch),
            "embeddings" | "embedding" => Ok(Self::Embeddings),
            "image-gen" | "image-generation" => Ok(Self::ImageGen),
            "audio-tts" | "tts" => Ok(Self::AudioTts),
            "audio-stt" | "stt" | "transcription" => Ok(Self::AudioStt),
            "video-gen" | "video-generation" => Ok(Self::VideoGen),
            "rerank" | "reranking" => Ok(Self::Rerank),
            "code-execution" => Ok(Self::CodeExecution),
            "computer-use" => Ok(Self::ComputerUse),
            _ => Err(UrError::validation(format!("unknown capability: '{s}'"))),
        }
    }
}

/// Prompt-caching control marker (e.g., Anthropic ephemeral cache checkpoints).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub cache_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<String>,
}

impl CacheControl {
    /// Standard Anthropic ephemeral prompt-cache marker.
    pub fn ephemeral() -> Self {
        Self {
            cache_type: "ephemeral".to_string(),
            ttl: None,
        }
    }

    /// Ephemeral cache marker with an explicit TTL (e.g., `"5m"`, `"1h"`).
    pub fn ephemeral_with_ttl(ttl: impl Into<String>) -> Self {
        Self {
            cache_type: "ephemeral".to_string(),
            ttl: Some(ttl.into()),
        }
    }
}

/// Role of a participant in a canonical conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CanonicalRole {
    System,
    Developer,
    User,
    Assistant,
    Tool,
}

impl CanonicalRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Developer => "developer",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

impl fmt::Display for CanonicalRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Atomic content part inside a canonical message or response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    ImageUrl {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    ImageBase64 {
        media_type: String,
        data: String,
    },
    Thinking {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    ToolUse {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        #[serde(default)]
        is_error: bool,
    },
    CacheControl {
        #[serde(flatten)]
        control: CacheControl,
    },
}

impl ContentPart {
    /// Construct a plain text part.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            cache_control: None,
        }
    }

    /// Construct a thinking part.
    pub fn thinking(text: impl Into<String>, signature: Option<String>) -> Self {
        Self::Thinking {
            text: text.into(),
            signature,
        }
    }

    /// Construct an image URL part.
    pub fn image_url(url: impl Into<String>, detail: Option<String>) -> Self {
        Self::ImageUrl {
            url: url.into(),
            detail,
        }
    }

    /// Construct a base64 image part.
    pub fn image_base64(media_type: impl Into<String>, data: impl Into<String>) -> Self {
        Self::ImageBase64 {
            media_type: media_type.into(),
            data: data.into(),
        }
    }

    /// Construct a tool invocation part.
    pub fn tool_use(
        id: impl Into<String>,
        name: impl Into<String>,
        input: serde_json::Value,
    ) -> Self {
        Self::ToolUse {
            id: id.into(),
            name: name.into(),
            input,
        }
    }

    /// Construct a tool result part.
    pub fn tool_result(
        tool_use_id: impl Into<String>,
        content: impl Into<String>,
        is_error: bool,
    ) -> Self {
        Self::ToolResult {
            tool_use_id: tool_use_id.into(),
            content: content.into(),
            is_error,
        }
    }
}

/// Single conversation turn in Canonical IR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalMessage {
    pub role: CanonicalRole,
    pub content: Vec<ContentPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl CanonicalMessage {
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: CanonicalRole::System,
            content: vec![ContentPart::text(text)],
            name: None,
            tool_call_id: None,
        }
    }

    pub fn developer(text: impl Into<String>) -> Self {
        Self {
            role: CanonicalRole::Developer,
            content: vec![ContentPart::text(text)],
            name: None,
            tool_call_id: None,
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: CanonicalRole::User,
            content: vec![ContentPart::text(text)],
            name: None,
            tool_call_id: None,
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: CanonicalRole::Assistant,
            content: vec![ContentPart::text(text)],
            name: None,
            tool_call_id: None,
        }
    }

    /// Concatenate all text parts in this message.
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        for part in &self.content {
            if let ContentPart::Text { text, .. } = part {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }

    /// Whether this message contains any image content part.
    pub fn has_images(&self) -> bool {
        self.content.iter().any(|p| {
            matches!(
                p,
                ContentPart::ImageUrl { .. } | ContentPart::ImageBase64 { .. }
            )
        })
    }
}

/// Tool/function declaration in Canonical IR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default = "default_empty_object")]
    pub input_schema: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
}

fn default_empty_object() -> serde_json::Value {
    serde_json::json!({ "type": "object", "properties": {} })
}

/// Tool selection strategy requested by the client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Tool { name: String },
}

/// Extended thinking / reasoning configuration on a request.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ThinkingConfig {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// Structured output / response format constraint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {
    Text,
    JsonObject,
    JsonSchema {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        schema: serde_json::Value,
        #[serde(default)]
        strict: bool,
    },
}

/// Canonical Internal Representation of an LLM generation request.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CanonicalRequest {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub system_parts: Vec<ContentPart>,
    #[serde(default)]
    pub messages: Vec<CanonicalMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<CanonicalTool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop_sequences: Vec<String>,
    #[serde(default)]
    pub stream: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<ThinkingConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub metadata: IndexMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub extra_params: IndexMap<String, serde_json::Value>,
}

impl CanonicalRequest {
    /// Whether any message in the request contains image content.
    pub fn has_images(&self) -> bool {
        self.messages.iter().any(CanonicalMessage::has_images)
    }

    /// Whether extended thinking is enabled on this request.
    pub fn is_thinking_enabled(&self) -> bool {
        self.thinking.as_ref().is_some_and(|t| t.enabled)
    }

    /// Return combined system prompt text from `system` and `system_parts`.
    pub fn combined_system_text(&self) -> Option<String> {
        let mut buf = String::new();
        if let Some(sys) = &self.system
            && !sys.is_empty()
        {
            buf.push_str(sys);
        }
        for part in &self.system_parts {
            if let ContentPart::Text { text, .. } = part
                && !text.is_empty()
            {
                if !buf.is_empty() {
                    buf.push('\n');
                }
                buf.push_str(text);
            }
        }
        if buf.is_empty() { None } else { Some(buf) }
    }
}

/// Normalized stop / finish reason across all wire formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Error,
    Unknown,
}

impl FinishReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Stop => "stop",
            Self::Length => "length",
            Self::ToolCalls => "tool_calls",
            Self::ContentFilter => "content_filter",
            Self::Error => "error",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for FinishReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Normalized token accounting across all providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
}

impl TokenUsage {
    /// Returns `total_tokens` if explicitly populated, otherwise computes the sum of component tokens.
    pub fn effective_total(&self) -> u64 {
        if self.total_tokens > 0 {
            self.total_tokens
        } else {
            self.input_tokens
                .saturating_add(self.output_tokens)
                .saturating_add(self.cache_read_tokens)
                .saturating_add(self.cache_write_tokens)
                .saturating_add(self.reasoning_tokens)
        }
    }

    /// Accumulate token counts from another usage record (taking the max for cumulative stream fields
    /// or summing when aggregating across requests).
    pub fn add_assign(&mut self, other: &TokenUsage) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(other.cache_write_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(other.reasoning_tokens);
        self.total_tokens = self.effective_total();
    }

    /// Merge incremental stream usage snapshots (keeps non-zero / larger running counters).
    pub fn merge_stream_snapshot(&mut self, other: &TokenUsage) {
        self.input_tokens = self.input_tokens.max(other.input_tokens);
        self.output_tokens = self.output_tokens.max(other.output_tokens);
        self.cache_read_tokens = self.cache_read_tokens.max(other.cache_read_tokens);
        self.cache_write_tokens = self.cache_write_tokens.max(other.cache_write_tokens);
        self.reasoning_tokens = self.reasoning_tokens.max(other.reasoning_tokens);
        self.total_tokens = self.total_tokens.max(other.effective_total());
    }
}

/// Canonical Internal Representation of a non-streaming LLM response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalResponse {
    pub id: String,
    pub model: String,
    pub content: Vec<ContentPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<FinishReason>,
    #[serde(default)]
    pub usage: TokenUsage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub extra: IndexMap<String, serde_json::Value>,
}

impl CanonicalResponse {
    /// Concatenate all text parts of the response.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for part in &self.content {
            if let ContentPart::Text { text, .. } = part {
                out.push_str(text);
            }
        }
        out
    }

    /// Concatenate all thinking parts of the response, if any.
    pub fn thinking_text(&self) -> Option<String> {
        let mut out = String::new();
        for part in &self.content {
            if let ContentPart::Thinking { text, .. } = part {
                out.push_str(text);
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }

    /// Whether the response contains at least one tool invocation.
    pub fn has_tool_calls(&self) -> bool {
        self.content
            .iter()
            .any(|p| matches!(p, ContentPart::ToolUse { .. }))
    }
}

/// Canonical streaming event emitted by upstream SSE translators and consumed by egress encoders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CanonicalStreamEvent {
    MessageStart {
        id: String,
        model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TokenUsage>,
    },
    ContentDelta {
        index: usize,
        text: String,
    },
    ThinkingDelta {
        index: usize,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolCallDelta {
        index: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        arguments_delta: String,
    },
    Usage {
        usage: TokenUsage,
    },
    MessageStop {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        finish_reason: Option<FinishReason>,
    },
    Error {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    Done,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format_roundtrip_and_display() {
        for &wf in WireFormat::all() {
            let s = wf.to_string();
            let parsed: WireFormat = s.parse().expect("parse display string");
            assert_eq!(parsed, wf);

            let json = serde_json::to_string(&wf).expect("serialize");
            assert_eq!(json, format!("\"{s}\""));
            let back: WireFormat = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, wf);
        }

        assert_eq!(
            "openai".parse::<WireFormat>().unwrap(),
            WireFormat::OpenAiChat
        );
        assert_eq!(
            "anthropic".parse::<WireFormat>().unwrap(),
            WireFormat::AnthropicMessages
        );
        assert_eq!(
            serde_json::from_str::<WireFormat>("\"open-ai-chat\"").unwrap(),
            WireFormat::OpenAiChat
        );
    }

    #[test]
    fn provider_category_auth_capability_roundtrip() {
        let cat = ProviderCategory::OAuth;
        let json = serde_json::to_string(&cat).unwrap();
        assert_eq!(json, "\"oauth\"");
        assert_eq!(
            serde_json::from_str::<ProviderCategory>(&json).unwrap(),
            cat
        );

        let auth = AuthKind::OAuthPkce;
        assert_eq!(serde_json::to_string(&auth).unwrap(), "\"oauth-pkce\"");
        assert_eq!(
            "oauth_device_code".parse::<AuthKind>().unwrap(),
            AuthKind::OAuthDeviceCode
        );

        let cap = Capability::PromptCaching;
        assert_eq!(serde_json::to_string(&cap).unwrap(), "\"prompt-caching\"");
        assert_eq!(
            "computer_use".parse::<Capability>().unwrap(),
            Capability::ComputerUse
        );
    }

    #[test]
    fn canonical_request_and_stream_event_serde_roundtrip() {
        let req = CanonicalRequest {
            model: "claude-opus-4-6".to_string(),
            system: Some("You are helpful.".to_string()),
            messages: vec![
                CanonicalMessage::user("Hello"),
                CanonicalMessage {
                    role: CanonicalRole::Assistant,
                    content: vec![
                        ContentPart::thinking("reasoning...", Some("sig123".into())),
                        ContentPart::tool_use(
                            "call_1",
                            "get_weather",
                            serde_json::json!({"city": "NYC"}),
                        ),
                    ],
                    name: None,
                    tool_call_id: None,
                },
                CanonicalMessage {
                    role: CanonicalRole::Tool,
                    content: vec![ContentPart::tool_result("call_1", "72F sunny", false)],
                    name: Some("get_weather".into()),
                    tool_call_id: Some("call_1".into()),
                },
            ],
            tools: vec![CanonicalTool {
                name: "get_weather".into(),
                description: Some("Get weather".into()),
                input_schema: serde_json::json!({"type": "object"}),
                tool_type: Some("function".into()),
                cache_control: Some(CacheControl::ephemeral()),
            }],
            tool_choice: Some(ToolChoice::Auto),
            max_tokens: Some(4096),
            temperature: Some(0.2),
            stream: true,
            thinking: Some(ThinkingConfig {
                enabled: true,
                budget_tokens: Some(16384),
                effort: Some("high".into()),
            }),
            response_format: Some(ResponseFormat::JsonObject),
            ..Default::default()
        };

        let json = serde_json::to_string(&req).unwrap();
        let decoded: CanonicalRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, req);

        let events = vec![
            CanonicalStreamEvent::MessageStart {
                id: "msg_1".into(),
                model: "claude-opus-4-6".into(),
                usage: None,
            },
            CanonicalStreamEvent::ThinkingDelta {
                index: 0,
                text: "Let me think".into(),
                signature: None,
            },
            CanonicalStreamEvent::ContentDelta {
                index: 1,
                text: "Hello!".into(),
            },
            CanonicalStreamEvent::ToolCallStart {
                index: 2,
                id: "tc_1".into(),
                name: "search".into(),
            },
            CanonicalStreamEvent::ToolCallDelta {
                index: 2,
                id: Some("tc_1".into()),
                arguments_delta: "{\"q\":\"rust\"}".into(),
            },
            CanonicalStreamEvent::Usage {
                usage: TokenUsage {
                    input_tokens: 100,
                    output_tokens: 50,
                    cache_read_tokens: 20,
                    cache_write_tokens: 10,
                    reasoning_tokens: 30,
                    total_tokens: 210,
                },
            },
            CanonicalStreamEvent::MessageStop {
                finish_reason: Some(FinishReason::Stop),
            },
            CanonicalStreamEvent::Done,
        ];

        for ev in events {
            let s = serde_json::to_string(&ev).unwrap();
            let back: CanonicalStreamEvent = serde_json::from_str(&s).unwrap();
            assert_eq!(back, ev);
        }
    }
}
