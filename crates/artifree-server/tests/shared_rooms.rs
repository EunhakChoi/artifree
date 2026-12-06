//! Rooms per artifact (decision 0060 rule 12, slice S02g), through the real
//! router, application core and `SQLite` store: the owner and a member share
//! the artifact's room and see each other as the server names them, a user who
//! cannot reach the artifact cannot join it, one member holds at most four of
//! its places, and a revocation removes the member's places only.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use artifree_contracts::api::{ArtifactAccess, CreateTokenResponse, RoomSnapshot, UserInfo};
use artifree_providers::storage::SqliteStore;
use artifree_providers::tokens::SqliteTokenStore;
use artifree_server::auth::AccessToken;
use artifree_server::http::{self, AppState, Settings};
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, header};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tower::ServiceExt;

type TestError = Box<dyn std::error::Error>;
type TestResult = Result<(), TestError>;

const OWNER: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Harness {
    directory: PathBuf,
    api: Router,
}

/// A registered user and the secret of its one token.
struct Person {
    id: String,
    secret: String,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

impl Harness {
    fn new() -> Result<Self, TestError> {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let directory = std::env::temp_dir().join(format!(
            "artifree-shared-rooms-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory)?;
        let database = directory.join("db.sqlite3");
        let state = AppState::new(
            SqliteStore::open(&database)?,
            SqliteTokenStore::open(&database)?,
            AccessToken::parse(OWNER).ok_or("fixture token")?,
            Settings::default(),
        )?;
        Ok(Self {
            api: http::router(state),
            directory,
        })
    }

    async fn send(
        &self,
        path: &str,
        token: &str,
        method: &str,
        (key, body): (Option<&str>, Option<Value>),
    ) -> Result<(u16, String), TestError> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        if let Some(key) = key {
            builder = builder.header("idempotency-key", key);
        }
        let request = match body {
            Some(body) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))?,
            None => builder.body(Body::empty())?,
        };
        let response = self.api.clone().oneshot(request).await?;
        let status = response.status().as_u16();
        let bytes = to_bytes(response.into_body(), usize::MAX).await?;
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }

