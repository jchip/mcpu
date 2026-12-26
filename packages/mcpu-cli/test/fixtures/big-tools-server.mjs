// Stdio MCP server whose tool list is over 64 KB, for the piped-output test.
import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { ListToolsRequestSchema } from '@modelcontextprotocol/sdk/types.js';

const server = new Server({ name: 'big', version: '1.0.0' }, { capabilities: { tools: {} } });
server.setRequestHandler(ListToolsRequestSchema, async () => ({
  tools: [{ name: 'big', description: 'x'.repeat(100_000) + 'END', inputSchema: { type: 'object' } }],
}));
await server.connect(new StdioServerTransport());
