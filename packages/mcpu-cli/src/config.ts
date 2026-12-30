import { readFile } from 'fs/promises';
import { homedir } from 'os';
import { join, resolve } from 'path';
import { existsSync, statSync } from 'fs';
import { ZodError } from 'zod';
import { ProjectMCPConfigSchema, type MCPServerConfig, isHttpConfig, isStdioConfig, type StdioConfig, type ServerAutoSaveConfig, type ToolAutoSaveConfig, type CollapseOptionalsConfig, type ContextKeywords } from './types.ts';

/**
 * Format Zod validation errors into human-readable messages
 */
function formatZodError(error: ZodError): string {
  const messages: string[] = [];

  for (const issue of error.issues) {
    const path = issue.path.join('.');

    if (issue.code === 'invalid_union') {
      // For union errors, try to give a helpful hint
      messages.push(`  Server "${issue.path[0]}": Invalid config - must have either 'command' (stdio) or 'url' (http/websocket)`);
    } else if (issue.code === 'invalid_type') {
      messages.push(`  ${path}: expected ${issue.expected}, got ${issue.received}`);
    } else if (issue.code === 'invalid_literal') {
      messages.push(`  ${path}: expected "${issue.expected}"`);
    } else {
      messages.push(`  ${path}: ${issue.message}`);
    }
  }

  return messages.join('\n');
}

/**
 * Resolved auto-save config (all fields required after merge)
 */
export interface ResolvedAutoSaveConfig {
  enabled: boolean;
  thresholdSize: number;
  dir: string;
  previewSize: number;
}

/**
 * Response auto-save configuration defaults
 */
export const AUTO_SAVE_DEFAULTS: ResolvedAutoSaveConfig = {
  enabled: true,
  thresholdSize: 10240, // 10KB
  dir: '.temp/mcpu-responses',
  previewSize: 500,
};

/**
 * Resolve auto-save config for a server/tool combination.
 * Pure function that merges: defaults <- global <- server <- tool (byTools)
 *
 * @param globalAutoSave - Global auto-save config (optional overrides)
 * @param serverAutoSave - Server-level auto-save config (optional overrides)
 * @param tool - Tool name for byTools lookup
 * @returns Fully resolved auto-save config with all fields
 */
export function resolveAutoSave(
  globalAutoSave?: Partial<ResolvedAutoSaveConfig>,
  serverAutoSave?: ServerAutoSaveConfig,
  tool?: string
): ResolvedAutoSaveConfig {
  // Start with defaults
  const resolved: ResolvedAutoSaveConfig = { ...AUTO_SAVE_DEFAULTS };

  // Merge global config
  if (globalAutoSave) {
    if (globalAutoSave.enabled !== undefined) resolved.enabled = globalAutoSave.enabled;
    if (globalAutoSave.thresholdSize !== undefined) resolved.thresholdSize = globalAutoSave.thresholdSize;
    if (globalAutoSave.dir !== undefined) resolved.dir = globalAutoSave.dir;
    if (globalAutoSave.previewSize !== undefined) resolved.previewSize = globalAutoSave.previewSize;
  }

  // Merge server-level config
  if (serverAutoSave) {
    if (serverAutoSave.enabled !== undefined) resolved.enabled = serverAutoSave.enabled;
    if (serverAutoSave.thresholdSize !== undefined) resolved.thresholdSize = serverAutoSave.thresholdSize;
    if (serverAutoSave.dir !== undefined) resolved.dir = serverAutoSave.dir;
    if (serverAutoSave.previewSize !== undefined) resolved.previewSize = serverAutoSave.previewSize;

    // Merge tool-level config (byTools)
    if (tool && serverAutoSave.byTools) {
      const toolConfig = serverAutoSave.byTools[tool];
      if (toolConfig) {
        if (toolConfig.enabled !== undefined) resolved.enabled = toolConfig.enabled;
        if (toolConfig.thresholdSize !== undefined) resolved.thresholdSize = toolConfig.thresholdSize;
        if (toolConfig.dir !== undefined) resolved.dir = toolConfig.dir;
        if (toolConfig.previewSize !== undefined) resolved.previewSize = toolConfig.previewSize;
      }
    }
  }

  return resolved;
}

/**
 * Stat fingerprint of a config file: inode, size and mtime in ns, following symlinks.
 * The inode catches saves done as temp file + rename.
 */
function fingerprintFile(filepath: string): string {
  try {
    const st = statSync(filepath, { bigint: true, throwIfNoEntry: false });
    return st ? `${st.ino}:${st.size}:${st.mtimeNs}` : 'missing';
  } catch {
    return 'missing';
  }
}

