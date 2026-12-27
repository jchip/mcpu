import tls from 'node:tls';

let done = false;

/**
 * Adds the OS trust store (macOS keychain, Windows store) to Node's default CAs, so TLS
 * inspection proxies whose CA IT installed there work without NODE_EXTRA_CA_CERTS.
 * Runs once, before the first HTTPS request: reading the store takes ~70 ms.
 * No-op on older Node versions without these APIs.
 */
export function trustSystemCAs(): void {
  if (done) return;
  done = true;
  if (typeof tls.setDefaultCACertificates !== 'function' || typeof tls.getCACertificates !== 'function') return;
  try {
    const certs = new Set([...tls.getCACertificates('default'), ...tls.getCACertificates('system')]);
    tls.setDefaultCACertificates([...certs]);
  } catch {
    // Keep Node's defaults if the store cannot be read.
  }
}
