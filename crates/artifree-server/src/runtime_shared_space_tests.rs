//! Runtime frames and the declared shared space (decision 0060 rules 3, 4, 5
//! and 10; slice S02f3).
//!
//! A frame names the shared space with `space: "shared"` on a data or asset
//! call. The grants it already holds reach it: every role reads it, and a write
//! needs the writer role the head's declaration names. The role and the
//! declaration are checked on every call before its arguments are judged, and
//! again in the transaction that commits, so a downgrade refuses an open
//! frame's next shared write at once and a write held across a downgrade
//! commits nothing. A call without `space` keeps naming the caller's own space.

use std::error::Error;
use std::future::{Future, poll_fn};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::task::Poll;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use artifree_contracts::api::{
    ContentEncoding, CreateArtifactRequest, CreateRuntimeViewRequest, DataSpaceName,
    DataWriteResponse, ErrorCode, FileChange, FileUpload, JsonValue, RuntimeAssetDeleteRequest,
    RuntimeAssetDownloadRequest, RuntimeAssetListRequest, RuntimeAssetReadRequest,
    RuntimeAssetUploadRequest, RuntimeDataReadRequest, RuntimeDataSetRequest, RuntimeView,
    SaveRevisionRequest, SetDataRequest, SetRuntimeGrantRequest, UploadAssetResponse,
};
use artifree_domain::access::{Role, Space};
use artifree_domain::identity::{ActorId, ArtifactId, StateGeneration};
use artifree_ports::user_store::{NewUser, UserStore};
use artifree_providers::storage::SqliteStore;
use artifree_providers::tokens::SqliteTokenStore;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use crate::auth::AccessToken;
use crate::http::{AppState, Settings};
use crate::limits::RequestLimits;
use crate::operations::{self, ApiError};
use crate::runtime_source::FrameCall;
use crate::{changes, preview, runtime_assets, runtime_data};

/// The path every data call in these tests names.
const PATH: &str = "doc";
/// The value the owner stores in the shared space before a test's frames run.
const SEED: &str = r#"{"a":1}"#;
/// The value a frame's `data.set` stores.
const WRITTEN: &str = r#"{"a":2}"#;
/// The capabilities every fixture declares and every frame is granted.
const CAPABILITIES: [&str; 5] = [
    "assets.download",
    "assets.read",
    "assets.write",
    "data.read",
    "data.write",
];

/// Gives every view a new identifier: a user's newer view of an artifact
/// replaces the older one, and an identifier is not reused.
static VIEWS: AtomicU64 = AtomicU64::new(1);

/// A fresh directory for one test's `SQLite` file, removed when the test ends.
struct TestDirectory(PathBuf);

/// Keeps the directories of tests that start in the same nanosecond apart.
static DIRECTORIES: AtomicU64 = AtomicU64::new(0);

