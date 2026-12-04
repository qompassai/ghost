//! The MCP face: an rmcp `ServerHandler` over the shared
//! dispatch core, following the fleet's phlow pattern
//! (SPEC.md §4.5). Era posture (D-113): modern only —
//! `supported_protocol_versions` pins 2026-07-28, so
//! `server/discover` advertises exactly one version and the
//! SDK validates every request's `_meta` against it.
//!
//! The domain core is synchronous and single-owner; a mutex
//! preserves that contract under the SDK's concurrent
//! dispatch (the same shape phlow's handler uses). Tool
//! execution failures return as `isError` results; only
//! dispatch refusals (unknown tool, schema-invalid
//! arguments) become protocol errors (SPEC.md §4.1).

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, DiscoverResult,
    ErrorCode, ErrorData, Implementation, ListToolsResult, MetaObject, PaginatedRequestParams,
    ProtocolVersion, RequestMetaObject, ServerCapabilities, ServerConfig as RmcpServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::transport::async_rw::AsyncRwTransport;
use rmcp::{RoleServer, ServerHandler, ServiceExt};
use serde_json::{Map, Value};

use ghost_api::TOOLS;

use crate::dispatch::{CallOutcome, Daemon};

/// Freshness hint for cacheable modern results (the tool
/// catalog is a compile-time constant).
const CACHE_TTL_MS: u64 = 3_600_000;

/// The rmcp handler over the shared daemon core.
pub struct GhostHandler {
    daemon: Arc<Mutex<Daemon>>,
}

impl GhostHandler {
    /// Wraps the daemon core for SDK serving.
    #[must_use]
    pub fn new(daemon: Arc<Mutex<Daemon>>) -> Self {
        Self { daemon }
    }
}

/// The `_meta` every modern result carries: this server's
/// identity.
fn server_info_meta() -> MetaObject {
    let mut meta = MetaObject::new();
    meta.insert(
        "io.modelcontextprotocol/serverInfo".to_owned(),
        serde_json::json!({"name": "ghostd", "version": env!("CARGO_PKG_VERSION")}),
    );
    meta
}

/// The caller's identity from a request's `_meta`
/// clientInfo: audit colour, never authority.
fn caller_name(meta: &RequestMetaObject) -> Option<String> {
    meta.client_info().map(|info| info.name)
}

/// The served tool list, generated from the ghost-api
/// taxonomy so the wire surface cannot drift from the
/// program document.
#[must_use]
pub fn rmcp_tools() -> Vec<Tool> {
    TOOLS
        .iter()
        .map(|tool| {
            let schema: Map<String, Value> = serde_json::from_str(tool.input_schema_json)
                .expect("taxonomy schemas are valid JSON by construction");
            let mut wire = Tool::new(tool.name, tool.summary, Arc::new(schema));
            wire.annotations = Some(
                ToolAnnotations::new()
                    .read_only(tool.read_only_hint)
                    .destructive(tool.destructive_hint)
                    .idempotent(tool.idempotent_hint)
                    .open_world(false),
            );
            wire
        })
        .collect()
}

impl ServerHandler for GhostHandler {
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        Cow::Borrowed(&[ProtocolVersion::V_2026_07_28])
    }

    fn get_info(&self) -> RmcpServerConfig {
        RmcpServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("ghostd", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "Ghost host control plane: observe freely; actions require an \
                 out-of-band operator approval or an Owner autonomy window.",
            )
    }

    async fn discover(
        &self,
        _context: RequestContext<RoleServer>,
    ) -> Result<DiscoverResult, ErrorData> {
        let result = DiscoverResult::from_server_info(
            self.supported_protocol_versions().into_owned(),
            self.get_info(),
        )
        .with_ttl_ms(CACHE_TTL_MS)
        .with_cache_scope(rmcp::model::CacheScope::Public);
        Ok(result)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut result = ListToolsResult::with_all_items(rmcp_tools());
        result.ttl_ms = Some(CACHE_TTL_MS);
        result.cache_scope = Some(rmcp::model::CacheScope::Public);
        result.meta = Some(server_info_meta());
        Ok(result)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request
            .arguments
            .map(Value::Object)
            .unwrap_or_else(|| serde_json::json!({}));
        let caller = caller_name(&context.meta).unwrap_or_else(|| "anonymous".to_owned());
        let outcome = {
            let mut daemon = self
                .daemon
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            daemon.call_tool(&request.name, &args, &caller, crate::now_unix())
        };
        match outcome {
            CallOutcome::Refusal { code, message } => {
                Err(ErrorData::new(ErrorCode(code), message, None))
            }
            CallOutcome::Result { payload, is_error } => {
                let structured: Option<Value> = serde_json::from_str(&payload).ok();
                let mut result = if is_error {
                    CallToolResult::error(vec![ContentBlock::text(payload)])
                } else {
                    CallToolResult::success(vec![ContentBlock::text(payload)])
                };
                result.structured_content = structured;
                result.meta = Some(server_info_meta());
                Ok(CallToolResponse::Complete(result))
            }
        }
    }
}

/// Serves the MCP face over stdio until EOF. Stdio is the
/// local channel: the production network bind waits on the
/// PQ VPN interface facts (SPEC OD-1) and is refused by
/// `--serve-net` until they land.
///
/// # Errors
/// Returns a description of the transport failure.
pub fn serve_stdio(daemon: Arc<Mutex<Daemon>>) -> Result<(), String> {
    let handler = GhostHandler::new(daemon);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("tokio runtime: {e}"))?;
    runtime.block_on(async move {
        let transport = AsyncRwTransport::new_server(tokio::io::stdin(), tokio::io::stdout());
        match handler.serve(transport).await {
            Ok(running) => running
                .waiting()
                .await
                .map(|_| ())
                .map_err(|e| format!("serve: {e}")),
            Err(rmcp::service::ServerInitializeError::ConnectionClosed(_)) => Ok(()),
            Err(e) => Err(format!("serve: {e}")),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_tools_match_the_taxonomy() {
        let wire = rmcp_tools();
        assert_eq!(wire.len(), TOOLS.len());
        for (wire_tool, spec) in wire.iter().zip(TOOLS.iter()) {
            assert_eq!(wire_tool.name, spec.name);
            assert_eq!(wire_tool.description.as_deref(), Some(spec.summary));
            let annotations = wire_tool
                .annotations
                .as_ref()
                .expect("annotations from birth");
            let wire_hints = serde_json::to_value(annotations).expect("annotations serialize");
            assert_eq!(wire_hints["readOnlyHint"], spec.read_only_hint);
            assert_eq!(wire_hints["destructiveHint"], spec.destructive_hint);
            assert_eq!(wire_hints["idempotentHint"], spec.idempotent_hint);
            assert_eq!(wire_hints["openWorldHint"], false);
            let schema = Value::Object((*wire_tool.input_schema).clone());
            assert_eq!(
                schema,
                serde_json::from_str::<Value>(spec.input_schema_json).unwrap(),
                "{}",
                spec.name
            );
        }
    }
}
