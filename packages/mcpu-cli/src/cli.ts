#!/usr/bin/env node

import { NixClap } from 'nix-clap';
import { parse as parseYaml } from 'yaml';
import colors from 'ansi-colors';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { coreExecute } from './core/core.ts';
import { VERSION } from './version.ts';
import { addServer, addServerJson, parseEnvFlags, parseHeaderFlags, type Scope } from './commands/mcp-add.ts';
import { executeSetup, createMigrationPlan, quotePath } from './commands/setup.ts';
import { formatMcpResponse, saveResponseImages } from './formatters.ts';
import { AUTO_SAVE_DEFAULTS } from './config.ts';
import type { CommandResult } from './types/result.ts';
import { exitAfterFlush } from './utils/exit.ts';
import { getErrorMessage } from './utils/error.ts';

/**
 * Format raw result from call commands for CLI output
 */
async function formatRawResult(result: CommandResult): Promise<CommandResult> {
  if (!result.meta?.rawResult) {
    return result;
  }

  const { server, tool, result: mcpResult } = result.meta.rawResult;
  const { rawResult, ...restMeta } = result.meta;

  let output: string;
  try {
    // Images can't print to a terminal, so save them and print their paths.
    const dir = join(process.cwd(), AUTO_SAVE_DEFAULTS.dir);
    output = formatMcpResponse(await saveResponseImages(mcpResult, server, tool, dir));
  } catch (error) {
    // A tool result with isError lands here; report it as a plain error.
    return { success: false, error: `Error: ${getErrorMessage(error)}`, exitCode: 1 };
  }

  return {
    ...result,
    output,
    meta: Object.keys(restMeta).length > 0 ? restMeta : undefined,
  };
}

/**
 * Read `call --stdin` tool arguments. YAML is a superset of JSON, so both parse.
 */
async function readStdinArgs(): Promise<Record<string, unknown>> {
  if (process.stdin.isTTY) {
    throw new Error('--stdin needs piped input (use a pipe or heredoc)');
  }
  process.stdin.setEncoding('utf8');
  let text = '';
  for await (const chunk of process.stdin) {
    text += chunk;
  }
  const data = parseYaml(text);
  if (!data || typeof data !== 'object' || Array.isArray(data)) {
    throw new Error('--stdin input must be a YAML or JSON mapping of tool arguments');
  }
  return data;
}

const __filename = fileURLToPath(import.meta.url);
const __dirname = dirname(__filename);

