import { describe, it, expect, beforeEach, afterEach } from 'vitest';
import { spawn } from 'node:child_process';
import { createServer, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { MCPClient } from '../src/client.ts';
import { clearOAuthTokens, loadOAuthData, saveOAuthData } from '../src/oauth-store.ts';

/**
 * An MCP server plus authorization server with rotating refresh tokens.
 * Reusing a spent refresh token revokes the whole login, as strict providers do.
 */
class RotatingServer {
  generation = 1;
  refreshes = 0;
  revoked = false;
  // Delay token replies so concurrent refreshes overlap.
  tokenDelayMs = 0;
  onRefresh?: () => void;
  private server!: Server;
  base = '';

  get url(): string {
    return `${this.base}/mcp`;
  }

  async start(): Promise<void> {
    this.server = createServer((req, res) => {
      let body = '';
      req.on('data', chunk => { body += chunk; });
      req.on('end', () => void this.handle(req.method!, req.url!, req.headers.authorization, body, res));
    });
    await new Promise<void>(resolve => this.server.listen(0, '127.0.0.1', resolve));
    this.base = `http://127.0.0.1:${(this.server.address() as AddressInfo).port}`;
  }

  async stop(): Promise<void> {
    this.server.closeAllConnections();
    await new Promise(resolve => this.server.close(resolve));
  }

  /** Expire the current access token without telling anyone. */
  expire(): void {
    this.expired = this.generation;
  }
  private expired = 0;

  private async handle(method: string, path: string, auth: string | undefined, body: string, res: any): Promise<void> {
    const json = (status: number, value: unknown) => {
      res.writeHead(status, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify(value));
    };
    if (path.startsWith('/.well-known/oauth-protected-resource')) {
      return json(200, { resource: this.url, authorization_servers: [this.base] });
    }
    if (path.startsWith('/.well-known/oauth-authorization-server')) {
      return json(200, {
        issuer: this.base,
        authorization_endpoint: `${this.base}/authorize`,
        token_endpoint: `${this.base}/token`,
        response_types_supported: ['code'],
        code_challenge_methods_supported: ['S256'],
        token_endpoint_auth_methods_supported: ['none'],
      });
    }
    if (path === '/token') {
      this.refreshes++;
      if (new URLSearchParams(body).get('refresh_token') !== `rt${this.generation}`) this.revoked = true;
      if (!this.revoked) this.generation++;
      const reply = { access_token: `at${this.generation}`, token_type: 'Bearer', refresh_token: `rt${this.generation}`, expires_in: 3600 };
      this.onRefresh?.();
      await new Promise(resolve => setTimeout(resolve, this.tokenDelayMs));
      return this.revoked ? json(400, { error: 'invalid_grant' }) : json(200, reply);
    }
    if (path !== '/mcp') return json(404, {});
    if (method !== 'POST') return json(405, {});
    if (this.revoked || this.expired === this.generation || auth !== `Bearer at${this.generation}`) {
      return json(401, { error: 'invalid_token' });
    }
    const message = JSON.parse(body);
    if (message.id === undefined) {
      res.writeHead(202);
      return res.end();
    }
    return json(200, {
      jsonrpc: '2.0',
      id: message.id,
      result: message.method === 'initialize'
        ? { protocolVersion: message.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'rotating', version: '1' } }
        : { tools: [] },
    });
  }
}

