# MCPU CLI

> **MCP Unified - Unlimit MCP servers with zero upfront tokens, and up to 90% token reduction**

MCPU is an MCP multiplexer (1:N) that manages all your MCP servers for multiple AI Assistants, with progressive discovery, parallel batch calls, code execution, and up to 90% token reduction.

```
Claude CLI/Desktop ─┐          ┌-> playwright
       Gemini CLI ──┤          ├-> filesystem
      Antigravity ──┼-> mcpu ──┼-> memory
           Cursor ──┤          ├-> tasks
      OpenAI Codex ─┘          └-> chroma
```

It can be used in two ways:

1. **As an MCP Server** (`mcpu-mcp`) - For clients with native MCP support (Claude Desktop, Cursor, etc.)
2. **Via CLI** (`mcpu-daemon` + `mcpu-remote`) - For AI agents with bash tool access (Claude Code, etc.)

## Why MCPU?

MCP tool schemas are verbose. A single server like Playwright requires ~11KB of schema data. With multiple servers, this adds up quickly and consumes valuable context window space. MCP servers can also return large inline responses that bloat tokens or even fail to send to the LLM. Additionally, native MCP tool calls execute sequentially even when requested in parallel, making cross-server operations slow.

MCPU addresses this by:

- **Progressive discovery and disclosure** - Servers and their tool schemas are revealed and connected only when needed
- **Compressing tool schemas** - Reduces schema size by up to 90% using a compact format designed for AI consumption
- **Multi-instance connections** - Create multiple connections to the same server for true parallel execution within a single server
- **Intercept** - Intercept large inline content and save them to disk
- **Exec** - Run JavaScript code to orchestrate tools, filter responses, and control what reaches the context window
- **True parallel execution** - The `batch` command enables real cross-server parallelism (see verification below)
- **CLI-first design** - Built for AI agents with bash tool access (Claude Code, etc.), not just MCP-native clients

### Parallel Execution Verification

```
# Native MCP - 3 servers with 6s, 7s, 8s sleep calls "in parallel"
sleep:  18:06:14 → 18:06:20 (6s)
sleep2: 18:06:20 → 18:06:27 (7s)  ← started after sleep finished
sleep3: 18:06:28 → 18:06:36 (8s)  ← started after sleep2 finished
Total: ~21 seconds (sequential)

# MCPU batch - same operations, truly parallel
All three started together, finished when slowest completed
Total: ~8 seconds (2.6x faster)
```

This makes MCPU essential for workflows that need to query multiple databases, fetch from multiple APIs, or run independent operations across different MCP servers simultaneously.

## Schema Compression Stats

```
% mcpu-stat

MCPU Schema Size Statistics

| Server     | Tools | MCP Native | MCPU Full | Δ Full | MCPU Compact | Δ Compact |
|------------|-------|------------|-----------|--------|--------------|-----------|
| chroma     |    13 |    11.3 KB |    8.3 KB |   -26% |       1.8 KB |      -84% |
| memory     |     9 |     8.3 KB |    2.1 KB |   -75% |       1.2 KB |      -86% |
| playwright |    22 |    11.1 KB |    7.4 KB |   -34% |       2.2 KB |      -80% |
| chrome-dev |    26 |    12.9 KB |    9.3 KB |   -28% |       3.5 KB |      -73% |
| context7   |     2 |     2.9 KB |    2.7 KB |    -9% |        833 B |      -72% |
| tasks      |    20 |    25.6 KB |    5.3 KB |   -79% |       2.2 KB |      -91% |
| atlassian  |    18 |    67.4 KB |   52.6 KB |   -22% |      11.8 KB |      -83% |
| glean      |     7 |    24.2 KB |   20.6 KB |   -15% |       1.9 KB |      -92% |
|------------|-------|------------|-----------|--------|--------------|-----------|
| TOTAL      |   117 |   163.8 KB |  108.2 KB |   -34% |      25.5 KB |      -84% |
```

