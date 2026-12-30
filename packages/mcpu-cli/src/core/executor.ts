import { stringify as stringifyYaml } from 'yaml';
import { ConfigDiscovery, normalizeAccount } from '../config.ts';
import { MCPClient, type MCPConnection } from '../client.ts';
import { SchemaCache, schemaCacheName } from '../cache.ts';
import type { CommandResult } from '../types/result.ts';
import type { Tool } from '@modelcontextprotocol/sdk/types.js';
import { type ConnectionPool, getConnectionKey, parseConnectionKey } from '../daemon/connection-pool.ts';
import { ExecutionContext } from './context.ts';
import { formatToolInfo, formatToolInfoCompact, abbreviateType, LEGEND_HEADER, TYPES_LINE, collectEnums, formatEnumLegend, extractEnumOrRange, formatParamType } from '../formatters.ts';
import { isHttpConfig, isStdioConfig, isUrlConfig, isWebSocketConfig, type CollapseOptionalsConfig } from '../types.ts';
import { fuzzyMatch } from '../utils/fuzzy.ts';
import { getErrorMessage } from '../utils/error.ts';
import { resolveContextConfig, injectContext, type ContextValues } from '../utils/context-injection.ts';
import { getOAuthSecretsPath, loadOAuthData } from '../oauth-store.ts';
import { getAuthStatus, logout, type AuthStatus } from '../auth.ts';
import { recordActivity } from '../daemon/activity.ts';

/**
 * Core command executor - shared logic for CLI and daemon
 */

/**
 * Extract default value from description
 */
function extractDefault(propSchema: any): string | null {
  if (propSchema.description) {
    const defaultMatch = propSchema.description.match(/\(default:?\s*([^)]+)\)/i);
    if (defaultMatch) {
      return defaultMatch[1].trim();
    }
  }
  return null;
}

/**
 * Extract brief argument summary from tool schema
 * Format: "required_params, optional_params?"
 * @param tool - The tool to extract args from
 * @param description - Tool description to check for existing arg docs
 * @param forceParams - If true, skip the check for args already in description
 * @param enumRefs - Optional map of enum values to reference names
 * @param skipComplexCheck - If true, always show full params (for servers with few tools)
 */
interface CollapseContext {
  config?: CollapseOptionalsConfig;
  toolCount: number;
}

function formatBriefArgs(tool: Tool, description?: string, forceParams?: boolean, enumRefs?: Map<string, string>, collapse?: CollapseContext): string {
  if (!tool.inputSchema || typeof tool.inputSchema !== 'object') {
    return '';
  }

  const schema = tool.inputSchema as any;
  const properties = schema.properties || {};
  const required = new Set(schema.required || []);

  const paramCount = Object.keys(properties).length;

  // If no parameters, return empty
  if (paramCount === 0) {
    return '';
  }

  // If description is multi-line, check if it already documents the args
  // Skip this check if forceParams is true (user explicitly requested --params from CLI)
  if (!forceParams && description && description.includes('\n')) {
    const allArgNames = Object.keys(properties);
    // If description mentions most of the args (at least 75%), skip our ARGS: section
    const mentionedCount = allArgNames.filter(argName => description.includes(argName)).length;
    if (allArgNames.length > 0 && mentionedCount / allArgNames.length >= 0.75) {
      return '';
    }
  }

  const requiredArgs: string[] = [];
  const optionalArgs: string[] = [];

  for (const [name, prop] of Object.entries(properties)) {
    const propSchema = prop as any;

    // Use shared formatParamType with depth=1 for tools (no object refs needed at depth=1)
    let typeStr = formatParamType(propSchema, enumRefs, undefined, 1);

    // Extract default value if present (not in schema default)
    if (propSchema.default === undefined) {
      const defaultVal = extractDefault(propSchema);
      if (defaultVal) {
        typeStr = `${typeStr}=${defaultVal}`;
      }
    } else {
      const defVal = typeof propSchema.default === 'string'
        ? propSchema.default
        : JSON.stringify(propSchema.default);
      typeStr = `${typeStr}=${defVal}`;
    }

    // Build parameter string: name type (no ? for required, ? for optional)
    const argStr = `${name} ${typeStr}`;

    if (required.has(name)) {
      requiredArgs.push(argStr);
    } else {
      optionalArgs.push(`${name}? ${typeStr}`);
    }
  }

  // Build full params string: required first, then optional
  const allArgs = [...requiredArgs, ...optionalArgs];
  const fullParamsStr = allArgs.join(', ');
  const requiredParamsStr = requiredArgs.join(', ');

  // Check if collapsing is enabled via config
  // Default: never collapse (show all params)
  const config = collapse?.config;
  const toolCount = collapse?.toolCount ?? 0;

  // Only collapse if config is set and thresholds are met
  let shouldCollapse = false;
  if (config) {
    const minOptionals = config.minOptionals;
    const minTools = config.minTools;

    // Both conditions must be met when both are specified
    // Otherwise just the one that is specified
    if (minOptionals !== undefined && minTools !== undefined) {
      shouldCollapse = optionalArgs.length >= minOptionals && toolCount >= minTools;
    } else if (minOptionals !== undefined) {
      shouldCollapse = optionalArgs.length >= minOptionals;
    } else if (minTools !== undefined) {
      shouldCollapse = toolCount >= minTools;
    }
  }

  if (shouldCollapse && optionalArgs.length > 0) {
    // Collapse: show only required params with optional count indicator
    if (requiredArgs.length === 0) {
      return ` - ARGS: (+${optionalArgs.length} optional)`;
    } else {
      return ` - ARGS: ${requiredParamsStr} (+${optionalArgs.length} optional)`;
    }
  }

  // Show all params
  return ` - ARGS: ${fullParamsStr}`;
}

// Track servers where tools listing has been shown (explicitly or via error)
const toolsShownForServer = new Set<string>();

/**
 * Mark that tools have been shown for a server
 */
export function markToolsShown(serverName: string): void {
  toolsShownForServer.add(serverName);
}

/**
 * Check if tools have been shown for a server
 */
export function hasToolsBeenShown(serverName: string): boolean {
  return toolsShownForServer.has(serverName);
}

/**
 * Format usage information for inclusion in error messages
 * Returns empty string if tools already shown for this server
 * Marks server as "tools shown" when returning usage
 * Uses the same logic as the usage command to determine format
 */
function formatToolsForError(tools: Tool[], serverName: string, collapseConfig?: CollapseOptionalsConfig): string {
  if (toolsShownForServer.has(serverName)) {
    return '';
  }

  // Mark as shown
  toolsShownForServer.add(serverName);

  // Determine usage mode from tool descriptions (same logic as usage command)
  let usageMode: 'tools' | 'info' | 'infoc' = 'tools';
  for (const tool of tools) {
    if (tool.description) {
      const match = tool.description.match(/MCPU usage:\s*(infoc|tools|info)/i);
      if (match) {
        usageMode = match[1].toLowerCase() as 'tools' | 'info' | 'infoc';
        break;
      }
    }
  }

  const enumRefs = collectEnums(tools);
  const enumLegend = formatEnumLegend(enumRefs);

  let output = `\n\n`;

  // Header with legend
  output += `${LEGEND_HEADER}\n${TYPES_LINE}`;
  if (enumLegend) {
    output += '\n' + enumLegend;
  }
  output += '\n\n';

  // Server header
  output += `# MCP Server: ${serverName}\n\n`;

  // Format tools based on usage mode
  if (usageMode === 'info') {
    output += tools.map(t => formatToolInfo(t, enumRefs)).join('');
  } else if (usageMode === 'infoc') {
    output += tools.map(t => formatToolInfoCompact(t, enumRefs)).join('');
  } else {
    // tools mode - compact one-line format
    const collapse: CollapseContext = { config: collapseConfig, toolCount: tools.length };
    for (const tool of tools) {
      const description = (tool.description || 'No description').split('\n')[0].trim();
      const briefArgs = formatBriefArgs(tool, description, true, enumRefs, collapse);
      output += `- ${tool.name} - ${description}${briefArgs}\n`;
    }
  }

  return output;
}