/**
 * Extended server config with autoSaveResponse
 */
export type ExtendedServerConfig = MCPServerConfig & {
  autoSaveResponse?: ServerAutoSaveConfig;
  profile?: string; // The --profile that chose this server's login
};

/** An account name as store keys use it: "default" is the login without a name. */
export function normalizeAccount(account?: string): string | undefined {
  return account === 'default' ? undefined : account;
}

/** Apply the selected profile's login to a server and drop the profile list. */
function resolveLogin(config: ExtendedServerConfig, profile?: string): ExtendedServerConfig {
  if (!isHttpConfig(config)) return config;
  const { profiles, account, ...rest } = config;
  const login = profile !== undefined && profiles && Object.hasOwn(profiles, profile) ? profiles[profile] : undefined;
  const name = normalizeAccount(login ? login.account : account);
  return {
    ...rest,
    ...(name !== undefined && { account: name }),
    ...(login?.oauth && { oauth: login.oauth }),
    ...(login && { profile }),
  };
}

/**
 * Discovers MCP server configurations from multiple sources:
 * 1. --config flag (explicit config file)
 * 2. .config/mcpu/config.local.json in current directory (project local, gitignored)
 * 3. .config/mcpu/config.json in current directory (project shared, committed)
 * 4. $XDG_CONFIG_HOME/mcpu/config.json or ~/.config/mcpu/config.json (user config, follows XDG)
 *
 * Configs are merged with higher priority sources overwriting lower priority.
 */
export class ConfigDiscovery {
  private configs: Map<string, ExtendedServerConfig> = new Map();
  private globalAutoSave: Partial<ResolvedAutoSaveConfig> = {};
  private resolvedCache: Map<string, ResolvedAutoSaveConfig> = new Map(); // memoize: "server:tool" -> config
  private _execEnabled: boolean = true; // Default: exec is enabled
  private _collapseOptionals?: CollapseOptionalsConfig; // Config for collapsing optional args (default: never collapse)
  private _autoDetectContext?: boolean; // Global default for auto-detection
  private _contextKeywords?: ContextKeywords; // Global default keywords for auto-detection
  private _workspaceDir?: string; // Workspace root directory (fixed path)
  private _autoDetectWorkspaceDir?: boolean; // Auto-detect workspace dir from projectDir
  private loadedCwd?: string; // Working dir of the last loadConfigs
  private sources: string[] = []; // Config files checked by the last loadConfigs
  private fingerprints: string[] = []; // Stat fingerprint of each source at load time
  private options: {
    configFile?: string;
    verbose?: boolean;
    profile?: string;
  };

  constructor(options: {
    configFile?: string;
    verbose?: boolean;
    profile?: string; // Select the logins servers list under this profile
  } = {}) {
    this.options = options;
  }

  get configFile(): string | undefined {
    return this.options.configFile;
  }

  get profile(): string | undefined {
    return this.options.profile;
  }

  async loadConfigs(cwd?: string): Promise<Map<string, MCPServerConfig>> {
    // Get XDG_CONFIG_HOME or fall back to ~/.config
    const configHome = process.env.XDG_CONFIG_HOME || join(homedir(), '.config');

    // Use provided cwd or fall back to process.cwd()
    const workingDir = cwd || process.cwd();

    // Priority order (highest to lowest)
    const sources = [
      // 1. Explicit config file
      this.options.configFile,

      // 2. Project local config (gitignored)
      join(workingDir, '.config', 'mcpu', 'config.local.json'),

      // 3. Project shared config (committed)
      join(workingDir, '.config', 'mcpu', 'config.json'),

      // 4. User config (XDG)
      join(configHome, 'mcpu', 'config.json'),
    ];

    this.loadedCwd = workingDir;
    this.sources = sources.filter((s): s is string => !!s);
    // Fingerprint before reading so an edit during the read shows up as a change later
    this.fingerprints = this.sources.map(fingerprintFile);

    // Load in reverse order so higher priority overwrites lower
    for (const source of sources.reverse()) {
      if (!source || !existsSync(source)) continue;

      try {
        await this.loadConfigFile(source);
        if (this.options.verbose) {
          console.error(`Loaded config from: ${source}`);
        }
      } catch (error) {
        // Log config validation errors as warnings so they're visible but don't crash
        console.warn(`[mcpu] Warning: Failed to load config from ${source}:`);
        if (error instanceof ZodError) {
          console.warn(formatZodError(error));
        } else if (error instanceof Error) {
          console.warn(`  ${error.message}`);
        } else {
          console.warn(`  ${error}`);
        }
      }
    }

    this.resolveLogins();
    return this.configs;
  }