impl TestDirectory {
    fn new() -> Result<Self, Box<dyn Error>> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let count = DIRECTORIES.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "artifree-shared-frame-{}-{nonce}-{count}",
            std::process::id()
        ));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn database(&self) -> PathBuf {
        self.0.join("data.sqlite3")
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

/// The application state over the one `SQLite` file in `directory`.
fn test_state(directory: &TestDirectory) -> Result<AppState, Box<dyn Error>> {
    let store = SqliteStore::open(&directory.database())?;
    let token_store = SqliteTokenStore::open(&directory.database())?;
    let token = AccessToken::parse(&"0".repeat(64)).ok_or("invalid fixture token")?;
    Ok(AppState::new(
        store,
        token_store,
        token,
        Settings {
            content_origin: "http://127.0.0.1:7411".into(),
            preview_ttl: Duration::from_secs(60),
            frame_ancestors: "http://127.0.0.1:*".into(),
            limits: RequestLimits::default(),
            change_streams: changes::DEFAULT_STREAMS_PER_ACTOR,
            ..Settings::default()
        },
    )?)
}

/// The owner (seed 1), a viewer-to-be (seed 2) and an editor-to-be (seed 3).
struct People {
    owner: ActorId,
    viewer: ActorId,
    editor: ActorId,
}

impl People {
    fn register(state: &AppState) -> Result<Self, Box<dyn Error>> {
        let register = |seed: u8| -> Result<ActorId, Box<dyn Error>> {
            let id = ActorId::user([seed; 16]);
            state
                .token_store()
                .register(&NewUser {
                    id: id.clone(),
                    label: format!("user {seed}").parse()?,
                    created_at: "2026-01-01T00:00:00Z".into(),
                })
                .map_err(|error| error.to_string())?;
            Ok(id)
        };
        Ok(Self {
            owner: register(1)?,
            viewer: register(2)?,
            editor: register(3)?,
        })
    }
}

/// The runtime manifest with `shared` set to `writers`, or without the field.
fn manifest(writers: Option<&str>) -> String {
    let shared = writers.map_or_else(String::new, |writers| format!(r#","shared":"{writers}""#));
    format!(
        r#"{{"sdk":"artifree.app.v1","capabilities":["assets.download","assets.read","assets.write","data.read","data.write"]{shared}}}"#
    )
}

/// A runtime artifact of `owner` at revision 1 whose manifest declares the
/// shared space with `writers`, with the viewer and the editor as members.
async fn shared_artifact(
    directory: &TestDirectory,
    state: &AppState,
    people: &People,
    writers: &str,
) -> Result<ArtifactId, Box<dyn Error>> {
    let created = operations::create(
        state,
        people.owner.clone(),
        "shared-frame-create".parse()?,
        CreateArtifactRequest {
            title: "Shared".into(),
            artifact_type: None,
            files: Some(vec![
                FileUpload {
                    path: "index.html".into(),
                    encoding: ContentEncoding::Utf8,
                    content: "<!doctype html><html><head><!-- artifree-runtime --></head><body>test</body></html>".into(),
                },
                FileUpload {
                    path: "artifree-runtime.json".into(),
                    encoding: ContentEncoding::Utf8,
                    content: manifest(Some(writers)),
                },
            ]),
        },
    )
    .await
    .map_err(|error| error.body.message)?;
    let artifact: ArtifactId = created.artifact.id.parse()?;
    set_role(
        directory,
        people,
        &artifact,
        (&people.viewer, Role::Viewer),
        0,
    )?;
    set_role(
        directory,
        people,
        &artifact,
        (&people.editor, Role::Editor),
        1,
    )?;
    Ok(artifact)
}

/// Gives `user` `role` from access version `base`, through a second connection
/// to the database file, so it runs on the test thread while the blocking
/// thread is held.
fn set_role(
    directory: &TestDirectory,
    people: &People,
    artifact: &ArtifactId,
    (user, role): (&ActorId, Role),
    base: u64,
) -> Result<(), Box<dyn Error>> {
    use artifree_domain::access::AccessVersion;
    use artifree_domain::identity::UnixMillis;
    use artifree_ports::access_store::{AccessChange, AccessRequest, AccessStore};
    use artifree_ports::artifact_store::{RequestFingerprint, RequestIdentity};

    SqliteStore::open(&directory.database())?
        .change_access(AccessRequest {
            request: RequestIdentity {
                actor: &people.owner,
                key: &format!("shared-frame-role-{base}").parse()?,
                fingerprint: RequestFingerprint([7; 32]),
            },
            artifact,
            user,
            change: AccessChange::Grant(role),
            base: AccessVersion(base),
            now: UnixMillis(1),
        })
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Replaces the manifest of `artifact` at revision `base`, as the owner.
async fn save_manifest(
    state: &AppState,
    owner: &ActorId,
    artifact: &ArtifactId,
    base: u64,
    writers: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    operations::save(
        state,
        owner.clone(),
        format!("shared-frame-save-{base}").parse()?,
        artifact.as_str(),
        SaveRevisionRequest {
            base_revision: base,
            changes: vec![FileChange::Put {
                path: "artifree-runtime.json".into(),
                encoding: ContentEncoding::Utf8,
                content: manifest(writers),
            }],
        },
    )
    .await
    .map_err(|error| error.body.message)?;
    Ok(())
}

/// Stores [`SEED`] at [`PATH`] of the shared space through the owner's data
/// route, and returns the version it left the space at.
async fn seed_shared(
    state: &AppState,
    owner: &ActorId,
    artifact: &ArtifactId,
) -> Result<u64, Box<dyn Error>> {
    let written = operations::set_data(
        state,
        owner.clone(),
        "shared-frame-seed".parse()?,
        artifact.as_str(),
        Space::Shared,
        SetDataRequest {
            path: PATH.into(),
            base_data_version: 0,
            value: JsonValue::from_text(SEED.into()).ok_or("invalid fixture value")?,
        },
        || Ok(None),
    )
    .await
    .map_err(|error| error.body.message)?;
    Ok(written.data_version)
}

/// The version and the canonical text at [`PATH`] of `space`, as `actor` reads
/// them through the data route.
async fn stored(
    state: &AppState,
    actor: &ActorId,
    artifact: &ArtifactId,
    space: Space,
) -> Result<(u64, Option<String>), Box<dyn Error>> {
    let read = operations::read_data(state, actor.clone(), artifact.as_str(), space, Some(PATH))
        .await
        .map_err(|error| error.body.message)?;
    Ok((
        read.data_version,
        read.value.map(|value| value.get().to_owned()),
    ))
}

/// A live view of `actor` on `artifact` at `revision`, on a new connection
/// granted every capability the fixture declares. Its bootstrap is served, as
/// the frame would serve it.
async fn open_view(
    state: &AppState,
    actor: &ActorId,
    artifact: &ArtifactId,
    revision: u64,
) -> Result<RuntimeView, Box<dyn Error>> {
    let session = operations::open_runtime_session(state, actor, None)
        .map_err(|error| error.body.message)?
        .session_id;
    operations::set_runtime_grant(
        state,
        actor.clone(),
        &session,
        artifact.as_str(),
        revision,
        SetRuntimeGrantRequest {
            head_revision: revision,
            expected_version: 0,
            capabilities: CAPABILITIES.map(String::from).to_vec(),
        },
    )
    .await
    .map_err(|error| error.body.message)?;
    let view = operations::create_runtime_view(
        state,
        actor.clone(),
        None,
        StateGeneration::FIRST,
        artifact.as_str(),
        revision,
        CreateRuntimeViewRequest {
            session_id: session,
            view_id: format!("{:032}", VIEWS.fetch_add(1, Ordering::Relaxed)),
            generation: 1,
            adopt: None,
        },
    )
    .await
    .map_err(|error| error.body.message)?;
    assert_eq!(
        view.granted, CAPABILITIES,
        "every role is granted these five"
    );
    let path = view
        .url
        .strip_prefix("http://127.0.0.1:7411")
        .ok_or("wrong preview origin")?;
    let response = preview::router(state.clone())
        .oneshot(Request::get(path).body(Body::empty())?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    Ok(view)
}

/// The frame call that `view` makes on its own connection.
fn frame_call<'a>(actor: &'a ActorId, view: &'a RuntimeView) -> FrameCall<'a> {
    FrameCall {
        actor,
        artifact: &view.artifact_id,
        revision: view.revision,
        view: &view.view_id,
        generation: view.generation,
        initialization: &view.initialization,
    }
}

/// The `space` field of a frame call: `None` names the caller's own space.
fn named(space: Space) -> Option<DataSpaceName> {
    (space == Space::Shared).then_some(DataSpaceName::Shared)
}

/// The frame's `data.get` of `path` in `space`.
async fn frame_read(
    state: &AppState,
    actor: &ActorId,
    view: &RuntimeView,
    space: Space,
    path: &str,
) -> Result<(u64, Option<String>), ApiError> {
    let read = runtime_data::read(
        state,
        &frame_call(actor, view),
        &RuntimeDataReadRequest {
            initialization: view.initialization.clone(),
            space: named(space),
            path: path.into(),
        },
    )
    .await?;
    Ok((read.data_version, read.value))
}

/// The `data.set` request that stores [`WRITTEN`] at `path` of `space`.
fn set_request(
    view: &RuntimeView,
    space: Space,
    (retry, base): (&str, u64),
    path: &str,
) -> RuntimeDataSetRequest {
    RuntimeDataSetRequest {
        initialization: view.initialization.clone(),
        space: named(space),
        retry_id: retry.into(),
        base_data_version: base,
        path: path.into(),
        value: WRITTEN.into(),
    }
}

/// The frame's `data.set` of [`WRITTEN`] at [`PATH`] of `space`.
async fn frame_set(
    state: &AppState,
    actor: &ActorId,
    view: &RuntimeView,
    space: Space,
    (retry, base): (&str, u64),
) -> Result<DataWriteResponse, ApiError> {
    let request = set_request(view, space, (retry, base), PATH);
    runtime_data::set(state, &frame_call(actor, view), &request).await
}

/// The frame's upload of a small text asset to `space` at asset version `base`.
async fn frame_upload(
    state: &AppState,
    actor: &ActorId,
    view: &RuntimeView,
    space: Space,
    (retry, base, content_type): (&str, u64, &str),
) -> Result<UploadAssetResponse, ApiError> {
    runtime_assets::upload(
        state,
        &frame_call(actor, view),
        &RuntimeAssetUploadRequest {
            initialization: view.initialization.clone(),
            space: named(space),
            retry_id: retry.into(),
            base_asset_version: base,
            content_type: content_type.into(),
            content_base64: "aGVsbG8=".into(),
        },
    )
    .await
}

/// The asset version and the identifiers the frame lists in `space`.
async fn frame_list(
    state: &AppState,
    actor: &ActorId,
    view: &RuntimeView,
    space: Space,
) -> Result<(u64, Vec<String>), ApiError> {
    let listing = runtime_assets::list(
        state,
        &frame_call(actor, view),
        &RuntimeAssetListRequest {
            initialization: view.initialization.clone(),
            space: named(space),
        },
    )
    .await?;
    let ids = listing.assets.into_iter().map(|asset| asset.id).collect();
    Ok((listing.asset_version, ids))
}

/// The frame's delete of `asset` from `space` at asset version `base`;
/// whether it removed the asset.
async fn frame_delete(
    state: &AppState,
    actor: &ActorId,
    view: &RuntimeView,
    space: Space,
    (retry, base, asset): (&str, u64, &str),
) -> Result<bool, ApiError> {
    let request = RuntimeAssetDeleteRequest {
        initialization: view.initialization.clone(),
        space: named(space),
        retry_id: retry.into(),
        base_asset_version: base,
        asset_id: asset.into(),
    };
    let receipt = runtime_assets::delete(state, &frame_call(actor, view), &request).await?;
    Ok(receipt.deleted)
}

/// The frame's request to download `asset` from `space`.
fn download_request(view: &RuntimeView, space: Space, asset: &str) -> RuntimeAssetDownloadRequest {
    RuntimeAssetDownloadRequest {
        initialization: view.initialization.clone(),
        space: named(space),
        asset_id: asset.into(),
    }
}

/// The refusal the call must give: `status` with `code`, and nothing else.
fn refusal<T>(
    outcome: Result<T, ApiError>,
    status: StatusCode,
    code: ErrorCode,
) -> Result<(), Box<dyn Error>> {
    match outcome {
        Ok(_) => Err(format!("expected {status}, but the call succeeded").into()),
        Err(error) if error.status == status && error.body.code == code => Ok(()),
        Err(error) => Err(format!(
            "expected {status} {code:?}, got {} {:?} {}",
            error.status, error.body.code, error.body.message
        )
        .into()),
    }
}

/// Runs `scenario` on a current-thread runtime whose blocking pool has one
/// thread, so that store calls run in the order that the test queues them.
fn on_one_blocking_thread(
    scenario: impl Future<Output = Result<(), Box<dyn Error>>>,
) -> Result<(), Box<dyn Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()?
        .block_on(scenario)
}

/// Decision 0060 rules 3 and 10: every role's frame reads the shared space
/// through `data.read`, and a call without `space` still reads the caller's own.
#[test]
fn every_roles_frame_reads_the_shared_space() -> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "editors").await?;
        seed_shared(&state, &people.owner, &artifact).await?;
        for actor in [&people.owner, &people.editor, &people.viewer] {
            let view = open_view(&state, actor, &artifact, 1).await?;
            let shared = frame_read(&state, actor, &view, Space::Shared, PATH).await;
            assert_eq!(
                shared.map_err(|error| error.body.message)?,
                (1, Some(SEED.into()))
            );
            let own = frame_read(&state, actor, &view, Space::Own, PATH).await;
            assert_eq!(own.map_err(|error| error.body.message)?, (0, None));
        }
        Ok(())
    })
}

