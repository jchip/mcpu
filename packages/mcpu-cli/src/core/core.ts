/**
 * Core execution logic - shared between direct CLI and daemon
 *
 * Architecture:
 * - Parse argv with nix-clap to get structured command/args/options
 * - Execute command using executor
 * - Return result (for daemon to send back or CLI to print/exit)
 */

import { NixClap } from 'nix-clap';
import { executeCommand } from './executor.ts';
import { executeBatch, type BatchParams } from './batch.ts';
import { executeExec, type ExecParams } from '../commands/exec.ts';
import { ConfigDiscovery } from '../config.ts';
import type { CommandResult } from '../types/result.ts';
import type { ConnectionPool } from '../daemon/connection-pool.ts';
import { getErrorMessage } from '../utils/error.ts';

export interface CoreExecutionOptions {
  argv: string[];
  params?: any;
  batch?: Record<string, { argv: string[]; params?: Record<string, unknown> }>;  // For batch command
  cwd?: string;
  projectDir?: string;
  connectionPool?: ConnectionPool;
  configs?: Map<string, any>;  // Runtime config map from daemon
  configDiscovery?: ConfigDiscovery;  // Config discovery instance
}

const GLOBAL_OPTIONS = {
  config: {
    desc: 'Use specific config file',
    args: '<file string>',
  },
  profile: {
    desc: 'Use the server logins listed under this profile in the config',
    args: '<name string>',
  },
  verbose: {
    desc: 'Show detailed logging',
  },
  json: {
    desc: 'Output in JSON format',
  },
  yaml: {
    desc: 'Output in YAML format',
  },
  raw: {
    desc: 'Output raw/unprocessed schema data',
  },
  cache: {
    desc: 'Use cache (--no-cache to skip)',
  },
};

/** Global options whose value is the next token, as in `--config x.json`. */
const VALUE_GLOBAL_OPTIONS = new Set(
  Object.entries(GLOBAL_OPTIONS).filter(([, o]) => 'args' in o).map(([name]) => `--${name}`)
);

/**
 * Create NixClap CLI instance for parsing with custom output/exit handlers
 */
function createParserCLI() {
  const VERSION = '0.1.0';

  // Capture output and exit information
  let capturedOutput = '';
  let exitCode: number | null = null;

  const nc = new NixClap({
    name: 'mcpu',
    skipExec: true,
    // Custom output handler - captures instead of writing to stdout
    output: (text: string) => {
      capturedOutput += text;
    },
    // Custom exit handler - captures code without exiting process
    exit: (code: number) => {
      exitCode = code;
      // Don't call process.exit() here!
    },
    // Keep default handlers enabled so help/version work
    noDefaultHandlers: false,
  })
    .version(VERSION)
    .usage('$0 [options] <command>')
    .init2({
      options: GLOBAL_OPTIONS,
      subCommands: {
        servers: {
          desc: 'List all configured MCP servers',
          args: '[pattern string]',
          options: {
            details: {
              desc: 'Show command, env, and other config details',
            },
            tools: {
              desc: 'List tool names',
            },
            'tools-desc': {
              desc: 'List tools with descriptions',
            },
          },
        },
        tools: {
          desc: 'List tools from all servers (compact one-line format)',
          args: '[servers string..]',
          options: {
            names: {
              desc: 'Show only tool names, no descriptions',
            },
            'full-desc': {
              desc: 'Show full multi-line descriptions (use --no-full-desc for first line only, default)',
            },
            'show-args': {
              desc: 'Show argument information',
            },
          },
        },
        info: {
          desc: 'Show detailed information about specific tools',
          args: '<server string> [tools string..]',
        },
        usage: {
          desc: 'Show usage for a server (recommended - auto-selects tools/info/infoc format)',
          args: '<server string> [tool string]',
        },
        call: {
          desc: 'Execute a tool with the given arguments',
          args: '<server string> <tool string> [args string..]',
          allowUnknownOption: true,
          options: {
            stdin: {
              desc: 'Read arguments from stdin as YAML',
            },
            restart: {
              desc: 'Restart server if extraArgs changed',
            },
            'conn-id': {
              desc: 'Use specific connection instance',
              args: '<id string>',
            },
          },
        },
        connect: {
          desc: 'Connect to an MCP server (daemon mode only)',
          args: '<server string> [connId string]',
          options: {
            new: {
              desc: 'Auto-assign a new connection ID',
            },
          },
        },
        disconnect: {
          desc: 'Disconnect from an MCP server (daemon mode only)',
          args: '<server string> [connId string]',
        },
        reconnect: {
          desc: 'Reconnect to an MCP server (daemon mode only)',
          args: '<server string> [connId string]',
        },
        connections: {
          alias: ['list-connections'],
          desc: 'List active server connections (daemon mode only)',
        },
        setConfig: {
          desc: 'Set MCP server runtime extraArgs',
          args: '<server string>',
        },
        reload: {
          desc: 'Reload config from disk (daemon/MCP mode)',
        },
        auth: {
          desc: 'Authenticate to a remote HTTP MCP server and save OAuth credentials',
          args: '[server string]',
          options: {
            list: {
              desc: 'List OAuth login status of HTTP servers',
            },
            logout: {
              desc: 'Revoke and delete saved OAuth credentials for the server',
            },
            account: {
              desc: 'With --logout: the account to log out of',
              args: '<name string>',
            },
          },
        },
        batch: {
          desc: 'Execute multiple tool calls in a single request',
        },
        exec: {
          desc: 'Execute code in isolated worker with mcpuMux access',
          options: {
            file: {
              desc: 'Path to JS file to execute',
              args: '<file string>',
            },
            code: {
              desc: 'Inline JS code to execute',
              args: '<code string>',
            },
            timeout: {
              desc: 'Execution timeout in ms (default: 30000)',
              args: '<timeout number>',
            },
          },
        },
      },
    });

  return {
    nc,
    getOutput: () => capturedOutput,
    getExitCode: () => exitCode,
  };
}

