import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

function readConfig(path) {
  return JSON.parse(readFileSync(new URL(`../../src-tauri/${path}`, import.meta.url), 'utf8'));
}

test('only the packaged main window can read history, sync status and the built-in preview', () => {
  const { app, build } = readConfig('tauri.conf.json');
  assert.deepEqual(app.windows.map(({ label, url }) => [label, url]), [['main', 'index.html']]);
  assert.equal(build.devUrl, undefined);
  assert.doesNotMatch(build.frontendDist, /^(?:[a-z][a-z\d+.-]*:|\/\/)/i);
  assert.deepEqual(app.security.capabilities, ['main']);

  const capability = readConfig('capabilities/main.json');
  assert.equal(capability.identifier, 'main');
  assert.equal(capability.local, true);
  assert.equal(capability.remote, undefined);
  assert.deepEqual(capability.windows, ['main']);
  assert.deepEqual(capability.webviews ?? [], []);
  assert.deepEqual(capability.permissions, ['allow-read-dashboard', 'allow-read-sync-status', 'allow-read-sample-preview']);
});

test('the packaged page uses the official IPC bridge without network or filesystem scope', () => {
  const { app } = readConfig('tauri.conf.json');
  assert.equal(app.withGlobalTauri, true);
  assert.equal(app.security.assetProtocol?.enable ?? false, false);
  assert.equal(app.security.devCsp, undefined, 'development must not replace the packaged CSP');

  const csp = new Map(app.security.csp.split(';').map(directive => {
    const [name, ...sources] = directive.trim().split(/\s+/u);
    return [name, sources];
  }));
  assert.deepEqual(csp.get('default-src'), ["'none'"]);
  assert.deepEqual(csp.get('script-src'), ["'self'"]);
  assert.deepEqual(csp.get('connect-src')?.toSorted(), ['http://ipc.localhost', 'ipc://localhost']);
});
