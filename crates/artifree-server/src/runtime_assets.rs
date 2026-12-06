//! Asset listing, reads, downloads and writes for runtime frames (decision
//! 0045, rule 12).
//!
//! These functions follow the source reads in [`crate::runtime_source`]. Each
//! one is a frame call: it checks the binding, the connection's current grant
//! of its capability and the artifact's head before any work, and checks the
//! binding and the grant again after its last store access, with no `.await`
//! after that check. Reads need `assets.read`, downloads need `assets.download`,
//! and uploads and deletions need `assets.write`. No one of these grants implies
//! another.
//!
//! A read's and a download's last store read is its association lookup, and its
//! head is checked before that lookup, not after. A deletion committed before
//! the lookup releases no bytes, and a grant change, a connection close or a
//! replacement committed before the synchronous check that follows the lookup
//! releases none either. Two windows stay open: a deletion committed after the
//! lookup has read the store, and a source save committed after the head check,
//! since assets do not depend on the source head. A reply already returned is
//! not recalled.
//!
//! A write is fenced on the source head its view pinned. The store checks that
//! head before it replays the retry key, so a source that moved refuses the
//! write with `409` and never replays an earlier receipt. The binding and the
//! grant are checked again on the blocking task that commits, right before the
//! store is asked, and a denial there releases nothing to the store. A grant
//! change or a close that lands after that check but before the commit does not
//! stop the commit; one that lands after the commit withholds the receipt with
//! `403`, and the commit is not undone. A write to the caller's own space
//! wakes no change stream, as the owner's asset routes do not.
//!
//! Each call names the caller's own asset space unless it names the shared
//! space the artifact's head declares (decision 0060 rule 10, slice S02f3).
//! The shared space needs no capability of its own: `assets.read`,
//! `assets.download` and `assets.write` reach it as they reach the caller's own.
//! Every role reads and downloads it; a write needs the writer role the
//! declaration names (rule 3). A shared write checks the binding, the grant and
//! the head first, then the caller's access, the declaration and the writer
//! role, and only then judges its arguments (rule 4); the store checks them
//! again in the transaction that commits (rule 5). A shared write that changed
//! the space appends `shared_assets_changed` to every reader's feed and wakes
//! the change streams (rule 13).

use artifree_contracts::api::{
    AssetList, DataSpaceName, DeleteAssetResponse, ErrorCode, MAX_RUNTIME_ASSET_PART_BYTES,
    MAX_RUNTIME_ASSET_UPLOAD_BASE64, MAX_RUNTIME_ASSET_UPLOAD_BYTES, RuntimeAssetDeleteRequest,
    RuntimeAssetDownloadOffer, RuntimeAssetDownloadRequest, RuntimeAssetListRequest,
    RuntimeAssetPart, RuntimeAssetReadRequest, RuntimeAssetUploadRequest, UploadAssetResponse,
};
use artifree_core::artifacts::ArtifactService;
use artifree_core::assets::{AssetDeletion, AssetUpload};
use artifree_domain::access::Space;
use artifree_domain::assets::{AssetId, AssetMediaType, AssetMetadata};
use artifree_domain::identity::{ActorId, ArtifactId, RequestKey};
use artifree_ports::artifact_store::Delivery;
use artifree_ports::asset_store::{AssetReceipt, AssetStoreError};
use artifree_providers::storage::SqliteStore;
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::auth::hex;
use crate::http::AppState;
use crate::operations::{
    ApiError, admit_asset_space, asset_base, asset_dto, asset_id, data_space, list_assets,
    wake_for_shared_assets,
};
use crate::runtime_policy::Capability;
use crate::runtime_source::{
    Authorized, Download, FrameCall, HeldCall, authorize, busy, decoded_within, safe_name,
    still_permitted,
};

/// The largest offset a frame may name: 2^53 - 1, which a double-precision
/// client holds exactly (decision 0032).
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// The asset space of the artifact a view is bound to, the caller's or, when
/// `request.space` names it, the shared one, with its version and totals. Assets are not part of a source revision, so the listing is the
/// artifact's current asset space; a view whose artifact head moved past its
/// pinned revision is still refused as stale (`409`), as for source reads.
pub(crate) async fn list(
    state: &AppState,
    call: &FrameCall<'_>,
    request: &RuntimeAssetListRequest,
) -> Result<AssetList, ApiError> {
    authorize(state, call, Capability::AssetsRead).await?;
    let space = data_space(request.space);
    let listing = list_assets(state, call.actor.clone(), call.artifact, space).await?;
    authorize(state, call, Capability::AssetsRead).await?;
    Ok(listing)
}

