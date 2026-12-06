import type { DataSpaceName, RuntimeView } from '@artifree/contracts';

/**
 * What every call a runtime view makes for its frame shares (decision 0052,
 * rule 5): the transport the client lends a call, the route and body of a
 * frame request, and the names of the frame routes. The client itself builds
 * the metadata route here, so this module, with all sixteen route names, is in
 * the main bundle; the workspace's request gate reads the names there
 * (rule 9). The comparison of received bytes is kept out of it, in the
 * on-demand `runtime-bytes` module.
 */

/**
 * What a frame call needs from the client. Every request is sent as the
 * workspace on the frame's behalf; `check` fails with the client's own error
 * once the view's connection ended, and `json` checks before and after.
 */
export interface FrameTransport {
  /** Fails if the runtime connection of the view was closed or replaced. */
  readonly check: () => void;
  readonly json: <T>(
    path: string,
    body: Record<string, unknown>,
    parse: (value: unknown) => T | undefined,
    signal: AbortSignal | undefined,
  ) => Promise<T>;
  readonly post: (
    path: string,
    body: Record<string, unknown>,
    signal: AbortSignal | undefined,
  ) => Promise<Response>;
  readonly bytes: (
    response: Response,
    what: string,
  ) => Promise<Uint8Array<ArrayBuffer>>;
}

/**
 * The tail of every frame route, below a view's generation. Each is named
 * once in the client, and the calls build their route from these names. The
 * workspace's request gate builds its pattern of frame routes from this list
 * (decision 0052, rule 9).
 */
export const FRAME_ROUTES = {
  metadata: 'metadata',
  sourceList: 'source/list',
  sourceRead: 'source/read',
  sourceOffer: 'source/offer',
  sourceDownload: 'source/download',
  sourceWrite: 'source/write',
  assetsList: 'assets/list',
  assetsRead: 'assets/read',
  assetsUpload: 'assets/upload',
  assetsDelete: 'assets/delete',
  assetsOffer: 'assets/offer',
  assetsDownload: 'assets/download',
  dataRead: 'data/read',
  dataSet: 'data/set',
  dataUpdate: 'data/update',
  dataDelete: 'data/delete',
} as const;

/** The tail of one frame route. */
export type FrameRouteTail = (typeof FRAME_ROUTES)[keyof typeof FRAME_ROUTES];

/** Every frame route tail, in the order they are named above. */
export const FRAME_ROUTE_TAILS: readonly FrameRouteTail[] =
  Object.values(FRAME_ROUTES);

/** The path of one of a view's frame routes. */
export function frameRoute(view: RuntimeView, tail: FrameRouteTail): string {
  return `/v1/artifacts/${encodeURIComponent(view.artifact_id)}/revisions/${view.revision}/runtime-views/${view.view_id}/${view.generation}/${tail}`;
}

/**
 * Whether `value` names a space a frame call may name: the caller's own
 * (`'own'`, or nothing) or the shared one the artifact declares (decision
 * 0060 rule 10).
 */
export function isSpaceName(
  value: unknown,
): value is DataSpaceName | undefined {
  return value === undefined || value === 'own' || value === 'shared';
}

/**
 * The `space` member of a data or asset call's body. Only the shared space is
 * named, so a call for the caller's own space sends the body it sent before
 * the shared space existed.
 */
export function spaceMember(
  space: DataSpaceName | undefined,
): Record<string, unknown> {
  return space === 'shared' ? { space } : {};
}

/** A request body: the view's secret, then what the call adds. */
export function frameBody(
  view: RuntimeView,
  rest: Record<string, unknown>,
): Record<string, unknown> {
  return { initialization: view.initialization, ...rest };
}
