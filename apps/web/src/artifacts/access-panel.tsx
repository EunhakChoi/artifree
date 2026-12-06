import { useState } from 'react';
import type { FormEvent } from 'react';
import { RotateCwIcon, UserPlusIcon } from 'lucide-react';
import { readAccess, revokeAccess, setAccess } from '@artifree/client';
import type { ArtifreeClient } from '@artifree/client';
import type { ArtifactAccess, MemberRole } from '@artifree/contracts';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  Field,
  FieldDescription,
  FieldGroup,
  FieldLabel,
} from '@/components/ui/field';
import { Input } from '@/components/ui/input';
import {
  NativeSelect,
  NativeSelectOption,
} from '@/components/ui/native-select';
import {
  WriteNotice,
  useConditionalWrite,
  useWriteGate,
} from './conditional-write';
import { roleName } from './role-offers';
import { useRequest } from './use-request';

/** A change of access, prepared against the access version it read. */
type AccessRequest =
  | {
      readonly kind: 'grant';
      readonly user: string;
      readonly role: MemberRole;
      readonly base: number;
    }
  | { readonly kind: 'revoke'; readonly user: string; readonly base: number };

/** The access list, with when it was read. */
interface Read {
  readonly access: ArtifactAccess;
  readonly resets: number;
}

const CHANGED = 'Who may reach this artifact';

function isMemberRole(value: string): value is MemberRole {
  return value === 'editor' || value === 'viewer';
}

/**
 * The page's changes of access (decision 0060 rule 6), kept above the
 * Sharing tab like the page's other conditional writes, so what the gate
 * learned and a change's key outlive the tab. Each change that ends reads
 * the list again, and one that was made is learned as known, so no change
 * is prepared from a list read before it.
 */
export function useAccessWrites(
  client: ArtifreeClient,
  artifactId: string,
  /** How often the server's data may have been replaced so far. */
  resets: number,
) {
  const gate = useWriteGate(resets);
  const [learned, setLearned] = useState<{
    readonly version: number;
    readonly resets: number;
  }>();
  const [ended, setEnded] = useState(0);
  const change = useConditionalWrite({
    gate,
    send: (request: AccessRequest, idempotencyKey: string) =>
      request.kind === 'grant'
        ? setAccess(
            client,
            artifactId,
            request.user,
            { role: request.role, baseAccessVersion: request.base },
            { idempotencyKey },
          )
        : revokeAccess(
            client,
            artifactId,
            request.user,
            { baseAccessVersion: request.base },
            { idempotencyKey },
          ),
    base: (request) => request.base,
    conflict: 'access_conflict',
    current: (error) => error.currentAccessVersion,
    onDone: (result) => {
      setLearned({ version: result.access_version, resets });
      setEnded((value) => value + 1);
    },
    onConflict: () => setEnded((value) => value + 1),
  });
  return {
    gate,
    change,
    /** The access version the page's last change left, if still current. */
    known:
      learned !== undefined && learned.resets === resets
        ? learned.version
        : undefined,
    /** How many changes ended; each reads the list again. */
    ended,
  };
}

export type AccessWrites = ReturnType<typeof useAccessWrites>;

interface AccessPanelProps {
  client: ArtifreeClient;
  artifactId: string;
  /**
   * Whether the caller may grant, change and revoke roles: the owner only
   * (decision 0060 rule 3). Every member reads the list.
   */
  mayManage: boolean;
  /** How often the server's data may have been replaced so far. */
  resets: number;
  /**
   * Changes of the artifact the client takes as unknown, which include the
   * changes of its access (rule 14); each reads the list again.
   */
  changes: number;
  /** The page's changes of access, from `useAccessWrites`. */
  writes: AccessWrites;
}

/**
 * Who may reach the artifact: its owner and its members with their roles
 * (decision 0060 rules 6 and 8). The owner grants a role to a user id,
 * changes a member's role and revokes it here; each change names the access
 * version the list was read at, so a change made elsewhere meanwhile is
 * refused and the list read again.
 */
