import { describe, it, expect } from 'vitest';
import tls from 'node:tls';
import { X509Certificate } from 'node:crypto';
import { trustSystemCAs } from '../src/utils/system-ca.js';

const supported = typeof tls.setDefaultCACertificates === 'function';
// Node may reformat PEM text, so compare certificates by fingerprint.
const prints = (store: 'bundled' | 'system' | 'default') =>
  new Set(tls.getCACertificates(store).map(pem => new X509Certificate(pem).fingerprint256));

describe('trustSystemCAs', () => {
  it.skipIf(!supported)('adds the OS store to the default CAs and keeps the bundled ones', () => {
    const bundled = prints('bundled');
    const system = prints('system');
    trustSystemCAs();
    const defaults = prints('default');
    expect([...bundled].every(f => defaults.has(f))).toBe(true);
    expect([...system].every(f => defaults.has(f))).toBe(true);
  });

  it.skipIf(!supported)('runs once', () => {
    trustSystemCAs();
    tls.setDefaultCACertificates(tls.getCACertificates('bundled'));
    trustSystemCAs();
    expect(prints('default')).toEqual(prints('bundled'));
  });
});
