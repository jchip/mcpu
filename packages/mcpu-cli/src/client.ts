import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';
import { StreamableHTTPClientTransport, StreamableHTTPError } from '@modelcontextprotocol/sdk/client/streamableHttp.js';
import { WebSocketClientTransport } from '@modelcontextprotocol/sdk/client/websocket.js';
import { UnauthorizedError, type OAuthClientProvider } from '@modelcontextprotocol/sdk/client/auth.js';
import {
  OAuthTokensSchema, type OAuthClientInformationMixed, type OAuthClientMetadata, type OAuthTokens,
} from '@modelcontextprotocol/sdk/shared/auth.js';
import { AjvJsonSchemaValidator } from '@modelcontextprotocol/sdk/validation/ajv-provider.js';
import type { Tool } from '@modelcontextprotocol/sdk/types.js';
import type { jsonSchemaValidator, JsonSchemaType } from '@modelcontextprotocol/sdk/validation/index.js';
import type { HttpConfig, MCPServerConfig, StdioConfig } from './types.ts';
import { isHttpConfig, isStdioConfig, DEFAULT_REQUEST_TIMEOUT_MS } from './types.ts';
import type { Transport } from '@modelcontextprotocol/sdk/shared/transport.js';
import { logServerSpawn, logServerError } from './logging.ts';
import type pino from 'pino';
import { createServer, type IncomingMessage, type Server as HttpServer, type ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';
import { randomUUID } from 'node:crypto';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { loadOAuthData, saveOAuthData, withOAuthRefreshLock, type OAuthServerData } from './oauth-store.ts';
import type { ExtendedServerConfig } from './config.ts';
import { recordActivity } from './daemon/activity.ts';
import { getErrorMessage } from './utils/error.ts';
import { trustSystemCAs } from './utils/system-ca.ts';

/**
 * Recursively remove additionalProperties: false from a JSON schema
 * This relaxes output validation to allow servers to return extra fields
 */
export function relaxSchema(schema: Record<string, unknown> | undefined): void {
  if (!schema || typeof schema !== 'object') return;

  // Remove additionalProperties: false (but leave additionalProperties: true or other values)
  if (schema.additionalProperties === false) {
    delete schema.additionalProperties;
  }

  // Recurse into nested schemas
  if (schema.properties && typeof schema.properties === 'object') {
    for (const prop of Object.values(schema.properties as Record<string, unknown>)) {
      relaxSchema(prop as Record<string, unknown>);
    }
  }
  if (schema.items && typeof schema.items === 'object') {
    relaxSchema(schema.items as Record<string, unknown>);
  }
  if (schema.allOf && Array.isArray(schema.allOf)) {
    schema.allOf.forEach((s: unknown) => relaxSchema(s as Record<string, unknown>));
  }
  if (schema.anyOf && Array.isArray(schema.anyOf)) {
    schema.anyOf.forEach((s: unknown) => relaxSchema(s as Record<string, unknown>));
  }
  if (schema.oneOf && Array.isArray(schema.oneOf)) {
    schema.oneOf.forEach((s: unknown) => relaxSchema(s as Record<string, unknown>));
  }
}

/**
 * JSON Schema validator that relaxes additionalProperties constraints
 * Wraps AjvJsonSchemaValidator but strips additionalProperties: false before compiling
 */
export class RelaxedAjvJsonSchemaValidator implements jsonSchemaValidator {
  private inner = new AjvJsonSchemaValidator();

  getValidator<T>(schema: JsonSchemaType) {
    const relaxed = structuredClone(schema) as Record<string, unknown>;
    relaxSchema(relaxed);
    return this.inner.getValidator<T>(relaxed as JsonSchemaType);
  }
}

export interface MCPConnection {
  client: Client;
  transport: Transport;
  serverName: string;
  connectionId?: string;  // Optional connection ID from daemon
  stderrBuffer?: string[];  // Buffer for stderr output from stdio servers
  logger?: pino.Logger;  // Optional logger instance
  oauthFlow?: OAuthAuthFlow;
}

const OAUTH_CALLBACK_TIMEOUT_MS = 5 * 60 * 1000;
// Well under the refresh lock's stale time.
const OAUTH_REFRESH_TIMEOUT_MS = 30_000;
// The SDK caps one stdio message at 10 MB; large screenshots need more.
const STDIO_MAX_MESSAGE_BYTES = 100 * 1024 * 1024;
// Hosted client ID metadata document; its redirect_uris must list DEFAULT_REDIRECT_URI.
const MCPU_CLIENT_METADATA_URL = 'https://mcpu.pages.dev/oauth/client.json';
const DEFAULT_REDIRECT_URI = 'http://127.0.0.1:47613/callback';
const CREDENTIAL_HEADERS = new Set([
  'authorization',
  'proxy-authorization',
  'cookie',
  'x-api-key',
  'api-key',
  'x-auth-token',
  'x-access-token',
]);

function hasCredentialHeaders(headers?: Record<string, string>): boolean {
  if (!headers) return false;
  return Object.keys(headers).some(key => CREDENTIAL_HEADERS.has(key.toLowerCase()));
}

// HTTP status from SDK errors: transport errors carry a code, auth errors only say "HTTP <n>".
function httpStatusOf(error: unknown): number | undefined {
  if (error instanceof StreamableHTTPError && typeof error.code === 'number') {
    return error.code;
  }
  const match = /HTTP (\d{3})\b/.exec(String(error));
  return match ? Number(match[1]) : undefined;
}

/** The command that logs in to the server, with the profile that chose its account. */
function authCommand(serverName: string, profile?: string): string {
  return `mcpu ${profile ? `--profile ${profile} ` : ''}auth ${serverName}`;
}

function oauthLoginRequiredMessage(serverName: string, profile?: string): string {
  return `OAuth login required for "${serverName}". Run: ${authCommand(serverName, profile)}`;
}

/** What an HTTP server's config says about its login. */
type LoginConfig = Pick<HttpConfig, 'oauth' | 'account'> & Pick<ExtendedServerConfig, 'profile'>;

class OAuthAuthFlow implements OAuthClientProvider {
  private callbackServer: HttpServer;
  private redirectUri: string;
  private started = false;
  private clientInfo?: OAuthClientInformationMixed;
  private readonly configuredClient?: OAuthClientInformationMixed;
  private savedTokens?: OAuthTokens;
  private tokensExpireAt?: string;
  // Access token the server last refused.
  private rejectedAccessToken?: string;
  // Access tokens from refreshes, which are already on disk when the SDK saves them.
  private readonly refreshedAccessTokens = new Set<string>();
  private verifier?: string;
  private expectedState?: string;
  private authCodeResolve?: (code: string) => void;
  private authCodeReject?: (error: Error) => void;
  private authCodePromise: Promise<string>;
  private readonly metadata: OAuthClientMetadata;
  private readonly callbackPath: string;
  readonly clientMetadataUrl?: string;
  // Plain fields, not parameter properties: Node's type stripping can't run those.
  private readonly serverName: string;
  private readonly oauthConfig: HttpConfig['oauth'];
  private readonly account?: string;
  private readonly profile?: string;
  private readonly serverUrl: string;
  private readonly interactive: boolean;
  private readonly logger?: pino.Logger;

  private constructor(
    serverName: string,
    config: LoginConfig,
    persistedData: OAuthServerData | undefined,
    serverUrl: string,
    interactive: boolean,
    logger?: pino.Logger
  ) {
    this.serverName = serverName;
    const oauthConfig = config.oauth;
    this.oauthConfig = oauthConfig;
    this.account = config.account;
    this.profile = config.profile;
    this.serverUrl = serverUrl;
    this.interactive = interactive;
    this.logger = logger;
    this.callbackServer = createServer(this.handleCallback.bind(this));
    this.authCodePromise = new Promise<string>((resolve, reject) => {
      this.authCodeResolve = resolve;
      this.authCodeReject = reject;
    });
    // A callback error can arrive before anyone awaits the code.
    this.authCodePromise.catch(() => {});
    this.redirectUri = oauthConfig?.redirectUri || persistedData?.redirectUri || DEFAULT_REDIRECT_URI;
    this.callbackPath = new URL(this.redirectUri).pathname || '/callback';
    this.metadata = {
      client_name: `mcpu-${serverName}`,
      redirect_uris: [this.redirectUri],
      grant_types: ['authorization_code', 'refresh_token'],
      response_types: ['code'],
    };
    // No default scope: the SDK falls back to what the server advertises.
    const scope = oauthConfig?.scope || persistedData?.scope;
    if (scope) {
      this.metadata.scope = scope;
    }

    const tokenEndpointAuthMethod = oauthConfig?.tokenEndpointAuthMethod || persistedData?.tokenEndpointAuthMethod;
    if (tokenEndpointAuthMethod) {
      this.metadata.token_endpoint_auth_method = tokenEndpointAuthMethod as 'client_secret_basic' | 'client_secret_post' | 'none';
    }

    if (oauthConfig?.clientId) {
      const info: OAuthClientInformationMixed = {
        client_id: oauthConfig.clientId,
      };
      if (oauthConfig.clientSecret) {
        info.client_secret = oauthConfig.clientSecret;
      }
      if (oauthConfig.tokenEndpointAuthMethod) {
        (info as { token_endpoint_auth_method?: string }).token_endpoint_auth_method =
          oauthConfig.tokenEndpointAuthMethod;
      }
      this.configuredClient = info;
      this.clientInfo = info;
    }

    if (persistedData?.clientInformation) {
      this.clientInfo = {
        ...persistedData.clientInformation,
        ...this.clientInfo,
      };
    }
    if (persistedData?.tokens) {
      this.savedTokens = persistedData.tokens;
      this.tokensExpireAt = persistedData.tokensExpireAt;
    }

    // Servers that accept URL client IDs use the hosted document; others fall back to registration.
    if (!oauthConfig?.clientId && this.redirectUri === DEFAULT_REDIRECT_URI) {
      this.clientMetadataUrl = MCPU_CLIENT_METADATA_URL;
    }
  }

  static async create(
    serverName: string,
    config: LoginConfig,
    persistedData: OAuthServerData | undefined,
    serverUrl: string,
    interactive: boolean,
    logger?: pino.Logger
  ): Promise<OAuthAuthFlow> {
    const flow = new OAuthAuthFlow(serverName, config, persistedData, serverUrl, interactive, logger);
    // Only an interactive login needs a callback listener.
    if (interactive) {
      await flow.startCallbackServer();
    }
    return flow;
  }

  get redirectUrl(): string {
    return this.redirectUri;
  }

  get clientMetadata(): OAuthClientMetadata {
    return this.metadata;
  }

  async state(): Promise<string> {
    this.expectedState = randomUUID();
    return this.expectedState;
  }

  /** Pick up what other processes saved: refreshed tokens, a new login or a logout. */
  private async reload(): Promise<void> {
    const data = await loadOAuthData(this.serverName, this.serverUrl, this.account);
    this.savedTokens = data?.tokens;
    this.tokensExpireAt = data?.tokensExpireAt;
    // An interactive login may be using a registration that is not saved yet.
    if (!this.interactive && data?.clientInformation) {
      this.clientInfo = { ...data.clientInformation, ...this.configuredClient };
    }
  }

  async clientInformation(): Promise<OAuthClientInformationMixed | undefined> {
    if (!this.interactive) await this.reload();
    return this.clientInfo;
  }

  saveClientInformation(clientInformation: OAuthClientInformationMixed): void {
    this.clientInfo = clientInformation;
  }

  async tokens(): Promise<OAuthTokens | undefined> {
    await this.reload();
    return this.savedTokens;
  }

  /** Fetch for the transport. Token refreshes go through the login's refresh lock. */
  readonly fetch = async (url: string | URL, init?: RequestInit): Promise<Response> => {
    if (init?.body instanceof URLSearchParams && init.body.get('grant_type') === 'refresh_token') {
      return withOAuthRefreshLock(this.serverName, this.serverUrl, this.account, () => this.refresh(url, init));
    }
    const response = await fetch(url, init);
    if (response.status === 401 || response.status === 403) {
      const bearer = /^Bearer (.+)$/i.exec(new Headers(init?.headers).get('authorization') ?? '');
      if (bearer) this.rejectedAccessToken = bearer[1];
    }
    return response;
  };

  /** Refresh and save, or answer with the tokens another process just saved. */
  private async refresh(url: string | URL, init: RequestInit): Promise<Response> {
    await this.reload();
    const current = this.savedTokens;
    if (!current) {
      // Logged out meanwhile.
      return Response.json({ error: 'invalid_grant' }, { status: 400 });
    }
    if (current.access_token !== this.rejectedAccessToken) {
      this.refreshedAccessTokens.add(current.access_token);
      return Response.json(current);
    }

    const response = await fetch(url, { ...init, signal: AbortSignal.timeout(OAUTH_REFRESH_TIMEOUT_MS) });
    if (response.ok) {
      const parsed = OAuthTokensSchema.safeParse(await response.clone().json().catch(() => undefined));
      if (parsed.success) {
        // Servers may omit the refresh token when it does not rotate.
        await this.persistTokens({ refresh_token: current.refresh_token, ...parsed.data, issuer: current.issuer });
        this.refreshedAccessTokens.add(parsed.data.access_token);
      }
    }
    return response;
  }

  async saveTokens(tokens: OAuthTokens): Promise<void> {
    // Saving a refresh again, outside the lock, could overwrite a newer one.
    if (this.refreshedAccessTokens.has(tokens.access_token)) return;
    await withOAuthRefreshLock(this.serverName, this.serverUrl, this.account, () => this.persistTokens(tokens));
  }

  private async persistTokens(tokens: OAuthTokens): Promise<void> {
    this.savedTokens = tokens;
    this.tokensExpireAt = tokens.expires_in !== undefined
      ? new Date(Date.now() + tokens.expires_in * 1000).toISOString()
      : undefined;
    // Persist right away so refreshed tokens survive the process.
    await saveOAuthData(this.serverName, this.getPersistedData(this.serverUrl));
  }

  redirectToAuthorization(authorizationUrl: URL): void {
    if (!this.interactive) {
      throw new Error(oauthLoginRequiredMessage(this.serverName, this.profile));
    }
    this.started = true;
    const url = authorizationUrl.toString();

    this.logger?.info({ server: this.serverName, url }, 'OAuth authorization required');
    console.error(`[mcpu] OAuth authorization required for "${this.serverName}".`);
    console.error(`[mcpu] Open this URL to continue: ${url}`);
    console.error('[mcpu] If redirect to localhost fails, paste the full callback URL or just the "code" here in terminal.');

    this.openBrowser(url);
  }

  saveCodeVerifier(codeVerifier: string): void {
    this.verifier = codeVerifier;
  }

  codeVerifier(): string {
    if (!this.verifier) {
      throw new Error('OAuth code verifier is missing');
    }
    return this.verifier;
  }

  async waitForAuthorizationCode(timeoutMs = OAUTH_CALLBACK_TIMEOUT_MS): Promise<string> {
    if (!this.started) {
      throw new Error('OAuth flow did not start');
    }

    let timer: NodeJS.Timeout | undefined;
    const timeout = new Promise<string>((_, reject) => {
      timer = setTimeout(() => {
        reject(new Error(`Timed out waiting for OAuth callback after ${Math.round(timeoutMs / 1000)}s`));
      }, timeoutMs);
    });

    const pending: Array<Promise<string>> = [this.authCodePromise, timeout];

    let manual: { promise: Promise<string>; close: () => void } | undefined;
    if (process.stdin.isTTY) {
      manual = this.waitForManualAuthorizationInput();
      pending.push(manual.promise);
    }

    try {
      return await Promise.race(pending);
    } finally {
      // Release the timer and stdin so the process can exit.
      clearTimeout(timer);
      manual?.close();
    }
  }

  wasStarted(): boolean {
    return this.started;
  }

  hasCredentials(): boolean {
    return Boolean(this.clientInfo || this.savedTokens);
  }

  getPersistedData(serverUrl: string): Omit<OAuthServerData, 'updatedAt'> {
    return {
      serverUrl,
      account: this.account,
      clientInformation: this.clientInfo,
      tokens: this.savedTokens,
      tokensExpireAt: this.tokensExpireAt,
      redirectUri: this.redirectUri,
      scope: this.metadata.scope,
      tokenEndpointAuthMethod: this.metadata.token_endpoint_auth_method as 'client_secret_basic' | 'client_secret_post' | 'none' | undefined,
    };
  }

  async dispose(): Promise<void> {
    if (!this.callbackServer.listening) return;
    await new Promise<void>((resolve) => {
      this.callbackServer.close(() => resolve());
    });
  }

  private async startCallbackServer(): Promise<void> {
    const redirectUrl = new URL(this.redirectUri);
    if (redirectUrl.protocol !== 'http:') {
      throw new Error(`OAuth redirectUri must use http: ${this.redirectUri}`);
    }

    const host = redirectUrl.hostname;
    if (host !== '127.0.0.1' && host !== 'localhost') {
      throw new Error(`OAuth redirectUri host must be localhost or 127.0.0.1: ${this.redirectUri}`);
    }

    const requestedPort = redirectUrl.port ? Number(redirectUrl.port) : 0;

    await new Promise<void>((resolve, reject) => {
      const onError = (error: NodeJS.ErrnoException) => {
        reject(error.code === 'EADDRINUSE'
          ? new Error(`OAuth callback port ${requestedPort} is in use. Free it, or set "${this.serverName}.oauth.redirectUri" in mcpu config.`)
          : error);
      };
      this.callbackServer.once('error', onError);
      this.callbackServer.listen(requestedPort, host, () => {
        this.callbackServer.off('error', onError);
        resolve();
      });
    });

    const addr = this.callbackServer.address() as AddressInfo;
    if (!redirectUrl.port || requestedPort === 0) {
      this.redirectUri = `http://${host}:${addr.port}${this.callbackPath}`;
    }
    this.metadata.redirect_uris = [this.redirectUri];
  }

  private handleCallback(req: IncomingMessage, res: ServerResponse): void {
    const host = new URL(this.redirectUri).host;
    const requestUrl = new URL(req.url ?? '/', `http://${host}`);

    if (requestUrl.pathname !== this.callbackPath) {
      res.writeHead(404, { 'Content-Type': 'text/plain' });
      res.end('Not found');
      return;
    }

    const error = requestUrl.searchParams.get('error');
    if (error) {
      this.authCodeReject?.(new Error(`OAuth authorization failed: ${error}`));
      res.writeHead(400, { 'Content-Type': 'text/html' });
      res.end('<html><body><h1>Authorization failed</h1></body></html>');
      return;
    }

    const returnedState = requestUrl.searchParams.get('state');
    if (this.expectedState && returnedState !== this.expectedState) {
      this.authCodeReject?.(new Error('OAuth callback state mismatch'));
      res.writeHead(400, { 'Content-Type': 'text/html' });
      res.end('<html><body><h1>Invalid OAuth state</h1></body></html>');
      return;
    }

    const code = requestUrl.searchParams.get('code');
    if (!code) {
      this.authCodeReject?.(new Error('OAuth callback missing authorization code'));
      res.writeHead(400, { 'Content-Type': 'text/html' });
      res.end('<html><body><h1>Missing authorization code</h1></body></html>');
      return;
    }

    this.authCodeResolve?.(code);
    res.writeHead(200, { 'Content-Type': 'text/html' });
    res.end('<html><body><h1>Authorization complete. You can close this tab.</h1></body></html>');
  }

  private openBrowser(url: string): void {
    let command = 'xdg-open';
    let args = [url];

    if (process.platform === 'darwin') {
      command = 'open';
      args = [url];
    } else if (process.platform === 'win32') {
      command = 'cmd';
      args = ['/c', 'start', '', url];
    }

    const proc = spawn(command, args, {
      stdio: 'ignore',
      detached: true,
    });

    proc.on('error', (error) => {
      this.logger?.warn({ error: String(error), url }, 'Failed to open OAuth URL in browser');
      console.error(`[mcpu] Failed to open browser automatically. Open manually: ${url}`);
    });

    proc.unref();
  }

  private waitForManualAuthorizationInput(): { promise: Promise<string>; close: () => void } {
    const rl = createInterface({
      input: process.stdin,
      output: process.stderr,
    });

    const close = () => {
      rl.removeAllListeners('line');
      rl.removeAllListeners('SIGINT');
      rl.close();
    };

    const promise = new Promise<string>((resolve, reject) => {
      process.stderr.write('[mcpu] Paste callback URL or code (press Enter to keep waiting for auto-callback): ');

      rl.on('line', (line: string) => {
        const input = line.trim();
        if (!input) {
          process.stderr.write('[mcpu] Waiting for automatic callback... ');
          return;
        }

        try {
          const parsed = this.parseAuthorizationInput(input);

          if (this.expectedState && parsed.state && parsed.state !== this.expectedState) {
            process.stderr.write('[mcpu] State mismatch in pasted callback URL. Try again: ');
            return;
          }

          close();
          resolve(parsed.code);
        } catch {
          process.stderr.write('[mcpu] Invalid input. Paste full callback URL or code: ');
        }
      });

      rl.on('SIGINT', () => {
        close();
        reject(new Error('OAuth canceled by user'));
      });
    });

    return { promise, close };
  }

  private parseAuthorizationInput(input: string): { code: string; state?: string } {
    if (input.includes('://') || input.startsWith('/')) {
      const url = input.includes('://') ? new URL(input) : new URL(input, 'http://localhost');
      const code = url.searchParams.get('code');
      const state = url.searchParams.get('state') || undefined;
      if (!code) {
        throw new Error('No code in callback URL');
      }
      return { code, state };
    }

    return { code: input };
  }
}

/**
 * Manages ephemeral connections to MCP servers
 */
export class MCPClient {
  /**
   * Connect to an MCP server and get its tools
   * @param roots - Optional roots to forward to the managed server
   */
  async connect(
    serverName: string,
    config: MCPServerConfig,
    connectionId?: string,
    logger?: pino.Logger,
    roots?: string[],
    options?: { interactiveAuth?: boolean }
  ): Promise<MCPConnection> {
    const interactiveAuth = options?.interactiveAuth ?? false;
    let transport: Transport;
    let oauthFlow: OAuthAuthFlow | undefined;
    let oauthConfig: HttpConfig['oauth'] | undefined;
    const oauthProfile = (config as ExtendedServerConfig).profile;
    let serverUrl: string | undefined;
    let makeHttpTransport: (() => StreamableHTTPClientTransport) | undefined;

    // Determine transport type based on config
    if ('url' in config) {
      trustSystemCAs();
      const url = new URL(config.url);
      serverUrl = url.toString();

      if (config.type === 'websocket' || url.protocol === 'ws:' || url.protocol === 'wss:') {
        // WebSocket transport
        transport = new WebSocketClientTransport(url);
      } else {
        const shouldTryOAuth = isHttpConfig(config) && !hasCredentialHeaders(config.headers);
        if (shouldTryOAuth) {
          oauthConfig = config.oauth;
          const persistedOAuthData = await loadOAuthData(serverName, serverUrl, config.account);
          // Outside `mcpu auth`, use OAuth only to send and refresh saved tokens.
          if (interactiveAuth || persistedOAuthData?.tokens) {
            oauthFlow = await OAuthAuthFlow.create(
              serverName, config, persistedOAuthData, serverUrl, interactiveAuth, logger
            );
          }
        }

        // HTTP/SSE transport
        makeHttpTransport = () => new StreamableHTTPClientTransport(url, {
          authProvider: oauthFlow,
          fetch: oauthFlow?.fetch,
          requestInit: 'headers' in config && config.headers ? {
            headers: config.headers,
          } : undefined,
        });
        transport = makeHttpTransport();
      }
    } else {
      // stdio transport
      if (!isStdioConfig(config)) {
        throw new Error('Invalid stdio config: missing command');
      }
      // Merge args and extraArgs
      const mergedArgs = [
        ...(config.args || []),
        ...(config.extraArgs || []),
      ];

      // Log server spawn
      if (logger) {
        logServerSpawn(
          logger,
          serverName,
          config.command,
          mergedArgs,
          config.env,
          connectionId
        );
      }

      transport = new StdioClientTransport({
        command: config.command,
        args: mergedArgs.length > 0 ? mergedArgs : undefined,
        env: {
          ...process.env,      // Inherit all parent env vars (transparent passthrough)
          ...(config.env || {}), // Override with custom env from config
        },
        stderr: 'pipe',  // Capture stderr for buffering
        maxBufferSize: STDIO_MAX_MESSAGE_BYTES,
      });
    }

    const client = new Client({
      name: `mcpu-${serverName}`,
      version: '0.1.0',
    }, {
      capabilities: roots ? {
        roots: {
          listChanged: true
        }
      } : {},
      jsonSchemaValidator: new RelaxedAjvJsonSchemaValidator(),
    });

    // If roots are provided, implement the roots/list handler
    if (roots) {
      const { ListRootsRequestSchema } = await import('@modelcontextprotocol/sdk/types.js');
      client.setRequestHandler(ListRootsRequestSchema, async () => {
        return {
          roots: roots.map(path => ({
            uri: path.startsWith('file://') ? path : `file://${path}`,
            name: path.split('/').pop() || path
          }))
        };
      });
    }

    // Connect
    try {
      await client.connect(transport);

      // If auth is clearly not in use, cleanup callback server resources.
      // Keep flow alive when credentials exist so re-auth can happen during this session.
      if (oauthFlow && !oauthFlow.wasStarted() && !oauthFlow.hasCredentials()) {
        await oauthFlow.dispose();
        oauthFlow = undefined;
      }
    } catch (error) {
      const errorMessage = String(error);
      if (
        oauthFlow &&
        transport instanceof StreamableHTTPClientTransport &&
        httpStatusOf(error) === 403 &&
        !oauthConfig?.clientId
      ) {
        await oauthFlow.dispose();
        throw new Error(
          `${errorMessage}. OAuth dynamic registration may be forbidden by this server. ` +
          `Configure "${serverName}.oauth.clientId" (and optional clientSecret) in mcpu config, then retry "${authCommand(serverName, oauthProfile)}".`
        );
      }

      if (oauthFlow && interactiveAuth && makeHttpTransport && error instanceof UnauthorizedError) {
        try {
          const code = await oauthFlow.waitForAuthorizationCode();
          // A started transport can't be restarted, so retry on a fresh one.
          const retryTransport = makeHttpTransport();
          await retryTransport.finishAuth(code);
          await client.connect(retryTransport);
          transport = retryTransport;
        } catch (oauthError) {
          await oauthFlow.dispose();

          // Log connection failure
          if (logger) {
            logServerError(logger, serverName, String(oauthError), connectionId);
          }
          const message = String(oauthError);
          if (message.includes('Client secret is required') && !oauthConfig?.clientSecret) {
            throw new Error(
              `${message}. This OAuth client requires a client secret. ` +
              `Set "${serverName}.oauth.clientSecret" (and clientId) in mcpu config and retry "${authCommand(serverName, oauthProfile)}".`
            );
          }
          if (httpStatusOf(oauthError) === 403 && !oauthConfig?.clientId) {
            throw new Error(
              `${message}. OAuth dynamic registration may be forbidden by this server. ` +
              `Configure "${serverName}.oauth.clientId" (and optional clientSecret) in mcpu config.`
            );
          }
          throw oauthError;
        }
      } else {
        await oauthFlow?.dispose();

        // Log connection failure
        if (logger) {
          logServerError(logger, serverName, String(error), connectionId);
        }
        if (
          !interactiveAuth &&
          isHttpConfig(config) &&
          !hasCredentialHeaders(config.headers) &&
          httpStatusOf(error) === 401
        ) {
          throw new Error(`${errorMessage}. ${oauthLoginRequiredMessage(serverName, oauthProfile)}`);
        }
        throw error;
      }

    }

    // Set up stderr buffering for stdio transport
    const stderrBuffer: string[] = [];
    if (transport instanceof StdioClientTransport) {
      const stderrStream = transport.stderr;
      if (stderrStream) {
        stderrStream.on('data', (chunk: Buffer) => {
          const text = chunk.toString('utf8');
          stderrBuffer.push(text);
          for (const line of text.split('\n')) {
            if (line.trim()) {
              recordActivity({ type: 'stderr', server: serverName, message: line.trimEnd() });
            }
          }
        });
      }
    }

    return {
      client,
      transport,
      serverName,
      connectionId,
      stderrBuffer,
      logger,
      oauthFlow,
    };
  }

  /**
   * List available tools from a server
   */
  async listTools(connection: MCPConnection): Promise<Tool[]> {
    const response = await connection.client.listTools();
    return response.tools || [];
  }

  /**
   * Call a tool on a server
   * @param timeout Request timeout in ms (default: 180000 = 3 min)
   */
  async callTool(
    connection: MCPConnection,
    toolName: string,
    args?: Record<string, unknown>,
    timeout: number = DEFAULT_REQUEST_TIMEOUT_MS
  ): Promise<unknown> {
    const response = await connection.client.callTool(
      { name: toolName, arguments: args },
      undefined, // use default resultSchema
      { timeout }
    );

    // Return raw response - let caller decide how to format
    return response;
  }

  /**
   * Get stderr output and optionally clear the buffer
   */
  getStderr(connection: MCPConnection, clear = false): string {
    if (!connection.stderrBuffer) {
      return '';
    }
    const output = connection.stderrBuffer.join('');
    if (clear) {
      connection.stderrBuffer.length = 0;
    }
    return output;
  }

  /**
   * Clear stderr buffer
   */
  clearStderr(connection: MCPConnection): void {
    if (connection.stderrBuffer) {
      connection.stderrBuffer.length = 0;
    }
  }

  /**
   * Disconnect from a server
   */
  async disconnect(connection: MCPConnection): Promise<void> {
    await connection.client.close();
    await connection.transport.close();
    await connection.oauthFlow?.dispose();
  }

  /**
   * Execute a function with a temporary connection
   */
  async withConnection<T>(
    serverName: string,
    config: MCPServerConfig,
    fn: (connection: MCPConnection) => Promise<T>
  ): Promise<T> {
    let connection: MCPConnection;
    try {
      connection = await this.connect(serverName, config);
    } catch (error) {
      recordActivity({ type: 'error', server: serverName, message: getErrorMessage(error) });
      throw error;
    }
    recordActivity({ type: 'connect', server: serverName });
    try {
      return await fn(connection);
    } finally {
      await this.disconnect(connection);
      recordActivity({ type: 'disconnect', server: serverName });
    }
  }
}
