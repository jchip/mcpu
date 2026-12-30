/**
 * MCPU MCP Server - Exposes MCPU functionality via MCP protocol
 *
 * This allows AI agents to discover and use MCP servers through MCPU
 * using the standard MCP protocol over stdio.
 */

import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { StreamableHTTPServerTransport } from "@modelcontextprotocol/sdk/server/streamableHttp.js";
import { RootsListChangedNotificationSchema } from "@modelcontextprotocol/sdk/types.js";
import express from "express";
import type { Server as HttpServer } from "node:http";
import { z } from "zod";
import { coreExecute } from "../core/core.ts";
import { reloadConfigsIfChanged } from "../core/executor.ts";
import { ConnectionPool } from "../daemon/connection-pool.ts";
import { ConfigDiscovery } from "../config.ts";
import { VERSION } from "../version.ts";
import type { MCPServerConfig } from "../types.ts";
import type { CommandResult } from "../types/result.ts";
import { formatMcpResponse, autoSaveResponse } from "../formatters.ts";
import { getErrorMessage } from "../utils/error.ts";
import { createLogger, logMcpuStart, logMcpuShutdown } from "../logging.ts";
import type pino from "pino";

export type TransportType = "stdio" | "http";

export interface McpuMcpServerOptions {
  config?: string;
  profile?: string;
  verbose?: boolean;
  autoDisconnect?: boolean;
  idleTimeoutMs?: number;
  transport?: TransportType;
  port?: number;
  endpoint?: string;
}

export class McpuMcpServer {
  private server: McpServer;
  private pool: ConnectionPool;
  private configs: Map<string, MCPServerConfig>;
  private configDiscovery: ConfigDiscovery | undefined;
  private options: McpuMcpServerOptions;
  private httpServer?: HttpServer;
  private logger: pino.Logger;
  private projectDir: string | undefined; // Project directory from MCP client or roots
  private cwd: string; // Current working directory
  private roots: string[] = []; // Roots from MCP client (file:// URIs converted to paths)

  constructor(options: McpuMcpServerOptions = {}) {
    this.options = options;
    this.logger = createLogger('mcpu-mcp', process.ppid, process.pid);
    this.cwd = process.cwd(); // Initialize to process cwd
    this.pool = new ConnectionPool({
      autoDisconnect: options.autoDisconnect,
      idleTimeoutMs: options.idleTimeoutMs,
      service: 'mcpu-mcp',
      ppid: process.ppid,
      pid: process.pid,
      roots: this.roots, // Pass initial roots (empty array initially)
    });
    this.configs = new Map();

    this.server = this.createServer();
  }

  /**
   * Create an McpServer with handlers and tools registered.
   * HTTP mode needs one per request since the SDK rejects reusing stateless transports.
   */
  private createServer(): McpServer {
    const server = new McpServer({
      name: "mcpu-mcp",
      version: VERSION,
    });
    this.setupInitializeHandler(server);
    this.registerTools(server);
    return server;
  }

  /**
   * Log to stderr (stdout is reserved for MCP protocol)
   */
  private log(message: string, data?: Record<string, any>): void {
    if (this.options.verbose) {
      const output = data ? `${message} ${JSON.stringify(data)}` : message;
      console.error(`[mcpu-mcp] ${output}`);
    }
  }

  /**
   * Setup handler to capture roots from MCP initialize request
   */
  private setupInitializeHandler(server: McpServer): void {
    // Hook into the initialized event to fetch roots from the client
    server.server.oninitialized = async () => {
      this.log("Client initialized");

      // Check if client supports roots
      const clientCapabilities = server.server.getClientCapabilities();
      if (clientCapabilities?.roots) {
        this.log("Client supports roots, fetching...");
        try {
          await this.updateRootsFromClient(server);
        } catch (error) {
          // Client might not support roots or error occurred
          this.log(`Failed to fetch roots: ${getErrorMessage(error)}`);
        }
      } else {
        this.log("Client does not support roots capability");
      }
    };

    // Handle roots/list_changed notifications
    server.server.setNotificationHandler(
      RootsListChangedNotificationSchema,
      async () => {
        this.log("Roots changed notification received");
        try {
          await this.updateRootsFromClient(server);
        } catch (error) {
          this.log(`Failed to update roots: ${getErrorMessage(error)}`);
        }
      }
    );

    this.log("Initialize handler setup complete");
  }