// Create CLI with nix-clap
const nc = new NixClap({
  name: 'mcpu',
  handlers: {
    'no-action': () => {
      nc.showHelp(null);
      process.exit(0);
    },
  },
})
  .version(VERSION)
  .usage('$0 [options] <command>')
  .init2({
    options: {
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
        desc: 'Output raw/unprocessed schema (for info command)',
      },
      cache: {
        desc: 'Use cache (--no-cache to skip)',
      },
    },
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
        exec: async () => {
          const result = await coreExecute({ argv: process.argv.slice(2) });
          if (result.output) {
            console.log(result.output);
          }
          if (!result.success && result.error) {
            console.error(result.error);
          }
          await exitAfterFlush(result.exitCode || 0);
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
        exec: async () => {
          const result = await coreExecute({ argv: process.argv.slice(2) });
          if (result.output) {
            console.log(result.output);
          }
          if (!result.success && result.error) {
            console.error(result.error);
          }
          await exitAfterFlush(result.exitCode || 0);
        },
      },
      info: {
        desc: 'Show detailed information about specific tools',
        args: '<server string> <tools string..>',
        exec: async () => {
          const result = await coreExecute({ argv: process.argv.slice(2) });
          if (result.output) {
            console.log(result.output);
          }
          if (!result.success && result.error) {
            console.error(result.error);
          }
          await exitAfterFlush(result.exitCode || 0);
        },
      },
      usage: {
        desc: 'Show usage for a server (recommended - auto-selects tools/info/infoc format)',
        args: '<server string> [tool string]',
        exec: async () => {
          const result = await coreExecute({ argv: process.argv.slice(2) });
          if (result.output) {
            console.log(result.output);
          }
          if (!result.success && result.error) {
            console.error(result.error);
          }
          await exitAfterFlush(result.exitCode || 0);
        },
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
        exec: async () => {
          const result = await coreExecute({ argv: process.argv.slice(2) });
          if (result.output) {
            console.log(result.output);
          }
          if (!result.success && result.error) {
            console.error(result.error);
          }
          await exitAfterFlush(result.exitCode || 0);
        },
      },
      call: {
        desc: 'Execute a tool with the given arguments',
        args: '<server string> <tool string> [args string..]',
        allowUnknownOption: true,
        options: {
          stdin: {
            desc: 'Read arguments from stdin as YAML or JSON (--key flags override)',
          },
        },
        exec: async (cmd: any) => {
          let params: Record<string, unknown> | undefined;
          if (cmd.jsonMeta.opts.stdin) {
            try {
              params = await readStdinArgs();
            } catch (error) {
              console.error(`Error: ${getErrorMessage(error)}`);
              await exitAfterFlush(1);
            }
          }
          const rawResult = await coreExecute({ argv: process.argv.slice(2), params });
          const result = await formatRawResult(rawResult);
          if (result.output) {
            console.log(result.output);
          }
          if (!result.success && result.error) {
            console.error(result.error);
          }
          await exitAfterFlush(result.exitCode || 0);
        },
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
        exec: async () => {
          const result = await coreExecute({ argv: process.argv.slice(2) });
          if (result.output) {
            console.log(result.output);
          }
          if (!result.success && result.error) {
            console.error(result.error);
          }
          await exitAfterFlush(result.exitCode || 0);
        },
      },
      'add-json': {
        desc: 'Add an MCP server with a JSON config string',
        args: '<name string> <json string>',
        options: {
          scope: {
            alias: 's',
            desc: 'Config scope: local (default), project, or user',
            args: '<scope string>',
          },
        },
        exec: async (cmd: any) => {
          const opts = cmd.jsonMeta.opts;
          const args = cmd.jsonMeta.args;

          const name = args.name;
          const json = args.json;
          const scope = (opts.scope || 'local') as Scope;

          const result = await addServerJson(name, json, scope);

          console.log(result.message);
          await exitAfterFlush(result.success ? 0 : 1);
        },
      },
      add: {
        desc: 'Add a new MCP server (alias for "mcp add")',
        args: '<name string> [url-or-command string]',
        allowUnknownOption: true,
        options: {
          transport: {
            alias: 't',
            desc: 'Transport type: stdio, http, or sse',
            args: '<type string>',
          },
          scope: {
            alias: 's',
            desc: 'Config scope: local (default), project, or user',
            args: '<scope string>',
          },
          env: {
            alias: 'e',
            desc: 'Environment variable (KEY=VALUE), can be repeated',
            args: '<env string>',
          },
          header: {
            desc: 'HTTP header (KEY=VALUE), can be repeated',
            args: '<header string>',
          },
        },
        exec: async (cmd: any) => {
          const opts = cmd.jsonMeta.opts;
          const args = cmd.jsonMeta.args;

          // Get args after -- from process.argv
          const ddIndex = process.argv.indexOf('--');
          const restArgs = ddIndex !== -1 ? process.argv.slice(ddIndex + 1) : [];

          const name = args.name;
          const transport = (opts.transport || 'stdio') as 'stdio' | 'http' | 'sse';
          const scope = (opts.scope || 'local') as Scope;

          // Parse env flags (can be string or array)
          const envFlags = Array.isArray(opts.env) ? opts.env : (opts.env ? [opts.env] : []);
          const env = parseEnvFlags(envFlags);

          // Parse header flags (can be string or array)
          const headerFlags = Array.isArray(opts.header) ? opts.header : (opts.header ? [opts.header] : []);
          const headers = parseHeaderFlags(headerFlags);

          // For http/sse, the second positional arg is the URL
          // For stdio, remaining args after -- form the command
          let url: string | undefined;
          let command: string[] | undefined;

          if (transport === 'http' || transport === 'sse') {
            url = args['url-or-command'];
          } else {
            // Stdio: command is everything after --
            if (restArgs.length > 0) {
              command = restArgs;
            } else if (args['url-or-command']) {
              // Allow single command without --
              command = [args['url-or-command']];
            }
          }

          const result = await addServer({
            name,
            transport,
            scope,
            url,
            command,
            env,
            headers,
          });

          console.log(result.message);
          await exitAfterFlush(result.success ? 0 : 1);
        },
      },
      mcp: {
        desc: 'MCP server management commands',
        subCommands: {
          'add-json': {
            desc: 'Add an MCP server with a JSON config string',
            args: '<name string> <json string>',
            options: {
              scope: {
                alias: 's',
                desc: 'Config scope: local (default), project, or user',
                args: '<scope string>',
              },
            },
            exec: async (cmd: any) => {
              const opts = cmd.jsonMeta.opts;
              const args = cmd.jsonMeta.args;

              const name = args.name;
              const json = args.json;
              const scope = (opts.scope || 'local') as Scope;

              const result = await addServerJson(name, json, scope);

              console.log(result.message);
              await exitAfterFlush(result.success ? 0 : 1);
            },
          },
          add: {
            desc: 'Add a new MCP server',
            args: '<name string> [url-or-command string]',
            allowUnknownOption: true,
            options: {
              transport: {
                alias: 't',
                desc: 'Transport type: stdio, http, or sse',
                args: '<type string>',
              },
              scope: {
                alias: 's',
                desc: 'Config scope: local (default), project, or user',
                args: '<scope string>',
              },
              env: {
                alias: 'e',
                desc: 'Environment variable (KEY=VALUE), can be repeated',
                args: '<env string>',
              },
              header: {
                desc: 'HTTP header (KEY=VALUE), can be repeated',
                args: '<header string>',
              },
            },
            exec: async (cmd: any) => {
              const opts = cmd.jsonMeta.opts;
              const args = cmd.jsonMeta.args;

              // Get args after -- from process.argv
              const ddIndex = process.argv.indexOf('--');
              const restArgs = ddIndex !== -1 ? process.argv.slice(ddIndex + 1) : [];

              const name = args.name;
              const transport = (opts.transport || 'stdio') as 'stdio' | 'http' | 'sse';
              const scope = (opts.scope || 'local') as Scope;

              // Parse env flags (can be string or array)
              const envFlags = Array.isArray(opts.env) ? opts.env : (opts.env ? [opts.env] : []);
              const env = parseEnvFlags(envFlags);

              // Parse header flags (can be string or array)
              const headerFlags = Array.isArray(opts.header) ? opts.header : (opts.header ? [opts.header] : []);
              const headers = parseHeaderFlags(headerFlags);

              // For http/sse, the second positional arg is the URL
              // For stdio, remaining args after -- form the command
              let url: string | undefined;
              let command: string[] | undefined;

              if (transport === 'http' || transport === 'sse') {
                url = args['url-or-command'];
              } else {
                // Stdio: command is everything after --
                if (restArgs.length > 0) {
                  command = restArgs;
                } else if (args['url-or-command']) {
                  // Allow single command without --
                  command = [args['url-or-command']];
                }
              }

              const result = await addServer({
                name,
                transport,
                scope,
                url,
                command,
                env,
                headers,
              });

              console.log(result.message);
              await exitAfterFlush(result.success ? 0 : 1);
            },
          },
        },
      },
      'agent-guide': {
        desc: 'Print bash tool usage guide for AI agents',
        exec: async () => {
          // Read AGENT-INSTRUCTIONS.md from the setup directory
          const setupDir = join(__dirname, '..', 'setup');
          const agentInstructionsPath = join(setupDir, 'AGENT-INSTRUCTIONS.md');

          let agentInstructions: string;
          try {
            agentInstructions = readFileSync(agentInstructionsPath, 'utf-8');
          } catch (err) {
            console.error(`Error: Could not read ${agentInstructionsPath}`);
            await exitAfterFlush(1);
          }

          console.log(`Please complete the following tasks:
1. Please add the MCPU Instructions to the agent file user specified, in an appropriate location. Integrate it naturally into any existing structure.
If user didn't specify an agent file, then use AGENTS.md.

--- BEGIN MCPU Instructions CONTENT ---
${agentInstructions}
--- END MCPU Instructions CONTENT ---

2. Update CLAUDE.md (if present, and not the file used in step 1)
See AGENTS.md for details about using MCPU to talk to MCP servers.
`);
        },
      },
      setup: {
        desc: 'Migrate MCP servers from Claude config to MCPU',
        options: {
          'dry-run': {
            desc: 'Show what would be migrated without making changes',
          },
          yes: {
            alias: 'y',
            desc: 'Skip confirmation prompts',
          },
        },
        exec: async (cmd: any) => {
          const opts = cmd.jsonMeta.opts;
          const dryRun = opts['dry-run'] || false;

          if (dryRun) {
            // Call executeSetup with dry-run option - it handles all the logic
            const result = await executeSetup({ dryRun: true, yes: opts.yes, verbose: opts.verbose });

            if (!result.success) {
              console.error(result.message);
              await exitAfterFlush(1);
            }

            console.log(result.message);
            await exitAfterFlush(0);
          }

          // Execute migration
          const result = await executeSetup({ dryRun: false, yes: opts.yes });

          if (!result.success) {
            console.error(result.message);

            // Show which configs were checked even on failure
            if (result.plan?.sources && result.plan.sources.length > 0) {
              console.log();
              console.log('Configs checked:');
              for (const profile of result.plan.sources) {
                console.log(`  ${profile.name}: ${quotePath(profile.configPath)}`);
              }
            }

            await exitAfterFlush(1);
          }

          console.log(colors.green('✓') + ' ' + result.message);
          if (result.plan) {
            console.log();
            console.log('Migrated servers:');
            for (const name of Object.keys(result.plan.servers)) {
              console.log(`  ${colors.green('+')} ${name}`);
            }

            // Show note if no servers were found
            if (result.noServersFound) {
              console.log(colors.yellow('Note:') + ' No MCP servers were found to migrate, but MCPU is now configured.');
            }

            console.log();
            console.log(`MCPU config: ${quotePath(result.plan.mcpuConfigPath)}`);

            // Show which configs were checked
            if (result.plan.checkedPaths) {
              console.log();
              console.log('Checked configs:');

              const foundConfigs: string[] = [];
              const notFoundConfigs: string[] = [];
              const sourcePaths = new Set(result.plan.sources.map(p => p.configPath));

              for (const [name, path] of Object.entries(result.plan.checkedPaths)) {
                const found = sourcePaths.has(path);

                if (found) {
                  foundConfigs.push(`  ${name}: ${colors.cyan(quotePath(path))} (${colors.green('✓ updated')})`);
                } else {
                  notFoundConfigs.push(`  ${name}: ${colors.dim(quotePath(path))} (${colors.dim('not found')})`);
                }
              }

              for (const cfg of foundConfigs) {
                console.log(cfg);
              }
              for (const cfg of notFoundConfigs) {
                console.log(cfg);
              }
            }
          }
          await exitAfterFlush(0);
        },
      },
    },
  });

