import { useEffect, useReducer, useState } from 'react';
import {
  FileCode2Icon,
  LogOutIcon,
  RotateCwIcon,
  Trash2Icon,
} from 'lucide-react';
import { ArtifreeClient, readMe } from '@artifree/client';
import type { Artifact } from '@artifree/contracts';
import { Alert, AlertDescription, AlertTitle } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from '@/components/ui/empty';
import { ArtifactDetail } from './artifact-detail';
import { ArtifactNav, ListControls, readArtifacts } from './artifact-list';
import {
  emptiness,
  inView,
  isFiltered,
  listsEveryShared,
  queryKey,
} from './list-query';
import { othersAfter } from './role-offers';
import { START, navigate, opened } from './navigation';
import type { NavigationEvent } from './navigation';
import { ConnectForm } from './connect-form';
import { CreateDialog } from './create-dialog';
import { KeptDrafts } from './kept-drafts';
import type { PageDrafts } from './page-drafts';
import { pageVisibility } from './page-visibility';
import { RequestGate } from './request-gate';
import {
  defaultServer,
  resolveInitialServer,
  serverToKeep,
  tokenStorageKey,
} from './server-url';
import type { InitialServer } from './server-url';
import { TrashNav } from './trash-list';
import { useLiveWorkspace } from './use-live-workspace';
import type { FeedState } from './use-live-workspace';
import { describeFailure, useRequest } from './use-request';

const SERVER_KEY = 'artifree.serverUrl';

// The server a static build was made for (`VITE_ARTIFREE_SERVER`, decision
// 0028). The build refuses a value that parseServerUrl would refuse.
const buildDefault: unknown = import.meta.env.VITE_ARTIFREE_SERVER;
const BUILD_DEFAULT =
  typeof buildDefault === 'string' && buildDefault.trim() !== ''
    ? buildDefault
    : undefined;

// Where an empty server field leads: the build default, else the page's origin.
const DEFAULT_SERVER = defaultServer(BUILD_DEFAULT);

function readInitialServer(): InitialServer {
  let stored: string | undefined;
  try {
    stored = sessionStorage.getItem(SERVER_KEY) ?? undefined;
  } catch {
    // Without storage nothing was kept for this tab.
  }
  return resolveInitialServer({
    search: window.location.search,
    stored,
    buildDefault: BUILD_DEFAULT,
  });
}

function tokenKeyForServer(serverUrl: string): string {
  return tokenStorageKey(serverUrl, window.location.origin);
}

function storedToken(serverUrl: string): string | undefined {
  try {
    return sessionStorage.getItem(tokenKeyForServer(serverUrl)) ?? undefined;
  } catch {
    return undefined;
  }
}

function storeToken(token: string | undefined, serverUrl: string): void {
  const key = tokenKeyForServer(serverUrl);
  try {
    if (token === undefined) sessionStorage.removeItem(key);
    else sessionStorage.setItem(key, token);
  } catch {
    // Without storage the token lives only in memory for this page.
  }
}

function storeServerUrl(serverUrl: string | undefined): void {
  try {
    if (serverUrl === undefined) sessionStorage.removeItem(SERVER_KEY);
    else sessionStorage.setItem(SERVER_KEY, serverUrl);
  } catch {
    // Without storage the server lives only in memory for this page.
  }
}

/**
 * Lists, creates, previews, and edits artifacts on a connected server.
 * `drafts` belongs to the page and outlives every connection.
 */
export function ArtifactWorkspace({ drafts }: { drafts: PageDrafts }) {
  const [initialConfig] = useState(readInitialServer);
  const [serverUrl, setServerUrl] = useState<string>(initialConfig.url);
  const [notices, setNotices] = useState<readonly string[]>(
    initialConfig.notices,
  );
  const [token, setToken] = useState<string | undefined>(() =>
    initialConfig.restoreToken ? storedToken(initialConfig.url) : undefined,
  );

  function connect(newToken: string | undefined, newServerUrl?: string): void {
    const effectiveServer =
      newServerUrl !== undefined ? newServerUrl : serverUrl;
    // The person acted, so what the form told them has been seen.
    setNotices([]);
    setServerUrl(effectiveServer);
    storeServerUrl(serverToKeep(effectiveServer, BUILD_DEFAULT));
    storeToken(newToken, effectiveServer);
    setToken(newToken);
  }

  if (token === undefined) {
    return (
      <ConnectForm
        initialServerUrl={serverUrl}
        defaultServerUrl={DEFAULT_SERVER}
        notices={notices}
        // An empty field means the default, so the form never needs to name
        // "the page's own origin" separately.
        onConnect={(tok, srv) =>
          connect(tok, srv === '' ? DEFAULT_SERVER : srv)
        }
      />
    );
  }

  return (
    <ConnectedWorkspace
      key={`${serverUrl}:${token}`}
      token={token}
      serverUrl={serverUrl}
      drafts={drafts}
      onDisconnect={() => connect(undefined)}
    />
  );
}

