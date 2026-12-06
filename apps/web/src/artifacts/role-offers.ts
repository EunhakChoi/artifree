/**
 * What the artifact page offers for the caller's role (decision 0060 rule 3).
 * Plain code without React, so the table is tested on its own. The server
 * checks every operation again; this only keeps the page from offering
 * what it would refuse.
 */
import type { CallerRole, MemberRole } from '@artifree/contracts';

/** The page's actions that some roles may not take. */
export interface Offers {
  /** Save source, restore a revision as a new one. */
  readonly commit: boolean;
  /** Rename or pin. */
  readonly metadata: boolean;
  /** Ask for a verification or a build. */
  readonly jobs: boolean;
  /** Move to the trash. */
  readonly trash: boolean;
  /** Grant, change or revoke a member's role. */
  readonly access: boolean;
}

const OFFERS: Readonly<Record<CallerRole, Offers>> = {
  owner: {
    commit: true,
    metadata: true,
    jobs: true,
    trash: true,
    access: true,
  },
  editor: {
    commit: true,
    metadata: true,
    jobs: true,
    trash: false,
    access: false,
  },
  viewer: {
    commit: false,
    metadata: false,
    jobs: false,
    trash: false,
    access: false,
  },
};

/**
 * What the page offers to `role`. A read answers with the role; without one
 * (a server that does not send it) the page offers only what every role may
 * do, and the server stays the judge.
 */
export function offersFor(role: CallerRole | null | undefined): Offers {
  return OFFERS[role ?? 'viewer'];
}

/**
 * The caller's role in another user's artifact, or undefined for its own
 * artifact or a read without a role.
 */
export function memberRole(
  role: CallerRole | null | undefined,
): MemberRole | undefined {
  return role === 'editor' || role === 'viewer' ? role : undefined;
}

/**
 * The ids a list showed as another user's, after one more list: an
 * artifact listed with a member's role is added, one listed as the
 * caller's own is removed, and the set is returned unchanged when nothing
 * moved.
 */
export function othersAfter(
  known: ReadonlySet<string>,
  list: readonly {
    readonly id: string;
    readonly role?: CallerRole | null;
  }[],
): ReadonlySet<string> {
  const next = new Set(known);
  for (const { id, role } of list) {
    if (memberRole(role) !== undefined) next.add(id);
    else if (role === 'owner') next.delete(id);
  }
  return next.size === known.size && [...next].every((id) => known.has(id))
    ? known
    : next;
}

/** How the page names a role. */
export function roleName(role: CallerRole): string {
  switch (role) {
    case 'owner':
      return 'Owner';
    case 'editor':
      return 'Editor';
    case 'viewer':
      return 'Viewer';
    default: {
      const unknown: never = role;
      return unknown;
    }
  }
}