// Custom help message
nc.on('pre-help', () => {
  console.log();
  console.log(colors.bold('MCPU - Universal MCP gateway for any AI agent'));
  console.log();
});

nc.on('post-help', () => {
  console.log();
  console.log(colors.bold('Examples:'));
  console.log();
  console.log('  # List all configured servers');
  console.log('  $ mcpu servers');
  console.log();
  console.log('  # List all tools from all servers');
  console.log('  $ mcpu tools');
  console.log();
  console.log('  # List tools from specific servers');
  console.log('  $ mcpu tools filesystem');
  console.log('  $ mcpu tools filesystem database');
  console.log();
  console.log('  # Show details about specific tools');
  console.log('  $ mcpu info filesystem read_file');
  console.log('  $ mcpu info filesystem read_file write_file');
  console.log();
  console.log('  # Call a tool with arguments');
  console.log('  $ mcpu call filesystem read_file --path=/etc/hosts');
  console.log('  $ mcpu call filesystem read_file --path /etc/hosts');
  console.log();
  console.log('  # Call a tool with YAML from stdin');
  console.log('  $ mcpu call filesystem read_file --stdin <<< \'path: /etc/hosts\'');
  console.log();
  console.log('  # Run JavaScript with mcpuMux access');
  console.log('  $ mcpu exec --file ./script.js');
  console.log();
  console.log('  # Authenticate to a remote MCP server (OAuth)');
  console.log('  $ mcpu auth figma');
  console.log('  $ mcpu auth --list [--json]');
  console.log('  $ mcpu auth --logout figma');
  console.log();
  console.log(colors.bold('Config Sources (priority order):'));
  console.log('  1. --config flag');
  console.log('  2. .config/mcpu/config.local.json (local project config)');
  console.log('  3. $XDG_CONFIG_HOME/mcpu/config.json or ~/.config/mcpu/config.json');
  console.log();
});

// Parse and execute
await nc.parseAsync();