interface ConnectedWorkspaceProps {
  token: string;
  serverUrl: string;
  drafts: PageDrafts;
  onDisconnect: () => void;
}

const FEED_MESSAGES: Record<FeedState, string> = {
  connecting: 'Connecting to live updates…',
  live: 'Live updates on.',
  reconnecting:
    'Reconnecting live updates; changes made meanwhile will follow.',
  paused: 'Live updates paused while this tab is hidden.',
  stopped: 'Live updates stopped; reconnect to try again.',
};

function ConnectedWorkspace({
  token,
  serverUrl,
  drafts,
  onDisconnect,
}: ConnectedWorkspaceProps) {
  // One gate per connection, under the client: every request this page
  // sends, whichever view asks for it, passes through it.
  const [client] = useState(
    () =>
      new ArtifreeClient({
        baseUrl: serverUrl,
        accessToken: token,
        fetch: new RequestGate(pageVisibility).fetch,
      }),
  );
  const [attempt, setAttempt] = useState(0);
  const [closing, setClosing] = useState(false);
  const [closeError, setCloseError] = useState<string>();
  const session = useRequest(`runtime-session:${attempt}`, async (signal) => {
    await client.openRuntimeSession({ signal });
    return true;
  });
  async function disconnect(): Promise<void> {
    if (closing) return;
    setClosing(true);
    setCloseError(undefined);
    try {
      await client.closeRuntimeSession();
      onDisconnect();
    } catch (error: unknown) {
      setCloseError(describeFailure(error));
      setClosing(false);
    }
  }
  const error =
    closeError === undefined ? null : (
      <Alert variant="destructive">
        <AlertTitle>Disconnect not confirmed</AlertTitle>
        <AlertDescription>
          {closeError} Retry disconnect to revoke this connection. You can
          forget the token locally, but any server grant may remain until it
          expires.
          <Button variant="outline" size="sm" onClick={onDisconnect}>
            Forget token locally
          </Button>
        </AlertDescription>
      </Alert>
    );
  if (closing || closeError !== undefined) {
    return (
      <div className="flex flex-col gap-3">
        {error ?? <p>Closing connection…</p>}
        {closing ? null : (
          <Button variant="ghost" onClick={() => void disconnect()}>
            Disconnect
          </Button>
        )}
      </div>
    );
  }
  if (session.status !== 'ready') {
    return (
      <div className="flex flex-col gap-3">
        {session.status === 'loading' ? (
          <p>Opening connection…</p>
        ) : (
          <Alert variant="destructive">
            <AlertTitle>Connection unavailable</AlertTitle>
            <AlertDescription>{session.message}</AlertDescription>
          </Alert>
        )}
        <div className="flex gap-2">
          {session.status === 'error' ? (
            <Button onClick={() => setAttempt((value) => value + 1)}>
              Retry connection
            </Button>
          ) : null}
          <Button variant="ghost" onClick={() => void disconnect()}>
            Disconnect
          </Button>
        </div>
      </div>
    );
  }
  return (
    <WorkspaceBody
      client={client}
      drafts={drafts}
      onDisconnect={() => void disconnect()}
    />
  );
}