/**
 * Tool args are the raw tokens after `call <server> <tool>`, minus mcpu's own call options.
 * nix-clap's parsed options coerce values and rename keys, so they are not used here.
 */
function getToolArgTokens(tokens: string[]): string[] {
  const result: string[] = [];
  let positionals = 0;
  for (let i = 0; i < tokens.length; i++) {
    const token = tokens[i];
    const name = token.startsWith('--') ? token.slice(2).split('=')[0] : '';
    if (name === 'stdin' || name === 'restart') continue;
    if (name === 'conn-id' || name === 'connId') {
      if (!token.includes('=')) i++;
      continue;
    }
    // The first two positionals are the server and tool names.
    if (positionals < 2 && !token.startsWith('-')) {
      positionals++;
      continue;
    }
    result.push(token);
  }
  return result;
}

/**
 * Core execution - parse and execute command
 */
export async function coreExecute(options: CoreExecutionOptions): Promise<CommandResult> {
  const { argv, params, batch, cwd, projectDir, connectionPool, configs, configDiscovery } = options;

  try {
    // Parse command line with custom output/exit handlers
    const { nc, getOutput, getExitCode } = createParserCLI();
    const parsed = nc.parse(argv, 0);

    // Check if help/version was triggered (via custom exit handler)
    const exitCode = getExitCode();
    if (exitCode !== null) {
      // Help or version was shown
      return {
        success: exitCode === 0,
        output: getOutput(),
        exitCode,
      };
    }

    // Check for parse errors
    if (parsed.errorNodes && parsed.errorNodes.length > 0) {
      const errors = parsed.errorNodes.map(n => n.error.message).join(', ');
      return {
        success: false,
        error: `Parse error: ${errors}`,
        output: getOutput(),
        exitCode: 1,
      };
    }

    // Command name is the first non-option argument, skipping global option values
    let commandName: string | null = null;
    let commandIndex = -1;
    for (let i = 0; i < argv.length; i++) {
      const arg = argv[i];
      if (VALUE_GLOBAL_OPTIONS.has(arg)) {
        i++;
      } else if (!arg.startsWith('-')) {
        commandName = arg;
        commandIndex = i;
        break;
      }
    }

    if (!commandName) {
      return {
        success: false,
        error: 'No command specified',
        output: getOutput(),
        exitCode: 1,
      };
    }

    // Extract global options from root command
    const opts = parsed.command.jsonMeta.opts;
    // After `call`, --profile belongs to the tool.
    const beforeCommand = argv.slice(0, commandIndex).some(a => a === '--profile' || a.startsWith('--profile='));
    const profileOpt = commandName !== 'call' || beforeCommand ? opts.profile as string | undefined : undefined;
    // A session keeps the profile it started with, since its connections are already logged in.
    if (configDiscovery && profileOpt !== undefined && profileOpt !== configDiscovery.profile) {
      return {
        success: false,
        error: `This session uses ${configDiscovery.profile ? `profile "${configDiscovery.profile}"` : 'no profile'}. --profile can only be set when it starts.`,
        exitCode: 1,
      };
    }
    const globalOptions = {
      json: opts.json as boolean | undefined,
      yaml: opts.yaml as boolean | undefined,
      raw: opts.raw as boolean | undefined,
      config: (opts.config as string | undefined) ?? configDiscovery?.configFile,
      profile: profileOpt ?? configDiscovery?.profile,
      verbose: opts.verbose as boolean | undefined,
      noCache: opts.cache === false ? true : undefined,
      cwd,
      projectDir,
      connectionPool,
      configs,
      configDiscovery,
    };

    // Nested calls of batch and exec take --config and --profile from here.
    const nestedDiscovery = configDiscovery ?? new ConfigDiscovery({
      configFile: globalOptions.config,
      profile: globalOptions.profile,
      verbose: globalOptions.verbose,
    });

    // Get the sub-command data from parsed result
    const subCommands = parsed.command.jsonMeta.subCommands;
    const commandData = subCommands?.[commandName];
    if (!commandData) {
      return {
        success: false,
        error: `Unknown command: ${commandName}`,
        exitCode: 1,
      };
    }

    // Extract command options and args
    const localOpts = commandData.opts || {};
    const args = commandData.args || {};

    // Execute based on command
    switch (commandName) {
      case 'servers': {

        // Determine tools mode
        let toolsMode: 'names' | 'desc' | undefined;
        if (localOpts['tools-desc']) {
          toolsMode = 'desc';
        } else if (localOpts.tools) {
          toolsMode = 'names';
        }

        return await executeCommand('servers', {
          pattern: args.pattern as string | undefined,
          tools: toolsMode,
          details: localOpts.details as boolean | undefined,
        }, globalOptions);
      }

      case 'tools': {
        // Get source of showArgs option to detect if user explicitly set --show-args from CLI
        const source = commandData.source || {};
        return await executeCommand('tools', {
          servers: args.servers as string[] | undefined,
          names: localOpts.names as boolean | undefined,
          fullDesc: localOpts.fullDesc as boolean | undefined,
          showArgs: localOpts.showArgs as boolean | undefined,
          showArgsSource: source.showArgs as string | undefined,
        }, globalOptions);
      }

      case 'info': {
        return await executeCommand('info', {
          server: args.server as string,
          tools: args.tools as string[],
        }, globalOptions);
      }

      case 'usage': {
        return await executeCommand('usage', {
          server: args.server as string,
          tool: args.tool as string | undefined,
        }, globalOptions);
      }

      case 'call': {
        return await executeCommand('call', {
          server: args.server as string,
          tool: args.tool as string,
          args: getToolArgTokens(argv.slice(commandIndex + 1)),
          stdinData: params ? JSON.stringify(params) : undefined,
          restart: localOpts.restart as boolean | undefined,
          connId: localOpts.connId as string | undefined,
        }, {
          ...globalOptions,
          stdin: localOpts.stdin as boolean | undefined,
        });
      }

      case 'connect': {
        return await executeCommand('connect', {
          server: args.server as string,
          connId: args.connId as string | undefined,
          newConn: localOpts.new as boolean | undefined,
        }, globalOptions);
      }

      case 'disconnect': {
        return await executeCommand('disconnect', {
          server: args.server as string,
          connId: args.connId as string | undefined,
        }, globalOptions);
      }

      case 'reconnect': {
        return await executeCommand('reconnect', {
          server: args.server as string,
          connId: args.connId as string | undefined,
        }, globalOptions);
      }

      case 'connections':
      case 'list-connections': {
        return await executeCommand('connections', {}, globalOptions);
      }

      case 'setConfig': {
        // params contains config: {extraArgs?:[], env?:{}, requestTimeout?:ms}
        return await executeCommand('setConfig', {
          server: args.server as string,
          setConfig: params,
        }, globalOptions);
      }

      case 'reload': {
        return await executeCommand('reload', {}, globalOptions);
      }

      case 'auth': {
        return await executeCommand('auth', {
          server: args.server as string | undefined,
          list: localOpts.list as boolean | undefined,
          logout: localOpts.logout as boolean | undefined,
          account: localOpts.account as string | undefined,
        }, globalOptions);
      }

      case 'batch': {
        // Batch command: batch contains the call map, params contains options (timeout, resp_mode)
        if (!batch || Object.keys(batch).length === 0) {
          return {
            success: false,
            error: 'Batch command requires batch parameter',
            exitCode: 1,
          };
        }

        const batchParams: BatchParams = {
          calls: batch,
          response_mode: params?.resp_mode || params?.response_mode,
          timeout: params?.timeout,
        };

        return await executeBatch(batchParams, {
          argv: [],
          cwd,
          connectionPool,
          configs,
          configDiscovery: nestedDiscovery,
        });
      }

      case 'exec': {
        // Check if exec is enabled
        if (configDiscovery && !configDiscovery.isExecEnabled()) {
          return {
            success: false,
            error: 'exec command is disabled via configuration (execEnabled: false)',
            exitCode: 1,
          };
        }

        const hasStructuredExecParams = params &&
          (params.file !== undefined || params.code !== undefined || params.timeout !== undefined);

        // Exec command: params may come from structured callers; direct CLI uses local options
        const execParams: ExecParams = {
          file: hasStructuredExecParams
            ? params?.file as string | undefined
            : localOpts.file as string | undefined,
          code: hasStructuredExecParams
            ? params?.code as string | undefined
            : localOpts.code as string | undefined,
          timeout: hasStructuredExecParams
            ? params?.timeout as number | undefined
            : (localOpts.timeout !== undefined ? Number(localOpts.timeout) : undefined),
        };

        return await executeExec(execParams, {
          argv: [],
          cwd,
          connectionPool,
          configs,
          configDiscovery: nestedDiscovery,
        });
      }

      default:
        return {
          success: false,
          error: `Unknown command: ${commandName}`,
          exitCode: 1,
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