export interface ExecuteOptions {
  json?: boolean;
  yaml?: boolean;
  raw?: boolean;  // Output raw/complete schema without processing
  config?: string;
  profile?: string;  // Selects the logins of the servers that list this profile
  verbose?: boolean;
  noCache?: boolean;
  stdin?: boolean;
  connectionPool?: ConnectionPool;  // Optional connection pool for persistent connections
  cwd?: string;  // Client's working directory for resolving paths
  projectDir?: string;  // Project directory from MCP client
  context?: ExecutionContext;  // Execution context (preferred over individual options)
  configs?: Map<string, any>;  // Runtime config map from daemon (mutable)
  configDiscovery?: ConfigDiscovery;  // Config discovery instance
}

export interface ServersCommandArgs {
  pattern?: string;
  tools?: 'names' | 'desc';
  details?: boolean;  // Show command, env, and other config details
}

export interface ToolsCommandArgs {
  servers?: string[];
  /** Show only tool names, no descriptions */
  names?: boolean;
  /** Show full multi-line descriptions instead of first line only */
  fullDesc?: boolean;
  /** Show argument information (use --no-args to hide) */
  showArgs?: boolean;
  /** Source of args option - 'cli' means user explicitly set it */
  showArgsSource?: string;
}

export interface InfoCommandArgs {
  server: string;
  tools?: string[];
}

export interface UsageCommandArgs {
  server: string;
  tool?: string;
}

export interface CallCommandArgs {
  server: string;
  tool: string;
  args: string[];
  stdinData?: string;
  restart?: boolean;
  connId?: string;  // --conn-id option for specific connection instance
}

export interface ConfigCommandArgs {
  server: string;
  setConfig?: Record<string, any>;  // {extraArgs?:[], env?:{}, requestTimeout?:ms}
}

export interface SchemaCommandArgs {
  server: string;
  tools: string[];
}

export interface ConnectCommandArgs {
  server: string;
  connId?: string;    // User-provided connection ID
  newConn?: boolean;  // --new flag for auto-assign
}

export interface DisconnectCommandArgs {
  server: string;
  connId?: string;
}

export interface ReconnectCommandArgs {
  server: string;
  connId?: string;
}

export interface ConnectionsCommandArgs {
  // No args needed
}

export interface ReloadCommandArgs {
  // No args needed
}

export interface AuthCommandArgs {
  server?: string;
  list?: boolean;
  logout?: boolean;
  account?: string;  // Account to log out of (default: the one the config uses)
}

/**
 * Format data as JSON or YAML based on context
 */
function formatOutput(data: any, ctx: ExecutionContext): string {
  if (ctx.yaml) {
    return stringifyYaml(data);
  }
  // Compact JSON for AI context efficiency (~40% smaller than pretty-printed)
  return JSON.stringify(data);
}

/**
 * Get or create execution context from options
 */
function getContext(options: ExecuteOptions): ExecutionContext {
  if (options.context) {
    return options.context;
  }
  return new ExecutionContext({
    cwd: options.cwd,
    verbose: options.verbose,
    json: options.json,
    yaml: options.yaml,
    raw: options.raw,
    configFile: options.config,
    profile: options.profile,
    noCache: options.noCache,
  });
}

/**
 * Helper to get MCP connection - uses pool if available, otherwise creates ephemeral
 */
async function getConnection(
  serverName: string,
  config: any,
  client: MCPClient,
  pool?: ConnectionPool,
  connId?: string
): Promise<{ connection: MCPConnection; isPersistent: boolean; connectionId?: number }> {
  if (pool) {
    const info = await pool.getConnection(serverName, config, connId);
    return { connection: info.connection, isPersistent: true, connectionId: info.id };
  } else {
    let connection: MCPConnection;
    try {
      connection = await client.connect(serverName, config);
    } catch (error) {
      recordActivity({ type: 'error', server: serverName, message: getErrorMessage(error) });
      throw error;
    }
    recordActivity({ type: 'connect', server: serverName });
    return { connection, isPersistent: false };
  }
}

/**
 * Execute the 'servers' command
 */
export async function executeServersCommand(
  args: ServersCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  try {
    const ctx = getContext(options);
    const discovery = new ConfigDiscovery({
      configFile: ctx.configFile,
      profile: ctx.profile,
      verbose: ctx.verbose,
    });

    const allConfigs = await discovery.loadConfigs(ctx.cwd);
    const pool = options.connectionPool;
    const cache = new SchemaCache();

    // Filter configs by pattern if provided
    let configs = allConfigs;
    if (args.pattern) {
      configs = new Map(
        Array.from(allConfigs.entries()).filter(([name, config]) => {
          // Match server name
          if (fuzzyMatch(name, args.pattern!)) return true;

          // Match command for stdio configs
          if (isStdioConfig(config)) {
            const fullCommand = [config.command, ...(config.args || [])].join(' ');
            if (fuzzyMatch(fullCommand, args.pattern!)) return true;
          }

          // Match URL for http configs
          if (isUrlConfig(config)) {
            if (fuzzyMatch(config.url, args.pattern!)) return true;
          }

          return false;
        })
      );
    }

    // Get server info from active connections and cache
    interface ServerInfo {
      connected: boolean;
      toolNames?: string[];
      fromCache?: boolean;
    }
    const serverInfos = new Map<string, ServerInfo>();

    // First, check active connections
    if (pool) {
      const activeConnections = pool.listConnections();

      for (const connInfo of activeConnections) {
        try {
          const conn = pool.getRawConnection(connInfo.server);
          if (conn) {
            const client = new MCPClient();
            const tools = await client.listTools(conn);
            serverInfos.set(connInfo.server, {
              connected: true,
              toolNames: tools.map(t => t.name),
            });
          }
        } catch (error) {
          // Ignore errors from getting connection info
        }
      }
    }

    // Then, check cache for disconnected servers
    for (const [name, config] of configs.entries()) {
      if (!serverInfos.has(name)) {
        // Not connected - check cache
        const cachedTools = await cache.get(schemaCacheName(name, config), config.cacheTTL);
        if (cachedTools) {
          serverInfos.set(name, {
            connected: false,
            toolNames: cachedTools.map(t => t.name),
            fromCache: true,
          });
        } else {
          serverInfos.set(name, {
            connected: false,
          });
        }
      }
    }

    if (ctx.json || ctx.yaml) {
      const servers = Array.from(configs.entries()).map(([name, config]) => {
        const info = serverInfos.get(name);
        return {
          name,
          connected: info?.connected ?? false,
          tools: info?.toolNames,
          fromCache: info?.fromCache,
          ...(args.details ? config : {}),
        };
      });

      const output = formatOutput({
        servers,
        total: servers.length,
      }, ctx);

      return {
        success: true,
        output,
        exitCode: 0,
      };
    } else {
      let output = '';

      if (configs.size === 0 && allConfigs.size > 0) {
        output += `No servers match "${args.pattern}" (${allConfigs.size} configured).\n`;
      } else if (configs.size === 0) {
        output += 'No MCP servers configured.\n\n';
        output += 'Configure servers in one of these locations:\n';
        output += '  - .config/mcpu/config.local.json (local project config, gitignored)\n';
        output += '  - ~/.config/mcpu/config.json (user config)\n';
      } else {
        // Group servers by connection status
        const connected: Array<{ name: string; config: any; info: ServerInfo }> = [];
        const disconnected: Array<{ name: string; config: any; info: ServerInfo }> = [];

        for (const [name, config] of configs.entries()) {
          const info = serverInfos.get(name) || { connected: false };
          if (info.connected) {
            connected.push({ name, config, info });
          } else {
            disconnected.push({ name, config, info });
          }
        }

        // Format helper for config details
        const formatDetails = (config: any): string => {
          let details = '';
          if (isUrlConfig(config)) {
            const url = new URL(config.url);
            const isWs = isWebSocketConfig(config) || url.protocol === 'ws:' || url.protocol === 'wss:';
            details += `  Type: ${isWs ? 'websocket' : 'http'}, URL: ${config.url}\n`;
          } else if (isStdioConfig(config)) {
            const cmdParts = [config.command, ...(config.args || [])];
            details += `  Type: stdio, Command: ${cmdParts.join(' ')}\n`;
            if (config.env && Object.keys(config.env).length > 0) {
              details += `  ENV: ${JSON.stringify(config.env)}\n`;
            }
          }
          if (config.cacheTTL !== undefined) {
            details += `  Cache TTL: ${config.cacheTTL} min\n`;
          }
          if (config.requestTimeout !== undefined) {
            details += `  Request Timeout: ${config.requestTimeout} ms\n`;
          }
          return details;
        };

        // Format server entry
        const formatServer = (name: string, config: any, info: ServerInfo): string => {
          let line = `- ${name}`;

          // Tool names
          if (info.toolNames && info.toolNames.length > 0) {
            line += ` - tools: ${info.toolNames.join(' ')}`;
          }

          line += '\n';

          // Details if requested
          if (args.details) {
            line += formatDetails(config);
          }

          return line;
        };

        if (connected.length > 0) {
          output += 'connected:\n';
          for (const { name, config, info } of connected) {
            output += formatServer(name, config, info);
          }
          output += '\n';
        }

        if (disconnected.length > 0) {
          output += 'disconnected:\n';
          for (const { name, config, info } of disconnected) {
            output += formatServer(name, config, info);
          }
        }

        output += `\nTotal: ${configs.size} server${configs.size === 1 ? '' : 's'} (${connected.length} connected, ${disconnected.length} disconnected)\n`;
      }

      return {
        success: true,
        output,
        exitCode: 0,
      };
    }
  } catch (error) {
    return {
      success: false,
      error: getErrorMessage(error),
      exitCode: 1,
    };
  }
}

