import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';

// The list's views and the role table are web code without DOM or React
// imports; bundle them as they ship.
const bundle = await build({
  stdin: {
    contents:
      "export * from './list-query.ts'; export * from './role-offers.ts';",
    resolveDir: fileURLToPath(
      new URL('../../apps/web/src/artifacts/', import.meta.url),
    ),
  },
  bundle: true,
  format: 'esm',
  platform: 'neutral',
  write: false,
});
const {
  ALL_ARTIFACTS,
  emptiness,
  inView,
  isFiltered,
  isView,
  listsEveryShared,
  memberRole,
  offersFor,
  othersAfter,
  queryKey,
  roleName,
  viewOf,
} = await import(
  `data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`
);

test('The shared view lists only what others shared, keeping search and order (decision 0060 rule 7)', () => {
  const searching = { ...ALL_ARTIFACTS, search: 'plan', sort: 'created' };
  const shared = inView(searching, 'shared');
  assert.deepEqual(shared, {
    search: 'plan',
    sort: 'created',
    pinned: undefined,
    deleted: false,
    shared: true,
  });
  assert.equal(viewOf(shared), 'shared');
  assert.ok(isView('shared'));
  // Every other view leaves the shared filter, and the trash holds only the
  // caller's own artifacts.
  for (const view of ['all', 'pinned', 'unpinned', 'trash']) {
    assert.equal(inView(shared, view).shared, false, view);
    assert.equal(viewOf(inView(shared, view)), view);
  }
});

test('The shared view is a filter, so an empty one never says the workspace is empty', () => {
  const shared = inView(ALL_ARTIFACTS, 'shared');
  assert.equal(isFiltered(ALL_ARTIFACTS), false);
  assert.equal(isFiltered(shared), true);
  assert.notEqual(queryKey(shared), queryKey(ALL_ARTIFACTS));
  assert.equal(emptiness(shared, 0, true), 'unmatched');
  assert.equal(emptiness(ALL_ARTIFACTS, 0, true), 'none');
});

test('The page offers each role only what decision 0060 rule 3 allows it', () => {
  assert.deepEqual(offersFor('owner'), {
    commit: true,
    metadata: true,
    jobs: true,
    trash: true,
    access: true,
  });
  assert.deepEqual(offersFor('editor'), {
    commit: true,
    metadata: true,
    jobs: true,
    trash: false,
    access: false,
  });
  const viewer = {
    commit: false,
    metadata: false,
    jobs: false,
    trash: false,
    access: false,
  };
  assert.deepEqual(offersFor('viewer'), viewer);
  // A read without a role is offered only what every role may do.
  assert.deepEqual(offersFor(undefined), viewer);
  assert.deepEqual(offersFor(null), viewer);
});

test("Only another user's artifact names the caller's role in it", () => {
  assert.equal(memberRole('editor'), 'editor');
  assert.equal(memberRole('viewer'), 'viewer');
  assert.equal(memberRole('owner'), undefined);
  assert.equal(memberRole(undefined), undefined);
  assert.equal(memberRole(null), undefined);
  assert.deepEqual(
    ['owner', 'editor', 'viewer'].map((role) => roleName(role)),
    ['Owner', 'Editor', 'Viewer'],
  );
});

test('Only the shared view without a search lists every artifact shared with the caller', () => {
  const shared = inView(ALL_ARTIFACTS, 'shared');
  assert.equal(listsEveryShared(shared), true);
  assert.equal(listsEveryShared({ ...shared, search: 'plan' }), false);
  for (const view of ['all', 'pinned', 'unpinned', 'trash'])
    assert.equal(listsEveryShared(inView(shared, view)), false, view);
});

test("The page remembers which listed artifacts are another user's", () => {
  const none = new Set();
  const first = othersAfter(none, [
    { id: 'a', role: 'viewer' },
    { id: 'b', role: 'owner' },
    { id: 'c', role: 'editor' },
    { id: 'd' },
  ]);
  assert.deepEqual([...first].sort(), ['a', 'c']);
  // A later list that leaves one out keeps it; one that shows it as the
  // caller's own removes it; nothing moved returns the same set.
  const later = othersAfter(first, [{ id: 'c', role: 'owner' }]);
  assert.deepEqual([...later], ['a']);
  assert.equal(othersAfter(later, [{ id: 'a', role: 'editor' }]), later);
});