  /**
   * Fetch and update roots from the MCP client
   */
  private async updateRootsFromClient(server: McpServer): Promise<void> {
    const rootsResult = await server.server.listRoots();
    if (rootsResult.roots && rootsResult.roots.length > 0) {
      // Convert file:// URIs to file paths
      this.roots = rootsResult.roots.map((root: any) => {
        const uri = root.uri;
        if (uri.startsWith('file://')) {
          // Remove file:// prefix and decode URI components
          return decodeURIComponent(uri.substring(7));
        }
        return uri;
      });

      // Update ConnectionPool with new roots so they're forwarded to managed servers
      this.pool.updateRoots(this.roots);

      // Use first root as default projectDir if not already set
      if (!this.projectDir && this.roots.length > 0) {
        this.projectDir = this.roots[0];
        this.log(`Set default projectDir from roots: ${this.projectDir}`);
      }

      this.log(`Captured ${this.roots.length} roots from client`, { roots: this.roots });
    }
  }

  /**
   * Format raw result from call commands
   * If result contains rawResult in meta, format it according to auto-save config
   */
  private async formatRawResult(
    result: CommandResult,
    cwd?: string
  ): Promise<CommandResult> {
    // Only format if there's a rawResult from a call command
    if (!result.meta?.rawResult || !this.configDiscovery) {
      return result;
    }

    const { server, tool, result: mcpResult } = result.meta.rawResult;
    const workingDir = cwd || process.cwd();

    // Get auto-save config for this server/tool
    const autoSaveConfig = this.configDiscovery.getAutoSaveConfig(server, tool);

    let output: string;
    if (autoSaveConfig.enabled) {
      const autoSaveResult = await autoSaveResponse(
        mcpResult,
        server,
        tool,
        autoSaveConfig,
        workingDir
      );
      output = autoSaveResult.output;
    } else {
      output = formatMcpResponse(mcpResult);
    }

    // Return formatted result (remove rawResult from meta since it's been processed)
    const { rawResult, ...restMeta } = result.meta;
    return {
      ...result,
      output,
      meta: Object.keys(restMeta).length > 0 ? restMeta : undefined,
    };
  }

  /**
   * Register the mux tool
   */
  private registerTools(server: McpServer): void {

    // Tool description with examples for clarity
    // connName = "server" (default) or "server[connId]" (named instance)
    const toolDescription = `Route commands to MCP servers.

Commands: argv=[cmd, ...args], params={}
- List servers: ["servers", "pattern?"]
- Call tool: ["call", "server or connName", "tool"], {arg1:"...", ...} (auto-connects server if needed)
- Get usage: ["usage", "server"] (recommended first)
- Get tool info: ["info", "server", "tool?"]
- Get tools compact summary: ["tools", "server"]
- Connect: ["connect", "server", "optional --new or connId"] (with ID, connName will be "server[connId]")
- Disconnect: ["disconnect", "connName"]
- Reconnect: ["reconnect", "connName"] (shortcut for disconnect + connect)
- Set config: ["setConfig", "server"], {extraArgs?:[], env?:{}, requestTimeout?:ms}
- Auth: ["auth", "server"]  # Detect auth requirements and run OAuth flow if needed
- Auth status: ["auth", "--list"]; log out: ["auth", "--logout", "server"]
- Batch: ["batch"], {timeout?:ms, resp_mode?:auto|full|summary|refs}, batch={id:{argv,params}}
- Exec JS: ["exec"], {file?:string, code?:string, timeout?:ms}
  - API: mcpuMux({argv,params}):Promise<any>
- List connections: ["connections"]
- Reload config: ["reload"]
`;

    server.tool(
      "mux",
      toolDescription,
      {
        argv: z.array(z.string()),
        params: z.record(z.any()).optional(),
        batch: z.record(z.any()).optional(),
        cwd: z.string().optional(),
        projectDir: z.string().optional(),
      },
      async ({ argv, params, batch, cwd, projectDir }) => {
        // Pick up config file edits (stat only unless a file changed)
        if (this.configDiscovery) {
          await reloadConfigsIfChanged(this.configs, this.configDiscovery, this.pool);
        }

        // Handle status command internally
        if (argv[0] === "status") {
          const status = {
            version: VERSION,
            transport: this.options.transport || "stdio",
            process: {
              pid: process.pid,
              ppid: process.ppid,
              cwd: process.cwd(),
              uptime: Math.round(process.uptime()),
            },
            roots: {
              captured: this.roots,
              count: this.roots.length,
              defaultProjectDir: this.projectDir,
            },
            effectiveDefaults: {
              cwd: cwd || this.cwd,
              projectDir: projectDir || this.projectDir,
            },
            config: {
              configFile: this.options.config,
              profile: this.options.profile,
              serversConfigured: this.configs.size,
              serverNames: Array.from(this.configs.keys()),
              autoDisconnect: this.options.autoDisconnect,
              idleTimeoutMs: this.options.idleTimeoutMs,
            },
            connections: {
              active: this.pool.listConnections().length,
              list: this.pool.listConnections().map(({ connection, ...info }) => info),
            },
          };

          return {
            content: [
              {
                type: "text" as const,
                text: JSON.stringify(status, null, 2),
              },
            ],
          };
        }

        // Use stored projectDir from roots if not explicitly provided
        const effectiveProjectDir = projectDir || this.projectDir;
        const effectiveCwd = cwd || this.cwd;

        this.log("Executing command", {
          argv,
          params,
          batch,
          cwd: effectiveCwd,
          projectDir: effectiveProjectDir,
          fromRoots: !projectDir && !!this.projectDir
        });

        try {
          const rawResult = await coreExecute({
            argv,
            params,
            batch: batch as
              | Record<
                  string,
                  { argv: string[]; params?: Record<string, unknown> }
                >
              | undefined,
            cwd: effectiveCwd,
            projectDir: effectiveProjectDir,
            connectionPool: this.pool,
            configs: this.configs,
            configDiscovery: this.configDiscovery,
          });

          // Format raw result from call commands
          const result = await this.formatRawResult(rawResult, effectiveCwd);

          this.log("Command result", {
            success: result.success,
            exitCode: result.exitCode,
          });

          return {
            content: [
              {
                type: "text" as const,
                text: result.output || result.error || "",
              },
            ],
            isError: !result.success,
          };
        } catch (error) {
          this.log("Command error", { error: getErrorMessage(error) });
          return {
            content: [
              {
                type: "text" as const,
                text: `Error: ${error.message || String(error)}`,
              },
            ],
            isError: true,
          };
        }
      }
    );
  }