/**
 * Execute the 'tools' command
 */
export async function executeToolsCommand(
  args: ToolsCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  try {
    const discovery = new ConfigDiscovery({
      configFile: options.config,
      profile: options.profile,
      verbose: options.verbose,
    });

    const configs = await discovery.loadConfigs(options.cwd);
    const client = new MCPClient();
    const cache = new SchemaCache();

    if (configs.size === 0) {
      return {
        success: false,
        error: 'No MCP servers configured. Run `mcpu servers` for configuration help.',
        exitCode: 1,
      };
    }

    // Determine which servers to query
    let serversToQuery = configs;
    if (args.servers && args.servers.length > 0) {
      serversToQuery = new Map();
      for (const serverName of args.servers) {
        const config = configs.get(serverName);
        if (!config) {
          return {
            success: false,
            error: `Server "${serverName}" not found. Available servers: ${Array.from(configs.keys()).join(', ')}`,
            exitCode: 1,
          };
        }
        serversToQuery.set(serverName, config);
      }
    }

    // Collect tools from servers
    const allTools: Array<{ server: string; tool: Tool }> = [];
    const cachedServers: string[] = [];
    const errors: Array<{ server: string; error: string }> = [];
    const pool = options.connectionPool;

    for (const [serverName, config] of serversToQuery.entries()) {
      try {
        let tools: Tool[] | null = null;
        let fromCache = false;

        if (!options.noCache) {
          const cacheResult = await cache.getWithExpiry(schemaCacheName(serverName, config), config.cacheTTL);
          if (cacheResult) {
            if (cacheResult.expired) {
              // TTL expired - force sync refresh if we have a pool connection
              if (pool) {
                await pool.refreshCacheSync(serverName);
                tools = await cache.get(schemaCacheName(serverName, config), config.cacheTTL);
              }
              // If no pool or refresh failed, fall through to fetch fresh
            } else {
              // Cache valid
              tools = cacheResult.tools;
              fromCache = true;
            }
          }
        }

        if (!tools) {
          tools = await client.withConnection(serverName, config, async (conn) => {
            return await client.listTools(conn);
          });
          await cache.set(schemaCacheName(serverName, config), tools);
        }

        if (fromCache) {
          cachedServers.push(serverName);
        }

        // Mark that tools have been shown for this server
        markToolsShown(serverName);

        for (const tool of tools) {
          allTools.push({ server: serverName, tool });
        }
      } catch (error) {
        errors.push({ server: serverName, error: getErrorMessage(error) });
      }
    }

    const errorLines = errors.map(e => `${e.server}: error: ${e.error}`).join('\n');
    // Every requested server failed: report it as a plain error.
    if (errors.length > 0 && errors.length === serversToQuery.size) {
      return { success: false, error: errorLines, exitCode: 1 };
    }
    // Some failed: still list the rest, but exit non-zero.
    const exitCode = errors.length > 0 ? 1 : 0;
    const okServers = serversToQuery.size - errors.length;

    const ctx = getContext(options);

    const meta = cachedServers.length > 0
      ? { fromCache: true, cachedServers }
      : undefined;

    if (ctx.json || ctx.yaml) {
      const output = formatOutput({
        tools: allTools.map(({ server, tool }) => ({
          server,
          name: tool.name,
          description: tool.description,
        })),
        total: allTools.length,
        servers: okServers,
        ...(cachedServers.length > 0 && { cachedServers }),
        ...(errors.length > 0 && { errors }),
      }, ctx);

      return {
        success: true,
        output,
        exitCode,
        meta,
      };
    } else {
      // Only show "All Available Tools" header if querying multiple servers
      let output = serversToQuery.size > 1 ? 'All Available Tools:\n\n' : '';

      if (allTools.length === 0) {
        output += 'No tools available\n';
      } else {
        const toolsByServer = new Map<string, Tool[]>();
        for (const { server, tool } of allTools) {
          if (!toolsByServer.has(server)) {
            toolsByServer.set(server, []);
          }
          toolsByServer.get(server)!.push(tool);
        }

        // Add legend header if not in names-only mode
        if (!args.names) {
          output += `${LEGEND_HEADER}\n${TYPES_LINE}\n\n`;
        }

        for (const [server, tools] of toolsByServer.entries()) {
          output += `MCP server: ${server}\n`;

          // Collect enum references for this server's tools
          const enumRefs = args.names ? new Map() : collectEnums(tools);

          // Add enum legend under server header if there are any
          if (!args.names && enumRefs.size > 0) {
            for (const [enumValue, ref] of enumRefs.entries()) {
              output += `${ref}: ${enumValue}\n`;
            }
          }

          const collapseConfig = discovery.getCollapseOptionals();
          const collapse: CollapseContext = { config: collapseConfig, toolCount: tools.length };
          for (const tool of tools) {
            if (args.names) {
              output += `- ${tool.name}\n`;
            } else {
              // Show first line by default, full description if --full-desc
              const description = args.fullDesc === true
                ? (tool.description || 'No description')
                : (tool.description || 'No description').split('\n')[0].trim();
              // --no-args sets showArgs to false
              // forceArgs=true when user explicitly set --args from CLI
              const forceArgs = args.showArgsSource === 'cli';
              const briefArgs = args.showArgs === false ? '' : formatBriefArgs(tool, description, forceArgs, enumRefs, collapse);
              output += `- ${tool.name} - ${description}${briefArgs}\n`;
            }
          }
          output += '\n';
        }
      }

      if (errorLines) {
        output += `${errorLines}\n`;
      }

      output += `\nTotal: ${allTools.length} tools across ${okServers} servers`;
      if (errors.length > 0) {
        output += `, ${errors.length} failed`;
      }
      if (cachedServers.length > 0) {
        output += ` (cached: ${cachedServers.join(', ')})`;
      }
      output += '\n';

      return {
        success: true,
        output,
        exitCode,
        meta,
      };
    }
  } catch (error) {
    return {
      success: false,
      error: getErrorMessage(error),
      exitCode: 1,
    };
  }
}