/// Decision 0060 rules 3, 4 and 10: under `"shared": "editors"` a viewer's
/// frame may not write the shared space, and is refused before its arguments
/// are judged, so an invalid path is `403` too. The editor's frame writes it,
/// and the viewer's frame still writes its own space without `space`.
#[test]
fn only_the_declared_writers_frames_write_an_editors_space() -> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "editors").await?;
        let seeded = seed_shared(&state, &people.owner, &artifact).await?;
        let viewer = open_view(&state, &people.viewer, &artifact, 1).await?;
        let refused = frame_set(
            &state,
            &people.viewer,
            &viewer,
            Space::Shared,
            ("viewer-1", seeded),
        );
        refusal(refused.await, StatusCode::FORBIDDEN, ErrorCode::Forbidden)?;
        let request = set_request(&viewer, Space::Shared, ("viewer-2", seeded), "not a path!");
        let call = frame_call(&people.viewer, &viewer);
        let malformed = runtime_data::set(&state, &call, &request).await;
        refusal(malformed, StatusCode::FORBIDDEN, ErrorCode::Forbidden)?;
        assert_eq!(
            stored(&state, &people.owner, &artifact, Space::Shared).await?,
            (seeded, Some(SEED.into())),
            "a refused write commits nothing"
        );
        let own = frame_set(&state, &people.viewer, &viewer, Space::Own, ("viewer-3", 0)).await;
        assert_eq!(own.map_err(|error| error.body.message)?.data_version, 1);
        assert_eq!(
            stored(&state, &people.viewer, &artifact, Space::Own).await?,
            (1, Some(WRITTEN.into()))
        );
        let editor = open_view(&state, &people.editor, &artifact, 1).await?;
        let written = frame_set(
            &state,
            &people.editor,
            &editor,
            Space::Shared,
            ("editor-1", seeded),
        );
        assert_eq!(
            written
                .await
                .map_err(|error| error.body.message)?
                .data_version,
            seeded + 1
        );
        assert_eq!(
            stored(&state, &people.owner, &artifact, Space::Shared).await?,
            (seeded + 1, Some(WRITTEN.into()))
        );
        Ok(())
    })
}

