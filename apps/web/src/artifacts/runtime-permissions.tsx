import type { RuntimeView } from '@artifree/contracts';
import { Button } from '@/components/ui/button';

// The adoption notice ships in this on-demand chunk: a second on-demand chunk
// that imports the button would move it to a chunk the page loads at start
// (decision 0054, rule 18).
export { AdoptionNotice } from './adoption-notice';

/**
 * The capabilities a preview can be granted, each with its own control: a
 * grant of one never implies another (decisions 0020, 0032, 0033, 0045 and
 * 0053).
 */
const CAPABILITY_CONTROLS = [
  {
    name: 'metadata.read',
    allow: 'Allow metadata access',
    revoke: 'Revoke metadata access',
  },
  {
    name: 'source.read',
    allow: 'Allow source reading',
    revoke: 'Revoke source reading',
  },
  {
    name: 'source.download',
    allow: 'Allow download requests',
    revoke: 'Revoke download requests',
  },
  {
    name: 'source.write',
    allow: 'Allow source editing',
    revoke: 'Revoke source editing',
    // Shown beside the control, because this grant is the user's only
    // confirmation of what the app then does by itself (decision 0033).
    warning:
      'Allowing this lets the app change files of this artifact. A save creates a new revision without asking you again; earlier revisions stay and can be restored. After a save you must allow editing again for the next one.',
  },
  {
    name: 'assets.read',
    allow: 'Allow uploaded file reading',
    revoke: 'Revoke uploaded file reading',
    // Shown beside the control, because the grant gives the app private
    // uploaded bytes, and those of a declared shared space, and preview
    // network isolation is still absent (decisions 0045 rule 12, 0060 rule 3).
    warning:
      'Allowing this gives the app the bytes of your uploaded files for this artifact and, if the artifact declares a shared space, of the shared uploaded files every member sees. The preview is not isolated from the network, so the app could send those bytes elsewhere. Allowing access does not make the files safe to run.',
  },
  {
    name: 'assets.write',
    allow: 'Allow uploaded file changes',
    revoke: 'Revoke uploaded file changes',
    // Shown beside the control, because the grant lets the app add and delete
    // private uploaded files, and shared ones where the role may write them,
    // without asking again, and a deletion cannot be undone (decisions 0045
    // and 0060 rule 3).
    warning:
      "Allowing this lets the app add files to your uploaded files for this artifact and delete any of them, including files you uploaded, without asking you again until you revoke it or the artifact's source changes. If the artifact declares a shared space and your role may write it, now or after a role change, the app can do the same to the shared uploaded files every member sees, including files others uploaded. Deleted files cannot be restored. Added files count toward your upload limits and are checked by type, which does not make them safe to run.",
  },
  {
    name: 'assets.download',
    allow: 'Allow uploaded file downloads',
    revoke: 'Revoke uploaded file downloads',
    // Shown beside the control, because the grant lets the app ask to save
    // uploaded files, and a saved file stays uploaded content (decision 0045).
    warning:
      'Each download asks you first. Saved files are uploaded content; allowing downloads does not make them safe to open.',
  },
  {
    name: 'data.read',
    allow: 'Allow app data reading',
    revoke: 'Revoke app data reading',
    // Shown beside the control, because the grant gives the app the saved
    // application data, a declared shared space's included, and preview
    // network isolation is still absent (decisions 0053 rule 3, 0060 rule 3).
    warning:
      'Allowing this lets the app read the application data saved for you in this artifact and, if the artifact declares a shared space, the shared data every member sees. The preview is not isolated from the network, so the app could send what it reads elsewhere.',
  },
  {
    name: 'data.write',
    allow: 'Allow app data changes',
    revoke: 'Revoke app data changes',
    // Shown beside the control, because a write replaces saved data, shared
    // data where the role may write it, without asking again and the page
    // learns whether a value was already stored (decisions 0053 rules 1 and
    // 3, 0060 rule 3).
    warning:
      "Allowing this lets the app replace and remove the application data saved for you in this artifact and, if the artifact declares a shared space and your role may write it, now or after a role change, the shared data every member sees, without asking you again, until you revoke it or the artifact's source changes. Changes cannot be undone. Agents of everyone who can read the data can read what the app saves, and the app can tell whether something it writes was already saved.",
  },
] as const;

interface RuntimePermissionsProps {
  readonly view: RuntimeView;
  /** `settled` when the grant shown is the server's last confirmed one. */
  readonly grantStatus: 'settled' | 'pending' | 'unknown';
  /** Asks for the grant to become exactly `capabilities`. */
  readonly onChange: (capabilities: string[]) => void;
}

/** What a runtime preview declares and has been granted, with one control per capability. */
export function RuntimePermissions({
  view,
  grantStatus,
  onChange,
}: RuntimePermissionsProps) {
  return (
    <section
      aria-label="Runtime permissions"
      className="flex flex-col gap-2 rounded-lg border p-3 text-sm"
    >
      <p>SDK: {view.sdk}</p>
      <p>Declared: {view.declared.join(', ') || 'none'}</p>
      <p>Supported: {view.supported.join(', ') || 'none'}</p>
      {grantStatus === 'settled' ? (
        <p>Granted: {view.granted.join(', ') || 'none'}</p>
      ) : (
        <p>
          {grantStatus === 'pending'
            ? 'Permission change pending.'
            : 'Permission status is unknown. Clear access to resolve it.'}
        </p>
      )}
      {grantStatus === 'unknown' ? (
        <Button
          type="button"
          variant="outline"
          size="sm"
          onClick={() => onChange([])}
        >
          Resolve by revoking access
        </Button>
      ) : grantStatus === 'settled' ? (
        CAPABILITY_CONTROLS.filter(
          ({ name }) =>
            view.supported.includes(name) && view.declared.includes(name),
        ).map((control) => {
          const { name, allow, revoke } = control;
          const granted = view.granted.includes(name);
          const warning = 'warning' in control ? control.warning : undefined;
          const noteId = `runtime-${name}-note`;
          return (
            <div key={name} className="flex flex-col gap-1">
              <Button
                type="button"
                variant="outline"
                size="sm"
                aria-describedby={warning === undefined ? undefined : noteId}
                onClick={() =>
                  onChange(
                    granted
                      ? view.granted.filter((item) => item !== name)
                      : [...view.granted, name],
                  )
                }
              >
                {granted ? revoke : allow}
              </Button>
              {warning === undefined ? null : (
                <p id={noteId} className="text-xs text-muted-foreground">
                  {warning}
                </p>
              )}
            </div>
          );
        })
      ) : null}
    </section>
  );
}
