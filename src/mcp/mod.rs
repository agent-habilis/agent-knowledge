//! `agent-knowledge mcp`: the MCP server over stdio. Each tool runs its work from `tools` on a blocking
//! thread, and a failure is an error result, never a protocol error.

mod intro;
mod tools;

use std::path::PathBuf;

use anyhow::Result;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, PromptMessage, Role, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::transport::stdio;
use rmcp::{
    RoleServer, ServerHandler, ServiceExt, prompt, prompt_handler, prompt_router, tool, tool_handler, tool_router,
};

pub use intro::instructions;
use tools::{Env, InitArgs, InitPromptArgs, LintArgs, ReadArgs, SearchArgs, WriteArgs};

/// The MCP server of one session.
#[derive(Clone)]
pub struct Server {
    env: Env,
    instructions: String,
}

impl Server {
    /// `cwd` is the folder that `search`, `read`, and `lint` use without a `dir`; `home` bounds the walk
    /// up. The instructions list the bases found at `cwd` now.
    pub fn new(cwd: Option<PathBuf>, home: Option<PathBuf>) -> Self {
        let env = Env { cwd, home };
        let instructions = instructions(&env.bases_at_cwd());
        Self { env, instructions }
    }

    /// Run `work` on a blocking thread, and turn its outcome into a tool result.
    async fn run(&self, work: impl FnOnce(&Env) -> Result<String> + Send + 'static) -> CallToolResult {
        let env = self.env.clone();
        let outcome = tokio::task::spawn_blocking(move || work(&env)).await;
        match outcome.map_err(anyhow::Error::from).and_then(|result| result) {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            // An error can quote a file, so it is one line too.
            Err(error) => CallToolResult::error(vec![ContentBlock::text(crate::text::line(&format!("{error:#}")))]),
        }
    }
}

#[tool_router]
impl Server {
    #[tool(
        description = "Make a folder a knowledge base: create what is missing, keep what exists. Use only when the user wants a knowledge base here and there is none."
    )]
    async fn init(&self, Parameters(args): Parameters<InitArgs>) -> CallToolResult {
        self.run(move |env| tools::init(env, &args)).await
    }

    #[tool(
        description = "Search the project knowledge base. Use before starting work, and whenever a past decision, trap, or convention could apply."
    )]
    async fn search(&self, Parameters(args): Parameters<SearchArgs>) -> CallToolResult {
        self.run(move |env| tools::search(env, &args)).await
    }

    #[tool(
        description = "Read a note by its path, or the index when no path is given. Use to open a search hit, and to get the revision that an update needs."
    )]
    async fn read(&self, Parameters(args): Parameters<ReadArgs>) -> CallToolResult {
        self.run(move |env| tools::read(env, &args)).await
    }

    #[tool(
        description = "Create or update one note. Use whenever you learn something new or meet a situation that may be useful to look up later. You may also edit the files directly, then run lint."
    )]
    async fn write(
        &self,
        Parameters(args): Parameters<WriteArgs>,
        context: RequestContext<RoleServer>,
    ) -> CallToolResult {
        let client = context.client_info().and_then(|client| tools::actor(&client.name, &client.version));
        self.run(move |env| tools::write(env, args, client)).await
    }

    #[tool(
        description = "Check a knowledge base against OKF. Use after you edit its files directly; fix=true rewrites stale indexes."
    )]
    async fn lint(&self, Parameters(args): Parameters<LintArgs>) -> CallToolResult {
        self.run(move |env| tools::lint(env, &args)).await
    }
}

#[prompt_router]
impl Server {
    #[prompt(name = "init", description = "Set up a knowledge base in a folder.")]
    async fn init_prompt(&self, Parameters(args): Parameters<InitPromptArgs>) -> Vec<PromptMessage> {
        let dir = args.dir.map_or_else(|| "the root of the current worktree".to_owned(), |dir| format!("`{dir}`"));
        let text = format!(
            "Set up a knowledge base in {dir}. Call the init tool with that folder as an absolute `dir`, with a one-line title and description of the project. Then show me what it created and its notes."
        );
        vec![PromptMessage::new(Role::User, ContentBlock::text(text))]
    }
}

#[tool_handler]
#[prompt_handler]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut config = ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_prompts().build());
        config.server_info = Implementation::new("agent-knowledge", env!("CARGO_PKG_VERSION"));
        config.instructions = Some(self.instructions.clone());
        config
    }
}