## MCP Tool Schema

When used as an MCP server, MCPU exposes a single `mux` tool:

```yaml
name: mux
description: Route commands to MCP servers
# connName = "server" (default) or "server[connId]" (named instance)
commands:
  - ["servers", "pattern?"]                              # List servers
  - ["call", "connName", "tool"], {params}               # Call tool (auto-connects)
  - ["tools", "server"]                                  # Get tools summary
  - ["info", "server", "tool?"]                          # Get tool info
  - ["connect", "server"]                                # Default connection
  - ["connect", "server", "connId"]                      # Named connection
  - ["connect", "server", "--new"]                       # Auto-assign ID
  - ["disconnect", "connName"]                           # Disconnect
  - ["reconnect", "connName"]                            # Reconnect
  - ["setConfig", "server"], {extraArgs?, env?, timeout?}
  - ["batch"], {timeout?, resp_mode?}, batch={id:{argv,params}}
  - ["exec"], {file?, code?, timeout?}
  - ["connections"]                                      # List active
  - ["reload"]                                           # Reload config
```

### Batch Calls

Execute multiple calls in one request. Per-server serial, cross-server parallel:

```js
argv: ["batch"],
batch: {
  "01": { argv: ["call", "server1", "tool1"], params: {...} },
  "02": { argv: ["tools", "server2"] }
},
params: { timeout: 5000, resp_mode: "auto" }  // optional
```

Response modes: `auto` (threshold truncation), `full` (inline all), `summary` (brief+files), `refs` (files only).

### Multi-Instance Connections

Create multiple connections to the same server for true parallel execution within a single server:

```js
// Create named connections
["connect", "sleep"]           // Default connection: "sleep"
["connect", "sleep", "--new"]  // Auto-assign: "sleep[1]", "sleep[2]", ...
["connect", "sleep", "dev"]    // Named: "sleep[dev]"

// Use in batch for parallel execution on same server
argv: ["batch"],
batch: {
  "a": { argv: ["call", "sleep", "sleep"], params: { seconds: 2 } },
  "b": { argv: ["call", "sleep[1]", "sleep"], params: { seconds: 2 } },
  "c": { argv: ["call", "sleep[dev]", "sleep"], params: { seconds: 2 } }
}
// All 3 run in parallel, completing in ~2s instead of ~6s

// List and manage connections
["connections"]                 // Shows: sleep, sleep[1], sleep[dev]
["disconnect", "sleep[dev]"]    // Disconnect specific instance
["reconnect", "sleep[1]"]       // Reconnect specific instance
```

### Exec Command

Execute JavaScript code in an isolated worker with access to `mcpuMux()` for programmatic tool orchestration:

```js
argv: ["exec"],
params: {
  code: `
    const result = await mcpuMux({
      argv: ["call", "tasks", "tm"],
      params: { cmd: "list", type: "issue", proj: "myproj" }
    });
    return result.issues.filter(i => i.status === "open");
  `,
  timeout: 30000  // optional, default 30s
}
```

**Parameters:**
- `code` - Inline JavaScript code to execute
- `file` - Path to a JS file to execute (alternative to `code`)
- `timeout` - Execution timeout in ms (default: 30000)

**The `mcpuMux` function:**
```js
async function mcpuMux(options: {
  argv: string[];           // Command arguments
  params?: object;          // Tool parameters
  batch?: object;           // Batch calls
}): Promise<any>
```

**Use cases:**
- Filter/transform large responses before returning to context
- Chain multiple tool calls with conditional logic
- Aggregate data from multiple servers
- Implement retry logic or error handling

**Security:** Exec runs in an isolated worker process. To disable exec entirely, add to your config:
```json
{
  "execEnabled": false
}
```

## 📦 Installation

### Claude CLI

1. Install MCPU globally (or use npx):

```bash
npm install -g @mcpu/cli
```

