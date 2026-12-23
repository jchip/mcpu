// Regenerate: XDG_CONFIG_HOME=$(mktemp -d) node --experimental-strip-types gen.mts, then copy $XDG_CONFIG_HOME/mcpu/*.json here.
import { saveOAuthData } from '../../../../mcpu-cli/src/oauth-store.ts';
await saveOAuthData('figma', {
  serverUrl: 'https://MCP.example.com/mcp',
  clientInformation: {
    client_id: 'dcr-client-123',
    client_secret: 'dcr-secret',
    client_id_issued_at: 1767225600,
    token_endpoint_auth_method: 'client_secret_basic',
    issuer: 'https://auth.example.com',
  } as any,
  tokens: {
    access_token: 'access-abc',
    token_type: 'Bearer',
    refresh_token: 'refresh-xyz',
    expires_in: 3600,
    scope: 'mcp:connect',
    issuer: 'https://auth.example.com',
  } as any,
  redirectUri: 'http://127.0.0.1:47613/callback',
  tokensExpireAt: '2026-12-24T00:00:00.000Z',
});