/// Decision 0060 rule 10: under `"shared": "members"` a viewer's frame writes
/// the shared space, data and assets, and every reader sees what it wrote.
#[test]
fn a_members_space_admits_a_viewers_frame_writes() -> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "members").await?;
        let seeded = seed_shared(&state, &people.owner, &artifact).await?;
        let viewer = open_view(&state, &people.viewer, &artifact, 1).await?;
        let written = frame_set(
            &state,
            &people.viewer,
            &viewer,
            Space::Shared,
            ("viewer-1", seeded),
        );
        assert_eq!(
            written
                .await
                .map_err(|error| error.body.message)?
                .data_version,
            seeded + 1
        );
        assert_eq!(
            stored(&state, &people.editor, &artifact, Space::Shared).await?,
            (seeded + 1, Some(WRITTEN.into()))
        );
        let upload = ("viewer-2", 0, "text/plain");
        let uploaded = frame_upload(&state, &people.viewer, &viewer, Space::Shared, upload).await;
        let uploaded = uploaded.map_err(|error| error.body.message)?;
        let owner = open_view(&state, &people.owner, &artifact, 1).await?;
        let listed = frame_list(&state, &people.owner, &owner, Space::Shared).await;
        assert_eq!(
            listed.map_err(|error| error.body.message)?,
            (uploaded.asset_version, vec![uploaded.asset.id])
        );
        let own = frame_list(&state, &people.owner, &owner, Space::Own).await;
        assert_eq!(own.map_err(|error| error.body.message)?, (0, vec![]));
        Ok(())
    })
}