/// One part of one asset of the artifact a view is bound to, cut at bytes.
///
/// The part is sliced from the whole asset, and `sha256` is the digest of the
/// whole asset, not of the part. An offset past the end of the asset is `416`,
/// and an offset at the end reads an empty final part. An asset that is not
/// associated with the artifact is `404`, and then no bytes are returned.
pub(crate) async fn read(
    state: &AppState,
    call: &FrameCall<'_>,
    request: &RuntimeAssetReadRequest,
) -> Result<RuntimeAssetPart, ApiError> {
    // Authorization first, so a caller without a binding learns nothing from
    // how its arguments were judged.
    let granted = authorize(state, call, Capability::AssetsRead).await?;
    if !(1..=MAX_RUNTIME_ASSET_PART_BYTES).contains(&request.length) {
        return Err(ApiError::invalid(format!(
            "length must be from 1 to {MAX_RUNTIME_ASSET_PART_BYTES}"
        )));
    }
    if request.offset > MAX_SAFE_INTEGER {
        return Err(ApiError::invalid("offset is not a safe integer"));
    }
    let asset = asset_id(&request.asset_id)?;
    let space = data_space(request.space);
    // Every part reads the whole asset: its digest covers all of it, and an
    // asset is at most 5 MiB.
    let (actor, artifact, wanted) = (call.actor.clone(), granted.artifact.clone(), asset.clone());
    let content = state
        .run_assets(move |service| service.asset_content(&actor, &artifact, space, &wanted))
        .await?;
    let size = content.metadata.size;
    if request.offset > size {
        return Err(ApiError::unsatisfiable(
            size,
            format!("the range starts past the end of the asset, which has {size} bytes"),
        ));
    }
    // Checked: a sum past `u64::MAX` is past the end of the asset too.
    let end = request
        .offset
        .checked_add(request.length)
        .map_or(size, |sum| sum.min(size));
    let Some(bytes) = stored_part(&content.bytes, size, request.offset, end) else {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "the stored asset is not as its metadata states",
        ));
    };
    // The last check of the head and the last asynchronous check of the binding
    // and the grant, made before the association lookup that follows it.
    authorize(state, call, Capability::AssetsRead).await?;
    // The association lookup is the last store read. Its id and digest must
    // both still match what was read, so bytes go out only for an asset that
    // is still associated. A deletion committed before the lookup releases no
    // bytes; one committed after it is not stopped (see the module docs).
    let digest = content.metadata.digest;
    let listed = associated_asset(state, call.actor, (&granted.artifact, space), &asset).await?;
    if listed.digest != digest {
        return Err(ApiError::not_found("asset not found"));
    }
    // Synchronous, with no `.await` after it: a grant change, a connection
    // close or a replacement committed before this check releases no bytes.
    // The head is not checked again, since assets do not depend on it.
    still_permitted(state, call, &granted, Capability::AssetsRead)?;
    Ok(RuntimeAssetPart {
        asset_id: asset.as_str().to_owned(),
        content_type: content.metadata.content_type.as_str().to_owned(),
        offset: request.offset,
        next_offset: (end < size).then_some(end),
        size,
        sha256: hex(&digest),
        content: BASE64.encode(bytes),
    })
}

/// The bytes from `start` to `end` of `stored`, which must hold exactly `size`
/// bytes as the metadata states. `None` when it does not, or when the range
/// does not lie within it.
fn stored_part(stored: &[u8], size: u64, start: u64, end: u64) -> Option<&[u8]> {
    if u64::try_from(stored.len()).ok()? != size {
        return None;
    }
    let start = usize::try_from(start).ok()?;
    let end = usize::try_from(end).ok()?;
    stored.get(start..end)
}

/// What a download of one asset of the artifact a view is bound to would be
/// named and how large it is, without any of its bytes. The binding, the grant
/// and the head are checked before the identifier is parsed, and the grant and
/// the head again after the lookup. An asset the artifact does not hold is `404`.
pub(crate) async fn offer(
    state: &AppState,
    call: &FrameCall<'_>,
    request: &RuntimeAssetDownloadRequest,
) -> Result<RuntimeAssetDownloadOffer, ApiError> {
    let granted = authorize(state, call, Capability::AssetsDownload).await?;
    let asset = asset_id(&request.asset_id)?;
    let space = data_space(request.space);
    let metadata = associated_asset(state, call.actor, (&granted.artifact, space), &asset).await?;
    let offer = RuntimeAssetDownloadOffer {
        asset_id: asset.as_str().to_owned(),
        file_name: asset_file_name(&asset, metadata.content_type.as_str()),
        size: metadata.size,
        sha256: hex(&metadata.digest),
    };
    authorize(state, call, Capability::AssetsDownload).await?;
    Ok(offer)
}