  /** Give each server its login. Throws when no server has the profile, so a typo can't use a broader login. */
  private resolveLogins(): void {
    const { profile } = this.options;
    const known = new Set<string>();
    for (const [name, config] of this.configs) {
      if (isHttpConfig(config)) Object.keys(config.profiles ?? {}).forEach(p => known.add(p));
      this.configs.set(name, resolveLogin(config, profile));
    }
    if (profile !== undefined && !known.has(profile)) {
      const names = [...known].sort().join(', ');
      throw new Error(`Profile "${profile}" not found in mcpu config. ${names ? `Profiles: ${names}` : 'No server has profiles.'}`);
    }
  }

  /**
   * Check whether any config file changed since the last load. Only stats files, no reads.
   */
  hasChanged(): boolean {
    return this.sources.some((source, i) => fingerprintFile(source) !== this.fingerprints[i]);
  }

  /**
   * Re-read the same config files as the last load, replacing all loaded state.
   * Returns the new server configs.
   */
  async reload(): Promise<Map<string, ExtendedServerConfig>> {
    const fresh = new ConfigDiscovery(this.options);
    await fresh.loadConfigs(this.loadedCwd);
    Object.assign(this, fresh);
    return this.configs;
  }

  private async loadConfigFile(filepath: string): Promise<void> {
    const content = await readFile(filepath, 'utf-8');
    const data = JSON.parse(content);

    // Extract global autoSaveResponse config (if present)
    if (data.autoSaveResponse && typeof data.autoSaveResponse === 'object') {
      const global = data.autoSaveResponse;
      if (typeof global.enabled === 'boolean') this.globalAutoSave.enabled = global.enabled;
      if (typeof global.thresholdSize === 'number') this.globalAutoSave.thresholdSize = global.thresholdSize;
      if (typeof global.dir === 'string') this.globalAutoSave.dir = global.dir;
      if (typeof global.previewSize === 'number') this.globalAutoSave.previewSize = global.previewSize;
    }

    // Extract execEnabled config (if present)
    if (typeof data.execEnabled === 'boolean') {
      this._execEnabled = data.execEnabled;
    }

    // Extract collapseOptionals config (if present)
    if (data.collapseOptionals && typeof data.collapseOptionals === 'object') {
      const cfg = data.collapseOptionals;
      this._collapseOptionals = {
        minOptionals: typeof cfg.minOptionals === 'number' ? cfg.minOptionals : undefined,
        minTools: typeof cfg.minTools === 'number' ? cfg.minTools : undefined,
      };
    }

    // Extract autoDetectContext config (if present)
    if (typeof data.autoDetectContext === 'boolean') {
      this._autoDetectContext = data.autoDetectContext;
    }

    // Extract contextKeywords config (if present)
    if (data.contextKeywords && typeof data.contextKeywords === 'object') {
      this._contextKeywords = {
        cwd: Array.isArray(data.contextKeywords.cwd) ? data.contextKeywords.cwd : undefined,
        projectDir: Array.isArray(data.contextKeywords.projectDir) ? data.contextKeywords.projectDir : undefined,
        workspaceDir: Array.isArray(data.contextKeywords.workspaceDir) ? data.contextKeywords.workspaceDir : undefined,
      };
    }

    // Extract workspaceDir config (if present)
    if (typeof data.workspaceDir === 'string') {
      this._workspaceDir = data.workspaceDir;
    }

    // Extract autoDetectWorkspaceDir config (if present)
    if (typeof data.autoDetectWorkspaceDir === 'boolean') {
      this._autoDetectWorkspaceDir = data.autoDetectWorkspaceDir;
    }

    // MCPU format (direct server configs object)
    // Filter out global config keys before parsing servers
    const globalKeys = ['autoSaveResponse', 'execEnabled', 'collapseOptionals', 'autoDetectContext', 'contextKeywords', 'workspaceDir', 'autoDetectWorkspaceDir'];
    const serverData: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(data)) {
      if (!globalKeys.includes(key)) {
        serverData[key] = value;
      }
    }