/// The tools, in the order of the plan.
const TOOLS: [&str; 5] = ["init", "search", "read", "write", "lint"];

/// The name of every tool, for the harnesses that grant each one by name.
pub fn tool_names() -> Vec<String> {
    TOOLS.map(str::to_owned).to_vec()
}

/// Serve MCP on stdin and stdout until the client goes.
pub async fn run(cwd: Option<PathBuf>, home: Option<PathBuf>) -> Result<()> {
    let server = tokio::task::spawn_blocking(move || Server::new(cwd, home)).await?;
    server.serve(stdio()).await?.waiting().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use rmcp::model::{CallToolRequestParams, GetPromptRequestParams};

    use super::*;

    #[test]
    fn the_named_tools_are_the_ones_the_server_has() {
        let mut names = tool_names();
        names.sort();
        let served: Vec<String> =
            Server::tool_router().list_all().into_iter().map(|tool| tool.name.into_owned()).collect();
        assert_eq!(names, served);
    }

    #[tokio::test]
    async fn serves_tools_prompt_and_instructions_to_a_client() {
        let dir = tempfile::tempdir().unwrap();
        let server = Server::new(Some(dir.path().to_path_buf()), None);
        let (near, far) = tokio::io::duplex(1 << 16);
        let serving = tokio::spawn(async move { server.serve(far).await.unwrap().waiting().await });
        let client = ().serve(near).await.unwrap();

        let info = client.peer_info().unwrap();
        assert!(info.instructions.as_deref().unwrap().starts_with(crate::agents_md::TRIGGERS.trim()));
        assert_eq!(client.list_all_tools().await.unwrap().len(), 5);
        let prompts = client.list_all_prompts().await.unwrap();
        assert_eq!(prompts.iter().map(|prompt| prompt.name.as_str()).collect::<Vec<_>>(), ["init"]);
        let prompt = client.get_prompt(GetPromptRequestParams::new("init")).await.unwrap();
        assert_eq!(prompt.messages.len(), 1);

        let relative = serde_json::json!({ "dir": "relative" });
        let params = CallToolRequestParams::new("init").with_arguments(relative.as_object().unwrap().clone());
        let failed = client.call_tool(params).await.expect("a tool failure is a result, not a protocol error");
        assert_eq!(failed.is_error, Some(true));

        let misspelled = serde_json::json!({ "dir": dir.path(), "titel": "x" });
        let params = CallToolRequestParams::new("init").with_arguments(misspelled.as_object().unwrap().clone());
        let refused = match client.call_tool(params).await {
            Ok(result) => format!("{result:?}"),
            Err(error) => error.to_string(),
        };
        assert!(refused.contains("unknown field `titel`"), "{refused}");
        assert!(!dir.path().join(".agent-knowledge.toml").exists());

        let absolute = serde_json::json!({ "dir": dir.path() });
        let params = CallToolRequestParams::new("init").with_arguments(absolute.as_object().unwrap().clone());
        let made = client.call_tool(params).await.unwrap();
        assert_ne!(made.is_error, Some(true), "{made:?}");
        assert!(dir.path().join(".agent-knowledge.toml").is_file());

        let note = dir.path().join("knowledge/a.md");
        let write = |extra: serde_json::Value| {
            let mut arguments = serde_json::json!({
                "dir": dir.path(), "path": "a.md", "type": "Note", "title": "A",
                "description": "a", "body": "first", "by": "tester/1",
            });
            arguments.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            CallToolRequestParams::new("write").with_arguments(arguments.as_object().unwrap().clone())
        };
        client.call_tool(write(serde_json::json!({}))).await.unwrap();
        let before = std::fs::read_to_string(&note).unwrap();
        for extra in [
            serde_json::json!({ "revison": "0", "body": "second" }),
            serde_json::json!({ "statuss": "stable", "body": "second" }),
            serde_json::json!({ "sources": [{ "resource": "x", "titel": "y" }] }),
        ] {
            let refused = client.call_tool(write(extra.clone())).await.unwrap();
            assert_eq!(refused.is_error, Some(true), "{extra}");
            assert!(format!("{refused:?}").contains("unknown field"), "{refused:?}");
            assert_eq!(std::fs::read_to_string(&note).unwrap(), before, "{extra}");
        }

        client.cancel().await.unwrap();
        serving.await.unwrap().unwrap();
    }
}