/// The bytes of one asset of the artifact a view is bound to, as stored, under
/// the name [`asset_file_name`] gives. The download takes one of the slots that
/// source downloads share. The bytes are handed over only when the asset is
/// still associated with the artifact, with the id, digest and size they were
/// read with (decision 0045, rule 12).
pub(crate) async fn download(
    state: &AppState,
    call: &FrameCall<'_>,
    request: &RuntimeAssetDownloadRequest,
) -> Result<Download, ApiError> {
    let granted = authorize(state, call, Capability::AssetsDownload).await?;
    let asset = asset_id(&request.asset_id)?;
    let space = data_space(request.space);
    // Held until the bytes are returned or the work fails, as a source download
    // holds its slot. Taken after the identifier is parsed, so an identifier
    // that names no asset holds none.
    let _build = state
        .download_builds()
        .take(call.actor)
        .map_err(|_| busy())?;
    let (actor, artifact, wanted) = (call.actor.clone(), granted.artifact.clone(), asset.clone());
    let content = state
        .run_assets(move |service| service.asset_content(&actor, &artifact, space, &wanted))
        .await?;
    let size = content.metadata.size;
    // `stored_part` also checks that the bytes are exactly as many as the
    // metadata states.
    if stored_part(&content.bytes, size, 0, size).is_none() {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            "the stored asset is not as its metadata states",
        ));
    }
    // The last check of the head and the last asynchronous check of the binding
    // and the grant, made before the association lookup that follows it.
    authorize(state, call, Capability::AssetsDownload).await?;
    // The association lookup is the last store read. The asset must still be
    // listed with the id, digest and size that the bytes were read with.
    let listed = associated_asset(state, call.actor, (&granted.artifact, space), &asset).await?;
    if content.metadata.id != asset
        || listed.digest != content.metadata.digest
        || listed.size != size
    {
        return Err(ApiError::not_found("asset not found"));
    }
    // Synchronous, with no `.await` after it: a grant change, a connection
    // close or a replacement committed before this check releases no bytes.
    still_permitted(state, call, &granted, Capability::AssetsDownload)?;
    Ok(Download {
        file_name: asset_file_name(&asset, content.metadata.content_type.as_str()),
        bytes: content.bytes,
        content_type: "application/octet-stream",
    })
}

/// The metadata of `asset` in the current assets of the artifact's `space`, or
/// `404` when that space does not hold it. The lookup reads one store snapshot; each caller
/// places it where the module docs require its association check.
async fn associated_asset(
    state: &AppState,
    actor: &ActorId,
    (artifact, space): (&ArtifactId, Space),
    asset: &AssetId,
) -> Result<AssetMetadata, ApiError> {
    let (actor, artifact) = (actor.clone(), artifact.clone());
    let listed = state
        .run_assets(move |service| service.assets(&actor, &artifact, space))
        .await?;
    // Identifiers are unique within one artifact's space (the table's primary
    // key), so the first match is the only match.
    listed
        .assets
        .into_iter()
        .find(|entry| entry.id == *asset)
        .ok_or_else(|| ApiError::not_found("asset not found"))
}

/// The name an asset downloads under: `asset-` and its identifier, with the
/// extension of its stored type. The four types the upload validator admits
/// have one; any other stored spelling gets none rather than a guessed one. The
/// longest name is 74 characters, so [`safe_name`] never shortens it.
fn asset_file_name(id: &AssetId, stored_content_type: &str) -> String {
    let extension = match stored_content_type {
        "text/plain" => ".txt",
        "text/csv" => ".csv",
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        _ => "",
    };
    safe_name(&format!("asset-{}{extension}", id.as_str()))
}

