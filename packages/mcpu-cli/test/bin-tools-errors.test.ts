import { describe, it, expect, beforeAll, afterAll } from 'vitest';
import { spawn } from 'node:child_process';
import { createServer, type Server } from 'node:http';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { AddressInfo } from 'node:net';

// `mcpu tools` must report servers it cannot reach, not show them as 0 tools.
describe('mcpu tools with failing servers', () => {
  let root: string;
  let env: NodeJS.ProcessEnv;
  let http: Server;
  const bin = join(__dirname, '..', 'bin', 'mcpu.mjs');

  beforeAll(async () => {
    // Answers every request like a server that rejects the user.
    http = createServer((_req, res) => {
      res.writeHead(404, { 'Content-Type': 'text/plain' });
      res.end('Not enough user permissions');
    });
    await new Promise<void>((resolve) => http.listen(0, '127.0.0.1', resolve));
    const { port } = http.address() as AddressInfo;

    root = mkdtempSync(join(tmpdir(), 'mcpu-tools-errors-'));
    const configDir = join(root, 'config', 'mcpu');
    mkdirSync(configDir, { recursive: true });
    writeFileSync(join(configDir, 'config.json'), JSON.stringify({
      echo: { command: process.execPath, args: [join(__dirname, 'fixtures', 'echo-args-server.mjs')] },
      dead: { command: process.execPath, args: ['-e', 'process.exit(1)'] },
      denied: { url: `http://127.0.0.1:${port}/mcp` },
    }));
    env = {
      ...process.env,
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_STATE_HOME: join(root, 'state'),
      XDG_CACHE_HOME: join(root, 'cache'),
      XDG_DATA_HOME: join(root, 'data'),
    };
  });

  afterAll(async () => {
    await new Promise((resolve) => http.close(resolve));
    rmSync(root, { recursive: true, force: true });
  });

  // Async spawn: spawnSync would block the in-process HTTP server.
  function run(args: string[]): Promise<{ status: number | null; stdout: string; stderr: string }> {
    return new Promise((resolve, reject) => {
      const child = spawn(process.execPath, [bin, ...args], { cwd: root, env });
      let stdout = '';
      let stderr = '';
      child.stdout.on('data', (d) => { stdout += d; });
      child.stderr.on('data', (d) => { stderr += d; });
      child.on('error', reject);
      child.on('close', (status) => resolve({ status, stdout, stderr }));
    });
  }

  it('reports an HTTP server that answers 404', async () => {
    const result = await run(['tools', 'denied']);
    expect(result.stderr).toContain('denied: error:');
    expect(result.stderr).toContain('Not enough user permissions');
    expect(result.stdout).not.toContain('No tools available');
    expect(result.status).not.toBe(0);
  }, 60000);

  it('reports a stdio server that exits at once', async () => {
    const result = await run(['tools', 'dead']);
    expect(result.stderr).toContain('dead: error:');
    expect(result.status).not.toBe(0);
  }, 60000);

  it('lists healthy servers and reports the failed ones', async () => {
    const result = await run(['tools', '--names', 'echo', 'dead', 'denied']);
    expect(result.stdout).toContain('MCP server: echo');
    expect(result.stdout).toContain('- echo');
    expect(result.stdout).toContain('dead: error:');
    expect(result.stdout).toContain('denied: error: ');
    expect(result.stdout).toContain('Not enough user permissions');
    expect(result.stdout).toContain('Total: 2 tools across 1 servers, 2 failed');
    expect(result.status).toBe(1);
  }, 60000);

  it('includes an error entry per failed server in --json output', async () => {
    const result = await run(['--json', 'tools', 'echo', 'denied']);
    expect(result.status).toBe(1);
    const data = JSON.parse(result.stdout);
    expect(data.tools.map((t: any) => t.server)).toEqual(['echo', 'echo']);
    expect(data.errors).toHaveLength(1);
    expect(data.errors[0].server).toBe('denied');
    expect(data.errors[0].error).toContain('Not enough user permissions');
  }, 60000);
});
