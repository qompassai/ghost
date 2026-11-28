//! The rmcp server: modern era (2026-07-28) only, per D-113.
//!
//! The handler is a thin shell over `tools::dispatch`: it builds a fresh
//! production context per call (real clock, OS randomness, the live HTTP
//! fetcher, lettre SMTP, rust-imap IMAP, the credential from the process
//! environment) and renders the outcome in upstream's error discipline —
//! a `Fault` is shown as its plain message, the gate's refusal as its
//! reason, and anything else as "It failed: …". The dispatch itself runs
//! on a scoped thread: it is blocking work (file I/O, SMTP) and this way
//! the async handler never has to care.

use std::borrow::Cow;
use std::sync::Arc;

use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
    Tool, ToolsCapability,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData as McpError, ServiceExt};
use serde_json::{Map, Value, json};

use crate::engine::{Env, os_hex8};
use crate::error::Error;
use crate::mail::{LettreTransport, PACE, RustImapTransport, SMTP_PASS_ENV};
use crate::registry::HttpFetcher;
use crate::store::Store;
use crate::tools::{ToolCx, dispatch, tool_defs};
use crate::{INSTRUCTIONS, VERSION};

/// The MCP server handler for Ghost.
#[derive(Clone)]
pub struct GhostMcp {
    store: Arc<Store>,
}

impl GhostMcp {
    /// Build a handler over an opened campaign store.
    #[must_use]
    pub fn new(store: Store) -> Self {
        Self {
            store: Arc::new(store),
        }
    }

    /// Serve on stdio until the client goes away.
    ///
    /// # Errors
    /// Transport or service faults from rmcp.
    pub async fn serve_stdio(self) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let service = self.serve(rmcp::transport::stdio()).await?;
        service.waiting().await?;
        Ok(())
    }
}

/// Wall-clock now, epoch seconds.
#[must_use]
pub fn system_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |span| span.as_secs().cast_signed())
}

fn production_env() -> Env {
    Env::new(system_now(), Box::new(os_hex8))
}

fn render(outcome: Result<Value, Error>) -> CallToolResponse {
    let block = |text: String, error: bool| {
        if error {
            CallToolResult::error(vec![ContentBlock::text(text)])
        } else {
            CallToolResult::success(vec![ContentBlock::text(text)])
        }
    };
    match outcome {
        Ok(value) => CallToolResponse::Complete(block(pretty(&value), false)),
        Err(Error::Fault(message)) => CallToolResponse::Complete(block(message, true)),
        Err(Error::GateRefused(reason)) => CallToolResponse::Complete(block(reason, true)),
        Err(Error::SecretUnavailable { variable }) => CallToolResponse::Complete(block(
            format!(
                "Sending from here needs {variable} set to the campaign mailbox credential, which only the operator can provide. It is not set in the server environment; nothing was sent and nothing was retried."
            ),
            true,
        )),
        Err(other) => CallToolResponse::Complete(block(format!("It failed: {other}"), true)),
    }
}

/// Upstream's result rendering: indented JSON, non-ASCII kept as-is.
fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn tool_schema(def: &crate::tools::ToolDef) -> Tool {
    let mut properties = Map::new();
    for (name, help) in &def.properties {
        properties.insert(
            (*name).to_string(),
            json!({"type": "string", "description": help}),
        );
    }
    let mut schema = Map::new();
    schema.insert("type".to_string(), json!("object"));
    schema.insert("properties".to_string(), Value::Object(properties));
    schema.insert(
        "required".to_string(),
        Value::Array(def.required.iter().map(|name| json!(name)).collect()),
    );
    let mut tool = Tool::default();
    tool.name = Cow::Owned(def.name.to_string());
    tool.description = Some(Cow::Owned(def.description.clone()));
    tool.input_schema = Arc::new(schema);
    tool
}

impl ServerHandler for GhostMcp {
    fn get_info(&self) -> ServerConfig {
        let mut capabilities = ServerCapabilities::default();
        capabilities.tools = Some(ToolsCapability::default());
        let mut config = ServerConfig::default()
            .with_protocol_version(ProtocolVersion::V_2026_07_28)
            .with_server_info(Implementation::new("ghost-mcp", VERSION))
            .with_instructions(INSTRUCTIONS);
        config.capabilities = capabilities;
        config
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[ProtocolVersion::V_2026_07_28])
    }

    // The handler trait's shape is async; the bodies are synchronous by
    // design — dispatch does blocking work on a scoped thread, never on
    // the runtime.
    #[allow(clippy::unused_async_trait_impl)]
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult {
            tools: tool_defs().iter().map(tool_schema).collect(),
            ..Default::default()
        })
    }

    #[allow(clippy::unused_async_trait_impl)]
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let name = request.name.to_string();
        let args = request.arguments.map_or_else(|| json!({}), Value::Object);
        let store = self.store.clone();
        let outcome = std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    let mut env = production_env();
                    let fetcher = HttpFetcher::new(VERSION);
                    let mut smtp = LettreTransport;
                    let mut imap = RustImapTransport;
                    let mut pace = || std::thread::sleep(PACE);
                    let mut cx = ToolCx {
                        store: &store,
                        env: &mut env,
                        fetcher: &fetcher,
                        smtp: &mut smtp,
                        imap: &mut imap,
                        smtp_password: std::env::var(SMTP_PASS_ENV)
                            .ok()
                            .filter(|password| !password.is_empty()),
                        pace: &mut pace,
                    };
                    dispatch(&mut cx, &name, &args)
                })
                .join()
                .unwrap_or_else(|_| Err(Error::fault("the tool call panicked; nothing was saved")))
        });
        Ok(render(outcome))
    }
}