/// Decision 0060 rules 3, 4 and 10 for assets: under `"shared": "editors"`
/// the editor's frame uploads to the shared space, the viewer's frame lists
/// and reads it but may not upload, and is refused before the media type is
/// judged.
#[test]
fn a_viewers_frame_reads_shared_assets_but_may_not_upload_them() -> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "editors").await?;
        let editor = open_view(&state, &people.editor, &artifact, 1).await?;
        let upload = ("editor-1", 0, "text/plain");
        let uploaded = frame_upload(&state, &people.editor, &editor, Space::Shared, upload).await;
        let uploaded = uploaded.map_err(|error| error.body.message)?;
        let viewer = open_view(&state, &people.viewer, &artifact, 1).await?;
        let listed = frame_list(&state, &people.viewer, &viewer, Space::Shared).await;
        assert_eq!(
            listed.map_err(|error| error.body.message)?,
            (uploaded.asset_version, vec![uploaded.asset.id.clone()])
        );
        let part = runtime_assets::read(
            &state,
            &frame_call(&people.viewer, &viewer),
            &RuntimeAssetReadRequest {
                initialization: viewer.initialization.clone(),
                space: named(Space::Shared),
                asset_id: uploaded.asset.id.clone(),
                offset: 0,
                length: 64,
            },
        )
        .await
        .map_err(|error| error.body.message)?;
        assert_eq!(part.content, "aGVsbG8=");
        let base = uploaded.asset_version;
        for (retry, content_type) in [("viewer-1", "text/plain"), ("viewer-2", "not/a type")] {
            let refused = frame_upload(
                &state,
                &people.viewer,
                &viewer,
                Space::Shared,
                (retry, base, content_type),
            );
            refusal(refused.await, StatusCode::FORBIDDEN, ErrorCode::Forbidden)?;
        }
        let after = frame_list(&state, &people.viewer, &viewer, Space::Shared).await;
        assert_eq!(after.map_err(|error| error.body.message)?.0, base);
        Ok(())
    })
}