    const mcpConfig = ProjectMCPConfigSchema.parse(serverData);
    for (const [name, config] of Object.entries(mcpConfig)) {
      // Skip disabled servers (enabled: false)
      if (config.enabled === false) {
        if (this.options.verbose) {
          console.error(`Skipping disabled server: ${name}`);
        }
        continue;
      }
      // Preserve autoSaveResponse from original data if present
      const extConfig = this.normalizeConfig(config) as ExtendedServerConfig;
      const originalServer = data[name] as any;
      if (originalServer?.autoSaveResponse !== undefined) {
        extConfig.autoSaveResponse = originalServer.autoSaveResponse;
      }
      this.configs.set(name, extConfig);
    }
  }

  private normalizeConfig(config: MCPServerConfig): MCPServerConfig {
    // HTTP configs don't need normalization
    if (!isStdioConfig(config)) {
      return config;
    }

    // Only resolve relative paths (./foo or ../foo)
    // - ./blah or ../blah → resolve relative to CWD
    // - /blah → absolute, use as-is
    // - blah → bare command, let shell find via PATH
    const isRelativePath = config.command.startsWith('./') || config.command.startsWith('../');
    const command = isRelativePath ? resolve(config.command) : config.command;

    return {
      ...config,
      command,
    } as StdioConfig;
  }

  /**
   * Get a specific server config by name
   */
  getServer(name: string): ExtendedServerConfig | undefined {
    return this.configs.get(name);
  }

  /**
   * Get all server names
   */
  getServerNames(): string[] {
    return Array.from(this.configs.keys());
  }

  /**
   * Get all server configs
   */
  getAllServers(): Map<string, ExtendedServerConfig> {
    return this.configs;
  }

  /**
   * Check if exec command is enabled (default: true)
   */
  isExecEnabled(): boolean {
    return this._execEnabled;
  }

  /**
   * Get collapseOptionals config (undefined means never collapse)
   */
  getCollapseOptionals(): CollapseOptionalsConfig | undefined {
    return this._collapseOptionals;
  }

  /**
   * Get global config for context injection
   */
  getGlobalConfig(): {
    autoDetectContext?: boolean;
    contextKeywords?: ContextKeywords;
    workspaceDir?: string;
    autoDetectWorkspaceDir?: boolean;
  } {
    return {
      autoDetectContext: this._autoDetectContext,
      contextKeywords: this._contextKeywords,
      workspaceDir: this._workspaceDir,
      autoDetectWorkspaceDir: this._autoDetectWorkspaceDir,
    };
  }

  /**
   * Get resolved auto-save config for a server/tool combination.
   * Merges: defaults <- global <- server <- tool (byTools)
   * Results are memoized per server:tool key.
   */
  getAutoSaveConfig(server: string, tool: string): ResolvedAutoSaveConfig {
    const cacheKey = `${server}:${tool}`;

    // Return memoized result if available
    const cached = this.resolvedCache.get(cacheKey);
    if (cached) return cached;

    // Start with defaults
    const resolved: ResolvedAutoSaveConfig = { ...AUTO_SAVE_DEFAULTS };

    // Merge global config
    if (this.globalAutoSave.enabled !== undefined) resolved.enabled = this.globalAutoSave.enabled;
    if (this.globalAutoSave.thresholdSize !== undefined) resolved.thresholdSize = this.globalAutoSave.thresholdSize;
    if (this.globalAutoSave.dir !== undefined) resolved.dir = this.globalAutoSave.dir;
    if (this.globalAutoSave.previewSize !== undefined) resolved.previewSize = this.globalAutoSave.previewSize;

    // Merge server-level config
    const serverConfig = this.configs.get(server)?.autoSaveResponse;
    if (serverConfig) {
      if (serverConfig.enabled !== undefined) resolved.enabled = serverConfig.enabled;
      if (serverConfig.thresholdSize !== undefined) resolved.thresholdSize = serverConfig.thresholdSize;
      if (serverConfig.dir !== undefined) resolved.dir = serverConfig.dir;
      if (serverConfig.previewSize !== undefined) resolved.previewSize = serverConfig.previewSize;

      // Merge tool-level config (byTools)
      const toolConfig = serverConfig.byTools?.[tool];
      if (toolConfig) {
        if (toolConfig.enabled !== undefined) resolved.enabled = toolConfig.enabled;
        if (toolConfig.thresholdSize !== undefined) resolved.thresholdSize = toolConfig.thresholdSize;
        if (toolConfig.dir !== undefined) resolved.dir = toolConfig.dir;
        if (toolConfig.previewSize !== undefined) resolved.previewSize = toolConfig.previewSize;
      }
    }

    // Memoize and return
    this.resolvedCache.set(cacheKey, resolved);
    return resolved;
  }
}

// Example config format:
/*
// .config/mcpu/config.local.json (project) or ~/.config/mcpu/config.json (user)
{
  "filesystem": {
    "command": "npx",
    "args": ["-y", "@modelcontextprotocol/server-filesystem", "/path"]
  },
  "github": {
    "command": "uvx",
    "args": ["mcp-server-github"],
    "env": {
      "GITHUB_TOKEN": "..."
    }
  },
  "playwright": {
    "type": "http",
    "url": "http://localhost:9000/mcp"
  }
}
*/