    async fn expect<T: DeserializeOwned>(
        &self,
        (status, method, path): (u16, &str, &str),
        token: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> Result<T, TestError> {
        let (answer, text) = self.send(path, token, method, (key, body)).await?;
        assert_eq!(answer, status, "{method} {path}: {text}");
        Ok(serde_json::from_str(&text)?)
    }

    async fn person(&self, label: &str) -> Result<Person, TestError> {
        let user: UserInfo = self
            .expect(
                (201, "POST", "/v1/users"),
                OWNER,
                None,
                Some(json!({ "label": label })),
            )
            .await?;
        let body = json!({ "name": label, "user_id": user.id });
        let issued: CreateTokenResponse = self
            .expect((201, "POST", "/v1/tokens"), OWNER, None, Some(body))
            .await?;
        Ok(Person {
            id: user.id,
            secret: issued.secret,
        })
    }

    /// An artifact of the owner, with `member` granted `viewer`.
    async fn shared_with(&self, member: &Person) -> Result<String, TestError> {
        let body = json!({
            "title": "Shared",
            "files": [{ "path": "index.html", "encoding": "utf8", "content": "x" }],
        });
        let created: Value = self
            .expect(
                (201, "POST", "/v1/artifacts"),
                OWNER,
                Some("create-shared"),
                Some(body),
            )
            .await?;
        let artifact = created["artifact"]["id"]
            .as_str()
            .ok_or("no artifact id")?
            .to_owned();
        self.grant(&artifact, member, 0).await?;
        Ok(artifact)
    }

    /// Grants `member` `viewer` on `artifact`, at access version `base`.
    async fn grant(&self, artifact: &str, member: &Person, base: u64) -> TestResult {
        let path = format!("/v1/artifacts/{artifact}/access/{}", member.id);
        let grant = json!({ "role": "viewer", "base_access_version": base });
        let key = format!("grant-member-{base}");
        let _: Value = self
            .expect((200, "PUT", &path), OWNER, Some(&key), Some(grant))
            .await?;
        Ok(())
    }

    /// A new runtime connection (a tab) of `token`.
    async fn tab(&self, token: &str) -> Result<String, TestError> {
        let opened: Value = self
            .expect((200, "POST", "/v1/runtime-sessions"), token, None, None)
            .await?;
        Ok(opened["session_id"]
            .as_str()
            .ok_or("no session id")?
            .to_owned())
    }

    /// Joins `artifact`'s room from `tab` in `slot`: the status and the body.
    async fn join(
        &self,
        token: &str,
        tab: &str,
        artifact: &str,
        slot: &str,
    ) -> Result<(u16, String), TestError> {
        let path = format!("/v1/runtime-sessions/{tab}/artifacts/{artifact}/room/participants");
        self.send(&path, token, "POST", (None, Some(json!({ "slot": slot }))))
            .await
    }

    /// A heartbeat of `me` from `tab`: the status and the body.
    async fn beat(
        &self,
        token: &str,
        (tab, artifact): (&str, &str),
        me: &RoomSnapshot,
    ) -> Result<(u16, String), TestError> {
        let path = format!(
            "/v1/runtime-sessions/{tab}/artifacts/{artifact}/room/participants/{}/{}/heartbeat",
            me.participant, me.epoch
        );
        self.send(&path, token, "POST", (None, Some(json!({ "after": 0 }))))
            .await
    }
}

fn snapshot((status, text): (u16, String)) -> Result<RoomSnapshot, TestError> {
    assert_eq!(status, 200, "{text}");
    Ok(serde_json::from_str(&text)?)
}

/// `(actor, label, is_me)` of every member, in the listed order.
fn who(view: &RoomSnapshot) -> Vec<(String, String, bool)> {
    view.members
        .iter()
        .map(|member| (member.actor.clone(), member.label.clone(), member.is_me))
        .collect()
}

#[tokio::test]
async fn the_owner_and_a_member_share_the_room_and_see_who_the_server_says() -> TestResult {
    let harness = Harness::new()?;
    let ana = harness.person("Ana").await?;
    let artifact = harness.shared_with(&ana).await?;
    let path = format!("/v1/artifacts/{artifact}/access");
    let access: ArtifactAccess = harness
        .expect((200, "GET", &path), OWNER, None, None)
        .await?;
    let owner = (access.owner.id.clone(), access.owner.label.clone());
    let owners_tab = harness.tab(OWNER).await?;
    let mine = snapshot(harness.join(OWNER, &owners_tab, &artifact, "page").await?)?;
    let anas_tab = harness.tab(&ana.secret).await?;
    let anas = snapshot(
        harness
            .join(&ana.secret, &anas_tab, &artifact, "page")
            .await?,
    )?;
    assert_eq!(
        who(&anas),
        [
            (owner.0.clone(), owner.1.clone(), false),
            (ana.id.clone(), "Ana".to_owned(), true)
        ],
        "one room, each member named by the server"
    );
    assert!(
        anas.members
            .iter()
            .all(|member| member.same_tab == member.is_me)
    );
    let event_path = format!(
        "/v1/runtime-sessions/{anas_tab}/artifacts/{artifact}/room/participants/{}/{}/events",
        anas.participant, anas.epoch
    );
    let sent = json!({ "kind": "cursor", "data": "x" });
    let (status, text) = harness
        .send(&event_path, &ana.secret, "POST", (None, Some(sent)))
        .await?;
    assert_eq!(status, 200, "{text}");
    let seen = snapshot(harness.beat(OWNER, (&owners_tab, &artifact), &mine).await?)?;
    let from: Vec<_> = seen
        .events
        .iter()
        .map(|event| (event.actor.as_str(), event.label.as_str(), event.is_me))
        .collect();
    assert_eq!(from, [(ana.id.as_str(), "Ana", false)]);

    // A user who cannot reach the artifact cannot join its room.
    let stranger = harness.person("Stranger").await?;
    let strangers_tab = harness.tab(&stranger.secret).await?;
    let (status, text) = harness
        .join(&stranger.secret, &strangers_tab, &artifact, "page")
        .await?;
    assert_eq!(status, 404, "{text}");
    Ok(())
}

#[tokio::test]
async fn a_member_holds_four_places_and_a_revocation_removes_only_its_own() -> TestResult {
    let harness = Harness::new()?;
    let ana = harness.person("Ana").await?;
    let artifact = harness.shared_with(&ana).await?;
    let mut anas = Vec::new();
    for _ in 0..2 {
        let tab = harness.tab(&ana.secret).await?;
        for slot in ["a", "b"] {
            anas.push(snapshot(
                harness.join(&ana.secret, &tab, &artifact, slot).await?,
            )?);
        }
    }
    let fifth = harness.tab(&ana.secret).await?;
    let (status, text) = harness.join(&ana.secret, &fifth, &artifact, "a").await?;
    assert_eq!(status, 429, "a fifth place of one member: {text}");
    assert!(
        text.contains("this user has the most participants"),
        "{text}"
    );
    let owners_tab = harness.tab(OWNER).await?;
    let mine = snapshot(harness.join(OWNER, &owners_tab, &artifact, "page").await?)?;
    assert_eq!(
        mine.members.len(),
        5,
        "the owner joins beside the member's four"
    );

    let path = format!("/v1/artifacts/{artifact}/access/{}", ana.id);
    let revoke = json!({ "base_access_version": 1 });
    let _: Value = harness
        .expect(
            (200, "DELETE", &path),
            OWNER,
            Some("revoke-member"),
            Some(revoke),
        )
        .await?;
    let after = snapshot(harness.beat(OWNER, (&owners_tab, &artifact), &mine).await?)?;
    assert_eq!(after.members.len(), 1, "only the owner's place stays");
    Ok(())
}

#[tokio::test]
async fn members_hold_twelve_places_and_four_are_kept_for_the_owner() -> TestResult {
    let harness = Harness::new()?;
    let first = harness.person("Member 0").await?;
    let artifact = harness.shared_with(&first).await?;
    let mut members = vec![first];
    for index in 1..4 {
        let member = harness.person(&format!("Member {index}")).await?;
        harness.grant(&artifact, &member, index).await?;
        members.push(member);
    }
    for member in &members[..3] {
        let tab = harness.tab(&member.secret).await?;
        for slot in ["a", "b", "c", "d"] {
            snapshot(harness.join(&member.secret, &tab, &artifact, slot).await?)?;
        }
    }
    let late = &members[3];
    let late_tab = harness.tab(&late.secret).await?;
    let (status, text) = harness
        .join(&late.secret, &late_tab, &artifact, "a")
        .await?;
    assert_eq!(status, 429, "a thirteenth member's place: {text}");
    assert!(
        text.contains("the room has the most participants"),
        "{text}"
    );
    let owners_tab = harness.tab(OWNER).await?;
    let mut seen = 0;
    for slot in ["a", "b", "c", "d"] {
        seen = snapshot(harness.join(OWNER, &owners_tab, &artifact, slot).await?)?
            .members
            .len();
    }
    assert_eq!(seen, 16, "the owner takes the four places kept for it");
    let (status, text) = harness
        .join(&late.secret, &late_tab, &artifact, "a")
        .await?;
    assert_eq!(status, 429, "{text}");
    Ok(())
}
