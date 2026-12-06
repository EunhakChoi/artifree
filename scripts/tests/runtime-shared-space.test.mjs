import assert from 'node:assert/strict';
import { afterEach, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { ArtifreeClient } from '../../packages/client/dist/index.js';

/*
 * The shared space in runtime frames (decision 0060 rule 10, slice S02f3). A
 * frame names it with `space: 'shared'` on a data or asset call; the SDK, the
 * workspace host's parser and the client carry it to the server, and a call
 * without it, or with `'own'`, sends exactly what it sent before. The frame
 * script and the host parser are bundled as in the other bootstrap tests, and
 * the client's HTTP answers are faked at fetch.
 */

/** Bundles one TypeScript entry point and imports it. */
async function bundled(path) {
  const output = await build({
    entryPoints: [fileURLToPath(new URL(path, import.meta.url))],
    bundle: true,
    format: 'esm',
    platform: 'neutral',
    write: false,
  });
  return import(
    `data:text/javascript;base64,${Buffer.from(output.outputFiles[0].text).toString('base64')}`
  );
}

const { start } = await bundled('../../packages/runtime-sdk/src/bootstrap.ts');
const { parseCall } = await bundled(
  '../../apps/web/src/artifacts/frame-rpc.ts',
);

const ASSET = 'a'.repeat(64);
const CONFIG = {
  view_id: 'd'.repeat(32),
  generation: 1,
  initialization: 'c'.repeat(64),
  lease_ms: 900_000,
};

let current;

/** Starts the frame script on a stand-in window; returns its API and outbox. */
function frame() {
  const listeners = {};
  const received = [];
  const window = {
    artifree: undefined,
    addEventListener: (type, listener) => {
      listeners[type] = listener;
    },
    setTimeout: (run, ms) => setTimeout(run, ms),
    parent: {
      postMessage: (_message, _origin, ports) => {
        ports[0].onmessage = (event) => {
          received.push(event.data);
        };
      },
    },
  };
  globalThis.window = window;
  start(CONFIG);
  current = { listeners };
  return { api: window.artifree, received };
}

afterEach(() => {
  current?.listeners.pagehide?.();
  current = undefined;
  delete globalThis.window;
});

/** A message crosses the port on the event loop, not in a microtask. */
async function settle() {
  for (let round = 0; round < 20; round += 1) await Promise.resolve();
  for (let round = 0; round < 5; round += 1)
    await new Promise((resolve) => setImmediate(resolve));
}

/** Every data and asset call, made with `extra` merged into its request. */
const CALLS = [
  ['data.get', (api, extra) => api.data.get({ path: 'notes', ...extra })],
  [
    'data.set',
    (api, extra) =>
      api.data.set({
        path: 'notes',
        value: { a: 1 },
        baseDataVersion: 1,
        retryId: 'retry-set-1',
        ...extra,
      }),
  ],
  [
    'data.update',
    (api, extra) =>
      api.data.update({
        path: 'notes',
        patch: { a: 2 },
        baseDataVersion: 1,
        retryId: 'retry-update-1',
        ...extra,
      }),
  ],
  [
    'data.remove',
    (api, extra) =>
      api.data.remove({
        path: 'notes',
        baseDataVersion: 1,
        retryId: 'retry-remove-1',
        ...extra,
      }),
  ],
  [
    'assets.list',
    (api, extra) => api.assets.list(extra === undefined ? undefined : extra),
  ],
  [
    'assets.read',
    (api, extra) => api.assets.read({ assetId: ASSET, ...extra }),
  ],
  [
    'assets.upload',
    (api, extra) =>
      api.assets.upload({
        contentType: 'text/plain',
        content: 'hello',
        baseAssetVersion: 0,
        retryId: 'retry-upload-1',
        ...extra,
      }),
  ],
  [
    'assets.delete',
    (api, extra) =>
      api.assets.delete({
        assetId: ASSET,
        baseAssetVersion: 1,
        retryId: 'retry-delete-1',
        ...extra,
      }),
  ],
  [
    'assets.download',
    (api, extra) => api.assets.requestDownload({ assetId: ASSET, ...extra }),
  ],
];

/**
 * The message one call sends with `extra`, or undefined when it sends none;
 * and how the call settled when it was refused before sending.
 */
async function sent(make, extra) {
  const f = frame();
  const settled = make(f.api, extra).then(
    () => undefined,
    (error) => error,
  );
  await settle();
  const [message] = f.received;
  current.listeners.pagehide?.();
  current = undefined;
  return { message, error: message === undefined ? await settled : undefined };
}

test('a shared call names the space, and the host reads it back as sent', async () => {
  for (const [type, make] of CALLS) {
    const { message } = await sent(make, { space: 'shared' });
    assert.equal(message?.type, type);
    assert.equal(message.space, 'shared', type);
    const parsed = parseCall(message);
    assert.equal(parsed?.space, 'shared', `${type}: the host keeps the space`);
  }
});

test('an own call, named or not, sends what it sent before the shared space', async () => {
  for (const [type, make] of CALLS) {
    for (const extra of [undefined, {}, { space: 'own' }]) {
      if (extra === undefined && type !== 'assets.list') continue;
      const { message } = await sent(make, extra);
      assert.equal(message?.type, type);
      assert.equal(
        'space' in message,
        false,
        `${type} ${JSON.stringify(extra)}`,
      );
      assert.equal(parseCall(message)?.space, undefined, type);
    }
  }
});

test('a space the SDK cannot name is refused before anything is sent', async () => {
  for (const [type, make] of CALLS) {
    for (const space of ['Shared', 'members', null, 1]) {
      const { message, error } = await sent(make, { space });
      assert.equal(message, undefined, `${type} ${String(space)} sent a call`);
      assert.equal(error?.code, 'invalid_request', type);
    }
  }
});

test('the host takes only the shared space as a named space', () => {
  const base = { type: 'data.get', id: 1, path: 'notes' };
  assert.equal(parseCall(base)?.space, undefined);
  assert.equal(parseCall({ ...base, space: 'shared' })?.space, 'shared');
  for (const space of ['own', 'Shared', null, undefined, 1])
    assert.equal(parseCall({ ...base, space }), undefined, String(space));
  // A call type that names no space keeps its exact keys.
  assert.equal(
    parseCall({ type: 'source.list', id: 2, space: 'shared' }),
    undefined,
  );
});

const SESSION = 'e'.repeat(32);
const ARTIFACT = `art_${'0'.repeat(32)}`;
const VIEW = {
  url: `http://127.0.0.1:7411/r/${'b'.repeat(64)}/`,
  enabled: true,
  session_id: SESSION,
  artifact_id: ARTIFACT,
  revision: 3,
  head_revision: 3,
  sdk: 'artifree.app.v1',
  lifecycle: 'restart',
  declared: ['data.write', 'assets.read'],
  supported: ['data.write', 'assets.read'],
  granted: ['data.write', 'assets.read'],
  grant_version: 1,
  view_id: 'd'.repeat(32),
  generation: 1,
  initialization: 'c'.repeat(64),
  expires_at_ms: 1_000_000,
  lease_ms: 900_000,
};

/** A client whose frame requests are recorded and answered by `respond`. */
async function clientWith(respond) {
  const bodies = [];
  const client = new ArtifreeClient({
    baseUrl: 'http://127.0.0.1:7410',
    accessToken: 'token',
    fetch: async (url, init) => {
      if (url.endsWith('/v1/runtime-sessions'))
        return Response.json({ session_id: SESSION });
      bodies.push(JSON.parse(init.body));
      return respond(url);
    },
  });
  await client.openRuntimeSession();
  return { client, bodies };
}

const RECEIPT = {
  artifact_id: ARTIFACT,
  path: 'notes',
  data_version: 2,
  changed: true,
  replayed: false,
};
const LISTING = {
  asset_version: 0,
  assets: [],
  bytes: 0,
  max_assets: 64,
  max_bytes: 26_214_400,
};

test('the client sends space only for the shared space and refuses another', async () => {
  const { client, bodies } = await clientWith((url) =>
    Response.json(url.endsWith('/assets/list') ? LISTING : RECEIPT),
  );
  const write = (space) =>
    client.runtimeCall(VIEW, (source, frame) =>
      source.setRuntimeData(
        frame,
        VIEW,
        {
          path: 'notes',
          value: '{"a":1}',
          baseDataVersion: 1,
          retryId: 'retry-set-1',
          space,
        },
        undefined,
      ),
    );
  const list = (space) =>
    client.runtimeCall(VIEW, (source, frame) =>
      source.listRuntimeAssets(frame, VIEW, undefined, space),
    );
  await write('shared');
  await write('own');
  await write(undefined);
  await list('shared');
  await list(undefined);
  assert.deepEqual(
    bodies.map((body) => body.space),
    ['shared', undefined, undefined, 'shared', undefined],
  );
  assert.equal('space' in bodies[1], false, 'an own write names no space');
  for (const attempt of [write('members'), list('members')]) {
    const error = await attempt.then(
      () => assert.fail('a space the client cannot name must be refused'),
      (rejection) => rejection,
    );
    assert.equal(error.code, 'invalid_request');
  }
  assert.equal(bodies.length, 5, 'a refused call sends nothing');
});