export function AccessPanel({
  client,
  artifactId,
  mayManage,
  resets,
  changes,
  writes,
}: AccessPanelProps) {
  const [generation, setGeneration] = useState(0);
  const reload = () => setGeneration((value) => value + 1);
  const read = useRequest<Read>(
    `${artifactId}:${generation}:${writes.ended}:${changes}:${resets}`,
    async (signal) => ({
      access: await readAccess(client, artifactId, { signal }),
      resets,
    }),
    { keepPrevious: true },
  );
  const [user, setUser] = useState('');
  const [role, setRole] = useState<MemberRole>('viewer');
  const [confirming, setConfirming] = useState<string>();
  const { gate, change } = writes;
  const shown =
    read.status === 'ready'
      ? read.value
      : read.status === 'error'
        ? read.previous
        : undefined;
  if (shown === undefined)
    return read.status === 'error' ? (
      <Alert variant="destructive">
        <AlertTitle>Could not read who may reach this artifact</AlertTitle>
        <AlertDescription>
          <p>{read.message}</p>
          <Button type="button" variant="outline" size="sm" onClick={reload}>
            <RotateCwIcon data-icon="inline-start" aria-hidden="true" />
            Try again
          </Button>
        </AlertDescription>
      </Alert>
    ) : (
      <output className="text-sm text-muted-foreground">
        Reading who may reach this artifact…
      </output>
    );
  const { access } = shown;
  const base = access.access_version;
  const waiting = gate.wait(base, writes.known, shown.resets);
  const held = waiting !== undefined || change.state.status === 'sending';
  // Once the list shows another version than a lost change was prepared
  // against, it shows what that change did.
  const outcome =
    change.state.status === 'failed' &&
    change.state.unknown &&
    change.state.base !== base
      ? { status: 'idle' as const }
      : change.state;
  const send = (request: AccessRequest) => {
    setConfirming(undefined);
    void change.write(request);
  };
  async function share(id: string): Promise<void> {
    setConfirming(undefined);
    const result = await change.write({ kind: 'grant', user: id, role, base });
    // The id typed for this grant is used; one typed meanwhile stays.
    if (result === 'done')
      setUser((typed) => (typed.trim() === id ? '' : typed));
  }
  function grant(event: FormEvent<HTMLFormElement>): void {
    event.preventDefault();
    const id = user.trim();
    if (id !== '') void share(id);
  }
  return (
    <div className="flex flex-col gap-4">
      {read.status === 'error' ? (
        <Alert variant="destructive">
          <AlertTitle>Could not read the list again</AlertTitle>
          <AlertDescription>
            <p>
              {read.message} What is shown is from the last successful read.
            </p>
            <Button type="button" variant="outline" size="sm" onClick={reload}>
              <RotateCwIcon data-icon="inline-start" aria-hidden="true" />
              Try again
            </Button>
          </AlertDescription>
        </Alert>
      ) : null}
      <ul
        aria-label="Who may reach this artifact"
        className="flex flex-col gap-2"
      >
        <li className="flex flex-wrap items-center gap-2">
          <span className="font-medium">{access.owner.label}</span>
          <code className="text-xs">{access.owner.id}</code>
          <Badge variant="secondary">{roleName('owner')}</Badge>
        </li>
        {access.members.map((member) => (
          <li key={member.id} className="flex flex-wrap items-center gap-2">
            <span className="font-medium">{member.label}</span>
            <code className="text-xs">{member.id}</code>
            {member.disabled === true ? (
              <Badge variant="outline">Disabled</Badge>
            ) : null}
            {mayManage ? (
              <>
                <NativeSelect
                  aria-label={`Role of ${member.label} (${member.id})`}
                  value={member.role}
                  disabled={held}
                  onChange={(event) => {
                    const next = event.target.value;
                    if (isMemberRole(next) && next !== member.role)
                      send({
                        kind: 'grant',
                        user: member.id,
                        role: next,
                        base,
                      });
                  }}
                >
                  <NativeSelectOption value="editor">Editor</NativeSelectOption>
                  <NativeSelectOption value="viewer">Viewer</NativeSelectOption>
                </NativeSelect>
                {confirming === member.id ? (
                  <>
                    <Button
                      type="button"
                      variant="destructive"
                      size="sm"
                      aria-label={`Remove ${member.label} (${member.id})`}
                      disabled={held}
                      onClick={() =>
                        send({ kind: 'revoke', user: member.id, base })
                      }
                    >
                      Remove {member.label}
                    </Button>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => setConfirming(undefined)}
                    >
                      Keep
                    </Button>
                  </>
                ) : (
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    aria-label={`Remove access of ${member.label} (${member.id})`}
                    disabled={held}
                    onClick={() => setConfirming(member.id)}
                  >
                    Remove access
                  </Button>
                )}
              </>
            ) : (
              <Badge variant="secondary">{roleName(member.role)}</Badge>
            )}
          </li>
        ))}
      </ul>
      {access.members.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          Nobody else may reach this artifact.
        </p>
      ) : null}
      {mayManage ? (
        <form onSubmit={grant}>
          <FieldGroup>
            <Field>
              <FieldLabel htmlFor="share-user">User id</FieldLabel>
              <Input
                id="share-user"
                autoComplete="off"
                spellCheck={false}
                maxLength={64}
                value={user}
                onChange={(event) => setUser(event.target.value)}
              />
              <FieldDescription>
                The id the user sees after connecting, such as u- and 32
                characters.
              </FieldDescription>
            </Field>
            <Field>
              <FieldLabel htmlFor="share-role">Role</FieldLabel>
              <NativeSelect
                id="share-role"
                value={role}
                onChange={(event) => {
                  const next = event.target.value;
                  if (isMemberRole(next)) setRole(next);
                }}
              >
                <NativeSelectOption value="viewer">
                  Viewer: reads, previews and duplicates
                </NativeSelectOption>
                <NativeSelectOption value="editor">
                  Editor: also saves, renames and runs jobs
                </NativeSelectOption>
              </NativeSelect>
            </Field>
            <Field orientation="horizontal">
              <Button type="submit" disabled={held || user.trim() === ''}>
                <UserPlusIcon data-icon="inline-start" aria-hidden="true" />
                {change.state.status === 'sending' ? 'Sharing…' : 'Share'}
              </Button>
            </Field>
          </FieldGroup>
        </form>
      ) : (
        <p className="text-sm text-muted-foreground">
          Only the owner changes who may reach this artifact.
        </p>
      )}
      <WriteNotice
        state={outcome}
        action="change who may reach it"
        changed={CHANGED}
        behind={false}
        waiting={waiting}
      />
    </div>
  );
}