/**
 * Execute the 'info' command
 */
export async function executeInfoCommand(
  args: InfoCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  try {
    const discovery = new ConfigDiscovery({
      configFile: options.config,
      profile: options.profile,
      verbose: options.verbose,
    });

    const configs = await discovery.loadConfigs(options.cwd);
    const config = configs.get(args.server);

    if (!config) {
      return {
        success: false,
        error: `Server "${args.server}" not found. Available servers: ${Array.from(configs.keys()).join(', ')}`,
        exitCode: 1,
      };
    }

    const client = new MCPClient();
    const cache = new SchemaCache();
    const pool = options.connectionPool;

    let availableTools: Tool[] | null = null;
    let fromCache = false;

    if (!options.noCache) {
      const cacheResult = await cache.getWithExpiry(schemaCacheName(args.server, config), config.cacheTTL);
      if (cacheResult) {
        if (cacheResult.expired) {
          // TTL expired - force sync refresh if we have a pool connection
          if (pool) {
            await pool.refreshCacheSync(args.server);
            availableTools = await cache.get(schemaCacheName(args.server, config), config.cacheTTL);
          }
          // If no pool or refresh failed, fall through to fetch fresh
        } else {
          // Cache valid
          availableTools = cacheResult.tools;
          fromCache = true;
        }
      }
    }

    if (!availableTools) {
      availableTools = await client.withConnection(args.server, config, async (conn) => {
        return await client.listTools(conn);
      });
      await cache.set(schemaCacheName(args.server, config), availableTools);
    }

    const meta = fromCache
      ? { fromCache: true, cachedServers: [args.server] }
      : undefined;

    // If no tools specified, show all tools
    const toolsToShow = args.tools && args.tools.length > 0
      ? args.tools
      : availableTools.map(t => t.name);

    // Collect tools first to validate all exist
    const toolsForInfo: Tool[] = [];
    for (const toolName of toolsToShow) {
      const tool = availableTools.find(t => t.name === toolName);
      if (!tool) {
        return {
          success: false,
          error: `Tool "${toolName}" not found on server "${args.server}". Available tools: ${availableTools.map(t => t.name).join(', ')}`,
          exitCode: 1,
        };
      }
      toolsForInfo.push(tool);
    }

    const ctx = getContext(options);

    // --yaml or --raw flags imply structured output with complete tool object
    if (ctx.json || ctx.yaml || options.raw) {
      // If --raw is used without explicit format, default to JSON (native MCP format)
      const outputCtx = options.raw && !ctx.json && !ctx.yaml
        ? new ExecutionContext({ cwd: ctx.cwd, verbose: ctx.verbose, json: true, yaml: false, raw: ctx.raw, configFile: ctx.configFile, profile: ctx.profile, noCache: ctx.noCache })
        : ctx;

      const outputData = toolsForInfo.length === 1 ? toolsForInfo[0] : toolsForInfo;
      // Include cache status in structured output
      const wrappedOutput = fromCache
        ? { ...outputData, _meta: { fromCache: true } }
        : outputData;

      return {
        success: true,
        output: formatOutput(wrappedOutput, outputCtx),
        exitCode: 0,
        meta,
      };
    } else {
      // Text output: collect enums and build header/body/footer
      const enumRefs = collectEnums(toolsForInfo);
      const enumLegend = formatEnumLegend(enumRefs);

      // Header: # Legend section with types and enums
      let header = `${LEGEND_HEADER}\n${TYPES_LINE}`;
      if (enumLegend) {
        header += '\n' + enumLegend;
      }
      header += '\n\n';

      // Server header
      header += `# MCP Server: ${args.server}\n\n`;

      // Body: formatted tools
      const body = toolsForInfo.map(t => formatToolInfo(t, enumRefs)).join('');

      // Footer: cache status
      const footer = fromCache ? '(from cache)\n' : '';

      return {
        success: true,
        output: header + body + footer,
        exitCode: 0,
        meta,
      };
    }
  } catch (error) {
    return {
      success: false,
      error: getErrorMessage(error),
      exitCode: 1,
    };
  }
}

/**
 * Schema type of a property; for a type list or anyOf/oneOf, the first non-null type.
 */
function getSchemaType(propSchema: any): string | undefined {
  if (!propSchema) return undefined;
  const types = Array.isArray(propSchema.type)
    ? propSchema.type
    : propSchema.type
      ? [propSchema.type]
      : (propSchema.anyOf || propSchema.oneOf || []).map((s: any) => s?.type);
  return types.find((t: unknown) => typeof t === 'string' && t !== 'null');
}

/**
 * Parse CLI arguments into tool parameters.
 * Accepts --key=value, --key value, and a bare --key (true), with an optional :type suffix.
 */
function parseArgs(args: string[], schema?: any): Record<string, any> {
  const result: Record<string, any> = {};
  const properties = schema?.properties || {};

  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (!arg.startsWith('--')) continue;

    // s flag: a value may span lines (Markdown bodies, code).
    const match = arg.match(/^--([^=:]+)(?::([^=]+))?(?:=(.*))?$/s);
    if (!match) continue;

    let [, key, explicitType, value] = match;
    if (value === undefined && i + 1 < args.length && !args[i + 1].startsWith('--')) {
      value = args[++i];
    }

    // Send the key as typed, or its camelCase form when only that is in the schema.
    if (!(key in properties)) {
      const camel = key.replace(/-([a-z0-9])/g, (_, c) => c.toUpperCase());
      if (camel in properties) key = camel;
    }

    if (value === undefined) {
      result[key] = true;
      continue;
    }

    const type = explicitType || getSchemaType(properties[key]);

    let convertedValue: any = value;

    if (type === 'number' || type === 'integer') {
      convertedValue = Number(value);
      if (value.trim() === '' || isNaN(convertedValue)) {
        throw new Error(`Invalid number value for ${key}: ${value}`);
      }
    } else if (type === 'boolean') {
      convertedValue = value === 'true' || value === 'yes' || value === '1';
    } else if (type === 'array' || type === 'object') {
      // Try to parse as JSON first for arrays/objects
      try {
        convertedValue = JSON.parse(value);
      } catch {
        // If JSON parse fails and it's an array, fall back to comma-separated
        if (type === 'array') {
          convertedValue = value.split(',').map(v => v.trim());
        } else {
          convertedValue = value;
        }
      }
    } else {
      convertedValue = value;
    }

    result[key] = convertedValue;
  }

  return result;
}

/**
 * Execute the 'infoc' command - show tools with full description and compact ARGS
 */