/// Uploads one asset to the artifact a view is bound to, for the frame, and
/// answers with its metadata. The checks run in this order: the binding, the
/// grant and the source head; for the shared space, the caller's access, the
/// head's declaration and the writer role it names (decision 0060 rules 4 and
/// 10); the retry identity; the base version; the media
/// type; and the decoded size, which is judged on the base64 text before
/// anything is decoded.
pub(crate) async fn upload(
    state: &AppState,
    call: &FrameCall<'_>,
    request: &RuntimeAssetUploadRequest,
) -> Result<UploadAssetResponse, ApiError> {
    // Authorization first, so a caller without a binding, the grant or the
    // writer role learns nothing from how its arguments were judged.
    let (granted, space) = authorize_write(state, call, request.space).await?;
    let key = RequestKey::runtime_asset_write(
        &granted.artifact,
        call.view,
        call.generation,
        &request.retry_id,
    )
    .map_err(|error| ApiError::invalid(format!("retry_id: {error}")))?;
    let base = asset_base(request.base_asset_version)?;
    let media: AssetMediaType = request
        .content_type
        .parse()
        .map_err(|error| ApiError::invalid(format!("content_type: {error}")))?;
    let bytes = decoded_within(
        &request.content_base64,
        MAX_RUNTIME_ASSET_UPLOAD_BASE64,
        MAX_RUNTIME_ASSET_UPLOAD_BYTES,
    )?;
    let now = state.clock().now();
    let actor = call.actor.clone();
    let artifact = granted.artifact.clone();
    let source = granted.pinned();
    let receipt = commit(state, HeldCall::new(call, &granted), move |service| {
        service.runtime_upload_asset(
            &actor,
            &key,
            &artifact,
            AssetUpload {
                space,
                base,
                content_type: &media,
                bytes: &bytes,
                now,
            },
            source,
        )
    })
    .await?;
    wake_for_shared_assets(state, space, &receipt, true);
    // A commit that landed is not undone, but a grant that went meanwhile
    // withholds the receipt.
    still_permitted(state, call, &granted, Capability::AssetsWrite)?;
    let metadata = receipt
        .uploaded
        .ok_or_else(|| ApiError::unavailable("upload receipt has no metadata"))?;
    Ok(UploadAssetResponse {
        asset_version: receipt.version.0,
        asset: asset_dto(&metadata),
        replayed: receipt.delivery == Delivery::Replayed,
    })
}

/// Deletes the association of one asset with the artifact a view is bound to,
/// for the frame. Its checks run as those of [`upload`] do, except that the
/// asset identifier, which must parse, is checked after the base version and
/// takes the place of the media type and the size. An asset the artifact no
/// longer has is not an error: the answer says `deleted: false`, and the
/// version does not move.
pub(crate) async fn delete(
    state: &AppState,
    call: &FrameCall<'_>,
    request: &RuntimeAssetDeleteRequest,
) -> Result<DeleteAssetResponse, ApiError> {
    let (granted, space) = authorize_write(state, call, request.space).await?;
    let key = RequestKey::runtime_asset_write(
        &granted.artifact,
        call.view,
        call.generation,
        &request.retry_id,
    )
    .map_err(|error| ApiError::invalid(format!("retry_id: {error}")))?;
    let base = asset_base(request.base_asset_version)?;
    let asset = asset_id(&request.asset_id)?;
    let now = state.clock().now();
    let actor = call.actor.clone();
    let artifact = granted.artifact.clone();
    let source = granted.pinned();
    let receipt = commit(state, HeldCall::new(call, &granted), move |service| {
        service.runtime_delete_asset(
            &actor,
            &key,
            &artifact,
            AssetDeletion {
                space,
                base,
                id: &asset,
                now,
            },
            source,
        )
    })
    .await?;
    wake_for_shared_assets(state, space, &receipt, receipt.deleted);
    // A commit that landed is not undone, but a grant that went meanwhile
    // withholds the receipt.
    still_permitted(state, call, &granted, Capability::AssetsWrite)?;
    Ok(DeleteAssetResponse {
        asset_id: receipt.id.as_str().to_owned(),
        asset_version: receipt.version.0,
        deleted: receipt.deleted,
        replayed: receipt.delivery == Delivery::Replayed,
    })
}

/// Authorizes a frame's asset write: the binding, the grant of `assets.write`
/// and the head, then, for the shared space, the caller's access, the head's
/// declaration and the writer role it names (decision 0060 rules 3, 4 and 10).
/// The caller's own space needs nothing more.
async fn authorize_write(
    state: &AppState,
    call: &FrameCall<'_>,
    space: Option<DataSpaceName>,
) -> Result<(Authorized, Space), ApiError> {
    let granted = authorize(state, call, Capability::AssetsWrite).await?;
    let space = data_space(space);
    admit_asset_space(state, call.actor, &granted.artifact, space).await?;
    Ok((granted, space))
}

/// Runs the commit of one asset write on the blocking task that makes it. The
/// binding and the grant are checked there, right before the store is asked, so
/// a denial releases nothing to the store.
async fn commit<F>(state: &AppState, held: HeldCall, command: F) -> Result<AssetReceipt, ApiError>
where
    F: FnOnce(&ArtifactService<SqliteStore>) -> Result<AssetReceipt, AssetStoreError>
        + Send
        + 'static,
{
    let app = state.clone();
    state
        .run_assets(move |service| {
            // The outer result is the store's and the inner one the binding's.
            if let Err(denial) = held.permitted(app.previews(), Capability::AssetsWrite) {
                return Ok(Err(denial));
            }
            command(service).map(Ok)
        })
        .await?
}