2. Migrate your existing MCP servers from Claude Desktop, Claude CLI, Gemini CLI, Antigravity, Cursor, and/or Codex:

```bash
mcpu setup --dry-run  # Preview changes
mcpu setup            # Run migration (updates all detected configs)
```

3. Start Claude CLI and check `/context` to verify that `mcpu` is the only MCP server Claude connected.

4. Test by asking Claude to `list my mcp servers`

Something like this:

```
> list my mcp servers

⏺ mcpu - mux (MCP)(argv: ["servers"])
  ⎿ disconnected:
    - chroma - disconnected - Type: stdio - Command: uvx chroma-mcp --client-t
    ype persistent --data-dir ~/.local/share/chromadb - ENV: {"ANO
    … +13 lines (ctrl+o to expand)



⏺ You have 6 MCP servers configured (all disconnected):

  | Server     | Command                                    |
  |------------|--------------------------------------------|
  | chroma     | uvx chroma-mcp (persistent chromadb)       |
  | memory     | npx -y @modelcontextprotocol/server-memory |
  | playwright | npx playwright run-mcp-server              |
  | chrome-dev | npx -y chrome-devtools-mcp@latest          |
  | context7   | npx -y @upstash/context7-mcp@latest        |
  | tasks      | tasks-mcp                                  |

  To connect to a server, use connect <server>.
```

### Without Global Install (npx)

If you prefer not to install globally, you'll need to manually add MCPU to Claude CLI:

```bash
# Run setup with npx (migrates servers to ~/.config/mcpu/config.json)
npx @mcpu/cli setup --dry-run
npx @mcpu/cli setup

# Manually add MCPU to Claude CLI (since mcpu-mcp isn't globally available)
claude mcp add --scope=user mcpu -- npx --package=@mcpu/cli -c mcpu-mcp
```

**You don't need this, but in case Claude can't figure it out, add to your `CLAUDE.md`**:

```markdown
## MCP Servers

Use the MCPU `mux` tool to discover and use other MCP servers.
```

## 🤖 Bash CLI Mode

If you want to use MCPU in bash mode, tell Claude to set it up. Pick a prompt appropriate for your need:

- `AGENTS.md` and reference in `CLAUDE.md`

```
run `mcpu agent-guide` and follow the instructions
```

- Project `CLAUDE.md`

```
run `mcpu agent-guide` and follow the instructions to setup only my project CLAUDE.md
```

- User level `CLAUDE.md`

```
run `mcpu agent-guide` and follow the instructions to setup only my user CLAUDE.md
```

## Configuration

MCPU loads and merges configuration from multiple sources (highest priority first):

| Priority | Location                         | Scope             | Git    |
| -------- | -------------------------------- | ----------------- | ------ |
| 1        | `.config/mcpu/config.local.json` | Project (private) | Ignore |
| 2        | `.config/mcpu/config.json`       | Project (shared)  | Commit |
| 3        | `~/.config/mcpu/config.json`     | User (global)     | N/A    |