async function executeInfoCompactCommand(
  serverName: string,
  options: ExecuteOptions
): Promise<CommandResult> {
  try {
    const discovery = new ConfigDiscovery({
      configFile: options.config,
      profile: options.profile,
      verbose: options.verbose,
    });

    const configs = await discovery.loadConfigs(options.cwd);
    const config = configs.get(serverName);

    if (!config) {
      return {
        success: false,
        error: `Server "${serverName}" not found. Available servers: ${Array.from(configs.keys()).join(', ')}`,
        exitCode: 1,
      };
    }

    const client = new MCPClient();
    const cache = new SchemaCache();
    const pool = options.connectionPool;

    let availableTools: Tool[] | null = null;
    let fromCache = false;

    if (!options.noCache) {
      const cacheResult = await cache.getWithExpiry(schemaCacheName(serverName, config), config.cacheTTL);
      if (cacheResult) {
        if (cacheResult.expired) {
          // TTL expired - force sync refresh if we have a pool connection
          if (pool) {
            await pool.refreshCacheSync(serverName);
            availableTools = await cache.get(schemaCacheName(serverName, config), config.cacheTTL);
          }
          // If no pool or refresh failed, fall through to fetch fresh
        } else {
          // Cache valid
          availableTools = cacheResult.tools;
          fromCache = true;
        }
      }
    }

    if (!availableTools) {
      availableTools = await client.withConnection(serverName, config, async (conn) => {
        return await client.listTools(conn);
      });
      await cache.set(schemaCacheName(serverName, config), availableTools);
    }

    const ctx = getContext(options);

    // JSON/YAML output - same as info command
    if (ctx.json || ctx.yaml) {
      const outputData = availableTools;
      const wrappedOutput = fromCache
        ? { tools: outputData, _meta: { fromCache: true } }
        : { tools: outputData };

      return {
        success: true,
        output: formatOutput(wrappedOutput, ctx),
        exitCode: 0,
        meta: fromCache ? { fromCache: true, cachedServers: [serverName] } : undefined,
      };
    } else {
      // Text output: format with legend and compact tool info
      const enumRefs = collectEnums(availableTools);
      const enumLegend = formatEnumLegend(enumRefs);

      // Header: # Legend section with types and enums
      let header = `${LEGEND_HEADER}\n${TYPES_LINE}`;
      if (enumLegend) {
        header += '\n' + enumLegend;
      }
      header += '\n\n';

      // Server header
      header += `# MCP Server: ${serverName}\n\n`;

      // Body: formatted tools in compact mode
      const body = availableTools.map(t => formatToolInfoCompact(t, enumRefs)).join('');

      // Footer: cache status
      const footer = fromCache ? '\n(from cache)\n' : '';

      return {
        success: true,
        output: header + body + footer,
        exitCode: 0,
        meta: fromCache ? { fromCache: true, cachedServers: [serverName] } : undefined,
      };
    }
  } catch (error) {
    return {
      success: false,
      error: getErrorMessage(error),
      exitCode: 1,
    };
  }
}

/**
 * Execute the 'usage' command - delegates to either 'tools' or 'info' based on arguments
 */
export async function executeUsageCommand(
  args: UsageCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  try {
    // Load config to check server's usage preference
    const discovery = new ConfigDiscovery({
      configFile: options.config,
      profile: options.profile,
      verbose: options.verbose,
    });
    const configs = await discovery.loadConfigs(options.cwd);
    const config = configs.get(args.server);

    if (!config) {
      return {
        success: false,
        error: `Server "${args.server}" not found. Available servers: ${Array.from(configs.keys()).join(', ')}`,
        exitCode: 1,
      };
    }

    // Determine which command to use
    // If tool is specified, use 'info'
    if (args.tool) {
      // Delegate to info command
      return executeInfoCommand(
        {
          server: args.server,
          tools: [args.tool],
        },
        options
      );
    }

    // Determine usage mode from config or tool descriptions
    let usageMode: 'tools' | 'info' | 'infoc' = config.usage || 'tools';

    // If no config set, check tool descriptions for MCPU usage hint
    if (!config.usage) {
      try {
        const client = new MCPClient();
        const cache = new SchemaCache();
        const pool = options.connectionPool;

        let tools: Tool[] | null = null;

        // Try cache first
        if (!options.noCache) {
          tools = await cache.get(schemaCacheName(args.server, config), config.cacheTTL);
        }

        // If not cached, try to get from pool or connect
        if (!tools) {
          if (pool) {
            // Try to get from pool
            const conn = pool.getRawConnection(args.server);
            if (conn) {
              tools = await client.listTools(conn);
            }
          }

          // If still no tools, connect temporarily
          if (!tools) {
            tools = await client.withConnection(args.server, config, async (conn) => {
              return await client.listTools(conn);
            });
            // Cache for future use
            await cache.set(schemaCacheName(args.server, config), tools);
          }
        }

        // Look for MCPU usage hint in tool descriptions
        if (tools) {
          for (const tool of tools) {
            if (tool.description) {
              const match = tool.description.match(/MCPU usage:\s*(infoc|tools|info)/i);
              if (match) {
                usageMode = match[1].toLowerCase() as 'tools' | 'info' | 'infoc';
                break;
              }
            }
          }
        }
      } catch (error) {
        // Ignore errors when checking descriptions, fall back to default
      }
    }

    // Delegate to appropriate command
    if (usageMode === 'info') {
      return executeInfoCommand(
        {
          server: args.server,
        },
        options
      );
    } else if (usageMode === 'infoc') {
      return executeInfoCompactCommand(args.server, options);
    } else {
      return executeToolsCommand(
        {
          servers: [args.server],
        },
        options
      );
    }
  } catch (error) {
    return {
      success: false,
      error: getErrorMessage(error),
      exitCode: 1,
    };
  }
}

/**
 * Execute the 'call' command
 */
