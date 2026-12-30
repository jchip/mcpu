import { describe, it, expect, beforeAll, afterAll } from 'vitest';
import { spawn } from 'node:child_process';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';
import { saveOAuthData } from '../src/oauth-store.ts';

// End to end: which login each command sends, for a server with an account per profile.
// The HTTP server's `whoami` tool returns the bearer token; only the main login has `write`.
describe('--profile', () => {
  const bin = (name: string) => join(__dirname, '..', 'bin', `${name}.mjs`);
  const originalConfigHome = process.env.XDG_CONFIG_HOME;
  let root: string;
  let env: Record<string, string>;
  let server: Server;
  let url: string;

  beforeAll(async () => {
    server = createServer((req, res) => {
      let body = '';
      req.on('data', chunk => { body += chunk; });
      req.on('end', () => {
        const reply = (status: number, value: unknown) => {
          res.writeHead(status, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify(value));
        };
        if (req.url !== '/mcp') return reply(404, {});
        if (req.method !== 'POST') return reply(405, {});
        const token = /^Bearer (.+)$/.exec(req.headers.authorization ?? '')?.[1];
        if (!token) return reply(401, { error: 'invalid_token' });
        const message = JSON.parse(body);
        if (message.id === undefined) return res.writeHead(202).end();
        const tool = (name: string) => ({ name, inputSchema: { type: 'object', properties: { profile: { type: 'string' } } } });
        const results: Record<string, () => unknown> = {
          initialize: () => ({
            protocolVersion: message.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'who', version: '1' },
          }),
          'tools/list': () => ({ tools: [tool('whoami'), ...(token === 'main' ? [tool('write')] : [])] }),
          'tools/call': () => ({ content: [{ type: 'text', text: JSON.stringify({ token, args: message.params.arguments ?? {} }) }] }),
        };
        return reply(200, { jsonrpc: '2.0', id: message.id, result: results[message.method]() });
      });
    });
    await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
    url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/mcp`;

    root = mkdtempSync(join(tmpdir(), 'mcpu-profile-'));
    env = {
      ...(process.env as Record<string, string>),
      XDG_CONFIG_HOME: join(root, 'config'),
      XDG_STATE_HOME: join(root, 'state'),
      XDG_CACHE_HOME: join(root, 'cache'),
      XDG_DATA_HOME: join(root, 'data'),
    };
    mkdirSync(join(root, 'config', 'mcpu'), { recursive: true });
    const wiki = { url, profiles: { codex: { account: 'ro' }, guest: { account: 'nobody' } } };
    writeFileSync(join(root, 'config', 'mcpu', 'config.json'), JSON.stringify({ wiki }));
    writeFileSync(join(root, 'extra.json'), JSON.stringify({ extra: { url, profiles: { only: { account: 'ro' } } } }));

    process.env.XDG_CONFIG_HOME = env.XDG_CONFIG_HOME;
    for (const name of ['wiki', 'extra']) {
      await saveOAuthData(name, { serverUrl: url, tokens: { access_token: 'main', token_type: 'Bearer' } });
      await saveOAuthData(name, { serverUrl: url, account: 'ro', tokens: { access_token: 'ro', token_type: 'Bearer' } });
    }
  });

  afterAll(async () => {
    if (originalConfigHome === undefined) delete process.env.XDG_CONFIG_HOME;
    else process.env.XDG_CONFIG_HOME = originalConfigHome;
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
    rmSync(root, { recursive: true, force: true });
  });

  // Async spawn: the HTTP server runs in this process.
  const mcpu = (...args: string[]) => new Promise<{ code: number | null; out: string; err: string }>(resolve => {
    const child = spawn(process.execPath, [bin('mcpu'), ...args], { cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    let err = '';
    child.stdout.on('data', chunk => { out += chunk; });
    child.stderr.on('data', chunk => { err += chunk; });
    child.on('close', code => resolve({ code, out, err }));
  });

  describe('mcpu', () => {
    it('uses the shared login without a profile and the profile account with one', async () => {
      expect(JSON.parse((await mcpu('call', 'wiki', 'whoami')).out).token).toBe('main');
      expect(JSON.parse((await mcpu('--profile', 'codex', 'call', 'wiki', 'whoami')).out).token).toBe('ro');
      expect(JSON.parse((await mcpu('--profile=codex', 'call', 'wiki', 'whoami')).out).token).toBe('ro');
    }, 30_000);

    it('leaves --profile after `call` to the tool', async () => {
      const plain = JSON.parse((await mcpu('call', 'wiki', 'whoami', '--profile=x')).out);
      expect(plain).toEqual({ token: 'main', args: { profile: 'x' } });
      const spaced = JSON.parse((await mcpu('call', 'wiki', 'whoami', '--profile', 'x')).out);
      expect(spaced).toEqual({ token: 'main', args: { profile: 'x' } });
      const both = JSON.parse((await mcpu('--profile', 'codex', 'call', 'wiki', 'whoami', '--profile=x')).out);
      expect(both).toEqual({ token: 'ro', args: { profile: 'x' } });
    }, 30_000);

    it('caches tool lists per account', async () => {
      expect((await mcpu('tools', 'wiki')).out).toContain('write');
      expect((await mcpu('--profile', 'codex', 'tools', 'wiki')).out).not.toContain('write');
      expect((await mcpu('tools', 'wiki', '--profile', 'codex')).out).not.toContain('write');
      expect((await mcpu('tools', 'wiki')).out).toContain('write');
    }, 30_000);

    it('passes --profile and --config on to exec', async () => {
      const code = (name: string) => `return (await mcpuMux({ argv: ['call', '${name}', 'whoami'] })).token`;
      const wiki = await mcpu('--profile', 'codex', 'exec', '--code', code('wiki'));
      expect(wiki.out.trim(), wiki.err).toBe('ro');
      const extra = await mcpu('--config', join(root, 'extra.json'), '--profile', 'only', 'exec', '--code', code('extra'));
      expect(extra.out.trim(), extra.err).toBe('ro');
    }, 30_000);

    it('fails on a profile no server has', async () => {
      const result = await mcpu('--profile', 'codx', 'call', 'wiki', 'whoami');
      expect(result.code).toBe(1);
      expect(result.err).toContain('Profile "codx" not found in mcpu config. Profiles: codex, guest');
      expect(result.out).toBe('');
    }, 30_000);

    it('names the profile in the login hint', async () => {
      const result = await mcpu('--profile', 'guest', 'call', 'wiki', 'whoami');
      expect(result.code).toBe(1);
      expect(result.err).toContain('Run: mcpu --profile guest auth wiki');
    }, 30_000);
  });

  describe('mcpu-mcp', () => {
    async function withSession(args: string[], fn: (mux: (...argv: string[]) => Promise<any>) => Promise<void>) {
      const client = new Client({ name: 'test', version: '1.0.0' });
      await client.connect(new StdioClientTransport({
        command: process.execPath, args: [bin('mcpu-mcp'), ...args], cwd: root, env, stderr: 'ignore',
      }));
      try {
        await fn(async (...argv) => {
          const result: any = await client.callTool({ name: 'mux', arguments: { argv } });
          return { text: result.content[0].text, isError: Boolean(result.isError) };
        });
      } finally {
        await client.close();
      }
    }

    it('keeps its profile for every command', async () => {
      await withSession(['--profile', 'codex'], async (mux) => {
        expect((await mux('tools', 'wiki')).text).not.toContain('write');
        await mux('connect', 'wiki');
        expect(JSON.parse((await mux('call', 'wiki', 'whoami')).text).token).toBe('ro');
        await mux('reconnect', 'wiki');
        expect(JSON.parse((await mux('call', 'wiki', 'whoami')).text).token).toBe('ro');
        expect((await mux('auth', '--list')).text).toMatch(/wiki +ro +logged in/);
        const code = `return (await mcpuMux({ argv: ['call', 'wiki', 'whoami'] })).token`;
        expect((await mux('exec', '--code', code)).text).toBe('ro');
      });
    }, 30_000);

    it('refuses to switch profile inside a session', async () => {
      await withSession([], async (mux) => {
        const result = await mux('--profile', 'codex', 'call', 'wiki', 'whoami');
        expect(result.isError).toBe(true);
        expect(result.text).toContain('This session uses no profile');
      });
    }, 30_000);

    it('finds the profile in its --config file for every command', async () => {
      await withSession(['--config', join(root, 'extra.json'), '--profile', 'only'], async (mux) => {
        expect((await mux('tools', 'extra')).text).not.toContain('write');
        expect(JSON.parse((await mux('call', 'extra', 'whoami')).text).token).toBe('ro');
      });
    }, 30_000);

    it('does not start with a profile no server has', async () => {
      await expect(withSession(['--profile', 'codx'], async () => {})).rejects.toThrow();
    }, 30_000);
  });
});
