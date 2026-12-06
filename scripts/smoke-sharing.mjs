import assert from 'node:assert/strict';
import { expect } from '@playwright/test';
import { api } from './smoke-workspace.mjs';

/**
 * The web workspace's sharing (decision 0060, S02h): the owner shares an
 * artifact from its page, changes the member's role and revokes it, and
 * the member sees it under "Shared with me" with its role, offered only
 * what that role allows, following each change as it arrives.
 */
export async function checkSharing({
  browser,
  origin,
  server,
  checkAccessibility,
}) {
  const title = `Shared plan ${crypto.randomUUID().slice(0, 8)}`;
  const { artifact } = await api(server, 'POST', '/v1/artifacts', {
    title,
    files: [{ path: 'index.html', encoding: 'utf8', content: '<p>Plan</p>' }],
  });
  const owner = await api(server, 'GET', '/v1/me');
  const label = `Member ${crypto.randomUUID().slice(0, 8)}`;
  const user = await api(server, 'POST', '/v1/users', { label });
  const issued = await api(server, 'POST', '/v1/tokens', {
    name: 'sharing smoke',
    user_id: user.id,
  });
  const errors = [];
  const ownerContext = await browser.newContext();
  const memberContext = await browser.newContext();
  try {
    const ownerPage = await connect(ownerContext, origin, server.token, errors);
    const memberPage = await connect(
      memberContext,
      origin,
      issued.secret,
      errors,
    );
    const mine = ownerPage.locator('#artifacts');
    const theirs = memberPage.locator('#artifacts');
    // The member's page says who it acts as and the id to hand to an owner.
    await expect(theirs.getByText(`Connected as ${label}.`)).toBeVisible();
    await expect(theirs.locator('code', { hasText: user.id })).toBeVisible();
    await theirs.getByLabel('Show').selectOption('shared');
    await expect(theirs.getByText('Nothing is shared with you.')).toBeVisible();

    // The owner shares the artifact with the member as a viewer.
    await mine.getByLabel('Search titles').fill(title);
    await mine.getByRole('button', { name: new RegExp(`^${title} `) }).click();
    await mine.getByRole('tab', { name: 'Sharing' }).click();
    const sharing = mine.getByRole('tabpanel', { name: 'Sharing' });
    await expect(
      sharing.getByText('Nobody else may reach this artifact.'),
    ).toBeVisible();
    await sharing.getByLabel('User id').fill(user.id);
    await sharing.getByLabel('Role', { exact: true }).selectOption('viewer');
    await sharing.getByRole('button', { name: 'Share' }).click();
    const role = sharing.getByLabel(`Role of ${label}`);
    await expect(role).toHaveValue('viewer');
    await expect(sharing.getByLabel('User id')).toHaveValue('');
    await checkAccessibility('sharing-owner', ownerPage);

    // The member finds it under "Shared with me" with its role and owner,
    // and its page offers a viewer no change.
    const row = theirs.getByRole('button', {
      name: new RegExp(`^${title} Viewer, shared by ${owner.label}`),
    });
    await expect(row).toBeVisible();
    await row.click();
    await expect(theirs.getByText('Your role: Viewer')).toBeVisible();
    for (const name of ['Pin', 'Rename', 'Move to trash'])
      await expect(theirs.getByRole('button', { name })).toHaveCount(0);
    await theirs.getByRole('tab', { name: 'Source' }).click();
    await expect(
      theirs.getByRole('button', { name: 'Save revision' }),
    ).toHaveCount(0);
    // Its source is read only, not busy, and it still stages saved source
    // for its agents, which every role may (rule 3).
    const source = theirs.locator('#source-editor');
    await expect(source).toHaveAttribute('readonly', '');
    await expect(source).not.toHaveAttribute('aria-busy', 'true');
    await expect(
      theirs.getByRole('button', { name: 'Stage selection for agent' }),
    ).toBeVisible();
    await theirs.getByRole('tab', { name: 'Jobs' }).click();
    await expect(
      theirs.getByRole('button', { name: /^Verify revision/ }),
    ).toHaveCount(0);
    await theirs.getByRole('tab', { name: 'Sharing' }).click();
    const listed = theirs.getByRole('tabpanel', { name: 'Sharing' });
    await expect(
      listed.getByText('Only the owner changes who may reach this artifact.'),
    ).toBeVisible();
    await expect(listed.getByLabel(`Role of ${label}`)).toHaveCount(0);
    await checkAccessibility('sharing-viewer', memberPage);

    // A change of role reaches the member's open page: an editor renames,
    // but only the owner moves to the trash.
    await role.selectOption('editor');
    await expect(theirs.getByText('Your role: Editor')).toBeVisible();
    await expect(theirs.getByRole('button', { name: 'Rename' })).toBeVisible();
    await expect(
      theirs.getByRole('button', { name: 'Move to trash' }),
    ).toHaveCount(0);

    // A revocation takes the artifact out of the member's list and closes
    // the member's open view of it (rule 15).
    await sharing.getByRole('button', { name: 'Remove access' }).click();
    await sharing.getByRole('button', { name: `Remove ${label}` }).click();
    await expect(
      sharing.getByText('Nobody else may reach this artifact.'),
    ).toBeVisible();
    await expect(row).toHaveCount(0);
    await expect(theirs.getByText('Nothing is shared with you.')).toBeVisible();
    await expect(
      theirs.getByRole('heading', { name: title, exact: true }),
    ).toHaveCount(0);
    assert.deepEqual(errors, [], 'no page error while sharing');
    return { status: 'passed', artifact: artifact.id };
  } finally {
    await ownerContext.close();
    await memberContext.close();
  }
}

async function connect(context, origin, token, errors) {
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(origin);
  const workspace = page.locator('#artifacts');
  await workspace.getByLabel('Access token').fill(token);
  await workspace.getByRole('button', { name: 'Connect' }).click();
  return page;
}