export async function executeCallCommand(
  args: CallCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  try {
    // Parse server argument - could be "server" or "server[connId]"
    const parsed = parseConnectionKey(args.server);
    const serverName = parsed.server;
    const connId = args.connId || parsed.connId;

    // Use daemon's config map if available, otherwise load fresh
    let configs: Map<string, any>;
    if (options.configs) {
      configs = options.configs;
    } else {
      const discovery = new ConfigDiscovery({
        configFile: options.config,
        profile: options.profile,
        verbose: options.verbose,
      });
      configs = await discovery.loadConfigs(options.cwd);
    }

    const config = configs.get(serverName);

    if (!config) {
      return {
        success: false,
        error: `Server "${serverName}" not found. Available servers: ${Array.from(configs.keys()).join(', ')}`,
        exitCode: 1,
      };
    }

    const client = new MCPClient();
    const cache = new SchemaCache();
    const pool = options.connectionPool;

    let tools: Tool[] | null = null;
    let schemaFromCache = false;

    if (!options.noCache) {
      const cacheResult = await cache.getWithExpiry(schemaCacheName(serverName, config), config.cacheTTL);
      if (cacheResult) {
        if (cacheResult.expired) {
          // TTL expired - force sync refresh if we have a pool connection
          if (pool) {
            await pool.refreshCacheSync(serverName);
            tools = await cache.get(schemaCacheName(serverName, config), config.cacheTTL);
          }
          // If no pool or refresh failed, fall through to fetch fresh
        } else {
          // Cache valid
          tools = cacheResult.tools;
          schemaFromCache = true;
        }
      }
    }

    if (!tools) {
      tools = await client.withConnection(serverName, config, async (conn) => {
        return await client.listTools(conn);
      });
      await cache.set(schemaCacheName(serverName, config), tools);
    }

    const meta = schemaFromCache
      ? { fromCache: true, cachedServers: [serverName] }
      : undefined;

    const tool = tools.find(t => t.name === args.tool);
    if (!tool) {
      const toolsList = formatToolsForError(tools, serverName);
      return {
        success: false,
        error: `Error: Tool "${args.tool}" not found on server "${serverName}".${toolsList}`,
        exitCode: 1,
      };
    }

    // Parse arguments
    let toolArgs: Record<string, any> = {};

    // Check if --stdin flag is used in daemon mode (not allowed)
    if (options.stdin && options.connectionPool && !args.stdinData) {
      return {
        success: false,
        error: '--stdin flag not supported when running through daemon. Use: mcpu-remote --stdin -- call ...',
        exitCode: 1,
      };
    }

    if (args.stdinData || options.stdin) {
      // Read JSON from stdin data or stdin
      const jsonStr = args.stdinData || '';
      try {
        toolArgs = JSON.parse(jsonStr);
      } catch (error) {
        return {
          success: false,
          error: 'Failed to parse JSON from stdin',
          exitCode: 1,
        };
      }
      // --key flags given alongside stdin/params override their keys.
      toolArgs = { ...toolArgs, ...parseArgs(args.args, tool.inputSchema) };
    } else {
      toolArgs = parseArgs(args.args, tool.inputSchema);
    }

    // Inject context values (cwd, projectDir, workspaceDir) if configured
    const globalConfig = options.configDiscovery ? options.configDiscovery.getGlobalConfig() : {};

    // Determine workspaceDir: use configured value, or auto-detect if enabled
    let workspaceDir = globalConfig.workspaceDir;
    if (!workspaceDir && globalConfig.autoDetectWorkspaceDir) {
      const { autoDetectWorkspaceDir } = await import('../utils/workspace-detection.ts');
      workspaceDir = autoDetectWorkspaceDir(options.projectDir);
    }

    const contextValues: ContextValues = {
      cwd: options.cwd,
      projectDir: options.projectDir,
      workspaceDir,
    };

    // Resolve context config (merge global + server config)
    const contextConfig = resolveContextConfig(globalConfig, config);

    // Apply context injection
    toolArgs = injectContext(tool, toolArgs, contextValues, contextConfig);

    // Execute the tool - use persistent connection if pool is available
    const { connection, isPersistent, connectionId } = await getConnection(serverName, config, client, options.connectionPool, connId);

    const startedAt = Date.now();
    try {
      const result = await client.callTool(connection, args.tool, toolArgs, config.requestTimeout);
      recordActivity({
        type: 'call', server: serverName, tool: args.tool, connectionId,
        durationMs: Date.now() - startedAt, ok: !(result as { isError?: boolean })?.isError,
      });

      // Return raw result in meta - caller handles formatting
      return {
        success: true,
        exitCode: 0,
        meta: {
          ...meta,
          rawResult: {
            server: serverName,
            tool: args.tool,
            result,
          },
        },
      };
    } catch (callError: any) {
      const errorMsg = callError.message || String(callError);
      recordActivity({
        type: 'error', server: serverName, tool: args.tool, connectionId,
        durationMs: Date.now() - startedAt, ok: false, message: errorMsg,
      });
      const toolsList = formatToolsForError(tools, serverName);

      return {
        success: false,
        error: `Error: ${errorMsg}${toolsList}`,
        exitCode: 1,
      };
    } finally {
      // Only disconnect if not using persistent connection
      if (!isPersistent) {
        await client.disconnect(connection);
        recordActivity({ type: 'disconnect', server: serverName });
      }
    }
  } catch (error) {
    return {
      success: false,
      error: `Tool execution failed: ${getErrorMessage(error)}`,
      exitCode: 1,
    };
  }
}

/**
 * Helper to compare extraArgs arrays
 */
function extraArgsEqual(a?: string[], b?: string[]): boolean {
  const arrA = a || [];
  const arrB = b || [];
  if (arrA.length !== arrB.length) return false;
  return arrA.every((v, i) => v === arrB[i]);
}

/**
 * Execute the 'config' command - configure MCP server runtime settings
 */
async function executeConfigCommand(
  args: ConfigCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  const { server, setConfig } = args;
  const { configs, connectionPool } = options;

  // Fail fast if setConfig property is missing - prevents accidental config clearing
  if (!setConfig) {
    return {
      success: false,
      error: 'setConfig command requires params. Use {extraArgs:[...], requestTimeout:N, env:{...}}',
      exitCode: 1,
    };
  }

  if (!configs) {
    return {
      success: false,
      error: 'Config map not available. This command only works in daemon mode.',
      exitCode: 1,
    };
  }

  const config = configs.get(server);
  if (!config) {
    return {
      success: false,
      error: `Server "${server}" not found in config`,
      exitCode: 1,
    };
  }

  const isStdio = isStdioConfig(config);
  const changes: string[] = [];
  let requiresRestart = false;

  // Handle extraArgs (stdio only)
  if ('extraArgs' in setConfig) {
    if (!isStdio) {
      return {
        success: false,
        error: `Server "${server}" is not a stdio server. extraArgs only applies to stdio servers.`,
        exitCode: 1,
      };
    }
    const newExtraArgs = setConfig.extraArgs as string[] | undefined;
    const oldExtraArgs = (config as any).extraArgs;
    if (!extraArgsEqual(oldExtraArgs, newExtraArgs)) {
      (config as any).extraArgs = newExtraArgs;
      requiresRestart = true;
      if (newExtraArgs && newExtraArgs.length > 0) {
        changes.push(`extraArgs=[${newExtraArgs.join(', ')}]`);
      } else {
        changes.push('extraArgs cleared');
      }
    }
  }

  // Handle env (stdio only)
  if ('env' in setConfig) {
    if (!isStdio) {
      return {
        success: false,
        error: `Server "${server}" is not a stdio server. env only applies to stdio servers.`,
        exitCode: 1,
      };
    }
    const newEnv = setConfig.env as Record<string, string> | undefined;
    (config as any).env = newEnv ? { ...(config as any).env, ...newEnv } : undefined;
    requiresRestart = true;
    if (newEnv) {
      changes.push(`env={${Object.keys(newEnv).join(', ')}}`);
    } else {
      changes.push('env cleared');
    }
  }

  // Handle requestTimeout (all transports)
  if ('requestTimeout' in setConfig) {
    const newTimeout = setConfig.requestTimeout as number | undefined;
    config.requestTimeout = newTimeout;
    changes.push(newTimeout ? `requestTimeout=${newTimeout}ms` : 'requestTimeout cleared');
  }

  // Check if server is currently connected
  let serverRunning = false;
  if (connectionPool) {
    const connections = connectionPool.listConnections();
    serverRunning = connections.some(c => c.server === server);
  }

  let message = `Server "${server}" config updated`;
  if (changes.length > 0) {
    message += `: ${changes.join(', ')}`;
  } else {
    message += ' (no changes)';
  }

  if (requiresRestart && serverRunning) {
    message += '\nNote: Server is running. Restart required to apply changes.';
  }

  return {
    success: true,
    output: message,
    exitCode: 0,
  };
}

/**
 * Connect command - manually connect to a server
 */