function WorkspaceBody({
  client,
  drafts,
  onDisconnect,
}: {
  client: ArtifreeClient;
  drafts: PageDrafts;
  onDisconnect: () => void;
}) {
  const live = useLiveWorkspace(client);
  const { epoch, resets, learn, learnInTrash, isCurrent } = live;
  // Who the token acts as, and the id an owner needs to share with them
  // (decision 0060 rule 6).
  const me = useRequest(live.canRead ? `me:${resets}` : undefined, (signal) =>
    readMe(client, { signal }),
  );
  const [generation, setGeneration] = useState(0);
  // What is listed and open, and what the page says about an artifact that
  // left the view, change together (decision 0014, item 5).
  const [navigation, dispatch] = useReducer(navigate, START);
  const { query, count, selected, notice } = navigation;
  // While the editor holds unsaved changes, actions that would replace it are
  // disabled so the draft is never dropped silently.
  const [unsaved, setUnsaved] = useState(false);
  // An asset upload or delete being sent or with an unknown outcome lives in
  // the open artifact's view, so the same actions are locked while it does.
  const [assetsPending, setAssetsPending] = useState(false);
  const locked = unsaved || assetsPending;
  const shownQuery = queryKey(query);
  const artifacts = useRequest(
    live.canRead
      ? `${generation}:${epoch}:${live.news}:${shownQuery}:${count}`
      : undefined,
    async (signal) => {
      const listed = await readArtifacts(client, query, count, signal);
      return {
        query: shownQuery,
        list: listed.artifacts,
        // Only a complete list without filters shows every artifact, so
        // only it can tell that one no longer exists.
        everything: listed.complete && !isFiltered(query),
        everyShared: listed.complete && listsEveryShared(query),
        complete: listed.complete,
        epoch,
        resets,
      };
    },
    // Keep the list and the open artifact mounted while it refreshes.
    { keepPrevious: true },
  );
  // A list answered for the current request; only it may close or open an
  // artifact, or vouch for versions.
  const fresh =
    artifacts.status === 'ready' && !artifacts.refreshing
      ? artifacts.value
      : undefined;
  useEffect(() => {
    if (fresh !== undefined) learn(fresh.epoch, fresh.list);
  }, [fresh, learn]);
  // The artifacts a list showed as another user's, so a complete list of
  // those shared with the caller can tell that access to one ended
  // (decision 0060 rule 15).
  const [others, setOthers] = useState<{
    readonly from: typeof fresh;
    readonly ids: ReadonlySet<string>;
  }>(() => ({ from: undefined, ids: new Set<string>() }));
  if (fresh !== undefined && others.from !== fresh)
    setOthers({ from: fresh, ids: othersAfter(others.ids, fresh.list) });
  const lastList =
    artifacts.status === 'ready'
      ? artifacts.value
      : artifacts.status === 'error'
        ? artifacts.previous
        : undefined;
  // Another query's results never stand in for this one's, neither while
  // it loads nor after it failed.
  const shownList = lastList?.query === shownQuery ? lastList : undefined;
  const inTrash = (id: string) => live.trash[id]?.deleted === true;
  // A list leaves out what the page learned left its view after the list
  // was read: a move to the trash, or a recovery from it (item 4).
  const listed = shownList?.list.filter((artifact) => {
    const learned = live.trash[artifact.id];
    return (
      learned === undefined ||
      learned.metadata <= artifact.metadata_revision ||
      learned.deleted === query.deleted
    );
  });
  const empty = emptiness(query, listed?.length, shownList?.complete ?? true);
  const showMore = shownList !== undefined && !shownList.complete;
  const selectedId = opened({
    selected,
    trashShown: query.deleted,
    unsaved: locked,
    inTrash,
    shared: (id) => others.ids.has(id),
    fresh,
    listed,
  });
  // An artifact opened because it was listed first stays open like a chosen
  // one, also when a later list puts another first. One that closed because
  // it went to the trash says so.
  if (!query.deleted && selectedId !== selected) {
    if (selected !== undefined && inTrash(selected))
      dispatch({ type: 'left', id: selected });
    dispatch({ type: 'open', id: selectedId });
  }
  // The answers to this page's own writes are learned in the epoch they
  // were sent in: each handler below runs as it was rendered when its
  // write was sent, so `epoch` is that epoch. One sent before the server's
  // data may have been replaced is not learned, and what the page reads
  // again says what there is (item 4).
  function saved(artifact: Artifact): void {
    // This page's own save is not news when its notice arrives.
    learn(epoch, [artifact]);
    dispatch({ type: 'choose', id: artifact.id });
    setGeneration((value) => value + 1);
  }
  function metadataChanged(artifact: Artifact): void {
    // Learning the new version also makes the open artifact read it.
    learn(epoch, [artifact]);
    setGeneration((value) => value + 1);
  }
  // A move or recovery from an earlier epoch does not move the page either.
  // `isCurrent` follows the feed as events arrive, so an answer that
  // settles before the page renders a new epoch is not taken as current.
  function answered(event: NavigationEvent): void {
    if (isCurrent(epoch)) dispatch(event);
  }
  function deleted(artifact: Artifact): void {
    metadataChanged(artifact);
    answered({ type: 'trashed', artifact });
  }
  function recovered(artifact: Artifact): void {
    metadataChanged(artifact);
    answered({ type: 'recovered', artifact });
  }
  const changeQuery = (next: typeof query) =>
    dispatch({ type: 'query', query: next });
  const showMoreArtifacts = showMore
    ? () => dispatch({ type: 'more' })
    : undefined;
  const listFailure =
    artifacts.status === 'error' ? (
      <Alert variant="destructive">
        <AlertTitle>Could not list artifacts</AlertTitle>
        <AlertDescription>
          <p>{artifacts.message}</p>
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => setGeneration((value) => value + 1)}
          >
            <RotateCwIcon data-icon="inline-start" aria-hidden="true" />
            Try again
          </Button>
        </AlertDescription>
      </Alert>
    ) : null;
  // Why the list shows nothing, unless the whole workspace is empty, which
  // is said below it (item 7).
  const emptyList =
    empty === 'left' ? (
      <p className="text-sm text-muted-foreground">
        The artifacts listed so far have left this view. Show more to list the
        next ones.
      </p>
    ) : empty === 'unmatched' ? (
      <p className="text-sm text-muted-foreground">
        {query.deleted
          ? 'Nothing in the trash matches.'
          : query.shared && query.search === ''
            ? 'Nothing is shared with you.'
            : 'No artifacts match.'}
      </p>
    ) : null;

  return (
    <div className="flex flex-col gap-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <CreateDialog client={client} disabled={locked} onCreated={saved} />
        <Button variant="ghost" disabled={locked} onClick={onDisconnect}>
          <LogOutIcon data-icon="inline-start" aria-hidden="true" />
          Disconnect
        </Button>
      </div>
      <output aria-live="polite" className="text-sm text-muted-foreground">
        {FEED_MESSAGES[live.feed]}
      </output>
      {me.status === 'ready' ? (
        <p className="text-sm text-muted-foreground">
          Connected as {me.value.label}. To share an artifact with you, its
          owner needs your user id <code>{me.value.id}</code>.
        </p>
      ) : null}
      {notice === undefined ? null : (
        <div className="flex flex-wrap items-center gap-3">
          <output className="text-sm">{notice.text}</output>
          {!notice.toTrash || query.deleted || locked ? null : (
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => changeQuery(inView(query, 'trash'))}
            >
              <Trash2Icon data-icon="inline-start" aria-hidden="true" />
              Show trash
            </Button>
          )}
        </div>
      )}
      <KeptDrafts
        drafts={drafts}
        openId={selectedId}
        locked={locked}
        onOpen={(id) => dispatch({ type: 'choose', id })}
      />
      {shownList === undefined && artifacts.status !== 'error' ? (
        <output className="text-sm text-muted-foreground">
          Loading artifacts…
        </output>
      ) : null}
      {/* Once any list was read, the fields stay: also for an empty list,
          since every artifact may be in the trash, and while another
          search's or view's list loads or fails, so typing and the way back
          are kept (item 3). */}
      {selectedId === undefined && lastList === undefined ? (
        listFailure
      ) : (
        <div className="grid gap-5 lg:grid-cols-3">
          <div className="flex flex-col gap-4">
            <ListControls
              query={query}
              onQueryChange={changeQuery}
              trashLocked={locked}
            />
            {query.deleted ? (
              <TrashNav
                client={client}
                artifacts={listed ?? []}
                resets={resets}
                shownResets={shownList?.resets ?? resets}
                known={live.known}
                onRecovered={recovered}
                onConflict={() => setGeneration((value) => value + 1)}
                empty={emptyList}
                onShowMore={showMoreArtifacts}
              >
                {listFailure}
              </TrashNav>
            ) : (
              <ArtifactNav
                artifacts={listed ?? []}
                selectedId={selectedId}
                locked={locked}
                onSelect={(id) => dispatch({ type: 'choose', id })}
                empty={emptyList}
                onShowMore={showMoreArtifacts}
              >
                {listFailure}
              </ArtifactNav>
            )}
          </div>
          <div className="min-w-0 lg:col-span-2">
            {query.deleted ? (
              <Empty>
                <EmptyHeader>
                  <EmptyMedia variant="icon">
                    <Trash2Icon aria-hidden="true" />
                  </EmptyMedia>
                  <EmptyTitle>Trash</EmptyTitle>
                  <EmptyDescription>
                    Artifacts in the trash cannot be opened, previewed, or
                    changed. Recover one to open it; nothing here is removed.
                  </EmptyDescription>
                </EmptyHeader>
              </Empty>
            ) : selectedId === undefined ? null : (
              <ArtifactDetail
                key={selectedId}
                client={client}
                dataChanges={live.dataChanges}
                artifactChanges={live.artifactChanges}
                artifactId={selectedId}
                epoch={epoch}
                resets={resets}
                feed={live.feed}
                known={live.known[selectedId]}
                unknownChanges={live.unknown[selectedId] ?? 0}
                onSaved={saved}
                onMetadataChanged={metadataChanged}
                onDeleted={deleted}
                onRecovered={recovered}
                trash={live.trash[selectedId]}
                onFound={(artifact) => learn(epoch, [artifact])}
                onStillInTrash={(metadata) =>
                  learnInTrash(epoch, selectedId, metadata)
                }
                isCurrent={isCurrent}
                unsaved={unsaved}
                onUnsavedChange={setUnsaved}
                onAssetsPendingChange={setAssetsPending}
                drafts={drafts}
              />
            )}
          </div>
        </div>
      )}
      {empty === 'none' ? (
        <Empty>
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <FileCode2Icon aria-hidden="true" />
            </EmptyMedia>
            <EmptyTitle>No artifacts</EmptyTitle>
            <EmptyDescription>
              Create one here, or from an agent with{' '}
              <code>artifree artifact create</code>. Artifacts moved to the
              trash are listed when Show is set to Trash.
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      ) : null}
    </div>
  );
}