/// Decision 0060 rules 3, 10 and 13: under `editors`, a viewer's frame may not
/// delete a shared asset (`403`, nothing removed) and an editor's may; each
/// shared write that changed the space wakes the change streams, and an own
/// upload does not.
#[test]
fn only_a_writers_frame_deletes_shared_assets_and_each_change_wakes_the_streams()
-> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "editors").await?;
        let editor = open_view(&state, &people.editor, &artifact, 1).await?;
        let mut wake = state.feed().wakeups();
        wake.borrow_and_update();
        let own = ("editor-own", 0, "text/plain");
        frame_upload(&state, &people.editor, &editor, Space::Own, own)
            .await
            .map_err(|error| error.body.message)?;
        assert!(!wake.has_changed()?, "an own upload records no feed row");
        let shared = ("editor-1", 0, "text/plain");
        let uploaded = frame_upload(&state, &people.editor, &editor, Space::Shared, shared)
            .await
            .map_err(|error| error.body.message)?;
        assert!(wake.has_changed()?, "a shared upload wakes the streams");
        wake.borrow_and_update();
        let (base, id) = (uploaded.asset_version, uploaded.asset.id.as_str());
        let viewer = open_view(&state, &people.viewer, &artifact, 1).await?;
        let refused = frame_delete(
            &state,
            &people.viewer,
            &viewer,
            Space::Shared,
            ("viewer-1", base, id),
        );
        refusal(refused.await, StatusCode::FORBIDDEN, ErrorCode::Forbidden)?;
        assert!(!wake.has_changed()?, "a refused delete wakes nothing");
        let listed = frame_list(&state, &people.viewer, &viewer, Space::Shared).await;
        assert_eq!(
            listed.map_err(|error| error.body.message)?,
            (base, vec![id.to_owned()])
        );
        let deleted = frame_delete(
            &state,
            &people.editor,
            &editor,
            Space::Shared,
            ("editor-2", base, id),
        )
        .await
        .map_err(|error| error.body.message)?;
        assert!(deleted, "the editor's frame removes the shared asset");
        assert!(
            wake.has_changed()?,
            "a shared delete that removed an asset wakes the streams"
        );
        let after = frame_list(&state, &people.viewer, &viewer, Space::Shared).await;
        assert!(after.map_err(|error| error.body.message)?.1.is_empty());
        Ok(())
    })
}

/// Decision 0060 rules 3 and 10: a viewer's frame offers and downloads a shared
/// asset through `assets.download`, and the same identifier in its own space is
/// an asset that space does not hold.
#[test]
fn a_viewers_frame_downloads_a_shared_asset() -> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "editors").await?;
        let editor = open_view(&state, &people.editor, &artifact, 1).await?;
        let upload = ("editor-1", 0, "text/plain");
        let uploaded = frame_upload(&state, &people.editor, &editor, Space::Shared, upload)
            .await
            .map_err(|error| error.body.message)?;
        let id = uploaded.asset.id.as_str();
        let viewer = open_view(&state, &people.viewer, &artifact, 1).await?;
        let call = frame_call(&people.viewer, &viewer);
        let shared = download_request(&viewer, Space::Shared, id);
        let offer = runtime_assets::offer(&state, &call, &shared)
            .await
            .map_err(|error| error.body.message)?;
        assert_eq!((offer.asset_id.as_str(), offer.size), (id, 5));
        let download = runtime_assets::download(&state, &call, &shared)
            .await
            .map_err(|error| error.body.message)?;
        assert_eq!(download.bytes, b"hello");
        let own = download_request(&viewer, Space::Own, id);
        let missing = runtime_assets::offer(&state, &call, &own).await;
        refusal(missing, StatusCode::NOT_FOUND, ErrorCode::NotFound)?;
        let missing = runtime_assets::download(&state, &call, &own).await;
        refusal(missing, StatusCode::NOT_FOUND, ErrorCode::NotFound)?;
        Ok(())
    })
}