async function executeConnectCommand(
  args: ConnectCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  const { server, connId, newConn } = args;
  const { connectionPool } = options;

  if (!connectionPool) {
    return {
      success: false,
      error: 'Connection pool not available. This command only works in daemon mode.',
      exitCode: 1,
    };
  }

  try {
    const ctx = getContext(options);
    const discovery = new ConfigDiscovery({
      configFile: ctx.configFile,
      profile: ctx.profile,
      verbose: ctx.verbose,
    });

    await discovery.loadConfigs(ctx.cwd);
    const config = discovery.getServer(server);
    if (!config) {
      return {
        success: false,
        error: `Server "${server}" not found in config`,
        exitCode: 1,
      };
    }

    // Get or create connection
    let info;
    if (newConn) {
      info = await connectionPool.getConnectionWithNewId(server, config);
    } else {
      info = await connectionPool.getConnection(server, config, connId);
    }

    // Build connection key for display
    const displayKey = getConnectionKey(server, info.connId);

    // Get stderr from the connection
    const stderr = connectionPool.getStderr(info.connection);

    let output = `Connected to server "${displayKey}"`;
    if (stderr) {
      output += `\n\n[${displayKey}] stderr:\n${stderr}`;
    }

    return {
      success: true,
      output,
      exitCode: 0,
    };
  } catch (error) {
    const displayKey = getConnectionKey(server, connId);
    return {
      success: false,
      error: `Failed to connect to "${displayKey}": ${getErrorMessage(error)}`,
      exitCode: 1,
    };
  }
}

/**
 * Disconnect command - disconnect from a server
 */
async function executeDisconnectCommand(
  args: DisconnectCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  let { server, connId } = args;
  const { connectionPool } = options;

  if (!connectionPool) {
    return {
      success: false,
      error: 'Connection pool not available. This command only works in daemon mode.',
      exitCode: 1,
    };
  }

  // Support full key format: server[id]
  if (!connId) {
    const parsed = parseConnectionKey(server);
    server = parsed.server;
    connId = parsed.connId;
  }

  const displayKey = getConnectionKey(server, connId);

  try {
    await connectionPool.disconnect(server, connId);
    return {
      success: true,
      output: `Disconnected from server "${displayKey}"`,
      exitCode: 0,
    };
  } catch (error) {
    return {
      success: false,
      error: `Failed to disconnect from "${displayKey}": ${getErrorMessage(error)}`,
      exitCode: 1,
    };
  }
}

/**
 * Reconnect command - reconnect to a server
 */
async function executeReconnectCommand(
  args: ReconnectCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  let { server, connId } = args;
  const { connectionPool } = options;

  if (!connectionPool) {
    return {
      success: false,
      error: 'Connection pool not available. This command only works in daemon mode.',
      exitCode: 1,
    };
  }

  // Support full key format: server[id]
  if (!connId) {
    const parsed = parseConnectionKey(server);
    server = parsed.server;
    connId = parsed.connId;
  }

  const displayKey = getConnectionKey(server, connId);

  try {
    const ctx = getContext(options);
    const discovery = new ConfigDiscovery({
      configFile: ctx.configFile,
      profile: ctx.profile,
      verbose: ctx.verbose,
    });

    await discovery.loadConfigs(ctx.cwd);
    const config = discovery.getServer(server);
    if (!config) {
      return {
        success: false,
        error: `Server "${server}" not found in config`,
        exitCode: 1,
      };
    }

    await connectionPool.disconnect(server, connId);
    const info = await connectionPool.getConnection(server, config, connId);

    // Get stderr from the connection
    const stderr = connectionPool.getStderr(info.connection);

    let output = `Reconnected to server "${displayKey}"`;
    if (stderr) {
      output += `\n\n[${displayKey}] stderr:\n${stderr}`;
    }

    return {
      success: true,
      output,
      exitCode: 0,
    };
  } catch (error) {
    return {
      success: false,
      error: `Failed to reconnect to "${displayKey}": ${getErrorMessage(error)}`,
      exitCode: 1,
    };
  }
}

/**
 * Connections command - list active connections
 */
async function executeConnectionsCommand(
  args: ConnectionsCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  const { connectionPool } = options;

  if (!connectionPool) {
    return {
      success: false,
      error: 'Connection pool not available. This command only works in daemon mode.',
      exitCode: 1,
    };
  }

  try {
    const connections = connectionPool.listConnections();

    if (connections.length === 0) {
      return {
        success: true,
        output: 'No active connections',
        exitCode: 0,
      };
    }

    const lines = ['Active connections:'];
    for (const conn of connections) {
      const lastUsedDate = new Date(conn.lastUsed).toLocaleString();
      const displayKey = getConnectionKey(conn.server, conn.connId);
      lines.push(`  ${displayKey} (last used: ${lastUsedDate})`);
    }

    return {
      success: true,
      output: lines.join('\n'),
      exitCode: 0,
    };
  } catch (error) {
    return {
      success: false,
      error: `Failed to list connections: ${getErrorMessage(error)}`,
      exitCode: 1,
    };
  }
}

/**
 * Re-read config from the files it was loaded from and update the runtime config map.
 * Connections of servers that were removed or whose config changed are closed, so the
 * next use reconnects with the new config. Unchanged servers keep their connections.
 */
export async function reloadConfigs(
  configs: Map<string, any>,
  configDiscovery: ConfigDiscovery,
  connectionPool: ConnectionPool
): Promise<{ removed: string[]; changed: string[] }> {
  const newConfigs = await configDiscovery.reload();

  const removed: string[] = [];
  const changed: string[] = [];
  for (const [name, config] of configs.entries()) {
    const next = newConfigs.get(name);
    if (!next) {
      removed.push(name);
    } else if (JSON.stringify(next) !== JSON.stringify(config)) {
      changed.push(name);
    }
  }

  // Update the configs map in place (callers hold a reference to it)
  configs.clear();
  for (const [name, config] of newConfigs.entries()) {
    configs.set(name, config);
  }

  for (const conn of connectionPool.listConnections()) {
    if (removed.includes(conn.server) || changed.includes(conn.server)) {
      await connectionPool.disconnect(conn.server, conn.connId);
    }
  }

  return { removed, changed };
}

// In-flight auto reloads, so concurrent commands share one reload
const pendingReloads = new WeakMap<ConfigDiscovery, Promise<unknown>>();

/**
 * Reload config if any config file changed since it was loaded. The check only stats files.
 */
export async function reloadConfigsIfChanged(
  configs: Map<string, any>,
  configDiscovery: ConfigDiscovery,
  connectionPool: ConnectionPool
): Promise<void> {
  let pending = pendingReloads.get(configDiscovery);
  if (!pending) {
    if (!configDiscovery.hasChanged()) return;
    pending = reloadConfigs(configs, configDiscovery, connectionPool)
      .finally(() => pendingReloads.delete(configDiscovery));
    pendingReloads.set(configDiscovery, pending);
  }
  await pending;
}

/**
 * Reload command - reload config from disk and disconnect removed and changed servers
 */
async function executeReloadCommand(
  args: ReloadCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  const { connectionPool, configs, configDiscovery } = options;

  if (!connectionPool || !configs || !configDiscovery) {
    return {
      success: false,
      error: 'Connection pool or configs not available. This command requires daemon or MCP mode.',
      exitCode: 1,
    };
  }

  try {
    const before = new Set(connectionPool.listConnections().map(c => c.server));
    const { removed, changed } = await reloadConfigs(configs, configDiscovery, connectionPool);
    const droppedRemoved = removed.filter(s => before.has(s));
    const droppedChanged = changed.filter(s => before.has(s));

    // Build result message
    const lines: string[] = [];
    lines.push(`Config reloaded: ${configs.size} server(s) configured`);

    if (droppedRemoved.length > 0) {
      lines.push(`Disconnected ${droppedRemoved.length} removed server(s): ${droppedRemoved.join(', ')}`);
    }
    if (droppedChanged.length > 0) {
      lines.push(`Disconnected ${droppedChanged.length} changed server(s): ${droppedChanged.join(', ')}`);
    }

    // Show current connection status
    const remainingConnections = connectionPool.listConnections();
    if (remainingConnections.length > 0) {
      lines.push(`Active connections: ${remainingConnections.map(c => c.server).join(', ')}`);
    }

    return {
      success: true,
      output: lines.join('\n'),
      exitCode: 0,
    };
  } catch (error) {
    return {
      success: false,
      error: `Failed to reload config: ${getErrorMessage(error)}`,
      exitCode: 1,
    };
  }
}

