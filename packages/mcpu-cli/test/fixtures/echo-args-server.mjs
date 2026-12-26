// Stdio MCP server whose `echo` tool returns the arguments it was called with
// and whose `fail` tool returns an isError result.
import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { ListToolsRequestSchema, CallToolRequestSchema } from '@modelcontextprotocol/sdk/types.js';

const server = new Server({ name: 'echo', version: '1.0.0' }, { capabilities: { tools: {} } });
server.setRequestHandler(ListToolsRequestSchema, async () => ({
  tools: [{
    name: 'echo',
    inputSchema: {
      type: 'object',
      properties: {
        text: { type: 'string' }, n: { type: 'number' }, flag: { type: 'boolean' },
        tags: { type: 'array', items: { type: 'string' } }, obj: { type: 'object' },
        camelName: { type: 'string' },
      },
    },
  }, {
    name: 'fail',
    inputSchema: { type: 'object', properties: {} },
  }],
}));
server.setRequestHandler(CallToolRequestSchema, async (req) => {
  if (req.params.name === 'fail') {
    return { isError: true, content: [{ type: 'text', text: 'something went wrong' }] };
  }
  return { content: [{ type: 'text', text: JSON.stringify(req.params.arguments ?? {}) }] };
});
await server.connect(new StdioServerTransport());