describe('shared OAuth login', () => {
  const originalConfigHome = process.env.XDG_CONFIG_HOME;
  let configHome: string;
  let server: RotatingServer;

  beforeEach(async () => {
    configHome = await mkdtemp(join(tmpdir(), 'mcpu-refresh-'));
    process.env.XDG_CONFIG_HOME = configHome;
    server = new RotatingServer();
    await server.start();
    await saveOAuthData('demo', {
      serverUrl: server.url,
      clientInformation: { client_id: 'cid', issuer: server.base },
      tokens: { access_token: 'at1', token_type: 'Bearer', refresh_token: 'rt1', issuer: server.base },
    });
  });

  afterEach(async () => {
    await server.stop();
    if (originalConfigHome === undefined) delete process.env.XDG_CONFIG_HOME;
    else process.env.XDG_CONFIG_HOME = originalConfigHome;
    await rm(configHome, { recursive: true, force: true });
  });

  const connect = () => new MCPClient().connect('demo', { url: server.url });
  const saved = async () => (await loadOAuthData('demo', server.url))?.tokens;

  it('uses tokens another session refreshed', async () => {
    const a = await connect();
    const b = await connect();
    server.expire();
    await a.client.listTools();
    await b.client.listTools();
    expect(server.refreshes).toBe(1);

    // The older session's next refresh must use the rotated token.
    server.expire();
    await b.client.listTools();
    expect(server.revoked).toBe(false);
    expect(await saved()).toMatchObject({ access_token: 'at3', refresh_token: 'rt3' });
    await Promise.all([a.client.close(), b.client.close()]);
  });

  it('refreshes once when sessions expire together', async () => {
    const sessions = await Promise.all([connect(), connect(), connect()]);
    server.tokenDelayMs = 200;
    server.expire();
    await Promise.all(sessions.map(s => s.client.listTools()));
    expect(server.refreshes).toBe(1);
    expect(await saved()).toMatchObject({ access_token: 'at2', refresh_token: 'rt2' });
    await Promise.all(sessions.map(s => s.client.close()));
  });

  it('refreshes once across processes', async () => {
    server.tokenDelayMs = 500;
    server.expire();
    const script = `
      import { MCPClient } from ${JSON.stringify(new URL('../src/client.ts', import.meta.url).href)};
      const c = await new MCPClient().connect('demo', { url: ${JSON.stringify(server.url)} });
      await c.client.listTools();
      await c.client.close();
      process.exit(0);`;
    const run = () => new Promise<{ code: number | null; stderr: string }>(resolve => {
      const child = spawn(process.execPath, ['--input-type=module', '-e', script], { stdio: ['ignore', 'ignore', 'pipe'] });
      let stderr = '';
      child.stderr.on('data', chunk => { stderr += chunk; });
      child.on('close', code => resolve({ code, stderr }));
    });
    for (const result of await Promise.all([run(), run(), run()])) {
      expect(result.code, result.stderr).toBe(0);
    }
    expect(server.refreshes).toBe(1);
  }, 20_000);

  it('refreshes a named account without touching the shared login', async () => {
    const shared = await saved();
    await saveOAuthData('demo', {
      serverUrl: server.url,
      account: 'work',
      clientInformation: { client_id: 'cid', issuer: server.base },
      tokens: { access_token: 'at1', token_type: 'Bearer', refresh_token: 'rt1', issuer: server.base },
    });
    const session = await new MCPClient().connect('demo', { url: server.url, account: 'work' });
    server.expire();
    await session.client.listTools();
    expect((await loadOAuthData('demo', server.url, 'work'))?.tokens).toMatchObject({ access_token: 'at2', refresh_token: 'rt2' });
    expect(await saved()).toEqual(shared);
    await session.client.close();
  });

  it('stops using a login that was logged out elsewhere', async () => {
    const session = await connect();
    await clearOAuthTokens('demo', server.url);
    await expect(session.client.listTools()).rejects.toThrow('Run: mcpu auth demo');
    expect(await saved()).toBeUndefined();
    await session.client.close();
  });

  it('a logout during a refresh is not undone by it', async () => {
    const { logout } = await import('../src/auth.ts');
    const session = await connect();
    server.tokenDelayMs = 200;
    server.expire();
    let loggedOut: Promise<unknown> | undefined;
    server.onRefresh = () => { loggedOut = logout('demo'); };
    await session.client.listTools().catch(() => {});
    await loggedOut;
    expect(await saved()).toBeUndefined();
    await session.client.close();
  });
});