/**
 * Auth command - detect and complete auth flow for remote HTTP MCP servers
 */
async function executeAuthCommand(
  args: AuthCommandArgs,
  options: ExecuteOptions
): Promise<CommandResult> {
  const { server } = args;
  const ctx = getContext(options);

  if (args.list) {
    return executeAuthList(ctx);
  }
  if (!server) {
    return {
      success: false,
      error: 'Missing server name. Usage: mcpu auth <server> | --list | --logout <server> [--account <name>]',
      exitCode: 1,
    };
  }
  if (args.logout) {
    return executeAuthLogout(server, args.account, ctx);
  }
  if (args.account !== undefined) {
    return {
      success: false,
      error: '--account only works with --logout. To log in to another account, use the profile that has it: mcpu --profile <name> auth <server>',
      exitCode: 1,
    };
  }

  try {
    const discovery = new ConfigDiscovery({
      configFile: ctx.configFile,
      profile: ctx.profile,
      verbose: ctx.verbose,
    });
    await discovery.loadConfigs(ctx.cwd);

    const config = discovery.getServer(server);
    if (!config) {
      return {
        success: false,
        error: `Server "${server}" not found in config`,
        exitCode: 1,
      };
    }

    if (!isUrlConfig(config) || isWebSocketConfig(config)) {
      return {
        success: false,
        error: `Server "${server}" is not an HTTP MCP server`,
        exitCode: 1,
      };
    }

    const client = new MCPClient();
    const connection = await client.connect(server, config, undefined, undefined, undefined, {
      interactiveAuth: true,
    });
    const oauthTriggered = connection.oauthFlow?.wasStarted() ?? false;

    await client.disconnect(connection);

    const saved = await loadOAuthData(server, config.url, config.account);
    if (!saved || !saved.tokens) {
      if (oauthTriggered) {
        return {
          success: false,
          error: `OAuth flow completed but no tokens were saved for "${server}"`,
          exitCode: 1,
        };
      }
      return {
        success: true,
        output: `No auth required for "${server}" (or server did not require OAuth).`,
        exitCode: 0,
      };
    }

    const lines: string[] = [];
    lines.push(`Authentication successful for "${server}"${config.account ? ` (account ${config.account})` : ''}`);
    lines.push(`Saved OAuth credentials to: ${getOAuthSecretsPath()}`);
    lines.push(`Token updated at: ${saved.updatedAt}`);
    if (saved.scope) {
      lines.push(`Scope: ${saved.scope}`);
    }

    return {
      success: true,
      output: lines.join('\n'),
      exitCode: 0,
    };
  } catch (error) {
    return {
      success: false,
      error: `Failed to authenticate "${server}": ${getErrorMessage(error)}`,
      exitCode: 1,
    };
  }
}

/** Leading scopes that fit in about 40 chars, then a count of the rest. Always keeps the first. */
function shortScope(scope: string): string {
  const scopes = scope.split(/\s+/).filter(Boolean);
  let shown = 1;
  while (shown < scopes.length && scopes.slice(0, shown + 1).join(' ').length <= 40) shown++;
  const rest = scopes.length - shown;
  return rest > 0 ? `${scopes.slice(0, shown).join(' ')} … (+${rest} more)` : scopes.join(' ');
}

function formatAuthTable(items: AuthStatus[]): string {
  if (items.length === 0) {
    return 'No HTTP MCP servers configured.';
  }
  const showAccount = items.some(item => item.account);
  const header = ['SERVER', ...(showAccount ? ['ACCOUNT'] : []), 'STATUS', 'EXPIRES', 'SCOPE', 'URL'];
  const rows = items.map(item => [
    item.server,
    ...(showAccount ? [item.account ?? 'default'] : []),
    (item.loggedIn ? 'logged in' : '-')
      + (item.stale ? ' (stale: URL not in config)' : '')
      + (item.otherAccount ? ' (other account)' : ''),
    item.expiresAt ?? '-',
    item.scope ? shortScope(item.scope) : '-',
    item.url,
  ]);
  const widths = header.map((h, i) => Math.max(h.length, ...rows.map(r => r[i].length)));
  return [header, ...rows]
    .map(r => r.map((cell, i) => (i === r.length - 1 ? cell : cell.padEnd(widths[i]))).join('  '))
    .join('\n');
}

async function executeAuthList(ctx: ExecutionContext): Promise<CommandResult> {
  try {
    const discovery = new ConfigDiscovery({
      configFile: ctx.configFile,
      profile: ctx.profile,
      verbose: ctx.verbose,
    });
    const configs = await discovery.loadConfigs(ctx.cwd);
    const items = await getAuthStatus(configs);
    return {
      success: true,
      output: ctx.json || ctx.yaml ? formatOutput(items, ctx) : formatAuthTable(items),
      exitCode: 0,
    };
  } catch (error) {
    return {
      success: false,
      error: `Failed to list auth status: ${getErrorMessage(error)}`,
      exitCode: 1,
    };
  }
}

async function executeAuthLogout(
  server: string, account: string | undefined, ctx: ExecutionContext
): Promise<CommandResult> {
  try {
    if (account === undefined) {
      const discovery = new ConfigDiscovery({
        configFile: ctx.configFile,
        profile: ctx.profile,
        verbose: ctx.verbose,
      });
      const config = (await discovery.loadConfigs(ctx.cwd)).get(server);
      account = config && isHttpConfig(config) ? config.account : undefined;
    }
    const result = await logout(server, normalizeAccount(account));
    const name = `"${server}"${result.account ? ` (account ${result.account})` : ''}`;
    const others = result.otherAccounts
      ? [`Still logged in to other accounts: ${result.otherAccounts.join(', ')}. Log out with --account <name>.`]
      : [];
    if (!result.removed) {
      return {
        success: true,
        output: [`No saved OAuth credentials for ${name}.`, ...others].join('\n'),
        exitCode: 0,
      };
    }
    return {
      success: true,
      output: [
        `Logged out of ${name}${result.revoked ? ' (token revoked)' : ''}. Removed credentials for:`,
        ...result.removedUrls.map(url => `  ${url}`),
        ...(result.revoked ? [] : [
          "The server did not revoke this login, so it may still be valid. Remove mcpu from your account's connected apps to end it.",
        ]),
        ...others,
      ].join('\n'),
      exitCode: 0,
    };
  } catch (error) {
    return {
      success: false,
      error: `Failed to log out of "${server}": ${getErrorMessage(error)}`,
      exitCode: 1,
    };
  }
}

export async function executeCommand(
  command: string,
  args: any,
  options: ExecuteOptions
): Promise<CommandResult> {
  switch (command) {
    case 'servers':
      return executeServersCommand(args, options);
    case 'tools':
      return executeToolsCommand(args, options);
    case 'info':
      return executeInfoCommand(args, options);
    case 'usage':
      return executeUsageCommand(args, options);
    case 'call':
      return executeCallCommand(args, options);
    case 'connect':
      return executeConnectCommand(args, options);
    case 'disconnect':
      return executeDisconnectCommand(args, options);
    case 'reconnect':
      return executeReconnectCommand(args, options);
    case 'connections':
      return executeConnectionsCommand(args, options);
    case 'setConfig':
      return executeConfigCommand(args, options);
    case 'reload':
      return executeReloadCommand(args, options);
    case 'auth':
      return executeAuthCommand(args, options);
    default:
      return {
        success: false,
        error: `Unknown command: ${command}`,
        exitCode: 1,
      };
  }
}
