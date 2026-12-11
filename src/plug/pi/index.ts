// pi reads no MCP config file, so this extension registers the agent-knowledge server itself. pi does not
// pass a server's instructions on either, so they go into the system prompt as one section.
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent';

// `agent-knowledge plug` writes its own path here, so pi never depends on the PATH it was started with.
const BIN = '{{AGENT_KNOWLEDGE_BIN}}';
const PROMPT_SECTION = 'agent_knowledge';

export default function agentKnowledge(pi: ExtensionAPI) {
  pi.registerMcpServer('agent-knowledge', {
    command: BIN,
    args: ['mcp'],
    exposure: 'direct',
    description: 'A memory bank of OKF concepts that syncs live with other agents: share, mount, read, write.',
  });

  let instructions: Promise<string> | null = null;
  pi.on('before_agent_start', async (event) => {
    // Only a good read is kept: after a failure, the next turn tries again.
    instructions ??= pi
      .exec(BIN, ['mcp', '--instructions'], { timeout: 10_000 })
      .then((res) => {
        if (res.code !== 0) throw new Error('agent-knowledge mcp --instructions failed');
        return res.stdout.trim();
      })
      .catch(() => {
        instructions = null;
        return '';
      });
    const text = await instructions;
    if (text) event.systemPromptOptions.sections[PROMPT_SECTION] = text;
  });
}