/// Decision 0060 rule 10: the shared space follows the head revision's
/// declaration. A head without it makes the frame's shared calls `404` while
/// its data stays, and declaring it again reaches the same data.
#[test]
fn a_frames_shared_space_follows_the_heads_declaration() -> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "editors").await?;
        let seeded = seed_shared(&state, &people.owner, &artifact).await?;
        save_manifest(&state, &people.owner, &artifact, 1, None).await?;
        let editor = open_view(&state, &people.editor, &artifact, 2).await?;
        let read = frame_read(&state, &people.editor, &editor, Space::Shared, PATH).await;
        refusal(read, StatusCode::NOT_FOUND, ErrorCode::NotFound)?;
        let write = frame_set(
            &state,
            &people.editor,
            &editor,
            Space::Shared,
            ("editor-1", seeded),
        );
        refusal(write.await, StatusCode::NOT_FOUND, ErrorCode::NotFound)?;
        let own = frame_read(&state, &people.editor, &editor, Space::Own, PATH).await;
        assert_eq!(own.map_err(|error| error.body.message)?, (0, None));
        save_manifest(&state, &people.owner, &artifact, 2, Some("editors")).await?;
        let editor = open_view(&state, &people.editor, &artifact, 3).await?;
        let read = frame_read(&state, &people.editor, &editor, Space::Shared, PATH).await;
        assert_eq!(
            read.map_err(|error| error.body.message)?,
            (seeded, Some(SEED.into()))
        );
        Ok(())
    })
}

/// Decision 0060 rules 3 and 15: an editor downgraded to viewer under
/// `"shared": "editors"` keeps its open frame and its `data.write` grant, but
/// that frame's next shared write is refused at once; its own space stays
/// writable, and an upgrade back allows shared writes again.
#[test]
fn a_downgrade_refuses_an_open_frames_next_shared_write_and_an_upgrade_allows_it()
-> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "editors").await?;
        let editor = open_view(&state, &people.editor, &artifact, 1).await?;
        let first = frame_set(
            &state,
            &people.editor,
            &editor,
            Space::Shared,
            ("editor-1", 0),
        );
        assert_eq!(
            first
                .await
                .map_err(|error| error.body.message)?
                .data_version,
            1
        );
        set_role(
            &directory,
            &people,
            &artifact,
            (&people.editor, Role::Viewer),
            2,
        )?;
        let after = frame_set(
            &state,
            &people.editor,
            &editor,
            Space::Shared,
            ("editor-2", 1),
        );
        refusal(after.await, StatusCode::FORBIDDEN, ErrorCode::Forbidden)?;
        let upload = ("editor-3", 0, "text/plain");
        let asset = frame_upload(&state, &people.editor, &editor, Space::Shared, upload).await;
        refusal(asset, StatusCode::FORBIDDEN, ErrorCode::Forbidden)?;
        let own = frame_set(&state, &people.editor, &editor, Space::Own, ("editor-4", 0)).await;
        assert_eq!(own.map_err(|error| error.body.message)?.data_version, 1);
        assert_eq!(
            stored(&state, &people.owner, &artifact, Space::Shared).await?,
            (1, Some(WRITTEN.into()))
        );
        // The upgrade back gives shared writes back through the grant the
        // user still holds (rule 15 as amended).
        let upgrade = (&people.editor, Role::Editor);
        set_role(&directory, &people, &artifact, upgrade, 3)?;
        // A value at another path, so the write changes the space.
        let request = set_request(&editor, Space::Shared, ("editor-5", 1), "other");
        let call = frame_call(&people.editor, &editor);
        let again = runtime_data::set(&state, &call, &request).await;
        assert_eq!(again.map_err(|error| error.body.message)?.data_version, 2);
        Ok(())
    })
}