MCPU follows the [XDG Base Directory](https://specifications.freedesktop.org/basedir-spec/basedir-spec-latest.html) specification.

1. `--config <file>` - Explicit CLI flag (overrides all)
2. `.config/mcpu/config.local.json` - Project local (gitignored)
3. `.config/mcpu/config.json` - Project shared (committed)
4. `~/.config/mcpu/config.json` - User global

### Adding MCP Servers

Use `mcpu add` to easily add servers to any config:

```bash
# Add to project local config (default, gitignored)
mcpu add airtable --env AIRTABLE_API_KEY=xxx -- npx -y airtable-mcp-server

# Add to project shared config (committed to git)
mcpu add --scope project playwright -- npx -y @anthropic/mcp-playwright

# Add to user config (available in all projects)
mcpu add --scope user memory -- npx -y @modelcontextprotocol/server-memory

# Add HTTP/SSE server
mcpu add --transport http notion https://mcp.notion.com/mcp
```

### Config File Format

```json
{
  "filesystem": {
    "command": "npx",
    "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
  },
  "playwright": {
    "type": "http",
    "url": "http://localhost:9000/mcp"
  }
}
```

### Logins, Accounts and Profiles

Run `mcpu auth <server>` once to log in to a remote server with OAuth. Every session and assistant then shares that login.

To give one assistant a different login, such as a read-only one, name an account and a profile on the server:

```json
{
  "atlassian": {
    "url": "https://mcp.example.com/mcp",
    "profiles": {
      "codex": {
        "account": "ro",
        "oauth": { "clientId": "my-client", "scope": "read" }
      }
    }
  }
}
```

Log in once for that profile, then start the assistant's `mcpu-mcp` with it:

```bash
mcpu --profile codex auth atlassian
codex mcp add mcpu -- mcpu-mcp --profile codex
```

- `account` names a separate login. `oauth` is optional and replaces the server's whole `oauth` for that profile.
- Give each different `oauth` its own account. A saved login only works with the client it was made with.
- A server without the profile keeps its own login. A profile that no server has is an error.
- `account` can also sit on the server itself, to change its login for everyone. The name `default` means the shared login.
- `mcpu auth --list` shows every login. `mcpu auth --logout <server>` clears the account in use. Add `--account <name>` to clear another one.
- For `mcpu call`, put `--profile` before `call`. After it, `--profile` is an argument of the tool.
- `mcpu-daemon` has no `--profile`. It uses each server's own `account`.
- Profiles prevent mistakes. They are not a security boundary, because any program you run can read the saved logins.

### Auto-Save Large Responses

Large MCP tool responses can consume valuable context. MCPU can auto-save responses exceeding a threshold to files, returning a truncated preview with a file path for the agent to explore.

```json
{
  "autoSaveResponse": {
    "enabled": true,
    "thresholdSize": 10240,
    "dir": ".temp/mcpu-responses",
    "previewSize": 500
  },

  "playwright": {
    "command": "npx",
    "args": ["-y", "@anthropic/mcp-playwright"],
    "autoSaveResponse": {
      "enabled": false
    }
  },

  "chroma": {
    "command": "uvx",
    "args": ["chroma-mcp"],
    "autoSaveResponse": {
      "thresholdSize": 5120,
      "byTools": {
        "query_documents": { "thresholdSize": 1024 },
        "add_documents": { "enabled": false }
      }
    }
  }
}
```

**Settings (all optional):**

| Field           | Default                | Description                          |
| --------------- | ---------------------- | ------------------------------------ |
| `enabled`       | `true`                 | Enable/disable auto-save             |
| `thresholdSize` | `10240`                | Size in bytes to trigger save (10KB) |
| `dir`           | `.temp/mcpu-responses` | Directory for saved responses        |
| `previewSize`   | `500`                  | Characters to show in preview        |

**Hierarchy:** Settings merge from `global` ← `server` ← `byTools[tool]` (inner wins).

## MCPU Daemon

The daemon supports the Bash CLI mode by keeping MCP server connections alive.

```bash
# Start daemon (connections stay alive indefinitely by default)
mcpu-daemon &

# Start with auto-disconnect of idle connections
mcpu-daemon --auto-disconnect                    # 5 min default timeout
mcpu-daemon --auto-disconnect --idle-timeout 10  # 10 min timeout

# Use remote client
mcpu-remote -- servers
mcpu-remote -- tools
mcpu-remote -- call playwright browser_navigate --url=https://example.com

# YAML mode for complex parameters
mcpu-remote --stdin <<'EOF'
argv: [call, playwright, browser_fill_form]
params:
  fields:
    - name: Email
      ref: e11
      type: textbox
      value: user@example.com
EOF
```

**Daemon Options:**

- `--port <port>` - Port to listen on (default: OS assigned)
- `--ppid <pid>` - Parent process ID (daemon exits when parent dies)
- `--auto-disconnect` - Enable automatic disconnection of idle MCP connections
- `--idle-timeout <minutes>` - Idle timeout before disconnecting (default: 5)
- `--verbose` - Show detailed logging

## Direct Commands

You can use `mcpu` to run commands directly without starting the daemon or Claude CLI.

### `mcpu setup`

Migrate MCP servers from Claude Desktop, Claude CLI, Gemini CLI, and/or Cursor to MCPU. This automates the initial setup:

1. Discovers MCP servers from:
   - Claude Desktop: `~/Library/Application Support/Claude/claude_desktop_config.json`
   - Claude CLI: `~/.claude.json` (or `CLAUDE_CONFIG_DIR/settings.json`)
   - Gemini CLI: `~/.gemini/settings.json`
   - Cursor: `~/.cursor/mcp.json`
2. Reads project-level MCP configs (deduplicates, global wins over project)
3. Saves servers to `~/.config/mcpu/config.json`
4. Updates all detected configs to use only MCPU (creates `.mcpu.bak` backups)

```bash
# Preview what would be migrated
mcpu setup --dry-run

# Run migration (creates backups automatically)
mcpu setup

# Skip confirmation prompts
mcpu setup -y
```

**Options:**

- `--dry-run` - Show migration plan without making changes
- `-y, --yes` - Skip confirmation prompts

### `mcpu agent-guide`

Print bash tool usage guide for AI agents. Use this to set up MCPU instructions in your agent files.

### `mcpu add <name> [command]`

Add a new MCP server. See [Configuration](#configuration) for examples.

**Options:**

- `-t, --transport <type>` - Transport type: `stdio` (default), `http`, or `sse`
- `-s, --scope <scope>` - Config scope: `local` (default), `project`, or `user`
- `-e, --env <KEY=VALUE>` - Environment variable (can repeat)
- `--header <KEY=VALUE>` - HTTP header (can repeat)

### `mcpu add-json <name> <json>`

Add an MCP server with a JSON config string.

```bash
mcpu add-json myserver '{"command": "uvx", "args": ["some-mcp"], "env": {"API_KEY": "xxx"}}'
```

**Options:**

- `-s, --scope <scope>` - Config scope: `local` (default), `project`, or `user`

### `mcpu servers`

Lists configured MCP servers.

### `mcpu tools [servers...]`

Lists available tools.

```bash
mcpu tools                        # All tools from all servers
mcpu tools filesystem             # Tools from specific server
mcpu tools filesystem playwright  # Tools from multiple servers
mcpu tools --names                # Names only (no descriptions)
```

**Options:**

- `--names` - Show only tool names, no descriptions

A server that fails to connect or list tools is reported as `<server>: error: <message>` (an `errors` array in `--json`). The other servers are still listed, and the exit code is 1.

### `mcpu info <server> <tools...>`

Shows tool details. Use `--raw` for complete schema.

```bash
mcpu info filesystem read_file           # Human-readable
mcpu info --raw filesystem read_file     # Complete schema (YAML)
mcpu info --raw --json filesystem tool   # Complete schema (JSON)
```

### `mcpu call <server> <tool> [args]`

Executes a tool. By default, unwraps MCP response to show just the content.

```bash
# Default: unwrapped text content
mcpu call chroma chroma_list_collections
# Output: documents\nembeddings\ntutorials...

# Full MCP response structure
mcpu call --json chroma chroma_list_collections
mcpu call --yaml chroma chroma_list_collections
mcpu call --raw chroma chroma_list_collections

# Pass tool arguments: --key=value, --key value, or a bare --flag (true)
mcpu call filesystem read_file --path=/etc/hosts
mcpu call filesystem read_file --path /etc/hosts
mcpu call server tool --count:number=5 --items:object='["a","b"]'

# Arguments as YAML or JSON on stdin; --key flags override stdin keys
mcpu call filesystem read_file --stdin <<< 'path: /etc/hosts'
mcpu call filesystem read_file --stdin <<< '{"path": "/etc/hosts"}'
```

**Tool arguments:**

- A value is sent exactly as typed, unless the tool schema or a `:type` suffix (`number`, `integer`, `boolean`, `array`, `object`) says to convert it.
- A key is sent as typed. A dashed key like `--my-key` becomes `myKey` only when the schema has `myKey` and not `my-key`.

**Response unwrapping:**

- Default: Extracts text from MCP response content array (matches Claude CLI behavior)
- `--json/--yaml/--raw`: Returns complete MCP response structure with all metadata
- Follows [MCP specification](https://spec.modelcontextprotocol.io/) for response handling

### `mcpu exec`

Executes JavaScript in an isolated worker with access to `mcpuMux()`.

```bash
mcpu exec --file ./script.js
mcpu exec --code 'return await mcpuMux({ argv: ["servers"] })'
mcpu exec --code 'return "ok"' --timeout 5000
```

**Options:**

- `--file <file>` - Path to a JavaScript file to execute
- `--code <code>` - Inline JavaScript to execute
- `--timeout <ms>` - Execution timeout in milliseconds (default: `30000`)

## Other File Locations

### Cache Files:

- `$XDG_CACHE_HOME/mcpu/` - Tool schema cache (defaults to `~/.cache/mcpu/`)
- 24-hour TTL, use `--no-cache` to force refresh

### Daemon Files:

- `$XDG_DATA_HOME/mcpu/daemon.<ppid>-<pid>.json` - Daemon port/PID info (defaults to `~/.local/share/mcpu/`)
- `$XDG_DATA_HOME/mcpu/logs/daemon.<ppid>-<pid>.log` - Daemon log file (JSON format, always written)
- PID files auto-cleaned when daemon stops

### Log Files:

MCPU uses [pino](https://github.com/pinojs/pino) for structured JSON logging:

- `$XDG_DATA_HOME/mcpu/logs/mcpu-mcp-<ppid>-<pid>.log` - MCP server mode logs (defaults to `~/.local/share/mcpu/logs/`)
- `$XDG_DATA_HOME/mcpu/logs/daemon-<ppid>-<pid>.log` - Daemon mode logs

**Log events:**
- `mcpu_start` - When mcpu-mcp starts (includes transport, port, config count)
- `mcpu_shutdown` - When mcpu-mcp shuts down
- `server_spawn` - When a downstream MCP server is spawned
- `server_disconnect` - When a downstream MCP server disconnects
- `server_error` - When a server error occurs

**Example log entry:**
```json
{
  "level": "info",
  "time": 1765783881253,
  "pid": 12119,
  "hostname": "machine.local",
  "event": "mcpu_start",
  "server": "mcpu-mcp",
  "transport": "stdio",
  "configCount": 17
}
```

**Viewing logs:**
```bash
# List all logs
ls -lh ~/.local/share/mcpu/logs/

# View a log file (JSON lines format)
cat ~/.local/share/mcpu/logs/mcpu-mcp-*.log | jq .

# Pretty-print with pino-pretty (if installed)
cat ~/.local/share/mcpu/logs/mcpu-mcp-*.log | npx pino-pretty

# Tail logs in real-time
tail -f ~/.local/share/mcpu/logs/mcpu-mcp-*.log | npx pino-pretty

# Filter by event type
grep '"event":"server_spawn"' ~/.local/share/mcpu/logs/*.log | jq .

# Filter by log level
grep '"level":"error"' ~/.local/share/mcpu/logs/*.log | jq .
```

## Global Options

- `--json` / `--yaml` / `--raw` - Output format
  - For `call` command: Returns full MCP response structure instead of unwrapped content
  - For `info` command: Returns complete raw schema with all metadata
- `--config <file>` - Use specific config file
- `--profile <name>` - Use the server logins listed under this profile (also on `mcpu-mcp`)
- `--verbose` - Detailed logging
- `--no-cache` - Skip cache

## License

MIT