  /**
   * Start the MCP server
   */
  async start(): Promise<void> {
    // Load configurations
    const discovery = new ConfigDiscovery({
      configFile: this.options.config,
      profile: this.options.profile,
      verbose: this.options.verbose,
    });
    this.configs = await discovery.loadConfigs();
    this.configDiscovery = discovery;

    this.log("Loaded configs", { servers: Array.from(this.configs.keys()) });

    const transportType = this.options.transport || "stdio";

    if (transportType === "http") {
      await this.startHttpServer();
    } else {
      // Connect via stdio transport
      const transport = new StdioServerTransport();
      await this.server.connect(transport);
      this.log("MCP server started (stdio)");

      // Log startup to file
      logMcpuStart(
        this.logger,
        "stdio",
        undefined,
        undefined,
        this.configs.size
      );
    }
  }

  /**
   * Start HTTP server with StreamableHTTPServerTransport
   */
  private async startHttpServer(): Promise<void> {
    const port = this.options.port || 3000;
    const endpoint = this.options.endpoint || "/mcp";

    // Set up Express
    const app = express();
    app.use(express.json());

    app.post(endpoint, async (req, res) => {
      try {
        // Stateless mode: fresh server and transport per request
        const server = this.createServer();
        const transport = new StreamableHTTPServerTransport({
          sessionIdGenerator: undefined,
        });
        res.on("close", () => {
          transport.close();
          server.close();
        });
        await server.connect(transport);
        await transport.handleRequest(req, res, req.body);
      } catch (error) {
        this.log("HTTP request error", { error: getErrorMessage(error) });
        if (!res.headersSent) {
          res.status(500).json({
            jsonrpc: "2.0",
            error: { code: -32603, message: "Internal server error" },
            id: null,
          });
        }
      }
    });

    // Method not allowed for GET/DELETE
    app.get(endpoint, (_req, res) => {
      res.status(405).json({
        jsonrpc: "2.0",
        error: { code: -32000, message: "Method not allowed" },
        id: null,
      });
    });

    app.delete(endpoint, (_req, res) => {
      res.status(405).json({
        jsonrpc: "2.0",
        error: { code: -32000, message: "Method not allowed" },
        id: null,
      });
    });

    // Start server
    this.httpServer = app.listen(port, () => {
      this.log(`MCP server started (http://localhost:${port}${endpoint})`);
      // Also log to stderr so user can see the URL
      console.error(
        `[mcpu-mcp] Listening on http://localhost:${port}${endpoint}`
      );

      // Log startup to file
      logMcpuStart(
        this.logger,
        "http",
        port,
        endpoint,
        this.configs.size
      );
    });
  }

  /**
   * Shutdown the server and cleanup connections
   */
  async shutdown(): Promise<void> {
    this.log("Shutting down");

    let shutdownError: string | undefined;

    // Close HTTP server if running
    if (this.httpServer) {
      await new Promise<void>((resolve) => {
        this.httpServer!.close(() => resolve());
      });
      this.log("HTTP server closed");
    }

    try {
      await this.pool.shutdown();
    } catch (error) {
      const errorMsg = getErrorMessage(error);
      shutdownError = errorMsg;
      this.log("Error during pool shutdown", { error: errorMsg });
    }

    this.log("Shutdown complete");

    // Log shutdown to file
    logMcpuShutdown(this.logger, shutdownError);
  }
}