/// Occupies the only blocking thread until the returned sender is used, so that
/// a store call queued behind it waits where the test wants it.
async fn hold_blocking_thread()
-> Result<(mpsc::Sender<()>, tokio::task::JoinHandle<()>), Box<dyn Error>> {
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, waiting) = mpsc::channel();
    let blocker = tokio::task::spawn_blocking(move || {
        let _sent = started.send(());
        let _released = waiting.recv();
    });
    ready.await?;
    Ok((release, blocker))
}

/// Polls `request` once and reports whether it is still waiting.
async fn pends<T>(request: &mut Pin<Box<impl Future<Output = T>>>) -> bool {
    poll_fn(|context| Poll::Ready(request.as_mut().poll(context).is_pending())).await
}

/// Drives `write` through `stages` blocking store calls, each released once it
/// is queued, and holds it at the next one, which the caller releases.
async fn pause_at_stage<T>(
    write: &mut Pin<Box<impl Future<Output = T>>>,
    stages: usize,
) -> Result<(mpsc::Sender<()>, tokio::task::JoinHandle<()>), Box<dyn Error>> {
    for stage in 0..stages {
        let (release, blocker) = hold_blocking_thread().await?;
        assert!(
            pends(write).await,
            "stage {stage} must wait behind the blocker"
        );
        release.send(())?;
        blocker.await?;
        tokio::task::spawn_blocking(|| ()).await?;
    }
    let (release, blocker) = hold_blocking_thread().await?;
    assert!(
        pends(write).await,
        "the commit must wait behind the blocker"
    );
    Ok((release, blocker))
}

/// Decision 0060 rule 5: an editor's shared write that passed every check
/// before the commit, and is held there while the editor is downgraded to
/// viewer, commits nothing: the store reads the role again where it commits.
#[test]
fn a_shared_write_held_across_a_downgrade_commits_nothing() -> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "editors").await?;
        let seeded = seed_shared(&state, &people.owner, &artifact).await?;
        let editor = open_view(&state, &people.editor, &artifact, 1).await?;
        let mut write = Box::pin(frame_set(
            &state,
            &people.editor,
            &editor,
            Space::Shared,
            ("editor-1", seeded),
        ));
        // The artifact lookup of the binding check, then the writer check.
        let (release, blocker) = pause_at_stage(&mut write, 2).await?;
        set_role(
            &directory,
            &people,
            &artifact,
            (&people.editor, Role::Viewer),
            2,
        )?;
        release.send(())?;
        blocker.await?;
        refusal(write.await, StatusCode::FORBIDDEN, ErrorCode::Forbidden)?;
        assert_eq!(
            stored(&state, &people.owner, &artifact, Space::Shared).await?,
            (seeded, Some(SEED.into())),
            "the held write committed nothing"
        );
        Ok(())
    })
}

/// Decision 0060 rule 5: a shared write held before its commit while the
/// owner saves a head without the declaration commits nothing.
#[test]
fn a_shared_write_held_across_a_change_of_the_declaration_commits_nothing()
-> Result<(), Box<dyn Error>> {
    let directory = TestDirectory::new()?;
    let state = test_state(&directory)?;
    on_one_blocking_thread(async {
        let people = People::register(&state)?;
        let artifact = shared_artifact(&directory, &state, &people, "members").await?;
        let seeded = seed_shared(&state, &people.owner, &artifact).await?;
        let viewer = open_view(&state, &people.viewer, &artifact, 1).await?;
        let mut write = Box::pin(frame_set(
            &state,
            &people.viewer,
            &viewer,
            Space::Shared,
            ("viewer-1", seeded),
        ));
        let (release, blocker) = pause_at_stage(&mut write, 2).await?;
        let service = artifree_core::artifacts::ArtifactService::new(SqliteStore::open(
            &directory.database(),
        )?);
        service.save(
            &people.owner,
            &"shared-frame-undeclare".parse()?,
            &artifact,
            artifree_domain::SourceRevision(1),
            vec![artifree_domain::package::FileChange::Put {
                path: "artifree-runtime.json".parse()?,
                content: manifest(None).into_bytes(),
            }],
        )?;
        release.send(())?;
        blocker.await?;
        assert!(
            write.await.is_err(),
            "a write held across the change is refused"
        );
        save_manifest(&state, &people.owner, &artifact, 2, Some("members")).await?;
        assert_eq!(
            stored(&state, &people.owner, &artifact, Space::Shared).await?,
            (seeded, Some(SEED.into())),
            "the held write committed nothing"
        );
        Ok(())
    })
}
